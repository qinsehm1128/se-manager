import { toast } from 'sonner'
import { runtimeT } from '@/i18n/runtime'
import { filesystemApi } from '@/lib/api'
import {
  EDITOR_REVEAL_LINE_EVENT,
  PENDING_REVEAL_LINE_GLOBAL,
  type PendingRevealLineWindow
} from '@/lib/editor-events'
import { showOpenedFile } from '@/lib/file-open-target'
import { logFrontendError } from '@/lib/log-api'
import { useEditorStore } from '@/stores/editor-store'

export interface ParsedWikilink {
  raw: string
  from: number
  to: number
  target: string
  heading?: string
  alias?: string
}

export interface MarkdownFileEntry {
  path: string
  relativePath: string
  stem: string
  relativeNoExt: string
  dir: string
}

export type WikilinkResolution =
  | { status: 'not_found'; query: string }
  | {
      status: 'resolved'
      best: MarkdownFileEntry
      candidates: MarkdownFileEntry[]
      hasDuplicateNames: boolean
      hasDistanceTie: boolean
    }

const MARKDOWN_EXTENSIONS = new Set(['md', 'markdown', 'mdx'])
const SKIP_DIRS = new Set([
  'node_modules',
  '.git',
  'target',
  'dist',
  'dist-web',
  'dist-tauri',
  'build',
  '.next',
  '.cache',
  '.turbo',
  '.qin-code',
  '__pycache__',
  'venv',
  '.venv',
  'coverage'
])
const MAX_SCAN_DEPTH = 8
const MAX_SCAN_FILES = 2000
const INDEX_CACHE_TTL_MS = 5000

const indexCache = new Map<string, { timestamp: number; files: MarkdownFileEntry[] }>()

export function clearMarkdownFileIndexCache(projectRoot?: string): void {
  if (projectRoot) {
    indexCache.delete(normalizeSlashes(projectRoot))
  } else {
    indexCache.clear()
  }
}

export function normalizeSlashes(input: string): string {
  return input.replace(/\\/g, '/').replace(/\/+$/, '')
}

function isMarkdownFilename(name: string): boolean {
  const dot = name.lastIndexOf('.')
  if (dot <= 0) return false
  return MARKDOWN_EXTENSIONS.has(name.slice(dot + 1).toLowerCase())
}

function stripMarkdownExt(name: string): string {
  const dot = name.lastIndexOf('.')
  if (dot <= 0) return name
  const ext = name.slice(dot + 1).toLowerCase()
  return MARKDOWN_EXTENSIONS.has(ext) ? name.slice(0, dot) : name
}

export function toMarkdownFileEntry(
  fullPath: string,
  projectRoot: string
): MarkdownFileEntry | null {
  const normalizedPath = normalizeSlashes(fullPath)
  const normalizedRoot = normalizeSlashes(projectRoot)
  if (!normalizedRoot) return null
  const prefix = `${normalizedRoot}/`
  const lowerPath = normalizedPath.toLowerCase()
  const lowerPrefix = prefix.toLowerCase()
  if (!lowerPath.startsWith(lowerPrefix)) return null
  const relativePath = normalizedPath.slice(prefix.length)
  if (!relativePath || !isMarkdownFilename(relativePath)) return null
  const lastSlash = relativePath.lastIndexOf('/')
  const fileName = lastSlash >= 0 ? relativePath.slice(lastSlash + 1) : relativePath
  const dir = lastSlash >= 0 ? relativePath.slice(0, lastSlash) : ''
  const stem = stripMarkdownExt(fileName)
  const relativeNoExt = stripMarkdownExt(relativePath)
  return {
    path: normalizedPath,
    relativePath,
    stem,
    relativeNoExt,
    dir
  }
}

/**
 * Parse the inner text of a `[[...]]` wikilink (`target`, `target|alias`,
 * `target#heading`, `target#heading|alias`, or `#heading`).
 */
