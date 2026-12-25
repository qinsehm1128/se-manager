import { act, cleanup, render } from '@testing-library/react'
import { StrictMode } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { DEFAULT_APP_SETTINGS } from '@/types/settings'
import { DesktopQuickTerminalHotkey } from './DesktopQuickTerminalHotkey'
import { resetQuickTerminalStore } from './quick-terminal-store'
import { resetQuickWorkspaceStore, useQuickWorkspaceStore } from './quick-terminal-workspace-store'

const desktop = vi.hoisted(() => ({
  onQuickTerminalHotkey: vi.fn<(handler: () => void) => Promise<() => void>>(),
  setQuickTerminalHotkey: vi.fn(async () => ({}))
}))
const quick = vi.hoisted(() => ({ list: vi.fn(), create: vi.fn() }))
const persistence = vi.hoisted(() => ({
  read: vi.fn(),
  writeDebounced: vi.fn(async () => ({ success: true }))
}))
const isTauri = vi.hoisted(() => vi.fn(() => true))
const log = vi.hoisted(() => vi.fn(async () => undefined))
vi.mock('@/lib/desktop-capabilities-api', () => ({ desktopCapabilitiesApi: desktop }))
vi.mock('@/lib/tauri-runtime', () => ({ isTauriContext: isTauri }))
vi.mock('@/lib/log-api', () => ({ logFrontendError: log }))
vi.mock('@/lib/persistence-api', () => ({ persistenceApi: persistence }))
vi.mock('./quick-terminal-api', () => ({ quickTerminalApi: quick }))

const navigate = vi.fn(async (_path: string) => undefined)
const unlisten = vi.fn()
const settings = { ...DEFAULT_APP_SETTINGS, desktopQuickTerminalHotkey: 'Alt+Shift+T' }
const press = (): void => desktop.onQuickTerminalHotkey.mock.calls[0][0]()

async function mount(): Promise<void> {
  await act(async () => {
    render(
      <StrictMode>
        <DesktopQuickTerminalHotkey navigate={navigate} />
      </StrictMode>
    )
  })
}

beforeEach(() => {
  isTauri.mockReturnValue(true)
  desktop.onQuickTerminalHotkey.mockResolvedValue(unlisten)
  persistence.read.mockResolvedValue({ success: true, data: null })
  quick.list.mockResolvedValue({ success: true, data: [] })
  useAppSettingsStore.setState({ settings, isLoaded: true })
})
afterEach(() => {
  cleanup()
  resetQuickTerminalStore()
  resetQuickWorkspaceStore()
  useAppSettingsStore.setState({ settings: DEFAULT_APP_SETTINGS, isLoaded: false })
  vi.clearAllMocks()
})

describe('DesktopQuickTerminalHotkey', () => {
  it('waits for hydration and registers once, not again on recorder saves', async () => {
    useAppSettingsStore.setState({ isLoaded: false })
    await mount()
    expect(desktop.onQuickTerminalHotkey).toHaveBeenCalledTimes(1)
    expect(desktop.setQuickTerminalHotkey).not.toHaveBeenCalled()
    useAppSettingsStore.getState().setSettings(settings)
    useAppSettingsStore.getState().updateSetting('desktopQuickTerminalHotkey', 'Alt+Shift+Y')
    expect(desktop.setQuickTerminalHotkey).toHaveBeenCalledExactlyOnceWith('Alt+Shift+T')
    cleanup()
    expect(unlisten).toHaveBeenCalledTimes(1)
    press()
    expect(quick.list).not.toHaveBeenCalled()
  })

  it('opens the latest workspace from another page without adding or replacing PTYs', async () => {
    quick.list.mockResolvedValue({
      success: true,
      data: [{ id: 'recent', terminalIds: ['pty1', 'pty2'] }, { id: 'older' }]
    })
    const tabs = [
      { id: 'one', type: 'terminal', terminalId: 'pty1' },
      { id: 'two', type: 'terminal', terminalId: 'pty2' },
      { id: 'editor', type: 'editor', filePath: '/example' }
    ]
    persistence.read.mockResolvedValue({
      success: true,
      data: { tabs, activeTabId: 'editor', lastTerminalTabId: 'two' }
    })
    await mount()
    await act(async () => {
      press()
      press()
    })
    expect(desktop.setQuickTerminalHotkey).toHaveBeenCalledTimes(1)
    expect(quick.list).toHaveBeenCalledTimes(1)
    expect(navigate).toHaveBeenCalledExactlyOnceWith('/quick-terminals/recent')
    expect(quick.create).not.toHaveBeenCalled()
    expect(useQuickWorkspaceStore.getState().layouts.recent).toEqual({
      tabs,
      activeTabId: 'two',
      lastTerminalTabId: 'two'
    })
  })

  it('never treats a failed list as empty; retries and creates one workspace when empty', async () => {
    quick.list.mockResolvedValueOnce({ success: false, code: 'UNAVAILABLE' })
    quick.create.mockResolvedValue({ success: true, data: { id: 'created' } })
    await mount()
    await act(async () => press())
    expect(quick.create).not.toHaveBeenCalled()
    expect(navigate).not.toHaveBeenCalled()
    await act(async () => {
      press()
      press()
    })
    expect(quick.create).toHaveBeenCalledExactlyOnceWith({ target: { kind: 'workspace' } })
    expect(navigate).toHaveBeenCalledExactlyOnceWith('/quick-terminals/created')
  })

  it('logs startup conflicts without exposing the raw error or mutating settings', async () => {
    desktop.setQuickTerminalHotkey.mockRejectedValueOnce(new Error('private'))
    await mount()
    expect(log).toHaveBeenCalledWith(
      expect.objectContaining({ message: 'operation=register code=FAILED' })
    )
    expect(useAppSettingsStore.getState().settings).toEqual(settings)
  })

  it('does not register or listen outside Tauri', async () => {
    isTauri.mockReturnValue(false)
    await mount()
    expect(desktop.onQuickTerminalHotkey).not.toHaveBeenCalled()
    expect(desktop.setQuickTerminalHotkey).not.toHaveBeenCalled()
  })
})
