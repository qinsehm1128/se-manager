import { useEffect } from 'react'
import { persistenceApi } from '@/lib/api'
import { logFrontendError } from '@/lib/log-api'
import { useEditorStore } from '@/stores/editor-store'
import { useRecentFilesStore } from '@/stores/recent-files-store'

export const RECENT_FILES_KEY = 'settings/recent-files'

function reportFailure(stage: 'read' | 'write', reason: string): void {
  void logFrontendError({
    source: 'useRecentFiles',
    level: 'warn',
    message: `Recent files ${stage} failed (${reason})`
  })
}

/** Remembers each file that becomes active in the editor, however it was opened. */
export function useRecentFiles(): void {
  useEffect(() => {
    let disposed = false
    const record = (path: string | null): void => {
      if (path) useRecentFilesStore.getState().add(path)
    }
    record(useEditorStore.getState().activeFilePath)
    const stopEditor = useEditorStore.subscribe((state, previous) => {
      if (state.activeFilePath !== previous.activeFilePath) record(state.activeFilePath)
    })

    let stopSaving = (): void => {}
    const load = async (): Promise<void> => {
      let stored: string[] = []
      try {
        const result = await persistenceApi.read<string[]>(RECENT_FILES_KEY)
        if (result.success && Array.isArray(result.data)) {
          stored = result.data.filter((path) => typeof path === 'string')
        }
      } catch (error) {
        reportFailure('read', String(error))
      }
      if (disposed) return
      // Only from here on: an earlier write would drop what was stored.
      stopSaving = useRecentFilesStore.subscribe(({ paths }) => {
        persistenceApi
          .write(RECENT_FILES_KEY, paths)
          .then((result) => {
            if (!result.success) reportFailure('write', result.code)
          })
          .catch((error) => reportFailure('write', String(error)))
      })
      useRecentFilesStore.getState().restore(stored)
    }
    void load()

    return () => {
      disposed = true
      stopEditor()
      stopSaving()
    }
  }, [])
}
