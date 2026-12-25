import { logFrontendError } from '@/lib/log-api'
import { spawnTerminalInPane } from '@/lib/terminal-spawn'
import { randomUUID } from '@/lib/uuid'
import { useBrowserSessionStore } from '@/stores/browser-session-store'
import { type ClosedTabEntry, useClosedTabsStore } from '@/stores/closed-tabs-store'
import { useEditorStore } from '@/stores/editor-store'
import { useProjectStore } from '@/stores/project-store'
import { useTerminalStore } from '@/stores/terminal-store'
import {
  agentChatTabId,
  boardTabId,
  editorTabId,
  findPaneById,
  findPaneContainingTab,
  getAllLeafPanes,
  browserTabId as makeBrowserTabId,
  terminalTabId,
  useWorkspaceStore,
  type WorkspaceTab
} from '@/stores/workspace-store'

export type ReopenClosedTabResult =
  | {
      reopened: true
      entry: ClosedTabEntry
      mode: 'reattached' | 'respawned' | 'restored'
      terminalId?: string
    }
  | {
      reopened: false
      reason: 'empty' | 'no-pane' | 'spawn-failed' | 'file-open-failed' | 'unsupported'
      error?: string
    }

/**
 * Snapshot a tab's state before its backing store (terminal, editor, browser)
 * mutates or deletes it, and push it onto the per-project closed-tab stack.
 */
export function captureClosedTabForProject(params: {
  projectId?: string | null
  paneId?: string
  tab: WorkspaceTab
  terminalRecord?: {
    ptyId?: string
    name?: string
    cwd?: string
    shell?: string
    conversationId?: string
  }
}): ClosedTabEntry | null {
  const projectId = params.projectId ?? useProjectStore.getState().activeProjectId
  if (!projectId) return null

  const workspace = useWorkspaceStore.getState()
  const resolvedPane = params.paneId
    ? findPaneById(workspace.root, params.paneId)
    : findPaneContainingTab(workspace.root, params.tab.id)
  const paneId =
    resolvedPane?.type === 'leaf' ? resolvedPane.id : (params.paneId ?? workspace.activePaneId)
  if (!paneId) return null

  const tabIndex =
    resolvedPane?.type === 'leaf'
      ? resolvedPane.tabs.findIndex((candidate) => candidate.id === params.tab.id)
      : -1

  const base = {
    projectId,
    paneId,
    tabId: params.tab.id,
    color: params.tab.color,
    ...(tabIndex >= 0 ? { tabIndex } : {})
  }

  const tab = params.tab
  switch (tab.type) {
    case 'terminal': {
      const terminalId = tab.terminalId
      const record =
        params.terminalRecord ??
        useTerminalStore.getState().terminals.find((candidate) => candidate.id === terminalId)
      return useClosedTabsStore.getState().recordClosedTab({
        ...base,
        type: 'terminal',
        terminalId,
        ptyId: record?.ptyId,
        name: record?.name ?? '',
        cwd: record?.cwd,
        shell: record?.shell,
        conversationId: record?.conversationId
      })
    }
    case 'editor': {
      const fileState = useEditorStore.getState().openFiles.get(tab.filePath)
      const fileName = tab.filePath.split(/[\\/]/).pop() || tab.filePath
      return useClosedTabsStore.getState().recordClosedTab({
        ...base,
        type: 'editor',
        filePath: tab.filePath,
        name: fileName,
        cursorPosition: fileState ? { ...fileState.cursorPosition } : undefined,
        scrollTop: fileState?.scrollTop,
        viewMode: fileState?.viewMode
      })
    }
    case 'browser': {
      const browserTab = useBrowserSessionStore.getState().getTab(tab.browserTabId)
      return useClosedTabsStore.getState().recordClosedTab({
        ...base,
        type: 'browser',
        browserTabId: tab.browserTabId,
        url: browserTab?.url ?? 'https://www.google.com',
        title: browserTab?.title ?? '',
        name: browserTab?.title || undefined
      })
    }
    case 'git':
      return useClosedTabsStore.getState().recordClosedTab({
        ...base,
        type: 'git',
        cwd: tab.cwd
      })
    case 'git-history':
      return useClosedTabsStore.getState().recordClosedTab({
        ...base,
        type: 'git-history',
        cwd: tab.cwd
      })
    case 'board':
      return useClosedTabsStore.getState().recordClosedTab({
        ...base,
        type: 'board',
        filePath: tab.filePath
      })
    case 'processes':
      return useClosedTabsStore.getState().recordClosedTab({ ...base, type: 'processes' })
    case 'agent-chat':
      return useClosedTabsStore.getState().recordClosedTab({
        ...base,
        type: 'agent-chat',
        conversationId: tab.conversationId,
        sessionId: tab.sessionId
      })
  }
}

