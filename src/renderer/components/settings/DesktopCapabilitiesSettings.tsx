import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ShortcutRecorder } from '@/components/ShortcutRecorder'
import { SettingsGroup, SettingsRow } from '@/components/settings/SettingsGroup'
import { Switch } from '@/components/ui/switch'
import { useUpdateAppSetting } from '@/hooks/use-app-settings'
import { desktopCapabilitiesApi } from '@/lib/desktop-capabilities-api'
import { logFrontendError } from '@/lib/log-api'
import { isMac } from '@/lib/platform'
import { isTauriContext } from '@/lib/tauri-runtime'
import { useAppSettings } from '@/stores/app-settings-store'
import { useKeyboardShortcutsStore } from '@/stores/keyboard-shortcuts-store'
import { DEFAULT_APP_SETTINGS } from '@/types/settings'

const modifiers: Record<string, string> = {
  ctrl: 'Control',
  cmd: 'Super',
  alt: 'Alt',
  shift: 'Shift'
}

function toRecorderKey(shortcut: unknown): string {
  if (typeof shortcut !== 'string' || !shortcut) return ''
  return shortcut
    .toLowerCase()
    .split('+')
    .map((key) => {
      if (key === 'super' || key === 'command') return 'cmd'
      if (key === 'commandorcontrol' || key === 'cmdorctrl') return isMac ? 'cmd' : 'ctrl'
      if (key === 'control') return 'ctrl'
      if (key === 'option') return 'alt'
      return key.replace(/^(?:key|digit)([a-z0-9])$/, '$1')
    })
    .join('+')
}

function toTauriShortcut(shortcut: string): string | null {
  const parts = shortcut.split('+')
  const key = parts.pop()
  if (!key || !parts.length || !parts.every((part) => modifiers[part])) return null
  return [...parts.map((part) => modifiers[part]), key.length === 1 ? key.toUpperCase() : key].join(
    '+'
  )
}

export function DesktopCapabilitiesSettings(): React.JSX.Element | null {
  const { t } = useTranslation('settings')
  const settings = useAppSettings()
  const shortcuts = useKeyboardShortcutsStore((state) => state.shortcuts)
  const updateSetting = useUpdateAppSetting()
  const [autostart, setAutostart] = useState<boolean | null>(null)
  const [sleepSupported, setSleepSupported] = useState<boolean | null>(null)
  const [error, setError] = useState<string | null>(null)
  const hotkey =
    typeof settings.desktopQuickTerminalHotkey === 'string'
      ? settings.desktopQuickTerminalHotkey
      : ''

  const report = useCallback((reason: unknown): void => {
    const message = reason instanceof Error ? reason.message : String(reason)
    void logFrontendError({ level: 'warn', source: 'DesktopCapabilitiesSettings', message })
    setError(message)
  }, [])

  useEffect(() => {
    if (!isTauriContext()) return
    void desktopCapabilitiesApi.autostartEnabled().then(setAutostart).catch(report)
    void desktopCapabilitiesApi
      .state()
      .then((state) => setSleepSupported(state.agentSleepSupported))
      .catch(report)
  }, [report])

  if (!isTauriContext()) return null

  const toggleAutostart = async (enabled: boolean): Promise<void> => {
    setError(null)
    setAutostart(null)
    try {
      setAutostart(await desktopCapabilitiesApi.setAutostart(enabled))
    } catch (reason) {
      report(reason)
      await desktopCapabilitiesApi.autostartEnabled().then(setAutostart).catch(report)
    }
  }

  const toggleSleep = (enabled: boolean): void => {
    setError(null)
    void updateSetting('desktopPreventSleep', enabled).catch(report)
  }

  const updateHotkey = async (value: string): Promise<void> => {
    const shortcut = toTauriShortcut(value)
    if (value && !shortcut) {
      setError(t('desktop.quickTerminalHotkeyModifierRequired'))
      return
    }
    setError(null)
    try {
      await desktopCapabilitiesApi.setQuickTerminalHotkey(shortcut)
      await updateSetting('desktopQuickTerminalHotkey', shortcut ?? '')
    } catch (reason) {
      report(reason)
    }
  }
  const resetHotkey = (): void => void updateHotkey(DEFAULT_APP_SETTINGS.desktopQuickTerminalHotkey)

  return (
    <SettingsGroup title={t('desktop.title')}>
      <SettingsRow label={t('desktop.startAtLogin')}>
        <Switch
          checked={autostart ?? false}
          disabled={import.meta.env.DEV || autostart === null}
          aria-label={t('desktop.startAtLogin')}
          onCheckedChange={(value) => void toggleAutostart(value)}
        />
      </SettingsRow>
      <SettingsRow
        label={t('desktop.preventSleep')}
        hint={sleepSupported === false ? t('desktop.unsupported') : undefined}
        onReset={
          settings.desktopPreventSleep === DEFAULT_APP_SETTINGS.desktopPreventSleep
            ? undefined
            : () => toggleSleep(DEFAULT_APP_SETTINGS.desktopPreventSleep)
        }
      >
        <Switch
          checked={settings.desktopPreventSleep}
          disabled={!sleepSupported}
          aria-label={t('desktop.preventSleep')}
          onCheckedChange={toggleSleep}
        />
      </SettingsRow>
      <SettingsRow
        label={t('desktop.quickTerminalHotkey')}
        onReset={hotkey ? resetHotkey : undefined}
      >
        <ShortcutRecorder
          shortcut={{
            id: 'quickTerminalGlobalHotkey',
            label: t('desktop.quickTerminalHotkey'),
            description: '',
            defaultKey: toRecorderKey(hotkey)
          }}
          allShortcuts={shortcuts}
          onUpdate={(_id, value) => void updateHotkey(value)}
          onReset={resetHotkey}
          variant="inline"
        />
      </SettingsRow>
      {error ? (
        <div role="alert" className="px-4 py-2 text-xs text-destructive">
          {error}
        </div>
      ) : null}
    </SettingsGroup>
  )
}
