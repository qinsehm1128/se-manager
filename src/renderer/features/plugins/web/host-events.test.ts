import { beforeEach, expect, it, vi } from 'vitest'
import { useProjectStore } from '@/stores/project-store'
import { createHostGatewaySessionController, type HostEventPayload } from './host-capability-router'

const host = vi.hoisted(() => ({
  notify: undefined as ((id: string, title: string | null, body: string) => void) | undefined,
  finished: undefined as ((id: string, code: number, ms: number) => void) | undefined,
  diagnostics: undefined as ((notice: { editor: string; version: number }) => void) | undefined,
  hotkey: undefined as (() => void) | undefined,
  desktop: false,
  stop: vi.fn()
}))
vi.mock('@/lib/tauri-runtime', async (load) => ({
  ...(await load<typeof import('@/lib/tauri-runtime')>()),
  isTauriContext: () => host.desktop
}))
vi.mock('@/lib/terminal-api', () => ({
  terminalApi: {
    onTerminalNotify: (receive: typeof host.notify) => {
      host.notify = receive
      return host.stop
    },
    onLongCommandFinished: (receive: typeof host.finished) => {
      host.finished = receive
      return host.stop
    }
  }
}))
vi.mock('@/lib/lsp-api', () => ({
  lspApi: {
    onDiagnostics: (receive: typeof host.diagnostics) => {
      host.diagnostics = receive
      return host.stop
    }
  }
}))
vi.mock('@/lib/desktop-capabilities-api', () => ({
  desktopCapabilitiesApi: {
    onQuickTerminalHotkey: async (receive: () => void) => {
      host.hotkey = receive
      return host.stop
    }
  }
}))
vi.mock('@/hooks/use-editor-lsp', () => ({
  boundEditors: new Map([
    ['/root/a.rs', { root: '/root', language: 'rust', binding: { editor: 'mine' } }],
    ['/other/b.rs', { root: '/other', language: 'rust', binding: { editor: 'foreign' } }]
  ]),
  checkoutRoot: (_: unknown, path: string) => (path.startsWith('/root/') ? '/root' : undefined)
}))

const session = { pluginId: 'example.test', viewId: 'main', sessionId: 's', generation: 'g' }
let received: HostEventPayload[]
async function subscribe() {
  received = []
  const controller = createHostGatewaySessionController(session, (event) => received.push(event), {
    isDesktop: () => false
  })
  const topics = ['terminal.*', 'lsp.*', 'shortcuts.*']
  expect(await controller.handle('host.subscribe', { topics })).toMatchObject({ success: true })
  return controller
}

beforeEach(() => {
  vi.clearAllMocks()
  host.desktop = false
  host.hotkey = undefined
  useProjectStore.setState({ projects: [], activeProjectId: '' })
  useProjectStore.getState().addProject('example', 'blue', '/root')
})

it('delivers host events with ids only and stops listening on dispose', async () => {
  const controller = await subscribe()
  host.finished?.('t1', 1, 12_000)
  host.notify?.('t1', 'private title', 'private body')
  // One at a time: vitest hands the real module to concurrent imports of a mocked one.
  for (const editor of ['foreign', 'gone', 'mine']) {
    host.diagnostics?.({ editor, version: 1 })
    await vi.dynamicImportSettled()
  }
  await vi.waitFor(() => expect(received).toHaveLength(3))
  expect(received.map(({ topic, payload }) => [topic, payload])).toEqual([
    ['terminal.longCommandFinished', { terminalId: 't1', exitCode: 1, durationMs: 12_000 }],
    ['terminal.notify', { terminalId: 't1' }],
    ['lsp.diagnostics', { path: '/root/a.rs', language: 'rust' }]
  ])
  expect(JSON.stringify(received)).not.toContain('private')
  expect(host.hotkey).toBeUndefined()
  controller.dispose()
  expect(host.stop).toHaveBeenCalledTimes(3)
})

it('delivers the global hotkey on the desktop and releases a listener that arrives late', async () => {
  host.desktop = true
  const controller = await subscribe()
  host.hotkey?.()
  expect(received).toMatchObject([{ topic: 'shortcuts.quickTerminal', payload: {} }])
  await vi.waitFor(() => expect(host.hotkey).toBeDefined())
  controller.dispose()
  await vi.waitFor(() => expect(host.stop).toHaveBeenCalledTimes(4))

  host.stop.mockClear()
  const late = await subscribe()
  late.dispose()
  await vi.waitFor(() => expect(host.stop).toHaveBeenCalledTimes(4))
})
