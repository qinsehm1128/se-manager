import { beforeEach, describe, expect, it, vi } from 'vitest'

const api = vi.hoisted(() => ({ readFile: vi.fn(), getFileInfo: vi.fn(), writeFile: vi.fn() }))
vi.mock('@/lib/api', () => ({ filesystemApi: api }))

import { useEditorStore } from './editor-store'

const file = (path: string) => useEditorStore.getState().openFiles.get(path)

beforeEach(() => {
  useEditorStore.getState().clearAllFiles()
  api.readFile.mockReset().mockResolvedValue({ success: false, error: 'too large' })
  api.getFileInfo.mockReset().mockResolvedValue({ success: true, data: { modifiedAt: 7 } })
  api.writeFile.mockReset().mockResolvedValue({ success: true, data: undefined })
})

describe('data files in the editor store', () => {
  it('opens a table the editor cannot read as text, and never writes it back', async () => {
    const path = '/p/huge.csv'
    await useEditorStore.getState().openFile(path)
    expect(file(path)).toMatchObject({ sourceUnavailable: true, viewMode: 'preview' })

    useEditorStore.getState().updateContent(path, 'oops')
    expect(file(path)).toMatchObject({ content: '', isDirty: false })
    expect(await useEditorStore.getState().saveFile(path)).toBe(true)
    expect(api.writeFile).not.toHaveBeenCalled()
  })

  it('never writes the empty buffer of a database over the file', async () => {
    await useEditorStore.getState().openFile('/p/app.db')
    expect(api.readFile).not.toHaveBeenCalled()
    expect(await useEditorStore.getState().saveFile('/p/app.db')).toBe(true)
    expect(api.writeFile).not.toHaveBeenCalled()
  })

  it('still edits and saves a small table as text', async () => {
    api.readFile.mockResolvedValue({ success: true, data: { content: 'a\n1\n', modifiedAt: 1 } })
    await useEditorStore.getState().openFile('/p/a.csv')
    useEditorStore.getState().updateContent('/p/a.csv', 'a\n2\n')
    expect(await useEditorStore.getState().saveFile('/p/a.csv')).toBe(true)
    expect(api.writeFile).toHaveBeenCalledWith('/p/a.csv', 'a\n2\n', 'a\n1\n')
  })

  it('reports a file that is gone', async () => {
    api.getFileInfo.mockResolvedValue({ success: false, error: 'missing' })
    await expect(useEditorStore.getState().openFile('/p/gone.csv')).rejects.toThrow('too large')
  })
})