async function openClosedFile(
  entry: Extract<ClosedTabEntry, { type: 'editor' | 'board' }>,
  targetPaneId: string
): Promise<ReopenClosedTabResult> {
  // Invalidate permanently on navigation, even if the same project or pane id
  // becomes active again before the read completes.
  let cancelled = false
  const stopProject = useProjectStore.subscribe(({ activeProjectId }) => {
    if (activeProjectId !== entry.projectId) cancelled = true
  })
  const stopWorkspace = useWorkspaceStore.subscribe((state, previous) => {
    if (
      state.activeScopeKey !== previous.activeScopeKey ||
      findPaneById(state.root, targetPaneId)?.type !== 'leaf'
    )
      cancelled = true
  })
  const isCurrent = () => !cancelled
  const { filePath } = entry
  let error: string | undefined
  try {
    await useEditorStore
      .getState()
      .openFile(filePath, { activate: entry.type === 'editor', isCurrent })
  } catch (cause) {
    error = cause instanceof Error ? cause.message : String(cause)
  } finally {
    stopProject()
    stopWorkspace()
  }
  if (cancelled) return { reopened: false, reason: 'no-pane' }
  const editor = useEditorStore.getState()
  if (error !== undefined || !editor.openFiles.has(filePath)) {
    void logFrontendError({
      level: 'warn',
      source: 'reopen-closed-tab',
      message: 'Failed to reopen the file of a closed tab'
    })
    return { reopened: false, reason: 'file-open-failed', error }
  }

  const workspace = useWorkspaceStore.getState()
  if (entry.type === 'editor') {
    workspace.addEditorTab(filePath, targetPaneId)
  } else {
    workspace.addBoardTab(filePath, targetPaneId)
  }

  // Boards are singletons across panes; editors may exist in several panes.
  const root = useWorkspaceStore.getState().root
  const tabId = entry.type === 'editor' ? editorTabId(filePath) : boardTabId(filePath)
  const pane =
    entry.type === 'editor' ? findPaneById(root, targetPaneId) : findPaneContainingTab(root, tabId)
  if (pane?.type !== 'leaf' || !pane.tabs.some((tab) => tab.id === tabId)) {
    return { reopened: false, reason: 'no-pane' }
  }
  if (entry.type === 'editor') {
    if (entry.viewMode) editor.setViewMode(filePath, entry.viewMode)
    if (entry.cursorPosition) {
      editor.updateCursorPosition(filePath, entry.cursorPosition.line, entry.cursorPosition.col)
    }
    if (typeof entry.scrollTop === 'number') editor.updateScrollTop(filePath, entry.scrollTop)
  }
  if (entry.color) workspace.setTabColor(pane.id, tabId, entry.color)
  return { reopened: true, entry, mode: 'restored' }
}

function resolveTargetPaneId(preferredPaneId: string): string | null {
  const workspace = useWorkspaceStore.getState()
  const preferred = findPaneById(workspace.root, preferredPaneId)
  if (preferred?.type === 'leaf') return preferred.id
  if (workspace.activePaneId) {
    const active = findPaneById(workspace.root, workspace.activePaneId)
    if (active?.type === 'leaf') return active.id
  }
  const leaves = getAllLeafPanes(workspace.root)
  return leaves[0]?.id ?? null
}

function isTerminalProcessAlive(terminalId: string): boolean {
  const record = useTerminalStore
    .getState()
    .terminals.find((candidate) => candidate.id === terminalId)
  if (!record?.ptyId) return false
  return (
    record.healthStatus !== 'exited' &&
    record.healthStatus !== 'crashed' &&
    record.healthStatus !== 'disconnected'
  )
}

interface ReopenOptions {
  projectId?: string | null
  defaultCwd?: string
  defaultShell?: string
  maxTerminalsPerProject?: number
}

const pendingReopens = new Set<string>()

/**
 * Reopen the most recently closed tab for the given project.
 * - Restores into the original pane if still present, else active/first pane.
 * - Restores tab name and color.
 * - Editor tabs restore content, view mode, cursor position, and scroll top.
 * - Browser tabs restore URL and title.
 * - Terminal tabs re-show the existing terminal if its process is still alive;
 *   otherwise spawn a fresh plain shell in the original cwd without re-running commands.
 */
export async function reopenLastClosedTab(
  options: ReopenOptions = {}
): Promise<ReopenClosedTabResult> {
  const projectId = options.projectId ?? useProjectStore.getState().activeProjectId
  if (!projectId) {
    return { reopened: false, reason: 'empty' }
  }

  const entry = useClosedTabsStore
    .getState()
    .getClosedTabs(projectId)
    .find((item) => !pendingReopens.has(item.id))
  if (!entry) {
    return { reopened: false, reason: 'empty' }
  }

  const targetPaneId = resolveTargetPaneId(entry.paneId)
  if (!targetPaneId || projectId !== useProjectStore.getState().activeProjectId) {
    return { reopened: false, reason: 'no-pane' }
  }

  pendingReopens.add(entry.id)
  try {
    const result = await restoreTab(entry, targetPaneId, options)
    if (result.reopened) useClosedTabsStore.getState().popClosedTab(projectId, entry.id)
    return result
  } finally {
    pendingReopens.delete(entry.id)
  }
}

