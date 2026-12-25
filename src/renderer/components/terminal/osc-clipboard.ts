import type { Terminal } from '@xterm/xterm'
import { clipboardApi } from '@/lib/api'
import { logFrontendError } from '@/lib/log-api'
import { useAppSettingsStore } from '@/stores/app-settings-store'

const MAX_BYTES = 64 * 1024

function warn() {
  void logFrontendError({
    level: 'warn',
    source: 'terminal-osc52',
    message: 'Clipboard write rejected'
  })
}

// Use xterm's streaming parser (including its unterminated payload limit). Consume even
// queries and unsupported selections, so no other handler can answer a clipboard read.
export function installOscClipboard(terminal: Terminal, canWrite: () => boolean) {
  return terminal.parser?.registerOscHandler?.(52, (payload) => {
    if (useAppSettingsStore.getState().settings.allowOsc52 !== true || !canWrite()) return true
    if (payload.length > 4 * Math.ceil(MAX_BYTES / 3) + 2) {
      warn()
      return true
    }
    const match = /^(?:c)?;([A-Za-z0-9+/]+={0,2})$/.exec(payload)
    if (!match) return true
    try {
      const bytes = atob(match[1])
      if (bytes.length > MAX_BYTES) {
        warn()
        return true
      }
      const text = new TextDecoder('utf-8', { fatal: true }).decode(
        Uint8Array.from(bytes, (c) => c.charCodeAt(0))
      )
      void clipboardApi.writeText(text).then((result) => {
        if (!result.success) warn()
      }, warn)
    } catch {
      warn()
    }
    return true
  })
}
