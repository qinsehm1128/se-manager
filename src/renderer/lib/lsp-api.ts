import { invoke } from '@tauri-apps/api/core'
import { getAcpTransport } from './acp-transport'
import { logFrontendError } from './log-api'
import { isTauriContext } from './tauri-runtime'
import { webServerLsp } from './web-server-api'

export interface ServerStatus {
  language: string
  server: string
  installed: boolean
}

export interface Position {
  line: number
  character: number
}

export interface Revision {
  editor: string
  version: number
}

export interface LspRequest extends Revision {
  root: string
  path: string
  language: string
  action: 'sync' | 'completion' | 'hover' | 'definition' | 'diagnostics' | 'cancel' | 'close'
  id?: number
  position?: Position
  text?: string
}

async function call<T>(request?: LspRequest): Promise<T | null> {
  try {
    if (isTauriContext()) {
      return await (request ? invoke<T>('lsp_request', { request }) : invoke<T>('lsp_status'))
    }
    const result = request ? await webServerLsp.request<T>(request) : await webServerLsp.status<T>()
    if (result.success) return result.data ?? null
    throw result.code
  } catch (code) {
    if (code !== 'LSP_CANCELLED' && code !== 'LSP_STALE') {
      void logFrontendError({
        source: 'lsp',
        level: 'warn',
        message: `${request?.action ?? 'status'} failed`
      })
    }
    return null
  }
}

export const lspApi = {
  status: () => call<ServerStatus[]>(),
  request: <T>(request: LspRequest) => call<T>(request),
  onDiagnostics: (receive: (notice: Revision) => void) =>
    getAcpTransport().onEvent('acp:lsp_diagnostics', receive)
}
