import { beforeEach, expect, it, vi } from 'vitest'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { useProjectStore } from '@/stores/project-store'
import { handleHostGatewayRequest } from './host-capability-router'

const { query, read } = vi.hoisted(() => ({ query: vi.fn(), read: vi.fn() }))
vi.mock('@/hooks/use-editor-lsp', async (load) => ({
  ...(await load<typeof import('@/hooks/use-editor-lsp')>()),
  boundEditors: new Map([
    ['/root/file.rs', { root: '/root', language: 'rust', binding: { query, read } }]
  ])
}))
const session = { pluginId: 'example.test', viewId: 'main', sessionId: 's', generation: 'g' }
const params = {
  path: '/root/file.rs',
  language: 'rust',
  line: 0,
  character: 3,
  action: 'completion'
}
function call(extra = {}, confirm = true) {
  return handleHostGatewayRequest(
    'host.invoke',
    { op: 'se.lsp.request', params: { ...params, ...extra } },
    session,
    { isDesktop: () => false, confirmModal: async () => confirm }
  )
}
beforeEach(() => {
  vi.clearAllMocks()
  useAppSettingsStore.getState().updateSetting('languageServers', true)
  useProjectStore.setState({ projects: [], activeProjectId: '' })
  useProjectStore.getState().addProject('example', 'blue', '/root')
})
it('projects positions to a confirmed editor, not commands or substitute buffers', async () => {
  query.mockResolvedValue([{ label: 'result' }])
  expect(await call()).toMatchObject({ success: true, data: { data: [{ label: 'result' }] } })
  expect(query).toHaveBeenCalledWith('completion', { line: 0, character: 3 })
  expect(await call({ command: 'other' })).toMatchObject({
    success: false,
    code: 'CAPABILITY_INVALID_PARAMS'
  })
  expect(await call({ text: 'other' })).toMatchObject({
    success: false,
    code: 'CAPABILITY_INVALID_PARAMS'
  })
  expect(query).toHaveBeenCalledTimes(1)
})
it('rejects denied, disabled or out-of-scope requests', async () => {
  expect(await call({}, false)).toMatchObject({
    success: false,
    code: 'CAPABILITY_CONFIRMATION_DENIED'
  })
  expect(await call({ path: '/elsewhere/file.rs' })).toMatchObject({
    success: false,
    code: 'CAPABILITY_FORBIDDEN'
  })
  useAppSettingsStore.getState().updateSetting('languageServers', false)
  expect(await call()).toMatchObject({ success: false, code: 'CAPABILITY_FORBIDDEN' })
  expect(query).not.toHaveBeenCalled()
})