async function restoreTab(
  entry: ClosedTabEntry,
  targetPaneId: string,
  options: ReopenOptions
): Promise<ReopenClosedTabResult> {
  const workspaceStore = useWorkspaceStore.getState()

  switch (entry.type) {
    case 'terminal': {
      if (isTerminalProcessAlive(entry.terminalId)) {
        workspaceStore.reopenTerminalView(entry.terminalId, targetPaneId)
        if (entry.name) {
          useTerminalStore.getState().renameTerminal(entry.terminalId, entry.name)
        }
        if (entry.color) {
          const placedPane = findPaneContainingTab(
            useWorkspaceStore.getState().root,
            terminalTabId(entry.terminalId)
          )
          if (placedPane) {
            useWorkspaceStore
              .getState()
              .setTabColor(placedPane.id, terminalTabId(entry.terminalId), entry.color)
          }
        }
        return { reopened: true, entry, mode: 'reattached', terminalId: entry.terminalId }
      }

      const project = useProjectStore
        .getState()
        .projects.find((candidate) => candidate.id === entry.projectId)
      const cwd = entry.cwd || options.defaultCwd || project?.path || ''
      const spawnResult = await spawnTerminalInPane(targetPaneId, entry.projectId, cwd, {
        shell: entry.shell || options.defaultShell || undefined,
        envVars: project?.envVars,
        maxTerminalsPerProject: options.maxTerminalsPerProject,
        conversationId: entry.conversationId
      })
      if (!spawnResult.success) {
        void logFrontendError({
          level: 'warn',
          source: 'reopen-closed-tab',
          message: `Failed to respawn closed terminal in ${cwd || '(default cwd)'}: ${spawnResult.error ?? 'unknown error'}`
        })
        return { reopened: false, reason: 'spawn-failed', error: spawnResult.error }
      }
      if (entry.name) {
        useTerminalStore.getState().renameTerminal(spawnResult.terminalId, entry.name)
      }
      if (entry.color) {
        const placedPane = findPaneContainingTab(
          useWorkspaceStore.getState().root,
          terminalTabId(spawnResult.terminalId)
        )
        if (placedPane) {
          useWorkspaceStore
            .getState()
            .setTabColor(placedPane.id, terminalTabId(spawnResult.terminalId), entry.color)
        }
      }
      return { reopened: true, entry, mode: 'respawned', terminalId: spawnResult.terminalId }
    }

    case 'editor':
    case 'board':
      return openClosedFile(entry, targetPaneId)

    case 'processes': {
      useWorkspaceStore.getState().addTabToPane(targetPaneId, {
        type: 'processes',
        id: entry.tabId,
        ...(entry.color ? { color: entry.color } : {})
      })
      return { reopened: true, entry, mode: 'restored' }
    }

    case 'browser': {
      const nextBrowserTabId = randomUUID()
      const browserStore = useBrowserSessionStore.getState()
      browserStore.createTab(nextBrowserTabId, entry.url)
      if (entry.title) {
        browserStore.updateTitle(nextBrowserTabId, entry.title)
      }
      useWorkspaceStore.getState().addBrowserTab(nextBrowserTabId, targetPaneId)
      if (entry.color) {
        useWorkspaceStore
          .getState()
          .setTabColor(targetPaneId, makeBrowserTabId(nextBrowserTabId), entry.color)
      }
      return { reopened: true, entry, mode: 'restored' }
    }

    case 'git': {
      const tabId = `git-${entry.cwd}`
      useWorkspaceStore.getState().addTabToPane(targetPaneId, {
        type: 'git',
        id: tabId,
        cwd: entry.cwd,
        ...(entry.color ? { color: entry.color } : {})
      })
      return { reopened: true, entry, mode: 'restored' }
    }

    case 'git-history': {
      const tabId = `git-history-${entry.cwd}`
      useWorkspaceStore.getState().addTabToPane(targetPaneId, {
        type: 'git-history',
        id: tabId,
        cwd: entry.cwd,
        ...(entry.color ? { color: entry.color } : {})
      })
      return { reopened: true, entry, mode: 'restored' }
    }

    case 'agent-chat': {
      if (!entry.conversationId) {
        return { reopened: false, reason: 'unsupported' }
      }
      useWorkspaceStore.getState().addAgentChatTab(entry.conversationId, targetPaneId)
      if (entry.color) {
        useWorkspaceStore
          .getState()
          .setTabColor(targetPaneId, agentChatTabId(entry.conversationId), entry.color)
      }
      return { reopened: true, entry, mode: 'restored' }
    }
  }
}
