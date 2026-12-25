import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('@/lib/api', () => ({ filesystemApi: {} }))

import { useClosedTabsStore } from '@/stores/closed-tabs-store'
import { type EditorFileState, useEditorStore } from '@/stores/editor-store'
import { useProjectStore } from '@/stores/project-store'
import { getAllLeafPanes, useWorkspaceStore } from '@/stores/workspace-store'
import { closeFileTab, discardFileTab } from './close-file-tab'
import {
  registerEditorContentFlusher,
  unregisterEditorContentFlusher
} from './editor-content-flush'
import { boardTabId, editorTabId } from './workspace-file-tabs'

const path = '/repo/TODO.md'
const open = (patch: Partial<EditorFileState> = {}): void =>
  useEditorStore.setState({
    openFiles: new Map([
      [
        path,
        { filePath: path, isDirty: false, operationStatus: 'idle', ...patch } as EditorFileState
      ]
    ])
  })
const tabIds = (): string[] =>
  getAllLeafPanes(useWorkspaceStore.getState().root).flatMap((leaf) => leaf.tabs.map((t) => t.id))
const isOpen = (): boolean => useEditorStore.getState().openFiles.has(path)

const closedIds = (): string[] =>
  useClosedTabsStore
    .getState()
    .getClosedTabs('proj-a')
    .map((tab) => tab.tabId)

beforeEach(() => {
  useClosedTabsStore.getState().clearAll()
  useProjectStore.setState({ activeProjectId: 'proj-a' })
  useWorkspaceStore.getState().resetLayout()
  useWorkspaceStore.getState().addBoardTab(path)
})

describe('closeFileTab', () => {
  afterEach(() => unregisterEditorContentFlusher(path))

  it('checks the final tab only after pending editor input reaches the buffer', async () => {
    open({ content: 'a', originalContent: 'a' })
    registerEditorContentFlusher(path, async () => {
      await Promise.resolve()
      useEditorStore.getState().updateContent(path, 'ab')
    })
    const closing = closeFileTab(path, boardTabId(path))
    expect(isOpen()).toBe(true)
    expect(await closing).toBe('dirty')
    expect(useEditorStore.getState().openFiles.get(path)?.content).toBe('ab')
    expect(tabIds()).toEqual([boardTabId(path)])
  })

  it.each(['flush failure', 'project switch'])('aborts on %s during close', async (reason) => {
    open()
    registerEditorContentFlusher(path, async () => {
      await Promise.resolve()
      if (reason === 'flush failure') throw new Error('failed')
      useProjectStore.setState({ activeProjectId: 'proj-b' })
    })
    await closeFileTab(path, boardTabId(path))
    expect(tabIds()).toEqual([boardTabId(path)])
    expect(isOpen()).toBe(true)
    expect(closedIds()).toEqual([])
  })

  it('keeps unsaved edits with the other tab of the same file', () => {
    open({ isDirty: true })
    useWorkspaceStore.getState().addEditorTab(path)
    expect(closeFileTab(path, boardTabId(path))).toBe('closed')
    expect(tabIds()).toEqual([editorTabId(path)])
    expect(isOpen()).toBe(true)
  })

  it('keeps a split pane intact when its final editor cannot flush', async () => {
    open()
    const workspace = useWorkspaceStore.getState()
    workspace.splitPane(workspace.activePaneId, 'horizontal', {
      type: 'editor',
      id: editorTabId(path),
      filePath: path
    })
    registerEditorContentFlusher(path, async () => {
      await Promise.resolve()
      throw new Error('failed')
    })
    const split = useWorkspaceStore.getState().root
    expect(split.type).toBe('split')
    expect(await closeFileTab(path, editorTabId(path))).toBe('failed')
    expect(useWorkspaceStore.getState().root).toBe(split)
    expect(isOpen()).toBe(true)
    expect(closedIds()).toEqual([])
  })

  it('asks before the last tab drops unsaved edits', () => {
    open({ isDirty: true })
    expect(closeFileTab(path, boardTabId(path))).toBe('dirty')
    expect(tabIds()).toEqual([boardTabId(path)])
    expect(isOpen()).toBe(true)
  })

  it('does nothing while a save is running', () => {
    open({ operationStatus: 'saving' })
    expect(closeFileTab(path, boardTabId(path))).toBe('busy')
    expect(tabIds()).toEqual([boardTabId(path)])
  })

  it('closes the file with its last tab', () => {
    open()
    expect(closeFileTab(path, boardTabId(path))).toBe('closed')
    expect(tabIds()).toEqual([])
    expect(isOpen()).toBe(false)
  })
  it('records a tab for reopening only when it really closes', () => {
    open({ isDirty: true })
    closeFileTab(path, boardTabId(path))
    expect(closedIds()).toEqual([])

    discardFileTab(path, boardTabId(path))
    expect(closedIds()).toEqual([boardTabId(path)])
    expect(tabIds()).toEqual([])
    expect(isOpen()).toBe(false)
  })
})
