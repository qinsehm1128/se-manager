import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const runtime = vi.hoisted(() => ({
  desktop: true,
  invoke: vi.fn(),
  logError: vi.fn().mockResolvedValue(undefined)
}))

vi.mock('@/lib/tauri-runtime', () => ({
  isTauriContext: () => runtime.desktop
}))
vi.mock('@tauri-apps/api/core', () => ({
  invoke: runtime.invoke
}))
vi.mock('@/lib/log-api', () => ({
  logFrontendError: runtime.logError
}))
vi.mock('@/lib/remote-access-credential', () => ({
  remoteAccessHeaders: () => ({ 'x-test': '1' })
}))

import { listArchiveEntries, loadPdfPreviewBytes, readArchiveEntry } from './document-preview-api'

describe('document-preview-api', () => {
  beforeEach(() => {
    runtime.desktop = true
    runtime.invoke.mockReset()
    runtime.logError.mockClear()
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('loads PDF bytes via Tauri IPC on desktop and propagates structured errors', async () => {
    const raw = new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d]).buffer
    runtime.invoke.mockResolvedValueOnce(raw)
    const ok = await loadPdfPreviewBytes('/p/doc.pdf')
    expect(ok.success).toBe(true)
    if (ok.success) expect(Array.from(ok.data)).toEqual([0x25, 0x50, 0x44, 0x46, 0x2d])
    expect(runtime.invoke).toHaveBeenCalledWith('read_pdf_preview', { path: '/p/doc.pdf' })

    runtime.invoke.mockRejectedValueOnce({ code: 'INVALID_PDF', error: 'Corrupt PDF' })
    const err = await loadPdfPreviewBytes('/p/bad.pdf')
    expect(err).toEqual({ success: false, code: 'INVALID_PDF', error: 'Corrupt PDF' })
  })

  it('loads PDF bytes over HTTP on web and rejects invalid MIME or 403 boundary errors', async () => {
    runtime.desktop = false
    const fetchMock = vi.fn()
    vi.stubGlobal('fetch', fetchMock)

    fetchMock.mockResolvedValueOnce(
      new Response(new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d]), {
        status: 200,
        headers: { 'content-type': 'application/pdf' }
      })
    )
    const ok = await loadPdfPreviewBytes('/p/report.pdf')
    expect(ok.success).toBe(true)
    expect(fetchMock.mock.calls[0][0]).toContain('/fs/pdf?path=%2Fp%2Freport.pdf')

    fetchMock.mockResolvedValueOnce(
      new Response('<html>oops</html>', {
        status: 200,
        headers: { 'content-type': 'text/html' }
      })
    )
    const wrongType = await loadPdfPreviewBytes('/p/report.pdf')
    expect(wrongType.success).toBe(false)
    if (!wrongType.success) expect(wrongType.code).toBe('INVALID_PDF')

    fetchMock.mockResolvedValueOnce(
      new Response(
        JSON.stringify({ success: false, code: 'OUTSIDE_PROJECT_ROOT', error: 'Forbidden' }),
        { status: 403, headers: { 'content-type': 'application/json' } }
      )
    )
    const forbidden = await loadPdfPreviewBytes('/etc/secret.pdf')
    expect(forbidden).toEqual({
      success: false,
      code: 'OUTSIDE_PROJECT_ROOT',
      error: 'Forbidden'
    })
  })

  it('lists and reads archive entries across desktop and web transports', async () => {
    const listing = {
      format: 'zip',
      fileSize: 120,
      totalUncompressedSize: 40,
      entryCount: 1,
      entries: [
        {
          path: '../note.txt',
          size: 12,
          compressedSize: 10,
          isDir: false,
          hasTraversal: true,
          encrypted: false
        }
      ]
    }
    runtime.invoke.mockResolvedValueOnce({ success: true, data: listing })
    const desktopList = await listArchiveEntries('/p/a.zip')
    expect(desktopList).toEqual({ success: true, data: listing })
    expect(runtime.invoke).toHaveBeenCalledWith('list_archive_entries', { path: '/p/a.zip' })

    runtime.desktop = false
    const fetchMock = vi.fn()
    vi.stubGlobal('fetch', fetchMock)
    fetchMock.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          success: true,
          data: { path: '../note.txt', size: 12, content: 'plain text', hasTraversal: true }
        }),
        { status: 200, headers: { 'content-type': 'application/json' } }
      )
    )
    const webEntry = await readArchiveEntry('/p/a.zip', '../note.txt')
    expect(webEntry.success).toBe(true)
    expect(fetchMock.mock.calls[0][0]).toContain(
      '/fs/archive/entry?path=%2Fp%2Fa.zip&entry=..%2Fnote.txt'
    )
  })
})
