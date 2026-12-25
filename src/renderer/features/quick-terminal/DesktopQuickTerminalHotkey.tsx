import { useEffect } from 'react'
import { desktopCapabilitiesApi } from '@/lib/desktop-capabilities-api'
import { logFrontendError } from '@/lib/log-api'
import { isTauriContext } from '@/lib/tauri-runtime'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { useQuickTerminalStore } from './quick-terminal-store'
import { useQuickWorkspaceStore } from './quick-terminal-workspace-store'

function warn(operation: string): void {
  void logFrontendError({
    level: 'warn',
    source: 'quick-terminal-global-hotkey',
    message: `operation=${operation} code=FAILED`
  })
}

/** Mounted beside RouterProvider only in the main window, never in a route. */
export function DesktopQuickTerminalHotkey({
  navigate
}: {
  navigate: (path: string) => Promise<void>
}): null {
  useEffect(() => {
    if (!isTauriContext()) return
    let disposed = false
    let opening = false
    let unlisten: (() => void) | undefined
    let unsubscribe: (() => void) | undefined

    const open = async (): Promise<void> => {
      if (disposed || opening) return
      opening = true
      try {
        // The host sorts by updatedAtUtc descending. Refresh even if loaded:
        // the page's change subscription is absent while on another route.
        if (!(await useQuickTerminalStore.getState().load()) || disposed) return
        const { records, create } = useQuickTerminalStore.getState()
        let record = records[0]
        if (!record) {
          const result = await create({ kind: 'workspace' })
          if (!result.success || disposed) return
          record = result.data
        }
        // Focus the last terminal rather than opening another PTY on each press.
        await useQuickWorkspaceStore.getState().load(record)
        if (disposed) return
        const { layouts, update } = useQuickWorkspaceStore.getState()
        const layout = layouts[record.id]
        if (!layout) return
        if (!layout.lastTerminalTabId || layout.activeTabId !== layout.lastTerminalTabId) {
          update(record.id, (current) => {
            const activeTabId = current.lastTerminalTabId ?? 'initial'
            return {
              tabs: current.lastTerminalTabId
                ? current.tabs
                : [...current.tabs, { id: activeTabId, type: 'terminal' }],
              activeTabId,
              lastTerminalTabId: activeTabId
            }
          })
        }
        await navigate(`/quick-terminals/${record.id}`)
      } catch {
        warn('open')
      } finally {
        opening = false
      }
    }

    const restore = (): void => {
      const { settings, isLoaded } = useAppSettingsStore.getState()
      if (!isLoaded) return
      // Settings edits are already registered by the recorder before saving.
      unsubscribe?.()
      unsubscribe = undefined
      if (settings.desktopQuickTerminalHotkey) {
        void desktopCapabilitiesApi
          .setQuickTerminalHotkey(settings.desktopQuickTerminalHotkey)
          .catch(() => warn('register'))
      }
    }
    // Skip StrictMode's provisional mount and subscribe before registration.
    queueMicrotask(async () => {
      if (disposed) return
      try {
        const dispose = await desktopCapabilitiesApi.onQuickTerminalHotkey(open)
        if (disposed) return dispose()
        unlisten = dispose
        unsubscribe = useAppSettingsStore.subscribe(restore)
        restore()
      } catch {
        warn('listen')
      }
    })
    return () => {
      disposed = true
      unsubscribe?.()
      unlisten?.()
    }
  }, [navigate])
  return null
}
