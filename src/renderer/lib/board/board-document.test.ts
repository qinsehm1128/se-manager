import { beforeEach, describe, expect, it, vi } from 'vitest'

const { readFile } = vi.hoisted(() => ({ readFile: vi.fn() }))
vi.mock('@/lib/api', () => ({
  filesystemApi: { readFile, writeFile: vi.fn(async () => ({ success: true, data: undefined })) }
}))
vi.mock('@/lib/log-api', () => ({ logFrontendError: vi.fn(async () => {}) }))

import { filesystemApi } from '@/lib/api'
import {
  registerEditorContentFlusher,
  unregisterEditorContentFlusher
} from '@/lib/editor-content-flush'
import { useEditorStore } from '@/stores/editor-store'
import { BoardDocument } from './board-document'

const path = '/repo/TODO.md'
const text = '## Todo\n- [ ] A\n- [ ] B\n\n## Done\n'
const typed = '## Todo\n- [ ] A\n- [ ] B\n- [ ] Typed\n\n## Done\n'
const disk = (content: string) => ({ success: true, data: { content, modifiedAt: 1 } })
const content = (): string | undefined => useEditorStore.getState().openFiles.get(path)?.content
const cardId = (doc: BoardDocument, title: string): number => {
  const card = doc.state.board.lanes.flatMap((lane) => lane.cards).find((c) => c.text === title)
  if (!card) throw new Error(`no card ${title}`)
  return card.id
}

beforeEach(() => {
  useEditorStore.getState().clearAllFiles()
  readFile.mockReset().mockResolvedValue(disk(text))
  unregisterEditorContentFlusher(path)
})

