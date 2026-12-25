import type { IpcResult, SpawnedTerminal } from '@shared/types/ipc.types'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { DEFAULT_APP_SETTINGS } from '@/types/settings'

const mocks = vi.hoisted(() => ({
  spawn: vi.fn(),
  recordHost: vi.fn(),
  clear: vi.fn(),
  isTauri: { current: true as boolean }
}))

vi.mock('./tauri-runtime', () => ({ isTauriContext: () => mocks.isTauri.current }))
vi.mock('./local-terminal-spawns', () => ({
  trackLocalTerminalSpawn: (run: () => unknown) => run()
}))
vi.mock('@/stores/screen-observation-store', () => ({
  useScreenObservationStore: {
    getState: () => ({ recordHost: mocks.recordHost, clear: mocks.clear })
  }
}))
vi.mock('./tauri-terminal-api', () => ({
  createTauriTerminalApi: () => ({
    spawn: mocks.spawn,
    attach: vi.fn(),
    resume: vi.fn(),
    terminate: vi.fn()
  }),
  addRendererRef: vi.fn(),
  removeRendererRef: vi.fn(),
  setTerminalProtected: vi.fn()
}))
vi.mock('./web-terminal-api', () => ({
  createWebTerminalApi: () => ({
    spawn: mocks.spawn,
    attach: vi.fn(),
    resume: vi.fn(),
    terminate: vi.fn()
  }),
  webTerminalInternals: {}
}))

import { useAppSettingsStore } from '@/stores/app-settings-store'
import { SHELL_INTEGRATION_ENV_VAR, withShellIntegrationEnv } from './shell-integration-env'
import { terminalApi } from './terminal-api'

const SPAWNED: SpawnedTerminal = {
  id: 'pty-1',
  shell: '/bin/zsh',
  cwd: '/project',
  pid: 42,
  cols: 80,
  rows: 24,
  claim: 'issued-claim'
}

describe('shell integration opt-out on spawn', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    mocks.isTauri.current = true
    mocks.spawn.mockResolvedValue({ success: true, data: SPAWNED } as IpcResult<SpawnedTerminal>)
    useAppSettingsStore.setState({ settings: { ...DEFAULT_APP_SETTINGS }, isLoaded: true })
  })

  it('is on by default', () => {
    expect(DEFAULT_APP_SETTINGS.shellIntegration).toBe(true)
  })

  it('adds no variable while the setting is on', () => {
    const options = { cwd: '/project', env: { PATH: '/usr/bin' } }
    expect(withShellIntegrationEnv(options)).toBe(options)
  })

  it('passes the original options through untouched while on', async () => {
    const options = { cwd: '/project' }
    await terminalApi.spawn(options)
    expect(mocks.spawn).toHaveBeenCalledWith(options)
  })

  it('writes SE_SHELL_INTEGRATION=0 when turned off', async () => {
    useAppSettingsStore.getState().updateSetting('shellIntegration', false)
    await terminalApi.spawn({ cwd: '/project' })
    expect(mocks.spawn).toHaveBeenCalledWith({
      cwd: '/project',
      env: { [SHELL_INTEGRATION_ENV_VAR]: '0' }
    })
  })

  it('keeps caller env and lets the explicit setting win the one key', () => {
    useAppSettingsStore.getState().updateSetting('shellIntegration', false)
    const merged = withShellIntegrationEnv({
      cwd: '/project',
      env: { PATH: '/usr/bin', [SHELL_INTEGRATION_ENV_VAR]: '1' }
    })
    expect(merged).toEqual({
      cwd: '/project',
      env: { PATH: '/usr/bin', [SHELL_INTEGRATION_ENV_VAR]: '0' }
    })
  })

  it('does not mutate the caller options object', () => {
    useAppSettingsStore.getState().updateSetting('shellIntegration', false)
    const env = { PATH: '/usr/bin' }
    const options = { cwd: '/project', env }
    withShellIntegrationEnv(options)
    expect(options.env).toBe(env)
    expect(env).toEqual({ PATH: '/usr/bin' })
  })

  it('passes the browser spawn through untouched, even when off', async () => {
    // The web transport narrows the spawn to a host-authorized intent in
    // `webShellIntent`, which already carries the preference as a boolean. The
    // facade must not add `env` here: that intent rejects it.
    mocks.isTauri.current = false
    useAppSettingsStore.getState().updateSetting('shellIntegration', false)
    const options = { conversationId: 'c1', cwdSource: 'workspace' as const }
    await terminalApi.spawn(options as never)
    expect(mocks.spawn).toHaveBeenCalledWith(options)
    expect(mocks.spawn.mock.calls[0][0]).not.toHaveProperty('env')
  })

  it('passes the browser spawn through untouched while on', async () => {
    mocks.isTauri.current = false
    const options = { conversationId: 'c1', cwdSource: 'workspace' as const }
    await terminalApi.spawn(options as never)
    expect(mocks.spawn).toHaveBeenCalledWith(options)
  })

  it('still records the host observation after a successful spawn', async () => {
    await terminalApi.spawn({ cwd: '/project' })
    expect(mocks.recordHost).toHaveBeenCalledWith('pty-1', SPAWNED)
  })

  it('returns the failure unchanged when the spawn is rejected', async () => {
    mocks.spawn.mockResolvedValue({
      success: false,
      error: 'Invalid working directory',
      code: 'SPAWN_FAILED'
    })
    useAppSettingsStore.getState().updateSetting('shellIntegration', false)
    const result = await terminalApi.spawn({ cwd: '/missing' })
    expect(result.success).toBe(false)
    expect(mocks.recordHost).not.toHaveBeenCalled()
  })
})
