/**
 * Desktop system tray status list facade.
 *
 * Syncs Needs You / Working terminal summaries to the Tauri tray menu and
 * subscribes to `tray:jump-to-terminal` click events. Safe no-op on web,
 * shared-live remote, and standalone se-server runtimes (`!isTauriContext()`).
 */

import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { logFrontendError } from '@/lib/log-api'
import { isTauriContext } from '@/lib/tauri-runtime'

export const TRAY_JUMP_TERMINAL_EVENT = 'tray:jump-to-terminal'

export interface TrayStatusEntry {
  terminalId: string
  projectId?: string
  title: string
  detail?: string
}

export interface TrayStatusSnapshot {
  needsYou: TrayStatusEntry[]
  working: TrayStatusEntry[]
}

export interface TrayJumpTarget {
  terminalId: string
  projectId?: string
}

/**
 * Push the latest Needs You / Working status snapshot to the desktop tray menu.
 * Returns `false` outside Tauri desktop or when an error occurs.
 */
export async function updateTrayStatus(snapshot: TrayStatusSnapshot): Promise<boolean> {
  if (!isTauriContext()) return false
  try {
    return await invoke<boolean>('update_tray_status', { snapshot })
  } catch (error) {
    void logFrontendError({
      level: 'warn',
      source: 'tray-status',
      message: `Tray status update failed: ${error instanceof Error ? error.message : String(error)}`
    })
    return false
  }
}

/**
 * Subscribe to tray menu terminal-jump clicks on desktop.
 * Returns a cleanup function; clean no-op outside Tauri desktop.
 */
export function onTrayJumpToTerminal(handler: (target: TrayJumpTarget) => void): () => void {
  if (!isTauriContext()) return () => {}

  let disposed = false
  let unlisten: (() => void) | null = null

  void listen<TrayJumpTarget>(TRAY_JUMP_TERMINAL_EVENT, (event) => {
    if (disposed || !event.payload?.terminalId) return
    handler(event.payload)
  })
    .then((fn) => {
      if (disposed) {
        fn()
      } else {
        unlisten = fn
      }
    })
    .catch((error) => {
      void logFrontendError({
        level: 'warn',
        source: 'tray-status',
        message: `Failed to subscribe to tray jump events: ${error instanceof Error ? error.message : String(error)}`
      })
    })

  return () => {
    disposed = true
    if (unlisten) {
      unlisten()
      unlisten = null
    }
  }
}
