import type { IpcResult } from '@shared/types/ipc.types'
import { terminalApi } from '@/lib/api'
import { logFrontendError } from '@/lib/log-api'
import { getVisibleBroadcastTargets, useBroadcastInputStore } from '@/stores/broadcast-input-store'
import { useTerminalStore } from '@/stores/terminal-store'
import { useWorkspaceStore } from '@/stores/workspace-store'

/**
 * Send terminal keyboard input or paste data to the focused PTY, or fan it out
 * to every currently visible workspace terminal PTY when broadcast input is on.
 *
 * Terminals outside the active workspace pane tree (such as the floating quick
 * terminal or SSH view) never broadcast into workspace panes.
 */
export async function writeTerminalInput(
  sourcePtyId: string,
  data: string
): Promise<IpcResult<void>> {
  if (!useBroadcastInputStore.getState().enabled) {
    return terminalApi.write(sourcePtyId, data)
  }

  const workspace = useWorkspaceStore.getState()
  const terminals = useTerminalStore.getState().terminals
  const targets = getVisibleBroadcastTargets(workspace.root, workspace.fullscreenPaneId, terminals)

  const includesSource = targets.some((target) => target.ptyId === sourcePtyId)
  if (!includesSource || targets.length <= 1) {
    return terminalApi.write(sourcePtyId, data)
  }

  const results = await Promise.allSettled(
    targets.map(async (target) => ({
      ptyId: target.ptyId,
      result: await terminalApi.write(target.ptyId, data)
    }))
  )

  let sourceResult: IpcResult<void> | null = null
  for (let index = 0; index < results.length; index += 1) {
    const settled = results[index]
    const target = targets[index]
    if (settled.status === 'rejected') {
      const errorMessage =
        settled.reason instanceof Error ? settled.reason.message : String(settled.reason)
      void logFrontendError({
        level: 'warn',
        source: 'broadcast-input',
        message: `Broadcast write threw for pty ${target.ptyId}: ${errorMessage}`
      })
      if (target.ptyId === sourcePtyId) {
        sourceResult = { success: false, error: errorMessage, code: 'BROADCAST_WRITE_FAILED' }
      }
      continue
    }

    if (!settled.value.result.success) {
      void logFrontendError({
        level: 'warn',
        source: 'broadcast-input',
        message: `Broadcast write failed for pty ${target.ptyId}: ${settled.value.result.error}`
      })
    }
    if (target.ptyId === sourcePtyId) {
      sourceResult = settled.value.result
    }
  }

  return sourceResult ?? { success: true, data: undefined }
}