describe('BoardDocument', () => {
  it('writes edits into the shared buffer and undoes them', async () => {
    const doc = new BoardDocument(path)
    await doc.load()
    doc.toggle(cardId(doc, 'A'))
    expect(content()).toBe('## Todo\n- [ ] B\n\n## Done\n\n- [x] A\n')
    expect(useEditorStore.getState().openFiles.get(path)?.isDirty).toBe(true)
    doc.undo()
    expect(content()).toBe(text)
    doc.redo()
    expect(content()).toContain('- [x] A')
  })

  it('applies an edit on top of text written elsewhere instead of overwriting it', async () => {
    const doc = new BoardDocument(path)
    await doc.load()
    const a = cardId(doc, 'A')
    doc.editCard(a, { text: 'A1' })
    useEditorStore.getState().updateContent(path, '## Todo\n- [ ] A1\n- [ ] B\n- [ ] From agent\n')
    doc.editCard(a, { text: 'A2' })
    expect(content()).toBe('## Todo\n- [ ] A2\n- [ ] B\n- [ ] From agent\n')
    doc.undo()
    expect(content()).toContain('From agent')
    expect(doc.undo()).toBe(false)
  })

  it('leaves a file untouched until something really changes', async () => {
    const mixed = '## Todo\r\n- [ ] A\n- [ ] B\r\n'
    readFile.mockResolvedValue(disk(mixed))
    const doc = new BoardDocument(path)
    await doc.load()
    expect(doc.editCard(cardId(doc, 'A'), {})).toBe(false)
    expect(content()).toBe(mixed)
    expect(doc.state.canUndo).toBe(false)
  })

  it('reports a failed read and recovers on retry', async () => {
    readFile.mockResolvedValueOnce({ success: false, error: 'denied' })
    const doc = new BoardDocument(path)
    await doc.load()
    expect(doc.state).toMatchObject({ phase: 'failed', error: 'denied' })
    await doc.load()
    expect(doc.state.phase).toBe('ready')
  })

  it('reopens a file the store dropped and still applies the edit', async () => {
    const doc = new BoardDocument(path)
    await doc.load()
    useEditorStore.getState().closeFile(path)
    doc.editCard(cardId(doc, 'B'), { text: 'B1' })
    await vi.waitFor(() => expect(content()).toContain('- [ ] B1'))
  })

  it('commits pending source input before applying a board edit', async () => {
    const doc = new BoardDocument(path)
    await doc.load()
    const flush = vi.fn(() => {
      useEditorStore.getState().updateContent(path, typed)
    })
    registerEditorContentFlusher(path, flush)

    expect(doc.toggle(cardId(doc, 'A'))).toBe(true)

    expect(flush).toHaveBeenCalledOnce()
    expect(content()).toContain('- [x] A')
    expect(content()).toContain('- [ ] Typed')
  })

  it('waits for an asynchronous rich-text flush before applying the edit', async () => {
    const doc = new BoardDocument(path)
    await doc.load()
    let finish!: () => void
    const flush = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          finish = () => {
            useEditorStore.getState().updateContent(path, typed)
            resolve()
          }
        })
    )
    registerEditorContentFlusher(path, flush)

    expect(doc.toggle(cardId(doc, 'A'))).toBe(false)
    expect(flush).toHaveBeenCalledOnce()
    expect(content()).toBe(text)

    finish()
    await vi.waitFor(() => expect(content()).toContain('- [x] A'))
    expect(content()).toContain('- [ ] Typed')
  })

  it('queues board edits behind an asynchronous flush and applies them in order', async () => {
    const doc = new BoardDocument(path)
    await doc.load()
    const a = cardId(doc, 'A')
    const b = cardId(doc, 'B')
    let finish!: () => void
    let calls = 0
    registerEditorContentFlusher(path, () => {
      calls += 1
      if (calls > 1) return
      return new Promise<void>((resolve) => {
        finish = () => {
          useEditorStore.getState().updateContent(path, typed)
          resolve()
        }
      })
    })

    expect(doc.toggle(a)).toBe(false)
    expect(doc.toggle(b)).toBe(false)
    finish()

    await vi.waitFor(() => {
      expect(content()).toContain('- [x] A')
      expect(content()).toContain('- [x] B')
    })
    expect(content()).toContain('- [ ] Typed')
  })

  it('does not let save overtake a toggle waiting on a rich text export', async () => {
    const doc = new BoardDocument(path)
    await doc.load()
    const write = vi.mocked(filesystemApi.writeFile)
    write.mockClear()
    let finish!: () => void
    const flush = vi.fn<() => void | Promise<void>>().mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          finish = () => {
            useEditorStore.getState().updateContent(path, typed)
            resolve()
          }
        })
    )
    registerEditorContentFlusher(path, flush)
    doc.toggle(cardId(doc, 'A'))
    const saving = useEditorStore.getState().saveFile(path)
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(write).not.toHaveBeenCalled()
    finish()
    expect(await saving).toBe(true)
    expect(write).toHaveBeenCalledWith(path, expect.stringContaining('- [x] A'), text)
    expect(write).toHaveBeenCalledWith(path, expect.stringContaining('- [ ] Typed'), text)
  })

  it('does not reopen a buffer closed during an asynchronous flush', async () => {
    const doc = new BoardDocument(path)
    await doc.load()
    registerEditorContentFlusher(path, async () => {
      await Promise.resolve()
      unregisterEditorContentFlusher(path)
      useEditorStore.getState().closeFile(path)
    })
    doc.toggle(cardId(doc, 'A'))
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(readFile).toHaveBeenCalledOnce()
    expect(content()).toBeUndefined()
  })

  it('aborts the edit when flushing pending input fails', async () => {
    const doc = new BoardDocument(path)
    await doc.load()
    const flush = vi.fn(() => Promise.reject(new Error('convert failed')))
    registerEditorContentFlusher(path, flush)

    expect(doc.toggle(cardId(doc, 'A'))).toBe(false)
    await vi.waitFor(() => expect(flush).toHaveBeenCalledOnce())
    await vi.waitFor(() => expect(content()).toBe(text))
    expect(doc.state.board.lanes.flatMap((lane) => lane.cards)[0]).toMatchObject({
      text: 'A',
      mark: ' '
    })
  })

  it('flushes pending source input before undo so it cannot be overwritten', async () => {
    const doc = new BoardDocument(path)
    await doc.load()
    expect(doc.toggle(cardId(doc, 'A'))).toBe(true)
    registerEditorContentFlusher(path, () => {
      useEditorStore
        .getState()
        .updateContent(path, '## Todo\n- [x] A\n- [ ] B\n- [ ] Typed\n\n## Done\n')
    })

    expect(doc.undo()).toBe(false)
    expect(content()).toContain('- [ ] Typed')
    expect(content()).toContain('- [x] A')
  })
})
