import { useEffect } from 'react'
import { useAcpStore } from '@/features/agent-session/stores/acp-store'
import { desktopCapabilitiesApi } from '@/lib/desktop-capabilities-api'
import { logFrontendError } from '@/lib/log-api'
import { isTauriContext } from '@/lib/tauri-runtime'
import { useAgentHookStateStore } from '@/stores/agent-hook-state-store'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { useTerminalStore } from '@/stores/terminal-store'

function wantsLease(): boolean {
  return (
    useAppSettingsStore.getState().settings.desktopPreventSleep &&
    (Object.values(useAcpStore.getState().sessions).some((session) => session.activeTurn) ||
      Object.values(useAgentHookStateStore.getState().states).some(
        (hook) => hook.state === 'busy'
      ) ||
      useTerminalStore.getState().terminals.some((terminal) => terminal.agentState === 'working'))
  )
}

/** One owner, one in-flight request. The host expires an unrenewed lease after 120s. */
export function DesktopAgentSleepGuard(): null {
  useEffect(() => {
    if (!isTauriContext()) return
    let stopped = false
    let hidden = false
    let held: boolean | undefined
    let pending = false
    let dirty = false
    let supported = true

    const sync = async (renew = false): Promise<void> => {
      if (!supported) return
      if (pending) {
        dirty = true
        return
      }
      pending = true
      try {
        if (held === undefined) {
          // Reconcile an unexpired lease inherited from a previous renderer.
          const state = await desktopCapabilitiesApi.state()
          supported = state.agentSleepSupported
          if (!supported || stopped) return
          held = state.agentSleepPrevention
        }
        const next = !stopped && !hidden && wantsLease()
        if (held === next && !(renew && next)) return
        await desktopCapabilitiesApi.setAgentSleepPrevention(next)
        held = next
      } catch (error) {
        // A lost reply doesn't prove the native transition failed. Re-read it.
        held = undefined
        void logFrontendError({
          level: 'warn',
          source: 'DesktopAgentSleepGuard',
          message: `operation=agent_sleep_sync error=${String(error)}`
        })
      } finally {
        pending = false
        if (dirty) {
          dirty = false
          void sync()
        }
      }
    }

    const update = (): void => void sync()
    const onHide = (): void => {
      hidden = true
      update()
    }
    const onShow = (): void => {
      hidden = false
      update()
    }
    const unsubscribe = [
      useAppSettingsStore.subscribe(update),
      useAcpStore.subscribe(update),
      useAgentHookStateStore.subscribe(update),
      useTerminalStore.subscribe(update)
    ]
    window.addEventListener('pagehide', onHide)
    window.addEventListener('pageshow', onShow)
    const interval = window.setInterval(() => void sync(true), 25_000)
    update()
    return () => {
      stopped = true
      for (const dispose of unsubscribe) dispose()
      window.removeEventListener('pagehide', onHide)
      window.removeEventListener('pageshow', onShow)
      window.clearInterval(interval)
      if (held || pending) update()
    }
  }, [])
  return null
}
