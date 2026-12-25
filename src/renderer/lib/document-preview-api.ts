import type { IpcResult } from '@shared/types/ipc.types'
import { invoke } from '@tauri-apps/api/core'
import { logFrontendError } from './log-api'
import { remoteAccessHeaders } from './remote-access-credential'
import { isTauriContext } from './tauri-runtime'

/** Must match MAX_PDF_SIZE in src-tauri/src/document_preview.rs. */
export const MAX_PDF_PREVIEW_SIZE = 50 * 1024 * 1024

export interface ArchiveEntryInfo {
  path: string
  size: number
  compressedSize?: number | null
  isDir: boolean
  hasTraversal: boolean
  encrypted: boolean
}

export interface ArchiveListing {
  format: string
  fileSize: number
  totalUncompressedSize: number
  entryCount: number
  entries: ArchiveEntryInfo[]
}

export interface ArchiveEntryPreview {
  path: string
  size: number
  content: string
  hasTraversal: boolean
}

function isAbortError(error: unknown, signal?: AbortSignal): boolean {
  return (
    Boolean(signal?.aborted) ||
    Boolean(error && typeof error === 'object' && 'name' in error && error.name === 'AbortError')
  )
}

function normalizeError(
  error: unknown,
  fallbackCode: string,
  signal?: AbortSignal
): { success: false; error: string; code: string } {
  if (isAbortError(error, signal)) {
    return { success: false, error: 'Preview cancelled', code: 'ABORTED' }
  }
  if (error && typeof error === 'object' && 'code' in error && 'error' in error) {
    const failure = error as { code: unknown; error: unknown }
    if (typeof failure.code === 'string' && typeof failure.error === 'string') {
      return { success: false, code: failure.code, error: failure.error }
    }
  }
  return {
    success: false,
    error: error instanceof Error ? error.message : String(error),
    code: fallbackCode
  }
}

function apiOrigin(): string {
  return typeof window === 'undefined' ? '' : window.location.origin
}

/**
 * Load bounded PDF bytes via Tauri raw binary IPC (desktop) or `/fs/pdf` (web/remote).
 */
export async function loadPdfPreviewBytes(
  filePath: string,
  signal?: AbortSignal
): Promise<IpcResult<Uint8Array>> {
  if (signal?.aborted) {
    return { success: false, error: 'Preview cancelled', code: 'ABORTED' }
  }
  try {
    if (isTauriContext()) {
      const payload = await invoke<ArrayBuffer | number[]>('read_pdf_preview', { path: filePath })
      if (signal?.aborted) return normalizeError(null, 'PDF_READ_ERROR', signal)
      const bytes =
        payload instanceof ArrayBuffer ? new Uint8Array(payload) : Uint8Array.from(payload)
      if (bytes.byteLength > MAX_PDF_PREVIEW_SIZE) {
        return {
          success: false,
          error: 'PDF exceeds the 50 MiB preview limit',
          code: 'FILE_TOO_LARGE'
        }
      }
      return { success: true, data: bytes }
    }

    const response = await fetch(`${apiOrigin()}/fs/pdf?path=${encodeURIComponent(filePath)}`, {
      method: 'GET',
      headers: remoteAccessHeaders(),
      signal
    })
    if (!response.ok) {
      const failure: unknown = await response.json().catch(() => null)
      if (failure && typeof failure === 'object' && 'error' in failure && 'code' in failure) {
        return normalizeError(failure, 'PDF_READ_ERROR', signal)
      }
      return {
        success: false,
        error: `Failed to load PDF (HTTP ${response.status})`,
        code: 'PDF_READ_ERROR'
      }
    }
    const contentType = response.headers.get('content-type')?.split(';')[0].trim().toLowerCase()
    if (contentType !== 'application/pdf') {
      await response.body?.cancel()
      return {
        success: false,
        error: 'Invalid PDF response type',
        code: 'INVALID_PDF'
      }
    }
    const declaredLength = Number(response.headers.get('content-length'))
    if (declaredLength > MAX_PDF_PREVIEW_SIZE) {
      await response.body?.cancel()
      return {
        success: false,
        error: 'PDF exceeds the 50 MiB preview limit',
        code: 'FILE_TOO_LARGE'
      }
    }

    const chunks: Uint8Array[] = []
    let total = 0
    if (response.body) {
      const reader = response.body.getReader()
      try {
        while (true) {
          const { done, value } = await reader.read()
          if (done) break
          total += value.byteLength
          if (total > MAX_PDF_PREVIEW_SIZE || signal?.aborted) {
            await reader.cancel()
            return signal?.aborted
              ? normalizeError(null, 'PDF_READ_ERROR', signal)
              : {
                  success: false,
                  error: 'PDF exceeds the 50 MiB preview limit',
                  code: 'FILE_TOO_LARGE'
                }
          }
          chunks.push(new Uint8Array(value))
        }
      } finally {
        reader.releaseLock()
      }
    } else {
      const buffer = await response.arrayBuffer()
      if (buffer.byteLength > MAX_PDF_PREVIEW_SIZE) {
        return {
          success: false,
          error: 'PDF exceeds the 50 MiB preview limit',
          code: 'FILE_TOO_LARGE'
        }
      }
      chunks.push(new Uint8Array(buffer))
      total = buffer.byteLength
    }
    if (signal?.aborted) return normalizeError(null, 'PDF_READ_ERROR', signal)
    const combined = new Uint8Array(total)
    let offset = 0
    for (const chunk of chunks) {
      combined.set(chunk, offset)
      offset += chunk.byteLength
    }
    return { success: true, data: combined }
  } catch (error) {
    const normalized = normalizeError(error, 'PDF_READ_ERROR', signal)
    if (normalized.code !== 'ABORTED') {
      void logFrontendError({
        level: 'warn',
        source: 'document-preview-api.loadPdfPreviewBytes',
        message: `${normalized.code}: ${normalized.error}`
      })
    }
    return normalized
  }
}

