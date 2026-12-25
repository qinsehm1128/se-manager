import { create } from 'zustand'
import { randomUUID } from '@/lib/uuid'
import type { EditorViewMode } from '@/stores/editor-store'
import type { ProjectColor } from '@/types/project'

/** Maximum number of recently closed tabs retained per project. */
export const MAX_CLOSED_TABS_PER_PROJECT = 20

const DEDUP_WINDOW_MS = 250

interface ClosedTabBase {
  id: string
  projectId: string
  paneId: string
  tabId: string
  closedAt: number
  name?: string
  color?: ProjectColor
  tabIndex?: number
}

export type ClosedTabEntry =
  | (ClosedTabBase & {
      type: 'terminal'
      terminalId: string
      ptyId?: string
      name: string
      cwd?: string
      shell?: string
      conversationId?: string
    })
  | (ClosedTabBase & {
      type: 'editor'
      filePath: string
      cursorPosition?: { line: number; col: number }
      scrollTop?: number
      viewMode?: EditorViewMode
    })
  | (ClosedTabBase & {
      type: 'browser'
      browserTabId: string
      url: string
      title: string
    })
  | (ClosedTabBase & {
      type: 'git'
      cwd: string
    })
  | (ClosedTabBase & {
      type: 'git-history'
      cwd: string
    })
  | (ClosedTabBase & {
      type: 'board'
      filePath: string
    })
  | (ClosedTabBase & { type: 'processes' })
  | (ClosedTabBase & {
      type: 'agent-chat'
      conversationId?: string
      sessionId?: string
    })

type DistributiveOmit<T, K extends PropertyKey> = T extends unknown ? Omit<T, K> : never

export type ClosedTabEntryInput = DistributiveOmit<ClosedTabEntry, 'id' | 'closedAt'> & {
  closedAt?: number
}

interface ClosedTabsState {
  historyByProject: Record<string, ClosedTabEntry[]>
  recordClosedTab: (input: ClosedTabEntryInput) => ClosedTabEntry | null
  popClosedTab: (projectId: string, entryId?: string) => ClosedTabEntry | null
  peekClosedTab: (projectId: string) => ClosedTabEntry | null
  getClosedTabs: (projectId: string) => ClosedTabEntry[]
  clearProjectHistory: (projectId: string) => void
  clearAll: () => void
}

export const useClosedTabsStore = create<ClosedTabsState>((set, get) => ({
  historyByProject: {},

  recordClosedTab: (input) => {
    const projectId = input.projectId.trim()
    if (!projectId) return null

    const now = input.closedAt ?? Date.now()
    const current = get().historyByProject[projectId] ?? []
    const latest = current[0]
    if (
      latest &&
      latest.paneId === input.paneId &&
      latest.tabId === input.tabId &&
      now - latest.closedAt <= DEDUP_WINDOW_MS
    ) {
      return null
    }

    const entry = {
      ...input,
      projectId,
      id: randomUUID(),
      closedAt: now
    } as ClosedTabEntry

    const nextList = [entry, ...current].slice(0, MAX_CLOSED_TABS_PER_PROJECT)
    set((state) => ({
      historyByProject: {
        ...state.historyByProject,
        [projectId]: nextList
      }
    }))
    return entry
  },

  popClosedTab: (projectId, entryId) => {
    const list = get().historyByProject[projectId]
    if (!list || list.length === 0) return null
    // A newer tab can close while the selected entry is still loading.
    const entry = entryId ? list.find((item) => item.id === entryId) : list[0]
    if (!entry) return null
    set((state) => ({
      historyByProject: {
        ...state.historyByProject,
        [projectId]: list.filter((item) => item !== entry)
      }
    }))
    return entry
  },

  peekClosedTab: (projectId) => {
    const list = get().historyByProject[projectId]
    return list && list.length > 0 ? list[0] : null
  },

  getClosedTabs: (projectId) => {
    return get().historyByProject[projectId] ?? []
  },

  clearProjectHistory: (projectId) => {
    set((state) => {
      if (!(projectId in state.historyByProject)) return state
      const next = { ...state.historyByProject }
      delete next[projectId]
      return { historyByProject: next }
    })
  },

  clearAll: () => {
    set({ historyByProject: {} })
  }
}))