export function parseWikilinkInner(
  inner: string
): { target: string; heading?: string; alias?: string } | null {
  if (!inner || inner.includes('\n') || inner.includes('\r')) return null
  const pipeIndex = inner.indexOf('|')
  // Inside a table cell the separator is written `\|`, so drop that backslash.
  const beforeAlias = pipeIndex >= 0 ? inner.slice(0, pipeIndex).replace(/\\$/, '') : inner
  const aliasRaw = pipeIndex >= 0 ? inner.slice(pipeIndex + 1).trim() : undefined

  const hashIndex = beforeAlias.indexOf('#')
  const target = (hashIndex >= 0 ? beforeAlias.slice(0, hashIndex) : beforeAlias).trim()
  const headingRaw = hashIndex >= 0 ? beforeAlias.slice(hashIndex + 1).trim() : undefined

  const heading = headingRaw && headingRaw.length > 0 ? headingRaw : undefined
  const alias = aliasRaw && aliasRaw.length > 0 ? aliasRaw : undefined

  if (!target && !heading) return null
  return { target, heading, alias }
}

/**
 * Find all `[[...]]` wikilinks in Markdown text, skipping fenced code blocks
 * and inline code spans.
 */
export function findWikilinksInText(text: string): ParsedWikilink[] {
  const results: ParsedWikilink[] = []
  let i = 0
  let inFence: { marker: '`' | '~'; count: number } | null = null
  let atLineStart = true

  while (i < text.length) {
    if (atLineStart) {
      let lineStart = i
      while (lineStart < text.length && (text[lineStart] === ' ' || text[lineStart] === '\t')) {
        lineStart += 1
      }
      const ch = text[lineStart]
      if (ch === '`' || ch === '~') {
        let count = 0
        while (lineStart + count < text.length && text[lineStart + count] === ch) {
          count += 1
        }
        if (count >= 3) {
          if (!inFence) {
            inFence = { marker: ch, count }
          } else if (inFence.marker === ch && count >= inFence.count) {
            inFence = null
          }
          const nl = text.indexOf('\n', lineStart + count)
          i = nl === -1 ? text.length : nl + 1
          atLineStart = true
          continue
        }
      }
      atLineStart = false
    }

    if (inFence) {
      const nl = text.indexOf('\n', i)
      i = nl === -1 ? text.length : nl + 1
      atLineStart = true
      continue
    }

    const ch = text[i]
    if (ch === '\n') {
      i += 1
      atLineStart = true
      continue
    }

    // Skip inline code spans (`...` or ``...``)
    if (ch === '`') {
      let tickCount = 0
      while (i + tickCount < text.length && text[i + tickCount] === '`') {
        tickCount += 1
      }
      const closing = '`'.repeat(tickCount)
      const end = text.indexOf(closing, i + tickCount)
      if (end !== -1) {
        i = end + tickCount
        continue
      }
      i += tickCount
      continue
    }

    if (ch === '[' && text[i + 1] === '[' && text[i - 1] !== '\\') {
      const closeIdx = text.indexOf(']]', i + 2)
      if (closeIdx !== -1) {
        const inner = text.slice(i + 2, closeIdx)
        if (!inner.includes('\n') && !inner.includes('\r') && !inner.includes('[[')) {
          const parsed = parseWikilinkInner(inner)
          if (parsed) {
            results.push({
              raw: text.slice(i, closeIdx + 2),
              from: i,
              to: closeIdx + 2,
              ...parsed
            })
            i = closeIdx + 2
            continue
          }
        }
      }
    }

    i += 1
  }

  return results
}

export function findWikilinkAtOffset(text: string, offset: number): ParsedWikilink | null {
  const links = findWikilinksInText(text)
  for (const link of links) {
    if (offset >= link.from && offset <= link.to) {
      return link
    }
  }
  return null
}

/**
 * Detect an open `[[query` right before the cursor on a single line (outside inline code).
 */
