import { useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  clampOpacity,
  MAX_OPACITY,
  removeBackground,
  saveBackground
} from '@/components/terminal/terminal-background'
import { useUpdateAppSetting } from '@/hooks/use-app-settings'
import { toast } from '@/hooks/use-toast'
import { logFrontendError } from '@/lib/log-api'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { DEFAULT_APP_SETTINGS } from '@/types/settings'
import { SettingsRow } from './SettingsGroup'

export function TerminalBackgroundSettings() {
  const { t } = useTranslation('settings')
  const current = useAppSettingsStore((state) => state.settings.terminalBackground)
  const opacity = useAppSettingsStore((state) =>
    clampOpacity(state.settings.terminalBackgroundOpacity)
  )
  const update = useUpdateAppSetting()
  const [busy, setBusy] = useState(false)
  const input = useRef<HTMLInputElement>(null)
  const change = async (file?: File) => {
    if (busy) return
    setBusy(true)
    try {
      if (file) {
        await update('terminalBackground', await saveBackground(file))
      } else {
        await removeBackground()
        await update('terminalBackground', null)
      }
    } catch {
      if (file) await update('terminalBackground', null)
      void logFrontendError({
        level: 'warn',
        source: 'terminal-background',
        message: file ? 'Image import failed' : 'Image removal failed'
      })
      toast({
        title: t(file ? 'appearance.backgroundError' : 'appearance.backgroundRemoveError'),
        variant: 'destructive'
      })
    } finally {
      setBusy(false)
    }
  }
  const clear = () => void change()
  return (
    <>
      <SettingsRow
        label={t('appearance.background')}
        htmlFor="terminal-background"
        onReset={current ? clear : undefined}
      >
        <input
          type="file"
          accept="image/png,image/jpeg,image/webp"
          ref={input}
          hidden
          aria-label={t('appearance.background')}
          onChange={(event) => {
            const file = event.currentTarget.files?.[0]
            event.currentTarget.value = ''
            if (file) void change(file)
          }}
        />
        <button
          type="button"
          id="terminal-background"
          disabled={busy}
          className="rounded-md border border-border px-2 py-1 text-xs hover:bg-secondary"
          onClick={() => input.current?.click()}
        >
          {t('appearance.chooseBackground')}
        </button>
        {current && (
          <button
            type="button"
            disabled={busy}
            className="ml-2 text-xs text-muted-foreground hover:text-foreground"
            onClick={clear}
          >
            {t('appearance.clearBackground')}
          </button>
        )}
      </SettingsRow>
      <SettingsRow
        label={t('appearance.backgroundOpacity')}
        htmlFor="terminal-background-opacity"
        onReset={
          opacity !== DEFAULT_APP_SETTINGS.terminalBackgroundOpacity
            ? () =>
                void update(
                  'terminalBackgroundOpacity',
                  DEFAULT_APP_SETTINGS.terminalBackgroundOpacity
                )
            : undefined
        }
      >
        <input
          id="terminal-background-opacity"
          type="range"
          min={0}
          max={MAX_OPACITY}
          value={opacity}
          disabled={!current}
          onChange={(event) => void update('terminalBackgroundOpacity', Number(event.target.value))}
        />
        <span className="ml-2 text-xs tabular-nums">{opacity}%</span>
      </SettingsRow>
    </>
  )
}
