import { beforeEach, expect, it, vi } from 'vitest'
import { type LspRequest, lspApi } from './lsp-api'

const { invoke, web, desktop, onEvent, log } = vi.hoisted(() => ({
  invoke: vi.fn(),
  web: { status: vi.fn(), request: vi.fn() },
  desktop: vi.fn(),
  onEvent: vi.fn(),
  log: vi.fn()
}))
vi.mock('@tauri-apps/api/core', () => ({ invoke }))
vi.mock('./tauri-runtime', () => ({ isTauriContext: desktop }))
vi.mock('./web-server-api', () => ({ webServerLsp: web }))
vi.mock('./acp-transport', () => ({ getAcpTransport: () => ({ onEvent }) }))
vi.mock('./log-api', () => ({ logFrontendError: log }))
const req: LspRequest = {
  action: 'sync',
  editor: 'e',
  version: 1,
  language: 'go',
  path: '/a/b.go',
  root: '/a',
  text: 'PRIVATE'
}
beforeEach(() => {
  vi.resetAllMocks()
})
it.each([
  true,
  false
])('uses the host adapter and existing event transport, desktop=%s', async (native) => {
  desktop.mockReturnValue(native)
  invoke.mockResolvedValueOnce([]).mockResolvedValueOnce(true)
  web.status.mockResolvedValue({ success: true, data: [] })
  web.request.mockResolvedValue({ success: true, data: true })
  expect(await lspApi.status()).toEqual([])
  expect(await lspApi.request(req)).toBe(true)
  if (native) {
    expect(invoke).toHaveBeenCalledWith('lsp_request', { request: req })
    expect(web.status).not.toHaveBeenCalled()
  } else {
    expect(web.request).toHaveBeenCalledWith(req)
    expect(invoke).not.toHaveBeenCalled()
  }
  const callback = vi.fn()
  lspApi.onDiagnostics(callback)
  expect(onEvent).toHaveBeenCalledWith('acp:lsp_diagnostics', callback)
})
it('returns no result on denial without logging document contents', async () => {
  web.request.mockResolvedValue({ success: false, code: 'FORBIDDEN', error: 'PRIVATE' })
  expect(await lspApi.request(req)).toBeNull()
  expect(JSON.stringify(log.mock.calls)).not.toContain('PRIVATE')
})
