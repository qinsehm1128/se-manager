import { useEffect } from 'react'
import { peekCachedTerminal } from '@/components/terminal/terminal-cache'
import { readScreenTailFromTerminal } from '@/lib/agents/agent-screen-source'
import { logFrontendError } from '@/lib/log-api'
import { listen } from '@/lib/tauri-event'
import { isTauriContext } from '@/lib/tauri-runtime'
import { completeCliCapture } from '@/lib/termul-cli-api'
import { useTerminalStore } from '@/stores/terminal-store'
import { getTerminal } from '@/utils/terminal-registry'

interface Request {
  requestId: string
  terminalId: string
  scrollback: boolean
  lines: number | null
}

export async function answerCapture({
  requestId,
  terminalId,
  scrollback,
  lines
}: Request): Promise<void> {
  if (!isTauriContext()) return
  const record = useTerminalStore.getState().findTerminalByPtyId(terminalId)
  const terminal =
    record?.projectId && (getTerminal(record.id) ?? peekCachedTerminal(terminalId)?.terminal)
  const max = terminal ? (scrollback ? 10000 : terminal.rows) : 0
  const text = terminal ? readScreenTailFromTerminal(terminal, Math.min(max, lines ?? max)) : null
  await completeCliCapture(requestId, record?.projectId ?? null, text)
}

export function useCliCapture(): void {
  useEffect(() => {
    if (!isTauriContext()) return
    const failed = (): Promise<void> =>
      logFrontendError({ source: 'TermulCapture', message: 'Desktop capture unavailable' })
    let disposed = false
    const subscription = listen<Request>('se:cli-capture', ({ payload }) => {
      if (!disposed) void answerCapture(payload).catch(failed)
    }).catch(failed)
    return () => {
      disposed = true
      void subscription.then((unlisten) => unlisten?.())
    }
  }, [])
}
