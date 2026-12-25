import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { persistenceApi } from '@/lib/api'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { APP_SETTINGS_KEY, DEFAULT_APP_SETTINGS } from '@/types/settings'
import { handleHostGatewayRequest } from './host-capability-router'

const { log } = vi.hoisted(() => ({ log: vi.fn() }))
vi.mock('@/lib/log-api', () => ({ logFrontendError: log }))
const session = { pluginId: 'example.test', viewId: 'main', sessionId: 's', generation: 'g' }
const enable = () =>
  handleHostGatewayRequest(
    'host.invoke',
    { op: 'se.lsp.configure', params: { enabled: true } },
    session,
    { isDesktop: () => false, confirmModal: async () => true }
  )

beforeEach(() => {
  log.mockReset()
  useAppSettingsStore.getState().setSettings({ ...DEFAULT_APP_SETTINGS })
})
afterEach(() => vi.restoreAllMocks())

it('saves a setting that a plugin changed', async () => {
  const write = vi
    .spyOn(persistenceApi, 'writeDebounced')
    .mockResolvedValue({ success: true, data: undefined })
  expect(await enable()).toMatchObject({ success: true })
  expect(write).toHaveBeenCalledExactlyOnceWith(
    APP_SETTINGS_KEY,
    expect.objectContaining({ languageServers: true })
  )
  expect(log).not.toHaveBeenCalled()
})

it('never overwrites stored settings that have not been read yet', async () => {
  const write = vi.spyOn(persistenceApi, 'writeDebounced')
  useAppSettingsStore.setState({ isLoaded: false })
  await enable()
  expect(write).not.toHaveBeenCalled()
})

it('logs a failed save', async () => {
  vi.spyOn(persistenceApi, 'writeDebounced').mockResolvedValue({
    success: false,
    error: 'full',
    code: 'WRITE_FAILED'
  })
  await enable()
  await vi.waitFor(() => expect(log).toHaveBeenCalledOnce())
})
