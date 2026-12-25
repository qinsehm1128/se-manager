import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const mocks = vi.hoisted(() => ({
  readDirectory: vi.fn(),
  createFile: vi.fn(),
  writeFile: vi.fn(),
  showOpenedFile: vi.fn(),
  toastWarning: vi.fn(),
  toastInfo: vi.fn(),
  toastError: vi.fn(),
  blocknoteCapture: vi.fn()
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
vi.mock('@/stores/toc-settings-store', () => ({
  useTocSettingsStore: (selector: (s: unknown) => unknown) =>
    selector({
      isLoaded: true,
      loadFailed: false,
      settings: { isVisible: false, width: 240, maxHeadingLevel: 3 },
      setWidth: vi.fn()
    })
}))

import { clearMarkdownFileIndexCache } from '@/lib/markdown-wikilink'
import { useEditorStore } from '@/stores/editor-store'
import { useProjectStore } from '@/stores/project-store'
import { CodeEditor } from './CodeEditor'
import { WikilinkCompletionMenu, WikilinkDisambiguationMenu } from './WikilinkPopover'

describe('Markdown wikilinks UI (source view & disambiguation)', () => {
  const originalOpenFile = useEditorStore.getState().openFile
  const openedPaths: string[] = []

  beforeEach(() => {
    clearMarkdownFileIndexCache()
    openedPaths.length = 0
    mocks.createFile.mockReset()
    mocks.writeFile.mockReset()
    mocks.showOpenedFile.mockReset()
    mocks.toastWarning.mockReset()
    mocks.toastInfo.mockReset()
    mocks.toastError.mockReset()

    useProjectStore.setState({
      projects: [{ id: 'p1', name: 'Demo', path: '/proj', createdAt: 0 } as never],
      activeProjectId: 'p1'
    })
    useEditorStore.setState({
      openFiles: new Map(),
      activeFilePath: null,
      openFile: async (path: string) => {
        openedPaths.push(path)
        const next = new Map(useEditorStore.getState().openFiles)
        next.set(path, {
          filePath: path,
          content: '# Title\n\n## Install\nRun bun\n',
          originalContent: '# Title\n\n## Install\nRun bun\n',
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

    mocks.readDirectory.mockImplementation(async (dir: string) => {
      if (dir === '/proj') {
        return {
          success: true,
          data: [
            { name: 'index.md', path: '/proj/index.md', type: 'file', size: 10, modifiedAt: 1 },
            { name: 'docs', path: '/proj/docs', type: 'directory', size: 0, modifiedAt: 1 },
            { name: 'archive', path: '/proj/archive', type: 'directory', size: 0, modifiedAt: 1 }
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
            {
              name: 'unique.md',
              path: '/proj/docs/unique.md',
              type: 'file',
              size: 10,
              modifiedAt: 1
            }
          ]
        }
      }
      if (dir === '/proj/archive') {
        return {
          success: true,
          data: [
            {
              name: 'guide.md',
              path: '/proj/archive/guide.md',
              type: 'file',
              size: 10,
              modifiedAt: 1
            }
          ]
        }
      }
      return { success: true, data: [] }
    })
  })

  afterEach(() => {
    cleanup()
    useEditorStore.setState({
      openFiles: new Map(),
      activeFilePath: null,
      openFile: originalOpenFile
    })
  })

  it('decorates wikilinks in source view while preserving exact verbatim content', async () => {
    const source = 'See [[docs/guide|Read]] and [[unique#Install]] and [[missing]].'
    const onChange = vi.fn()
    render(
      <CodeEditor
        filePath="/proj/docs/index.md"
        content={source}
        language="markdown"
        isVisible
        onChange={onChange}
        onCursorChange={vi.fn()}
        onScrollChange={vi.fn()}
      />
    )

    await waitFor(() => {
      const decorated = document.querySelectorAll('.cm-wikilink')
      expect(decorated.length).toBe(3)
    })

    const rawValues = Array.from(document.querySelectorAll('.cm-wikilink')).map((el) =>
      el.getAttribute('data-wikilink')
    )
    expect(rawValues).toEqual(['[[docs/guide|Read]]', '[[unique#Install]]', '[[missing]]'])
    // Purely visual decoration — buffer is untouched until user edits.
    expect(onChange).not.toHaveBeenCalled()
  })

  it('opens nearest duplicate or shows not-found toast without creating files on click', async () => {
    const { EditorView } = await import('@codemirror/view')
    const source = 'See [[guide]] and [[missing]].'
    render(
      <CodeEditor
        filePath="/proj/docs/index.md"
        content={source}
        language="markdown"
        isVisible
        onChange={vi.fn()}
        onCursorChange={vi.fn()}
        onScrollChange={vi.fn()}
      />
    )

    await waitFor(() => expect(document.querySelectorAll('.cm-wikilink').length).toBe(2))
    const links = Array.from(document.querySelectorAll<HTMLElement>('.cm-wikilink'))
    const cmDom = document.querySelector<HTMLElement>('.cm-editor')!
    const view = EditorView.findFromDOM(cmDom)!
    const posSpy = vi.spyOn(view, 'posAtCoords')

    posSpy.mockReturnValueOnce(source.indexOf('[[guide]]') + 3)
    fireEvent.click(links[0])
    await waitFor(() => expect(openedPaths).toEqual(['/proj/docs/guide.md']))
    expect(mocks.toastInfo).toHaveBeenCalled()

    posSpy.mockReturnValueOnce(source.indexOf('[[missing]]') + 3)
    fireEvent.click(links[1])
    await waitFor(() => expect(mocks.toastWarning).toHaveBeenCalled())
    expect(mocks.createFile).not.toHaveBeenCalled()
    expect(mocks.writeFile).not.toHaveBeenCalled()
  })

  it('renders completion menu distinguishing duplicate filenames and disambiguation picker', () => {
    const entries = [
      {
        path: '/proj/docs/guide.md',
        relativePath: 'docs/guide.md',
        stem: 'guide',
        relativeNoExt: 'docs/guide',
        dir: 'docs'
      },
      {
        path: '/proj/archive/guide.md',
        relativePath: 'archive/guide.md',
        stem: 'guide',
        relativeNoExt: 'archive/guide',
        dir: 'archive'
      }
    ]
    const onSelect = vi.fn()
    render(
      <WikilinkCompletionMenu
        items={entries}
        allFiles={entries}
        selectedIndex={0}
        anchor={{ left: 20, top: 20 }}
        onSelect={onSelect}
        onHover={vi.fn()}
        onClose={vi.fn()}
      />
    )
    expect(screen.getByText('docs/guide.md')).toBeInTheDocument()
    expect(screen.getByText('archive/guide.md')).toBeInTheDocument()
    fireEvent.mouseDown(screen.getByText('archive/guide.md'))
    expect(onSelect).toHaveBeenCalledWith(entries[1])

    cleanup()
    const onPick = vi.fn()
    render(
      <WikilinkDisambiguationMenu
        query="guide"
        candidates={entries}
        anchor={{ left: 20, top: 20 }}
        onPick={onPick}
        onClose={vi.fn()}
      />
    )
    fireEvent.click(screen.getByText('docs/guide.md'))
    expect(onPick).toHaveBeenCalledWith(entries[0])
  })

  it('keeps BlockNote rich-text wikilinks verbatim across parse and serialize', async () => {
    const { BlockNoteEditor } = await import('@blocknote/core')
    const { unescapeWikilinksInMarkdown } = await import('@/lib/markdown-wikilink')
    const ed = BlockNoteEditor.create()
    const original = 'Link [[Guide]], alias [[docs/my_note|Alias]], heading [[Guide#Quick Start]].'
    await act(async () => {
      const blocks = await ed.tryParseMarkdownToBlocks(original)
      ed.replaceBlocks(ed.document, blocks)
    })
    const exported = unescapeWikilinksInMarkdown(await ed.blocksToMarkdownLossy(ed.document)).trim()
    expect(exported).toBe(original)
  })
})
