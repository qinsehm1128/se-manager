import type { DirectoryEntry } from '@shared/types/filesystem.types'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  registerEditorContentFlusher,
  unregisterEditorContentFlusher
} from '@/lib/editor-content-flush'
import { boardTabId, editorTabId } from '@/lib/workspace-file-tabs'
import { useEditorStore } from '@/stores/editor-store'
import { useFileExplorerStore } from '@/stores/file-explorer-store'
import { getAllLeafPanes, useWorkspaceStore } from '@/stores/workspace-store'
import { FileExplorer } from './FileExplorer'

const { renameFile, deletePath } = vi.hoisted(() => ({ renameFile: vi.fn(), deletePath: vi.fn() }))
vi.mock('@/lib/api', () => ({
  filesystemApi: {
    renameFile,
    deletePath,
    readFile: async () => ({ success: true, data: { content: 'base', modifiedAt: 1 } }),
    readDirectory: async () => ({ success: true, data: [] }),
    setWatchRoots: async () => ({ success: true })
  }
}))
vi.mock('./use-reveal-active-file', () => ({ useRevealActiveFile: vi.fn() }))

const path = '/repo/docs/a.md'
const editor = useEditorStore.getState
const workspace = useWorkspaceStore.getState

beforeEach(async () => {
  vi.clearAllMocks()
  workspace().resetLayout()
  await editor().openFile(path)
  workspace().addEditorTab(path)
  workspace().splitPane(workspace().activePaneId, 'horizontal', {
    type: 'board',
    id: boardTabId(path),
    filePath: path
  })
  registerEditorContentFlusher(path, async () => {
    await Promise.resolve()
    editor().updateContent(path, 'draft')
  })
  renameFile.mockResolvedValue({ success: true })
  deletePath.mockResolvedValue({ success: true })
})
afterEach(() => {
  cleanup()
  unregisterEditorContentFlusher(path)
  editor().clearAllFiles()
})

function mount(directory: boolean) {
  const rootPath = directory ? '/repo' : '/repo/docs'
  const entry = {
    name: directory ? 'docs' : 'a.md',
    path: directory ? '/repo/docs' : path,
    type: directory ? 'directory' : 'file',
    size: 0,
    modifiedAt: 0,
    extension: null
  } satisfies DirectoryEntry
  useFileExplorerStore.setState({
    rootPath,
    isVisible: true,
    roots: [],
    directoryContents: new Map([[rootPath, [entry]]]),
    expandedDirs: new Set([rootPath]),
    selectedPaths: new Set([entry.path])
  })
  render(<FileExplorer />)
  return entry
}

describe.each([false, true])('file operations (parent directory: %s)', (directory) => {
  it('flushes before rename and moves both tabs with the latest draft and baseline', async () => {
    const entry = mount(directory)
    const target = directory ? '/repo/new/a.md' : '/repo/docs/new.md'
    let flushed = false
    renameFile.mockImplementationOnce(async () => {
      flushed = editor().openFiles.get(path)?.content === 'draft'
      registerEditorContentFlusher(path, () => editor().updateContent(path, 'during rename'))
      return { success: true }
    })
    fireEvent.keyDown(document, { key: 'F2' })
    const input = await screen.findByDisplayValue(entry.name)
    fireEvent.change(input, { target: { value: directory ? 'new' : 'new.md' } })
    fireEvent.keyDown(input, { key: 'Enter' })
    await waitFor(() => expect(renameFile).toHaveBeenCalledTimes(1))
    expect(flushed).toBe(true)
    expect(editor().openFiles.has(path)).toBe(false)
    expect(editor().openFiles.get(target)).toMatchObject({
      filePath: target,
      isDirty: true,
      content: 'during rename',
      originalContent: 'base'
    })
    expect(editor().activeFilePath).toBe(target)
    expect(getAllLeafPanes(workspace().root).map((pane) => pane.activeTabId)).toEqual([
      editorTabId(target),
      boardTabId(target)
    ])
  })

  it('requires a fresh confirmation if a clean file becomes dirty in the dialog', async () => {
    unregisterEditorContentFlusher(path)
    mount(directory)
    fireEvent.keyDown(document, { key: 'Delete' })
    const confirm = await screen.findByRole('button', { name: 'Delete' })
    registerEditorContentFlusher(path, () => editor().updateContent(path, 'late'))
    fireEvent.click(confirm)
    await screen.findByText('Unsaved changes will be lost.')
    expect(deletePath).not.toHaveBeenCalled()
    deletePath.mockImplementationOnce(async () => {
      registerEditorContentFlusher(path, () => editor().updateContent(path, 'after confirmation'))
      return { success: true }
    })
    fireEvent.click(confirm)
    await waitFor(() => expect(deletePath).toHaveBeenCalledOnce())
    expect(editor().openFiles.get(path)?.content).toBe('after confirmation')
  })

  it('warns about unsynced input and keeps the draft on cancel', async () => {
    mount(directory)
    fireEvent.keyDown(document, { key: 'Delete' })
    await screen.findByRole('button', { name: 'Delete' })
    expect(screen.getByText('Unsaved changes will be lost.')).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
    expect(deletePath).not.toHaveBeenCalled()
    expect(editor().openFiles.get(path)?.content).toBe('draft')
  })
})
