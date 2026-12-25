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
  terminals: readonly Terminal[]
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

let lastTrackedProjectId: string | null = null
let lastTrackedTabSignature: string | null = null

function syncAutoResetTrackers(): void {
  if (typeof useProjectStore.getState === 'function') {
    lastTrackedProjectId = useProjectStore.getState().activeProjectId
  }
  if (typeof useWorkspaceStore.getState === 'function') {
    const root = useWorkspaceStore.getState().root
    if (root) {
      lastTrackedTabSignature = computeActiveTabSignature(root)
    }
  }
}

export const useBroadcastInputStore = create<BroadcastInputState>((set, get) => ({
  enabled: false,

  setEnabled: (enabled) => {
    if (enabled) {
      syncAutoResetTrackers()
    }
    set({ enabled })
  },

  toggle: () => {
    const next = !get().enabled
    if (next) {
      syncAutoResetTrackers()
    }
    set({ enabled: next })
    return next
  },

  disable: () => {
    if (!get().enabled) return
    set({ enabled: false })
  }
}))

// Automatically turn broadcast off when switching active tabs in any pane or
// switching projects. Clicking between visible panes without changing any
// pane's active tab keeps broadcast enabled.
if (typeof useWorkspaceStore.subscribe === 'function') {
  useWorkspaceStore.subscribe((state) => {
    if (!state?.root) return
    const nextSignature = computeActiveTabSignature(state.root)
    if (lastTrackedTabSignature === null) {
      lastTrackedTabSignature = nextSignature
      return
    }
    if (nextSignature !== lastTrackedTabSignature) {
      lastTrackedTabSignature = nextSignature
      if (useBroadcastInputStore.getState().enabled) {
        useBroadcastInputStore.getState().disable()
      }
    }
  })
}

if (typeof useProjectStore.subscribe === 'function') {
  useProjectStore.subscribe((state) => {
    const nextProjectId = state?.activeProjectId ?? null
    if (lastTrackedProjectId === null) {
      lastTrackedProjectId = nextProjectId
      return
    }
    if (nextProjectId !== lastTrackedProjectId) {
      lastTrackedProjectId = nextProjectId
      if (useBroadcastInputStore.getState().enabled) {
        useBroadcastInputStore.getState().disable()
      }
    }
  })
}

export function syncBroadcastAutoResetTrackersForTests(): void {
  syncAutoResetTrackers()
}
