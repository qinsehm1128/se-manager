/**
 * Opt-out for Se's shell integration, carried on every PTY spawn.
 *
 * The integration scripts are injected by the shared `se-pty` manager when it
 * starts a zsh / bash / fish shell. Two transports reach that manager, and each
 * learns the preference through the field it already admits:
 *
 *  - Desktop (Tauri) passes `SpawnOptions` through, so the merge is an ordinary
 *    environment entry: `env.SE_SHELL_INTEGRATION = '0'`. That is what this
 *    module writes, from the single `terminalApi.spawn` facade.
 *  - The browser and standalone transports narrow a spawn to a host-authorized
 *    intent that rejects `env`; `webShellIntent` and the quick terminal APIs
 *    carry the same preference as one `shellIntegration` boolean instead.
 *
 * Every desktop spawn entry (new terminal, split, restore, snapshot, agent tab,
 * restart, SSH) therefore agrees without each repeating the merge.
 *
 * Nothing is added when the setting is on: an on-by-default switch should not
 * change the payload of every spawn for no reason.
 */

import { useAppSettingsStore } from '@/stores/app-settings-store'

/** Environment variable the shared PTY manager consumes; `0` disables injection. */
export const SHELL_INTEGRATION_ENV_VAR = 'SE_SHELL_INTEGRATION'

/** `true` when the user has shell integration turned on (the default). */
export function isShellIntegrationEnabled(): boolean {
  return useAppSettingsStore.getState().settings.shellIntegration !== false
}

/**
 * Spawn options for a transport that passes `SpawnOptions` through (desktop).
 *
 * Returns the same object when integration is on. When off, returns a copy with
 * `env.SE_SHELL_INTEGRATION = '0'` merged over any caller-supplied `env`, so a
 * caller's own variable of the same name still loses to the explicit setting.
 */
export function withShellIntegrationEnv<T extends { env?: Record<string, string> }>(options: T): T {
  if (isShellIntegrationEnabled()) return options
  return { ...options, env: { ...options.env, [SHELL_INTEGRATION_ENV_VAR]: '0' } }
}
