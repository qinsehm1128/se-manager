import { invoke } from '@tauri-apps/api/core'
import { logFrontendError } from './log-api'
import { isTauriContext } from './tauri-runtime'

export async function completeCliCapture(
  requestId: string,
  projectId: string | null,
  text: string | null
): Promise<void> {
  if (isTauriContext()) await invoke('cli_complete_capture', { requestId, projectId, text })
}

interface InstallOutcome {
  path: string
  directory: string
  onPath: boolean
}

export type CliInstallResult =
  | ({ code: 'installed' } & InstallOutcome)
  | { code: 'conflict'; path: string }
  | { code: 'missingBundle' | 'unavailable' | 'unsupported' }

export async function installTermulCli(): Promise<CliInstallResult> {
  if (!isTauriContext()) return { code: 'unsupported' }
  try {
    const result = await invoke<InstallOutcome>('install_termul_cli')
    return { code: 'installed', ...result }
  } catch (error) {
    const failure = error as { code?: unknown; path?: unknown } | null
    if (failure?.code === 'conflict' && typeof failure.path === 'string') {
      return { code: failure.code, path: failure.path }
    }
    const reason = failure?.code === 'missingBundle' ? 'missingBundle' : 'unavailable'
    void logFrontendError({ source: 'TermulCliInstall', message: reason })
    return { code: reason }
  }
}
