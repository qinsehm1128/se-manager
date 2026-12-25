import { persistenceApi } from '@/lib/api'
import { logFrontendError } from '@/lib/log-api'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { APP_SETTINGS_KEY } from '@/types/settings'

/** Keeps what a plugin changed, as the settings page does for the user's changes. */
export function saveSettings(): void {
  const { settings, isLoaded } = useAppSettingsStore.getState()
  // Before the stored settings arrive, these are only the defaults.
  if (!isLoaded) return
  void persistenceApi.writeDebounced(APP_SETTINGS_KEY, settings).then((result) => {
    if (!result.success)
      void logFrontendError({
        level: 'warn',
        source: 'plugin-settings',
        message: `Settings changed by a plugin were not saved code=${result.code}`
      })
  })
}
