import type { IpcResult } from '@shared/types/ipc.types'
import type {
  EndProcessRequest,
  EndProcessResult,
  ProcessSnapshot
} from '@shared/types/process.types'
import { invoke } from '@tauri-apps/api/core'
import { isTauriContext } from './tauri-runtime'
import { webServerProcesses } from './web-server-api'

async function call<T>(command: string, args?: Record<string, unknown>): Promise<IpcResult<T>> {
  try {
    return { success: true, data: await invoke<T>(command, args) }
  } catch (cause) {
    const failure = cause as { error?: unknown; code?: unknown } | null
    return typeof failure?.error === 'string' && typeof failure.code === 'string'
      ? { success: false, error: failure.error, code: failure.code }
      : { success: false, error: String(cause), code: 'PROCESS_ERROR' }
  }
}

/** Processes of the machine that runs the terminals, not of the browser's. */
export const processApi = {
  list: (): Promise<IpcResult<ProcessSnapshot>> =>
    isTauriContext() ? call('list_processes') : webServerProcesses.list(),
  end: (request: EndProcessRequest): Promise<IpcResult<EndProcessResult>> =>
    isTauriContext() ? call('end_process', { request }) : webServerProcesses.end(request)
}
