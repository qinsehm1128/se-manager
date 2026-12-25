import { useTranslation } from 'react-i18next'
import { useShallow } from 'zustand/shallow'
import { SettingsGroup, SettingsRow } from '@/components/settings/SettingsGroup'
import { Switch } from '@/components/ui/switch'
import { syncDockBadge } from '@/hooks/use-attention-bridge'
import { isTauriContext } from '@/lib/tauri-runtime'
import {
  DEFAULT_ATTENTION_SOUND_PREFS,
  selectUnreadAttentionCount,
  useAttentionStore
} from '@/stores/attention-store'

function resetTo<T>(value: T, fallback: T, apply: (fallback: T) => void): (() => void) | undefined {
  return value === fallback ? undefined : () => apply(fallback)
}

/**
 * Sound and Dock badge preferences backed by `useAttentionStore.soundPrefs`.
 */
export function AttentionNotificationsSettings(): React.JSX.Element {
  const { t } = useTranslation('settings')
  const { soundPrefs, updateSoundPrefs } = useAttentionStore(
    useShallow((state) => ({
      soundPrefs: state.soundPrefs,
      updateSoundPrefs: state.updateSoundPrefs
    }))
  )
  const isDesktop = isTauriContext()

  const handleSoundEnabledChange = (checked: boolean): void => {
    updateSoundPrefs({ enabled: checked })
  }

  const handlePlayWhenViewingChange = (checked: boolean): void => {
    updateSoundPrefs({ playWhenViewing: checked })
  }

  const handleDockBadgeChange = (checked: boolean): void => {
    updateSoundPrefs({ dockBadgeEnabled: checked })
    const { items, mutedScopeIds } = useAttentionStore.getState()
    const unreadCount = selectUnreadAttentionCount(items, mutedScopeIds)
    void syncDockBadge(unreadCount, checked)
  }

  return (
    <SettingsGroup title={t('behavior.notifications')} id="attention-notifications">
      <SettingsRow
        label={t('behavior.attentionSoundEnabled')}
        onReset={resetTo(
          soundPrefs.enabled,
          DEFAULT_ATTENTION_SOUND_PREFS.enabled,
          handleSoundEnabledChange
        )}
        htmlFor="attention-sound-enabled-switch"
      >
        <Switch
          id="attention-sound-enabled-switch"
          checked={soundPrefs.enabled}
          aria-label={t('behavior.attentionSoundEnabled')}
          onCheckedChange={handleSoundEnabledChange}
        />
      </SettingsRow>

      <SettingsRow
        label={t('behavior.attentionSoundWhenViewing')}
        onReset={
          soundPrefs.enabled
            ? resetTo(
                soundPrefs.playWhenViewing,
                DEFAULT_ATTENTION_SOUND_PREFS.playWhenViewing,
                handlePlayWhenViewingChange
              )
            : undefined
        }
        htmlFor="attention-sound-when-viewing-switch"
      >
        <Switch
          id="attention-sound-when-viewing-switch"
          checked={soundPrefs.playWhenViewing}
          disabled={!soundPrefs.enabled}
          aria-label={t('behavior.attentionSoundWhenViewing')}
          onCheckedChange={handlePlayWhenViewingChange}
        />
      </SettingsRow>

      <SettingsRow
        label={t('behavior.dockBadge')}
        onReset={
          isDesktop
            ? resetTo(
                soundPrefs.dockBadgeEnabled,
                DEFAULT_ATTENTION_SOUND_PREFS.dockBadgeEnabled,
                handleDockBadgeChange
              )
            : undefined
        }
        htmlFor="attention-dock-badge-switch"
      >
        <Switch
          id="attention-dock-badge-switch"
          checked={soundPrefs.dockBadgeEnabled}
          disabled={!isDesktop}
          aria-label={t('behavior.dockBadge')}
          onCheckedChange={handleDockBadgeChange}
        />
      </SettingsRow>
    </SettingsGroup>
  )
}
