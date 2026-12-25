import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { desktopCapabilitiesApi } from '@/lib/desktop-capabilities-api'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { DEFAULT_APP_SETTINGS } from '@/types/settings'
import { DesktopCapabilitiesSettings } from './DesktopCapabilitiesSettings'

const { desktop, invoke, login, enable, disable, update, log } = vi.hoisted(() => ({
  desktop: vi.fn(),
  invoke: vi.fn(),
  login: vi.fn(),
  enable: vi.fn(),
  disable: vi.fn(),
  update: vi.fn(),
  log: vi.fn()
}))
vi.mock('@/lib/tauri-runtime', () => ({ isTauriContext: desktop }))
vi.mock('@tauri-apps/api/core', () => ({ invoke }))
vi.mock('@tauri-apps/plugin-autostart', () => ({ isEnabled: login, enable, disable }))
vi.mock('@/lib/log-api', () => ({ logFrontendError: log }))
vi.mock('@/hooks/use-app-settings', () => ({ useUpdateAppSetting: () => update }))
vi.mock('@/lib/shortcut-capture', () => ({
  beginShortcutCapture: vi.fn(),
  endShortcutCapture: vi.fn()
}))
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }))

describe('DesktopCapabilitiesSettings', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    desktop.mockReturnValue(true)
    login.mockResolvedValue(true)
    invoke.mockResolvedValue({ agentSleepSupported: true, agentSleepPrevention: false })
    update.mockImplementation(async (key, value) =>
      useAppSettingsStore.getState().updateSetting(key, value)
    )
    useAppSettingsStore.getState().setSettings({ ...DEFAULT_APP_SETTINGS })
  })
  afterEach(() => vi.unstubAllEnvs())

  it('shows the preference even while idle and never acquires a lease itself', async () => {
    useAppSettingsStore.getState().updateSetting('desktopPreventSleep', true)
    render(<DesktopCapabilitiesSettings />)
    const sleep = screen.getByRole('switch', { name: 'desktop.preventSleep' })
    await waitFor(() => expect(sleep).toBeEnabled())
    expect(sleep).toBeChecked()
    fireEvent.click(sleep)
    expect(update).toHaveBeenCalledWith('desktopPreventSleep', false)
    fireEvent.click(sleep)
    expect(update).toHaveBeenCalledWith('desktopPreventSleep', true)
    expect(invoke.mock.calls).toEqual([['desktop_capabilities_state']])
    const startup = screen.getByRole('switch', { name: 'desktop.startAtLogin' })
    expect(startup).not.toBeChecked()
    expect(startup).toBeDisabled()
    expect(login).not.toHaveBeenCalled()
    await expect(desktopCapabilitiesApi.setAutostart(true)).rejects.toThrow('development')
    expect(enable).not.toHaveBeenCalled()
    expect(disable).not.toHaveBeenCalled()
  })

  it('shows what the system says about login start in a release build', async () => {
    vi.stubEnv('DEV', false)
    render(<DesktopCapabilitiesSettings />)
    const startup = screen.getByRole('switch', { name: 'desktop.startAtLogin' })
    await waitFor(() => expect(startup).toBeChecked())
    login.mockResolvedValue(false)
    fireEvent.click(startup)
    await waitFor(() => expect(disable).toHaveBeenCalledOnce())
    await waitFor(() => expect(startup).not.toBeChecked())
  })

  it('does not hide unsupported sleep behind an autostart error', async () => {
    vi.stubEnv('DEV', false)
    login.mockRejectedValueOnce(new Error('login error'))
    invoke.mockResolvedValueOnce({ agentSleepSupported: false })
    render(<DesktopCapabilitiesSettings />)
    expect(await screen.findByText('desktop.unsupported')).toBeInTheDocument()
    expect(screen.getByRole('switch', { name: 'desktop.preventSleep' })).toBeDisabled()
    expect(log).toHaveBeenCalledOnce()
  })

  it('records physical modifiers, refuses single keys, and resets through the row', async () => {
    render(<DesktopCapabilitiesSettings />)
    const record = screen.getByRole('button', { name: 'shortcuts.recordAria' })
    fireEvent.click(record)
    fireEvent.keyDown(window, { key: 'j', code: 'KeyJ' })
    expect(await screen.findByRole('alert')).toHaveTextContent(
      'desktop.quickTerminalHotkeyModifierRequired'
    )
    expect(invoke).toHaveBeenCalledOnce()
    fireEvent.click(record)
    fireEvent.keyDown(window, {
      key: 'j',
      code: 'KeyJ',
      ctrlKey: true,
      altKey: true,
      shiftKey: true
    })
    await waitFor(() =>
      expect(update).toHaveBeenCalledWith('desktopQuickTerminalHotkey', 'Control+Shift+Alt+J')
    )
    expect(invoke).toHaveBeenCalledWith('set_quick_terminal_global_hotkey', {
      shortcut: 'Control+Shift+Alt+J'
    })
    fireEvent.click(
      screen.getByRole('button', { name: 'actions.reset desktop.quickTerminalHotkey' })
    )
    await waitFor(() => expect(update).toHaveBeenCalledWith('desktopQuickTerminalHotkey', ''))
    expect(invoke).toHaveBeenLastCalledWith('set_quick_terminal_global_hotkey', { shortcut: null })
  })

  it('hides the group and blocks direct calls in a browser', async () => {
    desktop.mockReturnValue(false)
    expect(render(<DesktopCapabilitiesSettings />).container).toBeEmptyDOMElement()
    await expect(desktopCapabilitiesApi.autostartEnabled()).rejects.toThrow('Desktop-only')
    await expect(desktopCapabilitiesApi.setAgentSleepPrevention(true)).rejects.toThrow(
      'Desktop-only'
    )
    await expect(desktopCapabilitiesApi.setQuickTerminalHotkey('Alt+J')).rejects.toThrow(
      'Desktop-only'
    )
    expect(login).not.toHaveBeenCalled()
    expect(invoke).not.toHaveBeenCalled()
  })

  it('tolerates a non-string persisted hotkey without crashing', async () => {
    useAppSettingsStore.setState({
      settings: {
        ...DEFAULT_APP_SETTINGS,
        desktopQuickTerminalHotkey: 123 as unknown as string
      },
      isLoaded: true
    })

    render(<DesktopCapabilitiesSettings />)
    expect(screen.getByText('desktop.quickTerminalHotkey')).toBeInTheDocument()
  })
})
