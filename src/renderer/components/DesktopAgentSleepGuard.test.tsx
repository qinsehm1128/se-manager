import { act, cleanup, render } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { useAcpStore } from '@/features/agent-session/stores/acp-store'
import { useAgentHookStateStore } from '@/stores/agent-hook-state-store'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { useTerminalStore } from '@/stores/terminal-store'
import { DesktopAgentSleepGuard } from './DesktopAgentSleepGuard'

const { desktop, state, set, log } = vi.hoisted(() => ({
  desktop: vi.fn(),
  state: vi.fn(),
  set: vi.fn(),
  log: vi.fn()
}))
vi.mock('@/lib/tauri-runtime', () => ({ isTauriContext: desktop }))
vi.mock('@/lib/desktop-capabilities-api', () => ({
  desktopCapabilitiesApi: { state, setAgentSleepPrevention: set }
}))
vi.mock('@/lib/log-api', () => ({ logFrontendError: log }))
vi.mock('@/features/agent-session/stores/acp-store', async () => ({
  useAcpStore: (await import('zustand')).create(() => ({ sessions: {} }))
}))
vi.mock('@/stores/terminal-store', async () => ({
  useTerminalStore: (await import('zustand')).create(() => ({ terminals: [] }))
}))

const flush = async (): Promise<void> => {
  await act(async () => {})
}
const enable = (enabled: boolean): void =>
  useAppSettingsStore.getState().updateSetting('desktopPreventSleep', enabled)
function turn(active: boolean): void {
  const sessions = active ? { abc: { activeTurn: true } } : {}
  useAcpStore.setState({
    sessions: sessions as ReturnType<typeof useAcpStore.getState>['sessions']
  })
}

describe('DesktopAgentSleepGuard', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    desktop.mockReturnValue(true)
    state.mockResolvedValue({ agentSleepSupported: true, agentSleepPrevention: false })
    set.mockResolvedValue({})
    turn(false)
    useAgentHookStateStore.getState().reset()
    useTerminalStore.setState({ terminals: [] })
    enable(true)
  })
  afterEach(() => {
    cleanup()
    vi.useRealTimers()
  })

  it('does not acquire at idle, follows turns and releases as soon as disabled', async () => {
    render(<DesktopAgentSleepGuard />)
    await flush()
    expect(set).not.toHaveBeenCalled()
    turn(true)
    await flush()
    turn(false)
    await flush()
    turn(true)
    await flush()
    enable(false)
    expect(set.mock.calls).toEqual([[true], [false], [true], [false]])
  })

  it('includes working terminal agents and busy hooks, not generic shell activity', async () => {
    render(<DesktopAgentSleepGuard />)
    await flush()
    useTerminalStore.setState({
      terminals: [{ agentState: 'working' }] as ReturnType<
        typeof useTerminalStore.getState
      >['terminals']
    })
    await flush()
    useAgentHookStateStore.setState({
      states: { t: { state: 'busy' } } as ReturnType<
        typeof useAgentHookStateStore.getState
      >['states']
    })
    useTerminalStore.setState({
      terminals: [{ hasActivity: true }] as ReturnType<
        typeof useTerminalStore.getState
      >['terminals']
    })
    expect(set.mock.calls).toEqual([[true]])
    useAgentHookStateStore.getState().reset()
    expect(set.mock.calls).toEqual([[true], [false]])
  })

  it('logs a failure and retries on the next notification even if still busy', async () => {
    set.mockRejectedValueOnce(new Error('no reply'))
    turn(true)
    render(<DesktopAgentSleepGuard />)
    await flush()
    expect(log).toHaveBeenCalledOnce()
    turn(true)
    await flush()
    expect(set.mock.calls).toEqual([[true], [true]])
  })

  it('serializes release behind a pending acquisition', async () => {
    let finish = (): void => {}
    set.mockReturnValueOnce(
      new Promise<void>((resolve) => {
        finish = resolve
      })
    )
    turn(true)
    render(<DesktopAgentSleepGuard />)
    await flush()
    enable(false)
    expect(set.mock.calls).toEqual([[true]])
    finish()
    await flush()
    expect(set.mock.calls).toEqual([[true], [false]])
  })

  it('drops a stale lease on reload, renews only during work and releases on pagehide', async () => {
    vi.useFakeTimers()
    state.mockResolvedValueOnce({ agentSleepSupported: true, agentSleepPrevention: true })
    render(<DesktopAgentSleepGuard />)
    await flush()
    turn(true)
    await vi.advanceTimersByTimeAsync(25000)
    window.dispatchEvent(new Event('pagehide'))
    expect(set.mock.calls).toEqual([[false], [true], [true], [false]])
  })

  it('never invokes outside Tauri or acquires on unsupported desktops', async () => {
    turn(true)
    desktop.mockReturnValue(false)
    render(<DesktopAgentSleepGuard />).unmount()
    expect(state).not.toHaveBeenCalled()
    desktop.mockReturnValue(true)
    state.mockResolvedValueOnce({ agentSleepSupported: false })
    render(<DesktopAgentSleepGuard />)
    await flush()
    turn(true)
    expect(set).not.toHaveBeenCalled()
  })
})
