import { beforeEach, describe, expect, it, vi } from 'vitest'

const { readFile } = vi.hoisted(() => ({ readFile: vi.fn() }))
vi.mock('@/lib/api', () => ({
  filesystemApi: { readFile, writeFile: vi.fn(async () => ({ success: true, data: undefined })) }
}))
vi.mock('@/lib/log-api', () => ({ logFrontendError: vi.fn(async () => {}) }))

import { useEditorStore } from '@/stores/editor-store'
import { BoardDocument } from './board-document'

const path = '/repo/TODO.md'
const text = '## Todo\n- [ ] A\n- [ ] B\n\n## Done\n'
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
})
