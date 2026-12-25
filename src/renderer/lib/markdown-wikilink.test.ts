import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const mocks = vi.hoisted(() => ({
  readDirectory: vi.fn(),
  createFile: vi.fn(),
  writeFile: vi.fn(),
  openFile: vi.fn(),
  showOpenedFile: vi.fn(),
  toastWarning: vi.fn(),
  toastInfo: vi.fn(),
  toastError: vi.fn()
}))

vi.mock('@/lib/api', () => ({
  filesystemApi: {
    readDirectory: mocks.readDirectory,
    createFile: mocks.createFile,
    writeFile: mocks.writeFile
  }
}))
vi.mock('@/lib/file-open-target', () => ({
  showOpenedFile: mocks.showOpenedFile
}))
vi.mock('@/lib/log-api', () => ({
  logFrontendError: vi.fn().mockResolvedValue(undefined)
}))
vi.mock('sonner', () => ({
  toast: {
    warning: mocks.toastWarning,
    info: mocks.toastInfo,
    error: mocks.toastError,
    success: vi.fn()
  }
}))

import { useEditorStore } from '@/stores/editor-store'
import {
  clearMarkdownFileIndexCache,
  findActiveWikilinkQuery,
  findHeadingLine,
  findWikilinksInText,
  formatWikilinkTarget,
  listProjectMarkdownFiles,
  notifyWikilinkNotFound,
  openWikilinkFile,
  rankMarkdownCandidates,
  resolveWikilink,
  toMarkdownFileEntry,
  unescapeWikilinksInMarkdown
} from './markdown-wikilink'

describe('markdown-wikilink parsing & verbatim guard', () => {
  it('parses [[name]], [[name|alias]], [[name#heading]], and skips code blocks/inline code', () => {
    const md = [
      'See [[Guide]] and [[Guide|Read Me]] and [[docs/Setup#Quick Start|Start]].',
      'Inline `[[NotALink]]` is ignored.',
      '```md',
      '[[AlsoNotALink]]',
      '```',
      'And [[#Local Section]].'
    ].join('\n')

    const links = findWikilinksInText(md)
    expect(
      links.map((l) => ({ raw: l.raw, target: l.target, heading: l.heading, alias: l.alias }))
    ).toEqual([
      { raw: '[[Guide]]', target: 'Guide', heading: undefined, alias: undefined },
      { raw: '[[Guide|Read Me]]', target: 'Guide', heading: undefined, alias: 'Read Me' },
      {
        raw: '[[docs/Setup#Quick Start|Start]]',
        target: 'docs/Setup',
        heading: 'Quick Start',
        alias: 'Start'
      },
      { raw: '[[#Local Section]]', target: '', heading: 'Local Section', alias: undefined }
    ])
  })

  it('detects active [[ completion query outside inline code only', () => {
    expect(findActiveWikilinkQuery('hello [[gui')).toEqual({ query: 'gui', startOffset: 6 })
    expect(findActiveWikilinkQuery('hello [[')).toEqual({ query: '', startOffset: 6 })
    expect(findActiveWikilinkQuery('`[[gui')).toBeNull()
    expect(findActiveWikilinkQuery('[[done]] text')).toBeNull()
    expect(findActiveWikilinkQuery('[[guide#sec')).toBeNull()
    expect(findActiveWikilinkQuery('[[guide|alias')).toBeNull()
  })

  it('restores verbatim wikilinks if escaped by a markdown serializer while skipping code', () => {
    const serialized = [
      'Check \\[\\[docs/my\\_note#Sec\\|Alias\\]\\] and \\[\\[Plain]].',
      'Inline `\\[\\[kept]]` stays untouched.',
      '```',
      '\\[\\[fenced]]',
      '```'
    ].join('\n')

    expect(unescapeWikilinksInMarkdown(serialized)).toBe(
      [
        'Check [[docs/my_note#Sec|Alias]] and [[Plain]].',
        'Inline `\\[\\[kept]]` stays untouched.',
        '```',
        '\\[\\[fenced]]',
        '```'
      ].join('\n')
    )
  })

  it('keeps the alias separator escaped inside a table row', () => {
    const row = '| [[note\\|Alias]] | b |'
    expect(unescapeWikilinksInMarkdown(row)).toBe(row)
    expect(unescapeWikilinksInMarkdown('| \\[\\[a\\_b\\]\\] |')).toBe('| [[a_b]] |')
    expect(findWikilinksInText(row)[0]).toMatchObject({ target: 'note', alias: 'Alias' })
  })

  it('finds heading lines by exact text or slug while ignoring fenced code', () => {
    const md = ['# Intro', '```md', '## Quick Start', '```', '## Quick Start', '### 中文标题'].join(
      '\n'
    )
    expect(findHeadingLine(md, 'Quick Start')).toBe(5)
    expect(findHeadingLine(md, 'quick-start')).toBe(5)
    expect(findHeadingLine(md, '中文标题')).toBe(6)
    expect(findHeadingLine(md, 'Missing')).toBeNull()
  })
})

