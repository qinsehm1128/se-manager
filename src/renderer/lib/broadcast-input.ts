import type { IpcResult } from '@shared/types/ipc.types'
import { terminalApi } from '@/lib/api'
import { logFrontendError } from '@/lib/log-api'
import { getVisibleBroadcastTargets, useBroadcastInputStore } from '@/stores/broadcast-input-store'
import { useProjectStore } from '@/stores/project-store'
import { useTerminalStore } from '@/stores/terminal-store'
import { useWorkspaceStore } from '@/stores/workspace-store'

/**
 * What a terminal sends by itself: answers to queries (device attributes, cursor
 * position, modes, colors), focus changes and mouse reports. They describe one
 * terminal; any other would receive them as typed text.
 */
const TERMINAL_REPORT =
  // biome-ignore lint/suspicious/noControlCharactersInRegex: escape sequences start with ESC.
  /\x1b(?:\[(?:[IO]|M[\s\S]{3}|<[\d;]+[Mm]|[?>][\d;]*(?:[ -/]*[@-~])|\d+(?:;\d+)*(?:c|n|R|t|\$y))|[\]P][\s\S]*)/

export function isTerminalReport(data: string): boolean {
  // xterm emits one bracketed-paste event as a single onData value. Its body is
  // user input even when the pasted text happens to contain a report-shaped
  // escape sequence.
  if (data.startsWith('\x1b[200~') && data.endsWith('\x1b[201~')) return false
  return TERMINAL_REPORT.test(data)
}

export type TerminalInputOrigin = 'user' | 'terminal'

/**
 * Send terminal keyboard input or paste data to the focused PTY, or fan it out
 * to every currently visible workspace terminal PTY when broadcast input is on.
 *
 * Terminals outside the active workspace pane tree (such as the floating quick
 * terminal or SSH view) never broadcast into workspace panes.
 */
export async function writeTerminalInput(
  sourcePtyId: string,
  data: string,
  origin: TerminalInputOrigin = 'user'
): Promise<IpcResult<void>> {
  if (
    !useBroadcastInputStore.getState().enabled ||
    origin === 'terminal' ||
    isTerminalReport(data)
  ) {
    return terminalApi.write(sourcePtyId, data)
  }

  const workspace = useWorkspaceStore.getState()
  const terminals = useTerminalStore.getState().terminals
  const activeProjectId = useProjectStore.getState().activeProjectId
  const sourceTerminal = terminals.find((terminal) => terminal.ptyId === sourcePtyId)
  if (activeProjectId && sourceTerminal?.projectId !== activeProjectId) {
    return terminalApi.write(sourcePtyId, data)
  }
  const targets = getVisibleBroadcastTargets(
    workspace.root,
    workspace.fullscreenPaneId,
    terminals,
    activeProjectId
  )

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
