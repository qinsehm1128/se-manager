import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const runtime = vi.hoisted(() => ({ desktop: true, invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: runtime.invoke }))
vi.mock('./tauri-runtime', () => ({ isTauriContext: () => runtime.desktop }))

import { readDataPage } from './data-browser-api'

const fetchMock = vi.fn()
beforeEach(() => {
  runtime.desktop = true
  runtime.invoke.mockReset()
  fetchMock.mockReset()
  vi.stubGlobal('fetch', fetchMock)
})
afterEach(() => vi.unstubAllGlobals())

describe('readDataPage', () => {
  it('passes the request to the desktop command and keeps its error code', async () => {
    const request = { path: '/p/a.db', offset: 200 }
    runtime.invoke.mockResolvedValueOnce({ rows: [] })
    expect(await readDataPage(request)).toEqual({ success: true, data: { rows: [] } })
    expect(runtime.invoke).toHaveBeenCalledWith('read_data_page', { request })

    runtime.invoke.mockRejectedValueOnce({ error: 'locked', code: 'DATABASE_BUSY' })
    expect(await readDataPage(request)).toEqual({
      success: false,
      error: 'locked',
      code: 'DATABASE_BUSY'
    })
    runtime.invoke.mockRejectedValueOnce(new Error('gone'))
    expect(await readDataPage(request)).toMatchObject({ success: false, code: 'READ_ERROR' })
  })

  it('uses the HTTP route in the browser, encoding values and leaving out unset ones', async () => {
    runtime.desktop = false
    fetchMock.mockResolvedValueOnce(
      new Response(JSON.stringify({ success: true, data: { rows: [] } }), { status: 200 })
    )
    const result = await readDataPage({ path: '/p/a&b.csv', sort: 0, filter: undefined })
    expect(result).toMatchObject({ success: true })
    expect(String(fetchMock.mock.calls[0][0])).toMatch(/\/fs\/data\?path=%2Fp%2Fa%26b\.csv&sort=0$/)

    fetchMock.mockRejectedValueOnce(new Error('offline'))
    expect(await readDataPage({ path: '/p/a.csv' })).toMatchObject({
      success: false,
      code: 'NETWORK_ERROR'
    })
  })
})
