import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Switch } from '@/components/ui/switch'
import { lspApi, type ServerStatus } from '@/lib/lsp-api'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { DEFAULT_APP_SETTINGS } from '@/types/settings'
import { SettingsGroup, SettingsRow } from './SettingsGroup'

const labels: Record<string, string> = {
  typescript: 'TypeScript',
  javascript: 'JavaScript',
  rust: 'Rust',
  python: 'Python',
  go: 'Go',
  json: 'JSON',
  css: 'CSS',
  html: 'HTML'
}

export function LanguageServers({ onChange }: { onChange: (enabled: boolean) => void }) {
  const enabled = useAppSettingsStore((state) => state.settings.languageServers)
  const { t } = useTranslation('settings')
  const [statuses, setStatuses] = useState<ServerStatus[]>([])
  useEffect(() => {
    let closed = false
    void lspApi.status().then((result) => {
      if (!closed && result) setStatuses(result)
    })
    return () => {
      closed = true
    }
  }, [])
  const initial = DEFAULT_APP_SETTINGS.languageServers
  return (
    <SettingsGroup>
      <SettingsRow
        label={t('behavior.languageServers')}
        htmlFor="language-servers"
        onReset={enabled === initial ? undefined : () => onChange(initial)}
      >
        <Switch
          id="language-servers"
          aria-label={t('behavior.languageServers')}
          checked={enabled}
          onCheckedChange={onChange}
        />
      </SettingsRow>
      {statuses.map(({ language, server, installed }) => (
        <SettingsRow key={language} label={labels[language] ?? language}>
          <span className="text-xs text-muted-foreground" title={server}>
            {t(installed ? 'behavior.serverInstalled' : 'behavior.serverMissing')}
          </span>
        </SettingsRow>
      ))}
    </SettingsGroup>
  )
}
