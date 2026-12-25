import { create } from 'zustand'

const MAX_RECENT_FILES = 100

interface RecentFilesState {
  /** Absolute paths of every project, the latest first. */
  paths: string[]
  add: (path: string) => void
  remove: (path: string) => void
  /** Puts what an earlier run stored behind what this one already recorded. */
  restore: (paths: string[]) => void
}

export const useRecentFilesStore = create<RecentFilesState>((set) => ({
  paths: [],
  add: (path) =>
    set((state) => ({
      paths: [path, ...state.paths.filter((other) => other !== path)].slice(0, MAX_RECENT_FILES)
    })),
  remove: (path) => set((state) => ({ paths: state.paths.filter((other) => other !== path) })),
  restore: (paths) =>
    set((state) => ({
      paths: [...new Set([...state.paths, ...paths])].slice(0, MAX_RECENT_FILES)
    }))
}))
