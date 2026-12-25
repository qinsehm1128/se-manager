import { isShellIntegrationEnabled } from './shell-integration-env'

/** Remote and quick PTY requests never take a caller-provided environment. */
export function withShellIntegrationFlag<T extends object>(options: T): T {
  return isShellIntegrationEnabled() === false ? { ...options, shellIntegration: false } : options
}
