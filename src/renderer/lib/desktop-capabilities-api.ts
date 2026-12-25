import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { disable, enable, isEnabled } from '@tauri-apps/plugin-autostart'
import { isTauriContext } from './tauri-runtime'

export interface DesktopCapabilityState {
  agentSleepPrevention: boolean
  agentSleepSupported: boolean
  quickTerminalGlobalHotkey: string | null
}

function requireDesktop(): void {
  if (!isTauriContext()) throw new Error('Desktop-only capability')
}

export const desktopCapabilitiesApi = {
  onQuickTerminalHotkey(handler: () => void): Promise<() => void> {
    requireDesktop()
    return listen('quick-terminal:global-hotkey', handler)
  },
  async state(): Promise<DesktopCapabilityState> {
    requireDesktop()
    return invoke<DesktopCapabilityState>('desktop_capabilities_state')
  },
  async autostartEnabled(): Promise<boolean> {
    requireDesktop()
    // Development builds do not load the plugin.
    return import.meta.env.DEV ? false : isEnabled()
  },
  async setAutostart(enabled: boolean): Promise<boolean> {
    requireDesktop()
    if (import.meta.env.DEV) throw new Error('Login start is disabled in development builds')
    if (enabled) await enable()
    else await disable()
    return isEnabled()
  },
  async setAgentSleepPrevention(active: boolean): Promise<DesktopCapabilityState> {
    requireDesktop()
    return invoke<DesktopCapabilityState>('set_agent_sleep_prevention', { active })
  },
  async setQuickTerminalHotkey(shortcut: string | null): Promise<DesktopCapabilityState> {
    requireDesktop()
    return invoke<DesktopCapabilityState>('set_quick_terminal_global_hotkey', { shortcut })
  }
}
