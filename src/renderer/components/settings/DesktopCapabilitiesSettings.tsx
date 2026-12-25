import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { SettingsGroup, SettingsRow } from '@/components/settings/SettingsGroup'
import { Switch } from '@/components/ui/switch'
import { useAcpStore } from '@/features/agent-session/stores/acp-store'
import { useUpdateAppSetting } from '@/hooks/use-app-settings'
import { desktopCapabilitiesApi } from '@/lib/desktop-capabilities-api'
import { isTauriContext } from '@/lib/tauri-runtime'
import { useAppSettings, useAppSettingsStore } from '@/stores/app-settings-store'
import { DEFAULT_APP_SETTINGS } from '@/types/settings'

/** Keeps the OS assertion aligned with all active ACP turns. */
export function DesktopAgentSleepGuard(): null {
  useEffect(() => {
    if (!isTauriContext()) return
    let last = false
    const sync = (): void => {
      const enabled = useAppSettingsStore.getState().settings.desktopPreventSleep
      const active =
        enabled &&
        Object.values(useAcpStore.getState().sessions).some((session) => session.activeTurn)
      if (active === last) return
      last = active
      void desktopCapabilitiesApi.setAgentSleepPrevention(active).catch(() => undefined)
    }
    sync()
    const unsubscribe = useAcpStore.subscribe(sync)
    return () => {
      unsubscribe()
      if (last) void desktopCapabilitiesApi.setAgentSleepPrevention(false).catch(() => undefined)
    }
  }, [])
  return null
}

export function DesktopCapabilitiesSettings(): React.JSX.Element {
  const { t } = useTranslation('settings')
  const settings = useAppSettings()
  const updateSetting = useUpdateAppSetting()
  const [autostart, setAutostart] = useState(false)
  const [sleep, setSleep] = useState(settings.desktopPreventSleep)
  const [hotkey, setHotkey] = useState('')
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    if (!isTauriContext()) return
    void Promise.all([desktopCapabilitiesApi.autostartEnabled(), desktopCapabilitiesApi.state()])
      .then(([login, state]) => {
        setAutostart(login)
        setSleep(state.agentSleepPrevention)
        const configured =
          settings.desktopQuickTerminalHotkey || state.quickTerminalGlobalHotkey || ''
        setHotkey(configured)
        if (configured && !state.quickTerminalGlobalHotkey) {
          void desktopCapabilitiesApi.setQuickTerminalHotkey(configured).catch(() => undefined)
        }
      })
      .catch((reason: unknown) =>
        setError(reason instanceof Error ? reason.message : String(reason))
      )
  }, [settings.desktopQuickTerminalHotkey])

  const toggleAutostart = async (enabled: boolean): Promise<void> => {
    try {
      setError(null)
      setAutostart(await desktopCapabilitiesApi.setAutostart(enabled))
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason))
      try {
        setAutostart(await desktopCapabilitiesApi.autostartEnabled())
      } catch {
        setAutostart(false)
      }
    }
  }

  const toggleSleep = async (enabled: boolean): Promise<void> => {
    try {
      setError(null)
      await updateSetting('desktopPreventSleep', enabled)
      const state = await desktopCapabilitiesApi.setAgentSleepPrevention(enabled)
      setSleep(state.agentSleepPrevention)
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason))
      await updateSetting('desktopPreventSleep', false)
      setSleep(false)
    }
  }

  const saveHotkey = async (): Promise<void> => {
    try {
      setError(null)
      const state = await desktopCapabilitiesApi.setQuickTerminalHotkey(hotkey.trim() || null)
      setHotkey(state.quickTerminalGlobalHotkey ?? '')
      await updateSetting('desktopQuickTerminalHotkey', state.quickTerminalGlobalHotkey ?? '')
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason))
    }
  }

  const resetSleep =
    sleep === DEFAULT_APP_SETTINGS.desktopPreventSleep
      ? undefined
      : () => void toggleSleep(DEFAULT_APP_SETTINGS.desktopPreventSleep)

  return (
    <SettingsGroup title={t('desktop.title')}>
      <SettingsRow label={t('desktop.startAtLogin')} hint={t('desktop.startAtLoginHint')}>
        <Switch
          checked={autostart}
          disabled={!isTauriContext()}
          aria-label={t('desktop.startAtLogin')}
          onCheckedChange={(value) => void toggleAutostart(value)}
        />
      </SettingsRow>
      <SettingsRow
        label={t('desktop.preventSleep')}
        hint={t('desktop.preventSleepHint')}
        onReset={resetSleep}
      >
        <Switch
          checked={sleep}
          disabled={!isTauriContext()}
          aria-label={t('desktop.preventSleep')}
          onCheckedChange={(value) => void toggleSleep(value)}
        />
      </SettingsRow>
      <SettingsRow
        label={t('desktop.quickTerminalHotkey')}
        hint={t('desktop.quickTerminalHotkeyHint')}
      >
        <div className="flex items-center gap-2">
          <input
            className="h-8 w-40 rounded-md border border-input bg-secondary/35 px-2 text-xs"
            value={hotkey}
            disabled={!isTauriContext()}
            placeholder="CommandOrControl+Alt+T"
            role="combobox"
            aria-label={t('desktop.quickTerminalHotkey')}
            onChange={(event) => setHotkey(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter') void saveHotkey()
            }}
          />
          <button
            type="button"
            className="text-xs text-primary"
            disabled={!isTauriContext()}
            onClick={() => void saveHotkey()}
          >
            {t('desktop.save')}
          </button>
          <button
            type="button"
            className="text-xs text-muted-foreground"
            disabled={!isTauriContext() || !hotkey}
            onClick={() => {
              setHotkey('')
              void desktopCapabilitiesApi
                .setQuickTerminalHotkey(null)
                .then(() => updateSetting('desktopQuickTerminalHotkey', ''))
                .catch((reason) =>
                  setError(reason instanceof Error ? reason.message : String(reason))
                )
            }}
          >
            {t('desktop.clear')}
          </button>
        </div>
      </SettingsRow>
      {error ? (
        <div role="alert" className="px-4 py-2 text-xs text-destructive">
          {error}
        </div>
      ) : null}
    </SettingsGroup>
  )
}