describe('markdown-wikilink resolution, duplicates, and project scanning', () => {
  const root = '/proj'
  const files = [
    '/proj/README.md',
    '/proj/docs/guide.md',
    '/proj/docs/intro.md',
    '/proj/archive/guide.md',
    '/proj/team-a/notes.md',
    '/proj/team-b/notes.md'
  ].map((p) => toMarkdownFileEntry(p, root)!)

  beforeEach(() => {
    clearMarkdownFileIndexCache()
    mocks.readDirectory.mockReset()
    mocks.createFile.mockReset()
    mocks.writeFile.mockReset()
    mocks.showOpenedFile.mockReset()
    mocks.toastWarning.mockReset()
    mocks.toastInfo.mockReset()
    mocks.toastError.mockReset()
  })

  afterEach(() => {
    useEditorStore.setState({ openFiles: new Map(), activeFilePath: null })
  })

  it('prioritizes nearest directory when duplicate names exist', () => {
    const fromDocs = resolveWikilink({ target: 'guide' }, '/proj/docs/intro.md', root, files)
    expect(fromDocs.status).toBe('resolved')
    if (fromDocs.status === 'resolved') {
      expect(fromDocs.best.relativePath).toBe('docs/guide.md')
      expect(fromDocs.hasDuplicateNames).toBe(true)
      expect(fromDocs.hasDistanceTie).toBe(false)
    }

    const fromArchive = resolveWikilink({ target: 'guide' }, '/proj/archive/index.md', root, files)
    expect(fromArchive.status).toBe('resolved')
    if (fromArchive.status === 'resolved') {
      expect(fromArchive.best.relativePath).toBe('archive/guide.md')
    }
  })

  it('flags equidistant duplicate ties and resolves explicit paths unambiguously', () => {
    const tied = resolveWikilink({ target: 'notes' }, '/proj/README.md', root, files)
    expect(tied.status).toBe('resolved')
    if (tied.status === 'resolved') {
      expect(tied.hasDuplicateNames).toBe(true)
      expect(tied.hasDistanceTie).toBe(true)
      expect(tied.candidates.map((c) => c.relativePath)).toEqual([
        'team-a/notes.md',
        'team-b/notes.md'
      ])
    }

    const explicit = resolveWikilink({ target: 'team-b/notes' }, '/proj/README.md', root, files)
    expect(explicit.status).toBe('resolved')
    if (explicit.status === 'resolved') {
      expect(explicit.best.relativePath).toBe('team-b/notes.md')
      expect(explicit.hasDuplicateNames).toBe(false)
    }
  })

  it('formats unique targets as bare stem and duplicate targets as relative path', () => {
    const intro = files.find((f) => f.relativePath === 'docs/intro.md')!
    const docsGuide = files.find((f) => f.relativePath === 'docs/guide.md')!
    expect(formatWikilinkTarget(intro, files)).toBe('intro')
    expect(formatWikilinkTarget(docsGuide, files)).toBe('docs/guide')
  })

  it('ranks completion candidates by query match and directory proximity', () => {
    const ranked = rankMarkdownCandidates(files, '/proj/archive/index.md', root, 'guide')
    expect(ranked.map((f) => f.relativePath)).toEqual(['archive/guide.md', 'docs/guide.md'])
  })

  it('returns not_found and notifies without ever creating a file', () => {
    const missing = resolveWikilink({ target: 'does-not-exist' }, '/proj/README.md', root, files)
    expect(missing).toEqual({ status: 'not_found', query: 'does-not-exist' })
    notifyWikilinkNotFound('does-not-exist')
    expect(mocks.toastWarning).toHaveBeenCalled()
    expect(mocks.createFile).not.toHaveBeenCalled()
    expect(mocks.writeFile).not.toHaveBeenCalled()
  })

  it('scans project markdown files via filesystemApi and skips ignored directories', async () => {
    mocks.readDirectory.mockImplementation(async (dir: string) => {
      if (dir === '/proj') {
        return {
          success: true,
          data: [
            { name: 'README.md', path: '/proj/README.md', type: 'file', size: 10, modifiedAt: 1 },
            { name: 'docs', path: '/proj/docs', type: 'directory', size: 0, modifiedAt: 1 },
            {
              name: 'node_modules',
              path: '/proj/node_modules',
              type: 'directory',
              size: 0,
              modifiedAt: 1,
              ignored: true
            }
          ]
        }
      }
      if (dir === '/proj/docs') {
        return {
          success: true,
          data: [
            {
              name: 'guide.md',
              path: '/proj/docs/guide.md',
              type: 'file',
              size: 10,
              modifiedAt: 1
            },
            { name: 'logo.png', path: '/proj/docs/logo.png', type: 'file', size: 10, modifiedAt: 1 }
          ]
        }
      }
      return { success: true, data: [] }
    })

    const indexed = await listProjectMarkdownFiles('/proj')
    expect(indexed.map((f) => f.relativePath)).toEqual(['docs/guide.md', 'README.md'])
    expect(mocks.readDirectory).not.toHaveBeenCalledWith('/proj/node_modules')
  })

  it('opens resolved file and dispatches heading reveal event when heading is provided', async () => {
    const originalOpen = useEditorStore.getState().openFile
    useEditorStore.setState({
      openFile: async (path: string) => {
        const next = new Map(useEditorStore.getState().openFiles)
        next.set(path, {
          filePath: path,
          content: '# Top\n\n## Install\nSteps\n',
          originalContent: '# Top\n\n## Install\nSteps\n',
          isDirty: false,
          language: 'markdown',
          lastModified: 1,
          viewMode: 'code',
          cursorPosition: { line: 1, col: 1 },
          scrollTop: 0,
          operationStatus: 'idle'
        })
        useEditorStore.setState({ openFiles: next, activeFilePath: path })
      }
    })

    const events: Array<{ filePath: string; lineNumber: number; searchTerm?: string }> = []
    const listener = (ev: Event) => {
      events.push((ev as CustomEvent).detail)
    }
    window.addEventListener('se:reveal-line', listener)
    try {
      const target = files.find((f) => f.relativePath === 'docs/guide.md')!
      const ok = await openWikilinkFile(target, { heading: 'Install', duplicateCount: 2 })
      expect(ok).toBe(true)
      expect(mocks.showOpenedFile).toHaveBeenCalledWith('/proj/docs/guide.md', {
        source: 'file-explorer'
      })
      expect(events).toContainEqual({
        filePath: '/proj/docs/guide.md',
        lineNumber: 3,
        searchTerm: 'Install'
      })
      expect(mocks.toastInfo).toHaveBeenCalled()
    } finally {
      window.removeEventListener('se:reveal-line', listener)
      useEditorStore.setState({ openFile: originalOpen })
    }
  })
})
