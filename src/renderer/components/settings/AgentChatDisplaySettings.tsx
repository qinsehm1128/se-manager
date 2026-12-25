import { useTranslation } from 'react-i18next'
import { SettingsGroup, SettingsRow } from '@/components/settings/SettingsGroup'
import { Switch } from '@/components/ui/switch'
import { useUpdateAppSetting } from '@/hooks/use-app-settings'
import { useAcpCollapseWorkProcess } from '@/stores/app-settings-store'
import { DEFAULT_APP_SETTINGS } from '@/types/settings'

function resetTo<T>(value: T, fallback: T, apply: (fallback: T) => void): (() => void) | undefined {
  return value === fallback ? undefined : () => apply(fallback)
}

/**
 * Agent Chat display preferences (backed by AppSettings).
 */
export function AgentChatDisplaySettings(): React.JSX.Element {
  const { t } = useTranslation('settings')
  const collapseWorkProcess = useAcpCollapseWorkProcess()
  const updateSetting = useUpdateAppSetting()

  const handleCollapseWorkProcessChange = (checked: boolean): void => {
    void updateSetting('acpCollapseWorkProcess', checked)
  }

  return (
    <SettingsGroup title={t('aiAgents.chatDisplay')} id="agent-chat-display">
      <SettingsRow
        label={t('aiAgents.collapseWorkProcess')}
        onReset={resetTo(
          collapseWorkProcess,
          DEFAULT_APP_SETTINGS.acpCollapseWorkProcess,
          handleCollapseWorkProcessChange
        )}
        htmlFor="acp-collapse-work-process-switch"
      >
        <Switch
          id="acp-collapse-work-process-switch"
          checked={collapseWorkProcess}
          aria-label={t('aiAgents.collapseWorkProcess')}
          onCheckedChange={handleCollapseWorkProcessChange}
        />
      </SettingsRow>
    </SettingsGroup>
  )
}
