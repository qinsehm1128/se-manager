import { beforeEach, describe, expect, it, vi } from 'vitest'

const { invoke, isTauriContext, web } = vi.hoisted(() => ({
  invoke: vi.fn(),
  isTauriContext: vi.fn(),
  web: { list: vi.fn(), end: vi.fn() }
}))
vi.mock('@tauri-apps/api/core', () => ({ invoke }))
vi.mock('./tauri-runtime', () => ({ isTauriContext }))
vi.mock('./web-server-api', () => ({ webServerProcesses: web }))

import { processApi } from './process-api'

const request = { pid: 7, startTime: 9, force: false }

beforeEach(() => {
  vi.resetAllMocks()
})

describe('processApi', () => {
  it('uses the commands on the desktop and keeps their error code', async () => {
    isTauriContext.mockReturnValue(true)
    invoke.mockResolvedValueOnce({ ended: true })
    expect(await processApi.end(request)).toEqual({ success: true, data: { ended: true } })
    expect(invoke).toHaveBeenCalledWith('end_process', { request })
    invoke.mockRejectedValueOnce({ error: 'gone', code: 'PROCESS_GONE' })
    expect(await processApi.end(request)).toEqual({
      success: false,
      error: 'gone',
      code: 'PROCESS_GONE'
    })
    invoke.mockRejectedValueOnce('boom')
    expect(await processApi.list()).toMatchObject({ success: false, code: 'PROCESS_ERROR' })
    expect(web.end).not.toHaveBeenCalled()
  })

  it('uses the host routes in the browser', async () => {
    isTauriContext.mockReturnValue(false)
    web.list.mockResolvedValue({ success: false, error: 'no', code: 'FORBIDDEN' })
    expect(await processApi.list()).toMatchObject({ code: 'FORBIDDEN' })
    await processApi.end(request)
    expect(web.end).toHaveBeenCalledWith(request)
    expect(invoke).not.toHaveBeenCalled()
  })
})
