import type { DataPage, DataPageRequest } from '@shared/types/data-browser.types'
import type { IpcResult } from '@shared/types/ipc.types'
import { invoke } from '@tauri-apps/api/core'
import { isTauriContext } from './tauri-runtime'
import { webServerFilesystem } from './web-server-api'

/** One read-only page of a SQLite, CSV or JSON Lines file. */
export async function readDataPage(request: DataPageRequest): Promise<IpcResult<DataPage>> {
  if (!isTauriContext()) return webServerFilesystem.readDataPage(request)
  try {
    return { success: true, data: await invoke<DataPage>('read_data_page', { request }) }
  } catch (cause) {
    const failure = cause as { error?: unknown; code?: unknown } | null
    return typeof failure?.error === 'string' && typeof failure.code === 'string'
      ? { success: false, error: failure.error, code: failure.code }
      : { success: false, error: String(cause), code: 'READ_ERROR' }
  }
}