export function findActiveWikilinkQuery(
  lineTextBeforeCursor: string
): { query: string; startOffset: number } | null {
  const match = /\[\[([^\]|#\r\n]*)$/.exec(lineTextBeforeCursor)
  if (!match || match.index === undefined) return null
  const prefix = lineTextBeforeCursor.slice(0, match.index)
  if (prefix.endsWith('\\')) return null
  // Count backticks before `[[`: odd count means cursor is inside an inline code span.
  let backticks = 0
  for (let i = 0; i < prefix.length; i += 1) {
    if (prefix[i] === '`' && prefix[i - 1] !== '\\') backticks += 1
  }
  if (backticks % 2 === 1) return null
  return {
    query: match[1],
    startOffset: match.index
  }
}

/**
 * Restore verbatim `[[...]]` wikilink tokens if a Markdown serializer escaped
 * brackets or separators (`\[`, `\]`, `\|`, `\_`, `\#`) outside code blocks.
 */
export function unescapeWikilinksInMarkdown(markdown: string): string {
  const lines = markdown.split('\n')
  let inFence: { marker: '`' | '~'; count: number } | null = null

  const processed = lines.map((line) => {
    const trimmed = line.trimStart()
    const fenceMatch = /^(`{3,}|~{3,})/.exec(trimmed)
    if (fenceMatch) {
      const marker = fenceMatch[1][0] as '`' | '~'
      const count = fenceMatch[1].length
      if (!inFence) inFence = { marker, count }
      else if (inFence.marker === marker && count >= inFence.count) inFence = null
      return line
    }
    if (inFence) return line

    // A bare `|` would split the cell, so table rows keep the separator escaped.
    const escapes = trimmed.startsWith('|') ? /\\([\\#_*[\]])/g : /\\([\\|#_*[\]])/g

    // Preserve inline code spans untouched while unescaping wikilinks outside them.
    const segments = line.split(/(`+[^`]*`+)/g)
    return segments
      .map((segment, index) => {
        if (index % 2 === 1) return segment
        return segment.replace(/\\?\[\\?\[([^\]\r\n]+?)\\?\]\\?\]/g, (_full, inner: string) => {
          const unescapedInner = inner.replace(escapes, '$1')
          return `[[${unescapedInner}]]`
        })
      })
      .join('')
  })

  return processed.join('\n')
}

/**
 * Directory graph distance between two project-relative directory paths.
 * Lower `total` means closer; lower `upward` breaks ties in favor of same/child folders.
 */
export function directoryDistance(
  fromDir: string,
  toDir: string
): { total: number; upward: number } {
  const fromParts = fromDir ? fromDir.split('/').filter(Boolean) : []
  const toParts = toDir ? toDir.split('/').filter(Boolean) : []
  let common = 0
  while (
    common < fromParts.length &&
    common < toParts.length &&
    fromParts[common].toLowerCase() === toParts[common].toLowerCase()
  ) {
    common += 1
  }
  const upward = fromParts.length - common
  const downward = toParts.length - common
  return { total: upward + downward, upward }
}

function relativeDirOf(filePath: string, projectRoot: string): string {
  const entry = toMarkdownFileEntry(filePath, projectRoot)
  if (entry) return entry.dir
  const normalizedPath = normalizeSlashes(filePath)
  const normalizedRoot = normalizeSlashes(projectRoot)
  const prefix = `${normalizedRoot}/`
  if (normalizedPath.toLowerCase().startsWith(prefix.toLowerCase())) {
    const rel = normalizedPath.slice(prefix.length)
    const idx = rel.lastIndexOf('/')
    return idx >= 0 ? rel.slice(0, idx) : ''
  }
  return ''
}

function resolveRelativePathTarget(fromDir: string, rawTarget: string): string {
  const baseParts = fromDir ? fromDir.split('/').filter(Boolean) : []
  const rawParts = normalizeSlashes(rawTarget).split('/').filter(Boolean)
  const stack = [...baseParts]
  for (const part of rawParts) {
    if (part === '.') continue
    if (part === '..') {
      if (stack.length > 0) stack.pop()
      continue
    }
    stack.push(part)
  }
  return stack.join('/')
}

function compareProximity(
  a: MarkdownFileEntry,
  b: MarkdownFileEntry,
  currentDir: string,
  exactTarget?: string
): number {
  const distA = directoryDistance(currentDir, a.dir)
  const distB = directoryDistance(currentDir, b.dir)
  if (distA.total !== distB.total) return distA.total - distB.total
  if (distA.upward !== distB.upward) return distA.upward - distB.upward
  if (exactTarget) {
    const exactA = a.stem === exactTarget || a.relativeNoExt === exactTarget ? 0 : 1
    const exactB = b.stem === exactTarget || b.relativeNoExt === exactTarget ? 0 : 1
    if (exactA !== exactB) return exactA - exactB
  }
  if (a.relativePath.length !== b.relativePath.length) {
    return a.relativePath.length - b.relativePath.length
  }
  return a.relativePath.localeCompare(b.relativePath)
}

/**
 * Resolve a parsed wikilink against indexed project Markdown files.
 * Duplicate bare names are ranked nearest-directory-first and flagged.
 */
export function resolveWikilink(
  link: Pick<ParsedWikilink, 'target' | 'heading'>,
  currentFilePath: string,
  projectRoot: string,
  files: MarkdownFileEntry[]
): WikilinkResolution {
  const currentDir = relativeDirOf(currentFilePath, projectRoot)

  // `[[#Heading]]` resolves to the current file itself.
  if (!link.target && link.heading) {
    const self =
      files.find(
        (file) =>
          normalizeSlashes(file.path).toLowerCase() ===
          normalizeSlashes(currentFilePath).toLowerCase()
      ) ?? toMarkdownFileEntry(currentFilePath, projectRoot)
    if (!self) return { status: 'not_found', query: `#${link.heading}` }
    return {
      status: 'resolved',
      best: self,
      candidates: [self],
      hasDuplicateNames: false,
      hasDistanceTie: false
    }
  }

  const cleaned = normalizeSlashes(link.target).replace(/^\/+/, '')
  if (!cleaned) return { status: 'not_found', query: link.target }
  const cleanedNoExt = stripMarkdownExt(cleaned)
  const lowerTarget = cleaned.toLowerCase()
  const lowerNoExt = cleanedNoExt.toLowerCase()

  let matches: MarkdownFileEntry[] = []

  if (cleaned.includes('/')) {
    const relativeResolved = stripMarkdownExt(
      resolveRelativePathTarget(currentDir, cleaned)
    ).toLowerCase()
    const exactRelative = files.filter(
      (f) =>
        f.relativeNoExt.toLowerCase() === relativeResolved ||
        f.relativePath.toLowerCase() === relativeResolved
    )
    if (exactRelative.length > 0) {
      matches = exactRelative
    } else {
      const exactRoot = files.filter(
        (f) =>
          f.relativeNoExt.toLowerCase() === lowerNoExt ||
          f.relativePath.toLowerCase() === lowerTarget
      )
      if (exactRoot.length > 0) {
        matches = exactRoot
      } else {
        matches = files.filter(
          (f) =>
            f.relativeNoExt.toLowerCase().endsWith(`/${lowerNoExt}`) ||
            f.relativePath.toLowerCase().endsWith(`/${lowerTarget}`)
        )
      }
    }
  } else {
    matches = files.filter(
      (f) =>
        f.stem.toLowerCase() === lowerNoExt ||
        f.relativePath.toLowerCase() === lowerTarget ||
        (f.relativePath.split('/').pop() || '').toLowerCase() === lowerTarget
    )
  }

  if (matches.length === 0) {
    return { status: 'not_found', query: link.target }
  }

  const sorted = [...matches].sort((a, b) => compareProximity(a, b, currentDir, cleanedNoExt))
  const firstDist = directoryDistance(currentDir, sorted[0].dir)
  const secondDist = sorted.length > 1 ? directoryDistance(currentDir, sorted[1].dir) : null
  const hasDistanceTie = Boolean(
    secondDist && firstDist.total === secondDist.total && firstDist.upward === secondDist.upward
  )

  return {
    status: 'resolved',
    best: sorted[0],
    candidates: sorted,
    hasDuplicateNames: sorted.length > 1,
    hasDistanceTie
  }
}

/**
 * Filter and rank project Markdown files for `[[` completion, nearest directory first.
 */
export function rankMarkdownCandidates(
  files: MarkdownFileEntry[],
  currentFilePath: string,
  projectRoot: string,
  query: string
): MarkdownFileEntry[] {
  const currentDir = relativeDirOf(currentFilePath, projectRoot)
  const normalizedQuery = normalizeSlashes(query.trim()).toLowerCase()

  const scored = files
    .map((entry) => {
      if (!normalizedQuery) return { entry, score: 0 }
      const stemLower = entry.stem.toLowerCase()
      const relLower = entry.relativeNoExt.toLowerCase()
      if (stemLower === normalizedQuery) return { entry, score: 0 }
      if (stemLower.startsWith(normalizedQuery)) return { entry, score: 1 }
      if (relLower.startsWith(normalizedQuery)) return { entry, score: 2 }
      if (stemLower.includes(normalizedQuery)) return { entry, score: 3 }
      if (relLower.includes(normalizedQuery)) return { entry, score: 4 }
      return null
    })
    .filter((item): item is { entry: MarkdownFileEntry; score: number } => item !== null)

  scored.sort((a, b) => {
    if (a.score !== b.score) return a.score - b.score
    return compareProximity(a.entry, b.entry, currentDir, query.trim())
  })

  return scored.map((item) => item.entry)
}

/**
 * Return the target string to insert inside `[[...]]`.
 * Uses bare stem when unique, or project-relative path without extension when duplicates exist.
 */
export function formatWikilinkTarget(
  entry: MarkdownFileEntry,
  allFiles: MarkdownFileEntry[]
): string {
  const stemLower = entry.stem.toLowerCase()
  const duplicateCount = allFiles.reduce(
    (count, file) => count + (file.stem.toLowerCase() === stemLower ? 1 : 0),
    0
  )
  return duplicateCount > 1 ? entry.relativeNoExt : entry.stem
}

export function normalizeHeadingForMatch(heading: string): string {
  return heading
    .trim()
    .replace(/[`*_~]/g, '')
    .replace(/\s+/g, ' ')
    .toLowerCase()
}

function slugifyHeading(heading: string): string {
  return normalizeHeadingForMatch(heading)
    .replace(/[^\p{L}\p{N}\s-]/gu, '')
    .replace(/\s+/g, '-')
    .replace(/-+/g, '-')
}

/**
 * Locate the 1-based line number of a Markdown ATX heading matching `heading`.
 */
export function findHeadingLine(markdown: string, heading: string): number | null {
  const targetNorm = normalizeHeadingForMatch(heading)
  const targetSlug = slugifyHeading(heading)
  if (!targetNorm) return null

  const lines = markdown.split(/\r?\n/)
  let inFence: { marker: '`' | '~'; count: number } | null = null

  for (let index = 0; index < lines.length; index += 1) {
    const trimmed = lines[index].trimStart()
    const fenceMatch = /^(`{3,}|~{3,})/.exec(trimmed)
    if (fenceMatch) {
      const marker = fenceMatch[1][0] as '`' | '~'
      const count = fenceMatch[1].length
      if (!inFence) inFence = { marker, count }
      else if (inFence.marker === marker && count >= inFence.count) inFence = null
      continue
    }
    if (inFence) continue

    const headingMatch = /^#{1,6}\s+(.+?)\s*#*$/.exec(trimmed)
    if (!headingMatch) continue
    const text = headingMatch[1]
    if (
      normalizeHeadingForMatch(text) === targetNorm ||
      (targetSlug.length > 0 && slugifyHeading(text) === targetSlug)
    ) {
      return index + 1
    }
  }
  return null
}

/**
 * Recursively scan project Markdown files via `filesystemApi.readDirectory`
 * (works on desktop, shared-live remote, se-server, and browser/mobile).
 */
export async function listProjectMarkdownFiles(projectRoot: string): Promise<MarkdownFileEntry[]> {
  const normalizedRoot = normalizeSlashes(projectRoot)
  if (!normalizedRoot) return []

  const cached = indexCache.get(normalizedRoot)
  if (cached && Date.now() - cached.timestamp < INDEX_CACHE_TTL_MS) {
    return cached.files
  }

  const collected = new Map<string, MarkdownFileEntry>()
  const queue: Array<{ dir: string; depth: number }> = [{ dir: normalizedRoot, depth: 0 }]

  while (queue.length > 0 && collected.size < MAX_SCAN_FILES) {
    const batch = queue.splice(0, 6)
    const results = await Promise.all(
      batch.map(async (item) => {
        const res = await filesystemApi.readDirectory(item.dir)
        return { item, res }
      })
    )

    for (const { item, res } of results) {
      if (!res.success || !res.data) continue
      for (const entry of res.data) {
        if (entry.type === 'directory') {
          if (item.depth >= MAX_SCAN_DEPTH) continue
          if (entry.ignored || SKIP_DIRS.has(entry.name) || entry.name.startsWith('.')) continue
          queue.push({ dir: normalizeSlashes(entry.path), depth: item.depth + 1 })
        } else if (entry.type === 'file' && isMarkdownFilename(entry.name)) {
          const parsed = toMarkdownFileEntry(entry.path, normalizedRoot)
          if (parsed) collected.set(parsed.path.toLowerCase(), parsed)
          if (collected.size >= MAX_SCAN_FILES) break
        }
      }
    }
  }

  // Include any already-open Markdown files inside this project root.
  for (const openPath of useEditorStore.getState().openFiles.keys()) {
    const parsed = toMarkdownFileEntry(openPath, normalizedRoot)
    if (parsed && !collected.has(parsed.path.toLowerCase())) {
      collected.set(parsed.path.toLowerCase(), parsed)
    }
  }

  const files = Array.from(collected.values()).sort((a, b) =>
    a.relativePath.localeCompare(b.relativePath)
  )
  indexCache.set(normalizedRoot, { timestamp: Date.now(), files })
  return files
}

/**
 * Open a resolved Markdown target file in an editor tab and optionally jump to
 * a `#heading` anchor. Never creates files when missing.
 */
export async function openWikilinkFile(
  entry: MarkdownFileEntry,
  options?: { heading?: string; duplicateCount?: number }
): Promise<boolean> {
  try {
    await useEditorStore.getState().openFile(entry.path)
    showOpenedFile(entry.path, { source: 'file-explorer' })

    if (options?.heading) {
      const opened = useEditorStore.getState().openFiles.get(entry.path)
      const lineNumber = opened ? findHeadingLine(opened.content, options.heading) : null
      const detail = {
        filePath: entry.path,
        lineNumber: lineNumber ?? 1,
        searchTerm: options.heading
      }
      ;(window as unknown as PendingRevealLineWindow)[PENDING_REVEAL_LINE_GLOBAL] = detail
      window.dispatchEvent(new CustomEvent(EDITOR_REVEAL_LINE_EVENT, { detail }))
    }

    if (options?.duplicateCount && options.duplicateCount > 1) {
      toast.info(
        runtimeT(
          'settings',
          'editor.wikilinkOpenedNearest',
          'Opened {{path}} ({{count}} files share this name)',
          { path: entry.relativePath, count: options.duplicateCount }
        )
      )
    }
    return true
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error)
    void logFrontendError({
      level: 'warn',
      source: 'markdown-wikilink.openWikilinkFile',
      message
    })
    toast.error(
      runtimeT('settings', 'editor.wikilinkOpenFailed', 'Could not open {{path}}', {
        path: entry.relativePath
      })
    )
    return false
  }
}

export function notifyWikilinkNotFound(target: string): void {
  toast.warning(
    runtimeT('settings', 'editor.wikilinkNotFound', 'Note not found: {{target}}', {
      target
    })
  )
}
