import { beforeEach, describe, expect, it, vi } from 'vitest'

const api = vi.hoisted(() => ({ readDirectory: vi.fn(), createFile: vi.fn(), readFile: vi.fn() }))
vi.mock('@/lib/api', () => ({ filesystemApi: api }))

import { useEditorStore } from '@/stores/editor-store'
import { getAllLeafPanes, useWorkspaceStore } from '@/stores/workspace-store'
import { openTaskBoard } from './task-board'

const boards = (): string[] =>
  getAllLeafPanes(useWorkspaceStore.getState().root).flatMap((leaf) =>
    leaf.tabs.flatMap((tab) => (tab.type === 'board' ? [tab.filePath] : []))
  )

beforeEach(() => {
  useWorkspaceStore.getState().resetLayout()
  useEditorStore.getState().clearAllFiles()
  api.readDirectory.mockReset()
  api.createFile.mockReset().mockResolvedValue({ success: true, data: undefined })
  api.readFile
    .mockReset()
    .mockResolvedValue({ success: true, data: { content: '## Todo\n', modifiedAt: 1 } })
})

describe('openTaskBoard', () => {
  it('opens the existing file whatever its case, without writing', async () => {
    api.readDirectory.mockResolvedValue({
      success: true,
      data: [{ name: 'todo.md', path: '/repo/todo.md', type: 'file' }]
    })
    await openTaskBoard('/repo')
    expect(boards()).toEqual(['/repo/todo.md'])
    expect(api.createFile).not.toHaveBeenCalled()
  })

  it('creates the file when the folder has none', async () => {
    api.readDirectory.mockResolvedValue({ success: true, data: [] })
    await openTaskBoard('C:\\repo\\')
    expect(api.createFile).toHaveBeenCalledWith(
      'C:/repo/TODO.md',
      expect.stringContaining('## Doing')
    )
    expect(boards()).toEqual(['C:/repo/TODO.md'])
  })

  it('never creates a file when the folder cannot be listed', async () => {
    api.readDirectory.mockResolvedValue({ success: false, error: 'denied' })
    await expect(openTaskBoard('/repo')).rejects.toThrow('denied')
    expect(api.createFile).not.toHaveBeenCalled()
    expect(boards()).toEqual([])
  })
})
