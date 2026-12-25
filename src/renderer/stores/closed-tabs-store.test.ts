import { beforeEach, describe, expect, it, vi } from 'vitest'
import { useBrowserSessionStore } from './browser-session-store'
import { MAX_CLOSED_TABS_PER_PROJECT, useClosedTabsStore } from './closed-tabs-store'
import { useEditorStore } from './editor-store'
import { useProjectStore } from './project-store'
import { useTerminalStore } from './terminal-store'
import { editorTabId, findPaneById, terminalTabId, useWorkspaceStore } from './workspace-store'

const mockSpawnTerminalInPane = vi.fn()
const mockLogFrontendError = vi.fn().mockResolvedValue(undefined)
const mockTerminalWrite = vi.fn()

vi.mock('@/lib/terminal-spawn', () => ({
  spawnTerminalInPane: (...args: unknown[]) => mockSpawnTerminalInPane(...args)
}))

vi.mock('@/lib/log-api', () => ({
  logFrontendError: (...args: unknown[]) => mockLogFrontendError(...args)
}))

vi.mock('@/lib/terminal-api', () => ({
  terminalApi: {
    write: (...args: unknown[]) => mockTerminalWrite(...args),
    kill: vi.fn().mockResolvedValue({ success: true, data: undefined }),
    close: vi.fn().mockResolvedValue({ success: true, data: undefined })
  }
}))

import { captureClosedTabForProject, reopenLastClosedTab } from '@/lib/reopen-closed-tab'

