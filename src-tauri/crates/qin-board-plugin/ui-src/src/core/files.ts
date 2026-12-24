import type { Transport } from './transport'

export interface DirEntry {
  name: string
  path: string
  dir: boolean
  size?: number | null
  locked?: boolean
}

export interface DirListing {
  path: string
  entries: DirEntry[]
  truncated: boolean
}

export type FilePreview =
  | {
      kind: 'text'
      path: string
      abs_path?: string
      name?: string
      size: number
      modified_ms?: number | null
      truncated: boolean
      content: string
    }
  | {
      kind: 'image'
      path: string
      abs_path?: string
      name?: string
      size: number
      modified_ms?: number | null
      mime?: string
      data_url: string
    }
  | {
      kind: 'binary'
      path: string
      abs_path?: string
      name?: string
      size: number
      modified_ms?: number | null
      reason?: string
    }
  | {
      kind: 'ambiguous'
      path: string
      abs_path?: string
      name?: string
      root?: string
      candidates: string[]
    }

export interface PathResolutionItem {
  query: string
  exists: boolean
  resolved?: string
  abs_path?: string
  ambiguous?: boolean
  blocked?: boolean
  candidates: string[]
}

export interface ResolvePathsReply {
  root: string | null
  items: PathResolutionItem[]
}

export interface SearchHit {
  path: string
  dir: boolean
}

export interface GitFile {
  path: string
  code: string
  status: 'modified' | 'added' | 'deleted' | 'renamed' | 'untracked' | 'conflict' | string
  staged: boolean
  locked?: boolean
}

export type GitStatus = { repo: false } | { repo: true; branch: string | null; files: GitFile[] }

export type GitDiff =
  | { kind: 'diff'; path: string; diff: string; truncated: boolean }
  | { kind: 'untracked'; path: string }

export interface FilesApi {
  listDir: (root: string, path?: string) => Promise<DirListing>
  readFile: (root: string, path: string) => Promise<FilePreview>
  /** Previews a workspace-relative, `~/`-prefixed, or absolute local file (secrets blocked). */
  filePreview: (path: string, root?: string | null) => Promise<FilePreview>
  /** Batch-checks local/workspace existence and resolves bare filenames across subdirectories. */
  resolvePaths?: (paths: string[], root?: string | null) => Promise<ResolvePathsReply>
  /** Opens an external `http(s):` or `mailto:` URL in the OS default browser via sidecar. */
  openUrl: (url: string) => Promise<{ opened: boolean; url: string }>
  /** Reveals and highlights a local file/directory in Finder / OS file manager. */
  revealFile: (path: string, root?: string | null) => Promise<{ revealed: boolean; path: string }>
  /** Opens a local file in its OS default application (blocks secrets & scripts). */
  openFile: (path: string, root?: string | null) => Promise<{ opened: boolean; path: string }>
  searchFiles: (root: string, query: string) => Promise<{ results: SearchHit[]; truncated: boolean }>
  gitStatus: (root: string) => Promise<GitStatus>
  gitDiff: (root: string, path: string) => Promise<GitDiff>
}

export function createFilesApi(transport: Pick<Transport, 'files'>): FilesApi {
  return {
    listDir: (root, path = '') => transport.files('list_dir', { root, path }),
    readFile: (root, path) => transport.files('read_file', { root, path }),
    filePreview: (path, root = null) =>
      transport.files('file_preview', root ? { root, path } : { path }),
    resolvePaths: (paths, root = null) =>
      transport.files('resolve_paths', root ? { root, paths } : { paths }),
    openUrl: (url) => transport.files('open_url', { url }),
    revealFile: (path, root = null) =>
      transport.files('reveal_file', root ? { root, path } : { path }),
    openFile: (path, root = null) =>
      transport.files('open_file', root ? { root, path } : { path }),
    searchFiles: (root, query) => transport.files('search_files', { root, query }, 30000),
    gitStatus: (root) => transport.files('git_status', { root }),
    gitDiff: (root, path) => transport.files('git_diff', { root, path })
  }
}

const PATH_EXT =
  /\.(?:[cm]?[jt]sx?|json5?|jsonl|rs|toml|ya?ml|md|mdx|txt|css|scss|less|html?|vue|svelte|py|go|java|kt|kts|swift|m|mm|h|hpp|c|cc|cpp|rb|php|sh|bash|zsh|fish|sql|xml|plist|gradle|lock|ini|cfg|conf|env\.example|proto|graphql|gql|dart|lua|ex|exs|zig|nix|tf|svg|png|jpe?g|gif|webp|heic|ico|bmp|csv|tsv|log|pdf|xlsx?|docx?|pptx?|seplugin|zip|tar|gz|sqlite3?|db|mp4|mov|mp3|wav)$/i

