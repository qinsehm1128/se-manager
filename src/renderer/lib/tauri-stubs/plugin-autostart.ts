import { tauriUnavailable } from './unavailable'

export async function isEnabled(): Promise<boolean> {
  return false
}

export async function enable(): Promise<never> {
  return tauriUnavailable('autostart.enable')
}

export async function disable(): Promise<never> {
  return tauriUnavailable('autostart.disable')
}
