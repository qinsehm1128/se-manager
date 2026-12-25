import { beforeEach, describe, expect, it, vi } from 'vitest'
import { useClosedTabsStore } from '@/stores/closed-tabs-store'
import { useEditorStore } from '@/stores/editor-store'
import { useProjectStore } from '@/stores/project-store'
import {
  boardTabId,
  editorTabId,
  findPaneContainingTab,
  useWorkspaceStore
} from '@/stores/workspace-store'
import { filesystemApi } from './api'
import { captureClosedTabForProject, reopenLastClosedTab } from './reopen-closed-tab'

vi.mock('@/lib/api', () => ({ filesystemApi: { readFile: vi.fn() } }))
vi.mock('@/lib/log-api', () => ({ logFrontendError: vi.fn() }))
vi.mock('@/lib/terminal-spawn', () => ({ spawnTerminalInPane: vi.fn() }))

const filePath = '/a/todo.md'
const result = {
  success: true as const,
  data: { content: '# Todo', encoding: 'utf-8', size: 6, modifiedAt: 1 }
}

function startRead(type: 'editor' | 'board') {
  const id = type === 'editor' ? editorTabId(filePath) : boardTabId(filePath)
  const entry = captureClosedTabForProject({ tab: { type, id, filePath } })
  let finish!: (value: typeof result) => void
  vi.mocked(filesystemApi.readFile).mockReturnValueOnce(
    new Promise((resolve) => {
      finish = resolve
    })
  )
  const pending = reopenLastClosedTab()
  expect(filesystemApi.readFile).toHaveBeenCalledWith(filePath)
  return { pending, finish, id, entry }
}

describe('reopening a tab while a file read is pending', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    useClosedTabsStore.getState().clearAll()
    useProjectStore.setState({ activeProjectId: 'a' })
    useWorkspaceStore.setState({
      root: { type: 'leaf', id: 'main', tabs: [], activeTabId: null },
      activePaneId: 'main',
      activeScopeKey: 'a'
    })
    useEditorStore.setState({ openFiles: new Map(), activeFilePath: null })
  })

  it.each([
    'editor',
    'board'
  ] as const)('does not restore a stale %s into a reused pane', async (type) => {
    const { pending, finish, id, entry } = startRead(type)
    useProjectStore.setState({ activeProjectId: 'b' })
    useEditorStore.setState({ activeFilePath: '/b/active.ts' })
    finish(result)
    expect(await pending).toMatchObject({ reopened: false })
    expect(findPaneContainingTab(useWorkspaceStore.getState().root, id)).toBeNull()
    expect(useEditorStore.getState().activeFilePath).toBe('/b/active.ts')
    expect(useEditorStore.getState().openFiles.has(filePath)).toBe(false)
    expect(useClosedTabsStore.getState().getClosedTabs('a')).toEqual([entry])
  })

  it('cancels the request even if the user switches back before the read returns', async () => {
    const { pending, finish, entry } = startRead('editor')
    useProjectStore.setState({ activeProjectId: 'b' })
    useProjectStore.setState({ activeProjectId: 'a' })
    finish(result)
    expect(await pending).toMatchObject({ reopened: false })
    expect(useEditorStore.getState().openFiles.has(filePath)).toBe(false)
    expect(useClosedTabsStore.getState().peekClosedTab('a')).toEqual(entry)
  })

  it('keeps the history for a retry if the target pane is closed during the read', async () => {
    const { pending, finish, entry, id } = startRead('board')
    useWorkspaceStore.setState({
      root: { type: 'leaf', id: 'other', tabs: [], activeTabId: null },
      activePaneId: 'other'
    })
    finish(result)
    expect(await pending).toMatchObject({ reopened: false })
    expect(useClosedTabsStore.getState().peekClosedTab('a')).toEqual(entry)
    expect(useEditorStore.getState().openFiles.has(filePath)).toBe(false)
    vi.mocked(filesystemApi.readFile).mockResolvedValueOnce(result)
    expect(await reopenLastClosedTab()).toMatchObject({ reopened: true })
    expect(findPaneContainingTab(useWorkspaceStore.getState().root, id)?.id).toBe('other')
    expect(useClosedTabsStore.getState().getClosedTabs('a')).toEqual([])
  })

  it('does not re-read a pending entry when another reopen is requested', async () => {
    const previous = captureClosedTabForProject({ tab: { type: 'processes', id: 'processes' } })
    const { pending, finish, entry } = startRead('editor')
    const second = await reopenLastClosedTab()
    finish(result)
    expect(await pending).toMatchObject({ reopened: true, entry })
    expect(second).toMatchObject({ reopened: true, entry: previous })
    expect(filesystemApi.readFile).toHaveBeenCalledTimes(1)
    expect(useClosedTabsStore.getState().getClosedTabs('a')).toEqual([])
  })

  it('does not consume history when inserting the tab is a no-op', async () => {
    const add = vi
      .spyOn(useWorkspaceStore.getState(), 'addEditorTab')
      .mockImplementationOnce(() => {})
    try {
      const { pending, finish, entry } = startRead('editor')
      finish(result)
      expect(await pending).toMatchObject({ reopened: false })
      expect(useClosedTabsStore.getState().peekClosedTab('a')).toEqual(entry)
    } finally {
      add.mockRestore()
    }
  })

  it('consumes only the restored entry, not a newer tab closed during the read', async () => {
    const { pending, finish, entry } = startRead('editor')
    const duringRead = useClosedTabsStore.getState().peekClosedTab('a')
    const newer = captureClosedTabForProject({ tab: { type: 'processes', id: 'processes' } })
    finish(result)
    expect(await pending).toMatchObject({ reopened: true })
    expect(duringRead).toEqual(entry)
    expect(useClosedTabsStore.getState().getClosedTabs('a')).toEqual([newer])
  })
})
