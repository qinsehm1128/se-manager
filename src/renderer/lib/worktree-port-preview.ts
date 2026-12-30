import type { ListeningPort } from './worktree-ops-api'

/**
 * Shared browser gate for the two desktop renderer port entries (project worktree
 * hover card + worktree ports panel). Mirrors iOS `HostListeningPort.canPreviewInBrowser`:
 * only http(s) URLs may reach the built-in or system browser. Anything else
 * (`tcp://`, `file://`, `javascript:`, `data:`, ...) is surfaced as a copyable
 * host address instead of being handed to a browser tab.
 *
 * Metadata only - never probes the port.
 */

export type PortBrowserAccess =
  | { kind: 'web'; url: string }
  | { kind: 'non-web'; protocol: string; hostAddress: string }

export type PortBrowserAccessInput = Pick<ListeningPort, 'url' | 'port'> & {
  protocol?: string
  processName?: string
}

/** Processes that never serve web pages; older hosts still labelled them http/https. */
const KNOWN_NON_WEB_PROCESS_NAMES: ReadonlySet<string> = new Set(['adb'])

/** Label used when neither the URL scheme nor the host metadata names a protocol. */
const DEFAULT_NON_WEB_PROTOCOL = 'tcp'

function parseScheme(url: string): string | null {
  try {
    return new URL(url).protocol.replace(/:$/, '')
  } catch {
    return null
  }
}

/** `http`, `tcp`, ... as declared by the host; '' when the host did not say. */
function normalizeDeclaredProtocol(protocol: string | undefined): string {
  return (protocol ?? '').trim().toLowerCase()
}

/**
 * Executable name without path, arguments or Windows suffix, lower-cased:
 * `adb`, `/usr/local/bin/adb`, `adb.exe`, `C:\platform-tools\adb.EXE`, `adb -L tcp:...` → `adb`.
 */
function normalizeProcessName(processName: string | undefined): string {
  const base = (processName ?? '').trim().split(/[\\/]/).pop() ?? ''
  return (base.split(/\s+/)[0] ?? '').replace(/\.exe$/i, '').toLowerCase()
}

/** True only for well-formed http/https URLs that a browser tab can load. */
export function isBrowserOpenablePortUrl(url: string): boolean {
  const scheme = parseScheme(url)
  return scheme === 'http' || scheme === 'https'
}

/** `host:port` for copy/paste (e.g. `127.0.0.1:5037`); loopback fallback when the URL is unusable. */
export function portHostAddress(port: Pick<ListeningPort, 'url' | 'port'>): string {
  try {
    const parsed = new URL(port.url)
    if (parsed.hostname) {
      const explicitPort = parsed.port || String(port.port)
      return explicitPort ? `${parsed.hostname}:${explicitPort}` : parsed.hostname
    }
  } catch {
    // fall through to the scanner's localhost default
  }
  return `127.0.0.1:${port.port}`
}

/**
 * Decision order (first match wins):
 * 1. URL scheme is not http/https → non-web (`tcp://`, `file://`, `javascript:`, unparsable, ...).
 * 2. Host explicitly declares a non-web protocol (e.g. `tcp`) → non-web, even when an
 *    older host still built an http(s) URL for that port.
 * 3. Process is known to never serve web pages (`adb`, by bare name or full path) → non-web.
 * 4. Otherwise → web. A missing or blank `protocol` never blocks a valid http(s) URL.
 */
export function resolvePortBrowserAccess(port: PortBrowserAccessInput): PortBrowserAccess {
  const hostAddress = portHostAddress(port)
  const scheme = parseScheme(port.url)
  const declared = normalizeDeclaredProtocol(port.protocol)

  if (scheme !== 'http' && scheme !== 'https') {
    return {
      kind: 'non-web',
      protocol: scheme || declared || DEFAULT_NON_WEB_PROTOCOL,
      hostAddress
    }
  }
  if (declared && declared !== 'http' && declared !== 'https') {
    return { kind: 'non-web', protocol: declared, hostAddress }
  }
  if (KNOWN_NON_WEB_PROCESS_NAMES.has(normalizeProcessName(port.processName))) {
    return { kind: 'non-web', protocol: DEFAULT_NON_WEB_PROTOCOL, hostAddress }
  }
  return { kind: 'web', url: port.url }
}