export async function listArchiveEntries(
  filePath: string,
  signal?: AbortSignal
): Promise<IpcResult<ArchiveListing>> {
  if (signal?.aborted) {
    return { success: false, error: 'Preview cancelled', code: 'ABORTED' }
  }
  try {
    if (isTauriContext()) {
      const result = await invoke<IpcResult<ArchiveListing>>('list_archive_entries', {
        path: filePath
      })
      if (signal?.aborted) return normalizeError(null, 'ARCHIVE_READ_ERROR', signal)
      return result
    }
    const response = await fetch(
      `${apiOrigin()}/fs/archive/entries?path=${encodeURIComponent(filePath)}`,
      {
        method: 'GET',
        headers: remoteAccessHeaders(),
        signal
      }
    )
    if (!response.ok) {
      return {
        success: false,
        error: `Failed to inspect archive (HTTP ${response.status})`,
        code: 'NETWORK_ERROR'
      }
    }
    return (await response.json()) as IpcResult<ArchiveListing>
  } catch (error) {
    const normalized = normalizeError(error, 'ARCHIVE_READ_ERROR', signal)
    if (normalized.code !== 'ABORTED') {
      void logFrontendError({
        level: 'warn',
        source: 'document-preview-api.listArchiveEntries',
        message: `${normalized.code}: ${normalized.error}`
      })
    }
    return normalized
  }
}

export async function readArchiveEntry(
  filePath: string,
  entryPath: string,
  signal?: AbortSignal
): Promise<IpcResult<ArchiveEntryPreview>> {
  if (signal?.aborted) {
    return { success: false, error: 'Preview cancelled', code: 'ABORTED' }
  }
  try {
    if (isTauriContext()) {
      const result = await invoke<IpcResult<ArchiveEntryPreview>>('read_archive_entry', {
        path: filePath,
        entryPath
      })
      if (signal?.aborted) return normalizeError(null, 'ARCHIVE_READ_ERROR', signal)
      return result
    }
    const response = await fetch(
      `${apiOrigin()}/fs/archive/entry?path=${encodeURIComponent(filePath)}&entry=${encodeURIComponent(entryPath)}`,
      {
        method: 'GET',
        headers: remoteAccessHeaders(),
        signal
      }
    )
    if (!response.ok) {
      return {
        success: false,
        error: `Failed to read archive entry (HTTP ${response.status})`,
        code: 'NETWORK_ERROR'
      }
    }
    return (await response.json()) as IpcResult<ArchiveEntryPreview>
  } catch (error) {
    const normalized = normalizeError(error, 'ARCHIVE_READ_ERROR', signal)
    if (normalized.code !== 'ABORTED') {
      void logFrontendError({
        level: 'warn',
        source: 'document-preview-api.readArchiveEntry',
        message: `${normalized.code}: ${normalized.error}`
      })
    }
    return normalized
  }
}
