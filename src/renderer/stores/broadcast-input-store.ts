import { create } from 'zustand'
import { useProjectStore } from '@/stores/project-store'
import { getAllLeafPanes, useWorkspaceStore } from '@/stores/workspace-store'
import type { Terminal } from '@/types/project'
import type { PaneNode } from '@/types/workspace.types'

export interface BroadcastTarget {
  paneId: string
  tabId: string
  terminalId: string
  ptyId: string
}

/**
 * Resolve every terminal currently visible in the active workspace view.
 * When a pane is maximized, only that pane is visible; otherwise every leaf
 * pane whose active tab is a live terminal (has a ptyId and has not exited,
 * crashed, or disconnected) receives broadcast input.
 */
export function getVisibleBroadcastTargets(
  root: PaneNode,
  fullscreenPaneId: string | null,
  terminals: readonly Terminal[],
  projectId?: string
): BroadcastTarget[] {
  const leaves = getAllLeafPanes(root)
  const visibleLeaves = fullscreenPaneId
    ? leaves.filter((leaf) => leaf.id === fullscreenPaneId)
    : leaves

  const terminalById = new Map<string, Terminal>()
  for (const terminal of terminals) {
    terminalById.set(terminal.id, terminal)
  }

  const seenPtyIds = new Set<string>()
  const targets: BroadcastTarget[] = []

  for (const leaf of visibleLeaves) {
    if (!leaf.activeTabId) continue
    const activeTab = leaf.tabs.find((tab) => tab.id === leaf.activeTabId)
    if (activeTab?.type !== 'terminal') continue
    const terminal = terminalById.get(activeTab.terminalId)
    if (!terminal?.ptyId) continue
    if (projectId && terminal.projectId !== projectId) continue
    if (
      terminal.healthStatus === 'disconnected' ||
      terminal.healthStatus === 'exited' ||
      terminal.healthStatus === 'crashed'
    ) {
      continue
    }
    if (seenPtyIds.has(terminal.ptyId)) continue
    seenPtyIds.add(terminal.ptyId)
    targets.push({
      paneId: leaf.id,
      tabId: activeTab.id,
      terminalId: terminal.id,
      ptyId: terminal.ptyId
    })
  }

  return targets
}

/** Signature of active tabs across all leaf panes. Ignores focus-only pane switches. */
function computeActiveTabSignature(root: PaneNode): string {
  return getAllLeafPanes(root)
    .map((leaf) => `${leaf.id}:${leaf.activeTabId ?? ''}`)
    .join('|')
}

interface BroadcastInputState {
  /** Off by default; auto-resets when switching tabs or projects. */
  enabled: boolean
  setEnabled: (enabled: boolean) => void
  toggle: () => boolean
  disable: () => void
}

let stopWatching: (() => void) | null = null

function unwatch(): void {
  stopWatching?.()
  stopWatching = null
}

/**
 * Turn broadcast off once any pane shows another tab or the project changes.
 * Moving the focus between visible panes keeps it on.
 */
function watch(disable: () => void): void {
  unwatch()
  const projectId = useProjectStore.getState().activeProjectId
  const signature = computeActiveTabSignature(useWorkspaceStore.getState().root)
  const stopWorkspace = useWorkspaceStore.subscribe((state) => {
    if (computeActiveTabSignature(state.root) !== signature) disable()
  })
  const stopProject = useProjectStore.subscribe((state) => {
    if (state.activeProjectId !== projectId) disable()
  })
  stopWatching = () => {
    stopWorkspace()
    stopProject()
  }
}

export const useBroadcastInputStore = create<BroadcastInputState>((set, get) => ({
  enabled: false,

  setEnabled: (enabled) => {
    if (enabled) watch(get().disable)
    else unwatch()
    set({ enabled })
  },

  toggle: () => {
    const next = !get().enabled
    get().setEnabled(next)
    return next
  },

  disable: () => {
    if (get().enabled) get().setEnabled(false)
  }
}))
