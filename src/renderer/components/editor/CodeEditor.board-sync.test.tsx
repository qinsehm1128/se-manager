import { EditorView } from '@codemirror/view'
import { act, render, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

const { readFile } = vi.hoisted(() => ({ readFile: vi.fn() }))
vi.mock('@/lib/api', () => ({
  filesystemApi: {
    readFile,
    writeFile: vi.fn(async () => ({ success: true, data: undefined })),
    readDirectory: vi.fn(async () => ({ success: true, data: [] }))
  }
}))
vi.mock('@/lib/log-api', () => ({ logFrontendError: vi.fn(async () => {}) }))
vi.mock('@/stores/toc-settings-store', () => ({
  useTocSettingsStore: (selector: (state: unknown) => unknown) =>
    selector({
      isLoaded: true,
      loadFailed: false,
      settings: { isVisible: false, width: 240, maxHeadingLevel: 3 },
      setWidth: vi.fn()
    })
}))

import { BoardDocument } from '@/lib/board/board-document'
import { useEditorStore } from '@/stores/editor-store'
import { CodeEditor } from './CodeEditor'

const path = '/repo/TODO.md'
const text = '## Todo\n- [ ] A\n- [ ] B\n\n## Done\n'

function SourcePane({ filePath }: { filePath: string }): React.JSX.Element {
  const content = useEditorStore((state) => state.openFiles.get(filePath)?.content ?? '')
  return (
    <CodeEditor
      filePath={filePath}
      content={content}
      language="markdown"
      isVisible
      onChange={(next) => useEditorStore.getState().updateContent(filePath, next)}
      onCursorChange={() => {}}
      onScrollChange={() => {}}
    />
  )
}

const cardId = (doc: BoardDocument, title: string): number => {
  const card = doc.state.board.lanes.flatMap((lane) => lane.cards).find((c) => c.text === title)
  if (!card) throw new Error(`no card ${title}`)
  return card.id
}

describe('source editor and board sharing one buffer', () => {
  beforeEach(() => {
    useEditorStore.getState().clearAllFiles()
    readFile
      .mockReset()
      .mockResolvedValue({ success: true, data: { content: text, modifiedAt: 1 } })
  })

  it('keeps a source edit and a board toggle made within the debounce window', async () => {
    const doc = new BoardDocument(path)
    await doc.load()
    render(<SourcePane filePath={path} />)
    await waitFor(() => expect(document.querySelector('.cm-editor')).not.toBeNull())
    const view = EditorView.findFromDOM(document.querySelector<HTMLElement>('.cm-editor')!)
    expect(view).not.toBeNull()

    vi.useFakeTimers()
    try {
      act(() => {
        const at = view!.state.doc.toString().indexOf('\n\n## Done')
        view!.dispatch({ changes: { from: at, insert: '\n- [ ] Typed' } })
      })
      const a = cardId(doc, 'A')
      act(() => {
        expect(doc.toggle(a)).toBe(true)
      })
      act(() => {
        vi.advanceTimersByTime(400)
      })

      const final = useEditorStore.getState().openFiles.get(path)?.content ?? ''
      expect(final).toContain('- [x] A')
      expect(final).toContain('- [ ] Typed')
    } finally {
      vi.useRealTimers()
    }
  })
})
