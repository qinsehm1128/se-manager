import { Trash2 } from 'lucide-react'
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { useTranslation } from 'react-i18next'
import { ConfirmDialog } from '@/components/ConfirmDialog'
import { Button } from '@/components/ui/button'
import { useUpdateAppSettings } from '@/hooks/use-app-settings'
import { useEffectiveColorThemeId } from '@/hooks/use-color-theme'
import { logFrontendError } from '@/lib/log-api'
import {
  applyColorTheme,
  deleteCustomColorTheme,
  getColorThemeDefinition,
  getCustomColorThemes,
  getPickerApplySettings,
  importColorThemeFile,
  subscribeCustomColorThemes,
  type ThemePickerRow,
  themePickerRows
} from '@/lib/themes'
import { cn } from '@/lib/utils'
import { DEFAULT_APP_SETTINGS } from '@/types/settings'
import { SettingsGroup, SettingsRow } from './SettingsGroup'

const DEFAULT_THEME = {
  colorTheme: DEFAULT_APP_SETTINGS.colorTheme,
  appearanceMode: DEFAULT_APP_SETTINGS.appearanceMode
}

/** Every theme as a card: hover or focus previews it, a click keeps it. */
export function ThemeLibrary(): React.JSX.Element {
  const { t } = useTranslation('shell')
  const { t: tSettings } = useTranslation('settings')
  const appliedId = useEffectiveColorThemeId()
  const updateSettings = useUpdateAppSettings()
  const customThemes = useSyncExternalStore(
    subscribeCustomColorThemes,
    getCustomColorThemes,
    getCustomColorThemes
  )
  const [error, setError] = useState<string | null>(null)
  const [deleting, setDeleting] = useState<ThemePickerRow | null>(null)
  const fileInput = useRef<HTMLInputElement>(null)
  const previewing = useRef(false)
  const applied = useRef(appliedId)
  applied.current = appliedId

  const preview = (themeId: string): void => {
    previewing.current = true
    applyColorTheme(themeId)
  }
  const restore = useCallback((): void => {
    if (!previewing.current) return
    previewing.current = false
    applyColorTheme(applied.current)
  }, [])
  // Leaving the page by keyboard fires no mouseleave.
  useEffect(() => restore, [restore])

  const keep = (themeId: string): void => {
    previewing.current = false
    void updateSettings(getPickerApplySettings(themeId))
  }

  const importFile = async (file: File): Promise<void> => {
    const result = await importColorThemeFile(file)
    setError(result.ok ? null : result.error.message)
    if (result.ok) keep(result.theme.id)
  }

  const confirmDelete = async (): Promise<void> => {
    if (!deleting) return
    const { themeId } = deleting
    setDeleting(null)
    try {
      await deleteCustomColorTheme(themeId)
      if (themeId === applied.current) await updateSettings(DEFAULT_THEME)
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause))
      void logFrontendError({
        level: 'warn',
        source: 'themes.delete',
        message: 'deleting a custom theme failed'
      })
    }
  }

  const label = (row: ThemePickerRow): string =>
    row.source === 'bundled' && row.variant === 'light'
      ? t('themes.lightVariant', { name: row.label.replace(/ Light$/, '') })
      : row.label

  return (
    <SettingsGroup>
      <SettingsRow
        label={tSettings('appearance.theme')}
        onReset={
          appliedId === DEFAULT_THEME.colorTheme
            ? undefined
            : () => void updateSettings(DEFAULT_THEME)
        }
      >
        <Button
          variant="outline"
          size="sm"
          title={t('themes.import')}
          onClick={() => fileInput.current?.click()}
        >
          {tSettings('appearance.importTheme')}
        </Button>
        <input
          ref={fileInput}
          type="file"
          className="hidden"
          aria-label={t('themes.import')}
          onChange={(event) => {
            const file = event.target.files?.[0]
            // Picking the same file again fires no change event otherwise.
            event.target.value = ''
            if (file) void importFile(file)
          }}
        />
      </SettingsRow>
      {error && (
        <p role="alert" className="px-4 py-2 text-xs text-destructive">
          {error}
        </p>
      )}
      <ul
        aria-label={t('themes.listAria')}
        className="grid grid-cols-2 gap-2 p-3 sm:grid-cols-3"
        onMouseLeave={restore}
        onBlur={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget)) restore()
        }}
      >
        {themePickerRows(customThemes).map((row) => {
          const { palette } = getColorThemeDefinition(row.themeId).dark
          const selected = row.themeId === appliedId
          return (
            <li key={row.themeId} className="group relative">
              <button
                type="button"
                aria-pressed={selected}
                onMouseEnter={() => preview(row.themeId)}
                onFocus={() => preview(row.themeId)}
                onClick={() => keep(row.themeId)}
                style={{ backgroundColor: palette.neutral, color: palette.ink }}
                className={cn(
                  'flex h-14 w-full flex-col justify-between rounded-md border border-border/70 p-2 text-left text-xs outline-none focus-visible:ring-2 focus-visible:ring-ring',
                  selected && 'ring-2 ring-primary'
                )}
              >
                <span className="w-full truncate pr-5 font-medium">{label(row)}</span>
                <span className="flex gap-1" aria-hidden="true">
                  {(['primary', 'accent', 'success', 'warning', 'error'] as const).map((key) => (
                    <span
                      key={key}
                      className="size-2 rounded-full"
                      style={{ backgroundColor: palette[key] }}
                    />
                  ))}
                </span>
              </button>
              {row.source === 'custom' && (
                <button
                  type="button"
                  aria-label={t('themes.delete', { name: row.label })}
                  title={t('themes.delete', { name: row.label })}
                  onClick={() => setDeleting(row)}
                  style={{ color: palette.ink }}
                  className="absolute right-1 top-1 flex size-6 items-center justify-center rounded opacity-70 outline-none hover:opacity-100 focus-visible:ring-2 focus-visible:ring-ring"
                >
                  <Trash2 size={12} aria-hidden="true" />
                </button>
              )}
            </li>
          )
        })}
      </ul>
      <ConfirmDialog
        isOpen={deleting !== null}
        variant="danger"
        title={t('themes.deleteTitle', { name: deleting?.label ?? '' })}
        message={t('themes.deleteMessage')}
        confirmLabel={t('themes.deleteConfirm')}
        onConfirm={() => void confirmDelete()}
        onCancel={() => setDeleting(null)}
      />
    </SettingsGroup>
  )
}