const SPECIAL_BASENAME = /^(?:Makefile|Dockerfile|AGENTS\.md|CLAUDE\.md|README(?:\.md)?|LICENSE)$/i

/**
 * Recognises inline-code / tool-argument strings that name a local or workspace file,
 * e.g. `src/App.tsx`, `./a.rs:42`, `/abs/path/file.ts:10:3`, `~/Desktop/report.xlsx`.
 * Returns the path with any `:line[:col]` suffix split off, or null for ordinary code.
 */
export function parseFileRef(raw: string): { path: string; line: number | null } | null {
  const text = raw.trim()
  if (!text || text.length > 400 || /\s/.test(text) || /^[a-z][a-z0-9+.-]*:\/\//i.test(text)) return null
  const m = /^(.*?)(?::(\d+))?(?::\d+)?$/.exec(text)
  if (!m) return null
  const path = m[1]
  if (!path || path.endsWith('/')) return null
  const base = path.split('/').pop() || ''
  const looksLikeFile = PATH_EXT.test(base) || SPECIAL_BASENAME.test(base)
  if (!looksLikeFile) return null
  if (!path.includes('/') && !/^[\w.-]+\.[\w]+$/.test(path)) return null
  return { path, line: m[2] ? Number(m[2]) : null }
}

export type TextFileSegment =
  | { kind: 'text'; text: string }
  | { kind: 'file'; text: string; path: string; line: number | null }

/**
 * Matches absolute macOS/Unix paths (`/Users/...`, `~/...`) or relative workspace
 * paths (`./...`, `src/.../foo.ts:42`) inside plain prose without capturing URLs.
 */
const PLAIN_PATH_RE =
  /(^|[\s(\[（【「『《：:，,、；;|])((?:~\/|\/(?:Users|home|var|tmp|opt|etc|Volumes|Applications|Library)\/|\.\.?\/|[A-Za-z0-9_.-]+\/)[A-Za-z0-9_./@%~+-]+(?::\d+(?::\d+)?)?)/g

const TRAILING_PUNCT_RE = /[.,;:!?)\]）】」』》，。；：！？]+$/

/** Splits plain prose into text runs and clickable local file references. */
export function splitTextWithFileRefs(text: string): TextFileSegment[] {
  if (!text || (!text.includes('/') && !text.includes('~/'))) {
    return [{ kind: 'text', text }]
  }
  const out: TextFileSegment[] = []
  let cursor = 0
  PLAIN_PATH_RE.lastIndex = 0
  let match: RegExpExecArray | null
  while ((match = PLAIN_PATH_RE.exec(text)) !== null) {
    const prefix = match[1]
    const rawCandidate = match[2]
    const candidateStart = match.index + prefix.length
    // Never match paths that are actually part of an http(s):// or mailto: URL.
    const before = text.slice(Math.max(0, candidateStart - 10), candidateStart)
    if (/:\/\/$/.test(before) || /[A-Za-z0-9]\/$/.test(before)) continue

    const cleaned = rawCandidate.replace(TRAILING_PUNCT_RE, '')
    const parsed = parseFileRef(cleaned)
    if (!parsed) continue

    if (candidateStart > cursor) {
      out.push({ kind: 'text', text: text.slice(cursor, candidateStart) })
    }
    out.push({ kind: 'file', text: cleaned, path: parsed.path, line: parsed.line })
    cursor = candidateStart + cleaned.length
  }
  if (cursor === 0) return [{ kind: 'text', text }]
  if (cursor < text.length) out.push({ kind: 'text', text: text.slice(cursor) })
  return out
}

/** Maps an absolute path under `root` to a root-relative one; leaves other paths untouched. */
export function relativeToRoot(root: string | null | undefined, path: string): string {
  if (!root) return path
  const base = root.replace(/\/+$/, '')
  if (path === base) return ''
  if (path.startsWith(`${base}/`)) return path.slice(base.length + 1)
  return path.replace(/^\.\//, '')
}

export function isHtmlPath(path: string | null | undefined): boolean {
  return !!path && /\.html?$/i.test(path.trim())
}

export function isHtmlFenceLanguage(lang: string | null | undefined): boolean {
  return !!lang && /^(?:html?|xhtml)$/i.test(lang.trim())
}

export interface FileExistenceResolver {
  /** Returns cached resolution if known, otherwise `undefined` and schedules a batched check. */
  peek: (path: string) => PathResolutionItem | undefined
  /** Subscribes to resolution updates for a specific path and triggers batched backend lookup. */
  subscribe: (path: string, listener: (item: PathResolutionItem) => void) => () => void
  /** Clears cached resolutions (e.g. after a turn finishes and files may have been created/deleted). */
  invalidate: () => void
}

/**
 * Lightweight per-workspace batched path existence resolver:
 * coalesces all file chip probes inside a 16ms window into one `resolve_paths` call,
 * caching results so non-existent mentions (like remote `run.sh`) stay plain inline code.
 */
export function createFileExistenceResolver(
  api: Pick<FilesApi, 'resolvePaths'> | null,
  root: string | null
): FileExistenceResolver | null {
  if (!api || typeof api.resolvePaths !== 'function') return null

  const cache = new Map<string, PathResolutionItem>()
  const inflight = new Set<string>()
  const queued = new Set<string>()
  const listeners = new Map<string, Set<(item: PathResolutionItem) => void>>()
  let flushTimer: ReturnType<typeof setTimeout> | null = null
  let epoch = 0

  const notify = (key: string, item: PathResolutionItem) => {
    const subs = listeners.get(key)
    if (!subs) return
    subs.forEach((fn) => fn(item))
  }

  const flush = () => {
    flushTimer = null
    if (queued.size === 0) return
    const batch = Array.from(queued)
    queued.clear()
    for (const p of batch) inflight.add(p)
    const myEpoch = epoch

    void api
      .resolvePaths!(batch, root)
      .then((res) => {
        if (myEpoch !== epoch) return
        const byQuery = new Map<string, PathResolutionItem>()
        for (const item of res?.items || []) {
          if (item && typeof item.query === 'string') byQuery.set(item.query, item)
        }
        for (const p of batch) {
          inflight.delete(p)
          const item: PathResolutionItem = byQuery.get(p) ?? {
            query: p,
            exists: false,
            candidates: []
          }
          cache.set(p, item)
          notify(p, item)
        }
      })
      .catch(() => {
        if (myEpoch !== epoch) return
        for (const p of batch) {
          inflight.delete(p)
          const fallback: PathResolutionItem = { query: p, exists: false, candidates: [] }
          cache.set(p, fallback)
          notify(p, fallback)
        }
      })
  }

  const schedule = (path: string) => {
    if (cache.has(path) || inflight.has(path) || queued.has(path)) return
    queued.add(path)
    if (flushTimer === null) {
      flushTimer = setTimeout(flush, 16)
    }
  }

  return {
    peek: (path) => cache.get(path),
    subscribe: (path, listener) => {
      let subs = listeners.get(path)
      if (!subs) {
        subs = new Set()
        listeners.set(path, subs)
      }
      subs.add(listener)
      const cached = cache.get(path)
      if (cached) {
        listener(cached)
      } else {
        schedule(path)
      }
      return () => {
        const set = listeners.get(path)
        if (!set) return
        set.delete(listener)
        if (set.size === 0) listeners.delete(path)
      }
    },
    invalidate: () => {
      epoch += 1
      cache.clear()
      inflight.clear()
      queued.clear()
      if (flushTimer !== null) {
        clearTimeout(flushTimer)
        flushTimer = null
      }
      // Re-probe any currently mounted listeners after file mutations
      for (const path of listeners.keys()) {
        schedule(path)
      }
    }
  }
}

export function formatBytes(size: number | null | undefined): string {
  if (size == null || !Number.isFinite(size)) return ''
  if (size < 1024) return `${size} B`
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(1)} KB`
  return `${(size / 1024 / 1024).toFixed(1)} MB`
}

const LANG_BY_EXT: Record<string, string> = {
  ts: 'typescript',
  tsx: 'tsx',
  js: 'javascript',
  jsx: 'jsx',
  mjs: 'javascript',
  cjs: 'javascript',
  rs: 'rust',
  py: 'python',
  go: 'go',
  swift: 'swift',
  json: 'json',
  toml: 'toml',
  yml: 'yaml',
  yaml: 'yaml',
  md: 'markdown',
  css: 'css',
  html: 'html',
  sh: 'bash',
  sql: 'sql',
  vue: 'vue'
}

export function languageOf(path: string): string {
  const ext = path.split('.').pop()?.toLowerCase() || ''
  return LANG_BY_EXT[ext] || ext || 'text'
}
