import { beforeEach, expect, it, vi } from 'vitest'
import { useAcpStore } from '@/features/agent-session/stores/acp-store'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { useEditorStore } from '@/stores/editor-store'
import { useProjectStore } from '@/stores/project-store'
import { DEFAULT_APP_SETTINGS } from '@/types/settings'
import { handleHostGatewayRequest } from './host-capability-router'

const { store } = vi.hoisted(() => ({
  store: { read: vi.fn(), write: vi.fn(), delete: vi.fn() }
}))
vi.mock('@/lib/persistence-api', async (load) => {
  const original = await load<typeof import('@/lib/persistence-api')>()
  return { ...original, persistenceApi: { ...original.persistenceApi, ...store } }
})

const session = { pluginId: 'example.test', viewId: 'main', sessionId: 's', generation: 'g' }
const call = (op: string, params: Record<string, unknown>, confirm = true) =>
  handleHostGatewayRequest('host.invoke', { op, params: params as never }, session, {
    isDesktop: () => false,
    confirmModal: async () => confirm
  })
const quote = { targetId: 'chat:s1', path: '/root/a.ts', start: 2, end: 3 }

beforeEach(() => {
  vi.clearAllMocks()
  store.read.mockResolvedValue({ success: false, code: 'KEY_NOT_FOUND', error: 'missing' })
  store.write.mockResolvedValue({ success: true })
  store.delete.mockResolvedValue({ success: true })
  useAppSettingsStore.setState({ settings: { ...DEFAULT_APP_SETTINGS } })
  useProjectStore.setState({ projects: [], activeProjectId: '' })
  useProjectStore.getState().addProject('example', 'blue', '/root')
  const projectId = useProjectStore.getState().activeProjectId
  useEditorStore.setState({
    openFiles: new Map([
      ['/root/a.ts', { content: 'one\ntwo\nthree\nfour' }],
      ['/other/a.ts', { content: 'secret' }]
    ]) as never
  })
  useAcpStore.setState({
    sessions: {
      s1: { id: 's1', status: 'active', projectId, cwd: '/root' },
      s2: { id: 's2', status: 'active', projectId: 'elsewhere', cwd: '/root' }
    } as never,
    pendingPermissions: {},
    pendingQuestions: {}
  })
})

it('quotes lines of an open project file into an agent draft without sending', async () => {
  const sendPrompt = vi.fn()
  useAcpStore.setState({ sendPrompt } as never)
  expect(await call('se.editor.quoteSelection', quote)).toMatchObject({
    success: true,
    data: { data: { path: 'a.ts', start: 2, end: 3 } }
  })
  expect(store.write).toHaveBeenCalledWith(
    expect.stringMatching(/^chat-draft\/.+\/s1$/),
    'a.ts:2-3\n```\ntwo\nthree\n```'
  )
  expect(sendPrompt).not.toHaveBeenCalled()
})

it('rejects quotes that are denied, malformed or outside the active project', async () => {
  const op = 'se.editor.quoteSelection'
  const denied = await call(op, quote, false)
  expect(denied).toMatchObject({ success: false, code: 'CAPABILITY_CONFIRMATION_DENIED' })
  for (const extra of [{ start: 0 }, { end: 1 }, { end: 9 }, { path: 1 }]) {
    expect(await call(op, { ...quote, ...extra })).toMatchObject({
      success: false,
      code: 'CAPABILITY_INVALID_PARAMS'
    })
  }
  for (const extra of [
    { path: '/other/a.ts', start: 1, end: 1 },
    { path: '/root/closed.ts' },
    { targetId: 'chat:s2' },
    { targetId: 'chat:none' }
  ]) {
    expect(await call(op, { ...quote, ...extra })).toMatchObject({
      success: false,
      code: 'CAPABILITY_FORBIDDEN'
    })
  }
  expect(store.write).not.toHaveBeenCalled()
})

it('reads and changes only the three clipboard switches', async () => {
  const op = 'se.settings.terminalClipboard'
  expect(await call(op, { copyOnSelect: true })).toMatchObject({
    success: true,
    data: { data: { confirmMultilinePaste: true, copyOnSelect: true, allowOsc52: false } }
  })
  for (const bad of [{ copyOnSelect: 'yes' }, { defaultShell: true }]) {
    expect(await call(op, bad)).toMatchObject({ code: 'CAPABILITY_INVALID_PARAMS' })
  }
  expect(useAppSettingsStore.getState().settings.defaultShell).toBe(
    DEFAULT_APP_SETTINGS.defaultShell
  )
})

it('reports a terminal background without its revision and keeps it when removal fails', async () => {
  const op = 'se.settings.terminalBackground'
  useAppSettingsStore.getState().updateSetting('terminalBackground', 'rev-1')
  const shown = await call(op, { opacity: 20 })
  expect(shown).toMatchObject({ data: { data: { configured: true, opacity: 20 } } })
  expect(JSON.stringify(shown)).not.toContain('rev-1')
  expect(await call(op, { opacity: 26 })).toMatchObject({ code: 'CAPABILITY_INVALID_PARAMS' })

  store.delete.mockResolvedValueOnce({ success: false, code: 'WRITE_FAILED', error: 'disk' })
  expect(await call(op, { clear: true })).toMatchObject({ code: 'CAPABILITY_EXECUTION_FAILED' })
  expect(useAppSettingsStore.getState().settings.terminalBackground).toBe('rev-1')
  expect(await call(op, { clear: true })).toMatchObject({ data: { data: { configured: false } } })
})