describe('closed-tabs-store & reopenLastClosedTab', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    useClosedTabsStore.getState().clearAll()
    useWorkspaceStore.setState({
      root: {
        type: 'split',
        id: 'split-1',
        direction: 'horizontal',
        sizes: [50, 50],
        children: [
          { type: 'leaf', id: 'pane-left', tabs: [], activeTabId: null },
          { type: 'leaf', id: 'pane-right', tabs: [], activeTabId: null }
        ]
      },
      activePaneId: 'pane-left',
      fullscreenPaneId: null,
      activeScopeKey: 'proj-a',
      fullscreenPaneByScope: {}
    })
    useProjectStore.setState({
      projects: [
        { id: 'proj-a', name: 'Project A', color: 'blue', path: '/repo/a' },
        { id: 'proj-b', name: 'Project B', color: 'green', path: '/repo/b' }
      ],
      activeProjectId: 'proj-a'
    })
    useTerminalStore.setState({ terminals: [], activeTerminalId: null })
    useEditorStore.setState({ openFiles: new Map(), activeFilePath: null })
    useBrowserSessionStore.setState({ tabs: new Map() })
  })

  it('tracks closed tabs per project and enforces MAX_CLOSED_TABS_PER_PROJECT cap', () => {
    const store = useClosedTabsStore.getState()
    for (let i = 0; i < MAX_CLOSED_TABS_PER_PROJECT + 5; i += 1) {
      store.recordClosedTab({
        projectId: 'proj-a',
        paneId: 'pane-left',
        tabId: `edit-/file-${i}.ts`,
        type: 'editor',
        filePath: `/file-${i}.ts`,
        closedAt: 1000 + i * 500
      })
    }
    store.recordClosedTab({
      projectId: 'proj-b',
      paneId: 'pane-right',
      tabId: 'browser-b1',
      type: 'browser',
      browserTabId: 'b1',
      url: 'https://example.com/b',
      title: 'Project B Docs',
      closedAt: 50000
    })

    const projAList = useClosedTabsStore.getState().getClosedTabs('proj-a')
    expect(projAList).toHaveLength(MAX_CLOSED_TABS_PER_PROJECT)
    expect(projAList[0].tabId).toBe(`edit-/file-${MAX_CLOSED_TABS_PER_PROJECT + 4}.ts`)
    expect(projAList[projAList.length - 1].tabId).toBe('edit-/file-5.ts')

    const projBList = useClosedTabsStore.getState().getClosedTabs('proj-b')
    expect(projBList).toHaveLength(1)
    expect(projBList[0].tabId).toBe('browser-b1')
  })

  it('reopens an editor tab into its original pane with color, cursor position, scrollTop, and viewMode', async () => {
    const filePath = '/repo/a/src/index.ts'
    const tabId = editorTabId(filePath)
    useEditorStore.setState({
      openFiles: new Map([
        [
          filePath,
          {
            filePath,
            content: 'const x = 1\nconst y = 2\n',
            originalContent: 'const x = 1\nconst y = 2\n',
            isDirty: false,
            language: 'typescript',
            lastModified: 1,
            viewMode: 'code',
            cursorPosition: { line: 12, col: 5 },
            scrollTop: 340,
            operationStatus: 'idle'
          }
        ]
      ]),
      activeFilePath: filePath
    })
    useWorkspaceStore
      .getState()
      .addTabToPane('pane-right', { type: 'git', id: 'git-/repo/a', cwd: '/repo/a' })
    useWorkspaceStore
      .getState()
      .addTabToPane('pane-right', { type: 'editor', id: tabId, filePath, color: 'purple' })

    captureClosedTabForProject({
      projectId: 'proj-a',
      paneId: 'pane-right',
      tab: { type: 'editor', id: tabId, filePath, color: 'purple' }
    })

    // Simulate closing the file and tab
    useEditorStore.setState({ openFiles: new Map(), activeFilePath: null })
    useWorkspaceStore.getState().closeTab('pane-right', tabId)

    // Mock openFile to populate the fresh file state at defaults (line 1, scrollTop 0)
    const openFileSpy = vi
      .spyOn(useEditorStore.getState(), 'openFile')
      .mockImplementation(async (p) => {
        const next = new Map(useEditorStore.getState().openFiles)
        next.set(p, {
          filePath: p,
          content: 'const x = 1\nconst y = 2\n',
          originalContent: 'const x = 1\nconst y = 2\n',
          isDirty: false,
          language: 'typescript',
          lastModified: 2,
          viewMode: 'preview',
          cursorPosition: { line: 1, col: 1 },
          scrollTop: 0,
          operationStatus: 'idle'
        })
        useEditorStore.setState({ openFiles: next, activeFilePath: p })
      })

    const result = await reopenLastClosedTab({ projectId: 'proj-a' })
    expect(result.reopened).toBe(true)
    expect(openFileSpy).toHaveBeenCalledWith(filePath, {
      activate: true,
      isCurrent: expect.any(Function)
    })

    const reopenedFile = useEditorStore.getState().openFiles.get(filePath)
    expect(reopenedFile?.cursorPosition).toEqual({ line: 12, col: 5 })
    expect(reopenedFile?.scrollTop).toBe(340)
    expect(reopenedFile?.viewMode).toBe('code')

    const rightPane = findPaneById(useWorkspaceStore.getState().root, 'pane-right')
    expect(rightPane?.type).toBe('leaf')
    if (rightPane?.type === 'leaf') {
      const restoredTab = rightPane.tabs.find((t) => t.id === tabId)
      expect(restoredTab?.color).toBe('purple')
    }
    openFileSpy.mockRestore()
  })

  it('reopens a browser tab into its original pane restoring url, title, and color', async () => {
    useBrowserSessionStore.getState().createTab('br-1', 'https://docs.example.com/guide#sec')
    useBrowserSessionStore.getState().updateTitle('br-1', 'Guide')
    useWorkspaceStore
      .getState()
      .addTabToPane('pane-right', { type: 'git', id: 'git-/repo/a', cwd: '/repo/a' })
    useWorkspaceStore.getState().addTabToPane('pane-right', {
      type: 'browser',
      id: 'browser-br-1',
      browserTabId: 'br-1',
      color: 'cyan'
    })

    captureClosedTabForProject({
      projectId: 'proj-a',
      paneId: 'pane-right',
      tab: { type: 'browser', id: 'browser-br-1', browserTabId: 'br-1', color: 'cyan' }
    })

    useBrowserSessionStore.getState().removeTab('br-1')
    useWorkspaceStore.getState().closeTab('pane-right', 'browser-br-1')

    const result = await reopenLastClosedTab({ projectId: 'proj-a' })
    expect(result.reopened).toBe(true)

    const rightPane = findPaneById(useWorkspaceStore.getState().root, 'pane-right')
    expect(rightPane?.type).toBe('leaf')
    if (rightPane?.type === 'leaf') {
      const restored = rightPane.tabs.find((t) => t.type === 'browser')
      expect(restored).toBeDefined()
      expect(restored?.color).toBe('cyan')
      if (restored?.type === 'browser') {
        const session = useBrowserSessionStore.getState().getTab(restored.browserTabId)
        expect(session?.url).toBe('https://docs.example.com/guide#sec')
        expect(session?.title).toBe('Guide')
      }
    }
  })

  it('re-shows an existing running terminal without spawning a new PTY, preserving name and color', async () => {
    useTerminalStore.setState({
      terminals: [
        {
          id: 'term-live',
          ptyId: 'pty-live',
          name: 'API Server',
          projectId: 'proj-a',
          shell: '/bin/zsh',
          cwd: '/repo/a/api',
          healthStatus: 'running',
          viewState: 'hidden',
          isHidden: true
        }
      ],
      activeTerminalId: null
    })

    useClosedTabsStore.getState().recordClosedTab({
      projectId: 'proj-a',
      paneId: 'pane-right',
      tabId: terminalTabId('term-live'),
      type: 'terminal',
      terminalId: 'term-live',
      ptyId: 'pty-live',
      name: 'API Server',
      cwd: '/repo/a/api',
      shell: '/bin/zsh',
      color: 'orange'
    })

    const result = await reopenLastClosedTab({ projectId: 'proj-a' })
    expect(result).toMatchObject({ reopened: true, mode: 'reattached', terminalId: 'term-live' })
    expect(mockSpawnTerminalInPane).not.toHaveBeenCalled()
    expect(mockTerminalWrite).not.toHaveBeenCalled()

    const rightPane = findPaneById(useWorkspaceStore.getState().root, 'pane-right')
    expect(rightPane?.type).toBe('leaf')
    if (rightPane?.type === 'leaf') {
      const tab = rightPane.tabs.find((t) => t.id === terminalTabId('term-live'))
      expect(tab?.color).toBe('orange')
    }
    const term = useTerminalStore.getState().terminals.find((t) => t.id === 'term-live')
    expect(term?.name).toBe('API Server')
    expect(term?.viewState).toBe('visible')
  })

  it('respawns an ended terminal in original cwd without auto-running any command, restoring name and color', async () => {
    mockSpawnTerminalInPane.mockImplementation(
      async (paneId: string, projectId: string, cwd: string) => {
        useTerminalStore.setState((state) => ({
          terminals: [
            ...state.terminals,
            {
              id: 'term-new',
              ptyId: 'pty-new',
              name: 'Terminal 1',
              projectId,
              shell: '/bin/zsh',
              cwd,
              healthStatus: 'running'
            }
          ]
        }))
        useWorkspaceStore.getState().addTerminalTab('term-new', paneId)
        return { success: true, terminalId: 'term-new' }
      }
    )

    useClosedTabsStore.getState().recordClosedTab({
      projectId: 'proj-a',
      paneId: 'pane-right',
      tabId: terminalTabId('term-dead'),
      type: 'terminal',
      terminalId: 'term-dead',
      name: 'Build Runner',
      cwd: '/repo/a/packages/web',
      shell: '/bin/zsh',
      color: 'red'
    })

    const result = await reopenLastClosedTab({ projectId: 'proj-a' })
    expect(result).toMatchObject({ reopened: true, mode: 'respawned', terminalId: 'term-new' })
    expect(mockSpawnTerminalInPane).toHaveBeenCalledWith(
      'pane-right',
      'proj-a',
      '/repo/a/packages/web',
      expect.objectContaining({ shell: '/bin/zsh' })
    )
    // Must NEVER auto-rerun any command into the respawned PTY
    expect(mockTerminalWrite).not.toHaveBeenCalled()

    const respawned = useTerminalStore.getState().terminals.find((t) => t.id === 'term-new')
    expect(respawned?.name).toBe('Build Runner')

    const rightPane = findPaneById(useWorkspaceStore.getState().root, 'pane-right')
    if (rightPane?.type === 'leaf') {
      expect(rightPane.tabs.find((t) => t.id === terminalTabId('term-new'))?.color).toBe('red')
    }
  })

  it('reopens a board without making its file the active editor, and only while the file opens', async () => {
    const filePath = '/repo/a/TODO.md'
    const tab = { type: 'board' as const, id: `board-${filePath}`, filePath }
    const openFileSpy = vi
      .spyOn(useEditorStore.getState(), 'openFile')
      .mockImplementationOnce(async (path) => {
        useEditorStore.setState({
          openFiles: new Map([[path, { filePath: path, isDirty: false } as never]])
        })
      })
      .mockResolvedValue(undefined)

    captureClosedTabForProject({ projectId: 'proj-a', paneId: 'pane-right', tab })
    expect(await reopenLastClosedTab({ projectId: 'proj-a' })).toMatchObject({ reopened: true })
    expect(openFileSpy).toHaveBeenCalledWith(filePath, {
      activate: false,
      isCurrent: expect.any(Function)
    })
    const pane = findPaneById(useWorkspaceStore.getState().root, 'pane-right')
    expect(pane?.type === 'leaf' && pane.tabs).toEqual([tab])

    useWorkspaceStore.getState().closeTab('pane-right', tab.id)
    useEditorStore.setState({ openFiles: new Map() })
    captureClosedTabForProject({ projectId: 'proj-a', paneId: 'pane-right', tab })
    expect(await reopenLastClosedTab({ projectId: 'proj-a' })).toEqual({
      reopened: false,
      reason: 'file-open-failed'
    })
    openFileSpy.mockRestore()
  })

  it('reopens the task manager in its pane', async () => {
    const tab = { type: 'processes' as const, id: 'processes' }
    captureClosedTabForProject({ projectId: 'proj-a', paneId: 'pane-right', tab })
    expect(await reopenLastClosedTab({ projectId: 'proj-a' })).toMatchObject({ reopened: true })
    const pane = findPaneById(useWorkspaceStore.getState().root, 'pane-right')
    expect(pane?.type === 'leaf' && pane.tabs).toEqual([tab])
  })

  it('returns failure and logs warning when respawning a terminal or opening a deleted file fails', async () => {
    mockSpawnTerminalInPane.mockResolvedValue({ success: false, error: 'PTY limit reached' })
    useClosedTabsStore.getState().recordClosedTab({
      projectId: 'proj-a',
      paneId: 'pane-left',
      tabId: terminalTabId('term-fail'),
      type: 'terminal',
      terminalId: 'term-fail',
      name: 'Failing Shell',
      cwd: '/repo/a'
    })

    const spawnFail = await reopenLastClosedTab({ projectId: 'proj-a' })
    expect(spawnFail).toEqual({
      reopened: false,
      reason: 'spawn-failed',
      error: 'PTY limit reached'
    })
    expect(mockLogFrontendError).toHaveBeenCalled()

    const openFileSpy = vi.spyOn(useEditorStore.getState(), 'openFile').mockResolvedValue(undefined)
    useClosedTabsStore.getState().recordClosedTab({
      projectId: 'proj-a',
      paneId: 'pane-left',
      tabId: editorTabId('/repo/a/missing.ts'),
      type: 'editor',
      filePath: '/repo/a/missing.ts'
    })
    const fileFail = await reopenLastClosedTab({ projectId: 'proj-a' })
    expect(fileFail).toEqual({ reopened: false, reason: 'file-open-failed' })
    openFileSpy.mockRestore()

    expect(
      useClosedTabsStore
        .getState()
        .getClosedTabs('proj-a')
        .map((item) => item.tabId)
    ).toEqual([editorTabId('/repo/a/missing.ts'), terminalTabId('term-fail')])
  })

  it('reports an empty history when no tab has been closed', async () => {
    const empty = await reopenLastClosedTab({ projectId: 'proj-a' })
    expect(empty).toEqual({ reopened: false, reason: 'empty' })
  })
})
