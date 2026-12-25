/**
 * Credential redaction for exported transcripts and logs.
 *
 * Mirrors the repository's existing redaction rules in
 * `src-tauri/src/memory_index/redact.rs` and `src/renderer/lib/command-capture.ts`:
 * - Multi-line PEM private key blocks
 * - Glued password flags on DB/CLI commands (`mysql -p...`, `redis-cli -a...`, etc.)
 * - Authorization / Proxy-Authorization headers and JSON fields
 * - Standalone `Bearer <token>` values
 * - Sensitive name-component assignments (`GITHUB_TOKEN=...`, `api_key: ...`, etc.)
 *   without corrupting ordinary names like `sort_key` or `authentication: failed`
 * - Known provider key shapes (OpenAI, Anthropic, GitHub, GitLab, AWS, Slack, JWT, etc.)
 * - URL userinfo credentials (`scheme://user:pass@host`)
 * - Long unbroken encoded blobs (>= 512 chars)
 *
 * Sentinel-guarded so redaction is strictly idempotent.
 */

const BLOB_MIN_LEN = 512
const MASK_OPEN = '\u0001'
const MASK_CLOSE = '\u0002'

function mask(kind: string): string {
  return `${MASK_OPEN}redacted:${kind}${MASK_CLOSE}`
}

function alreadyMasked(span: string): boolean {
  return span.includes(MASK_OPEN) || span.includes('[redacted:') || span.includes('[omitted:')
}

function unwrapMasks(text: string): string {
  return text.replaceAll(MASK_OPEN, '[').replaceAll(MASK_CLOSE, ']')
}

function stripSentinels(text: string): string {
  if (!text.includes(MASK_OPEN) && !text.includes(MASK_CLOSE)) return text
  return text.replaceAll(MASK_OPEN, '').replaceAll(MASK_CLOSE, '')
}

const PEM_BLOCK =
  /-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----/g

const MYSQL_MONGO_COMMAND =
  /\b(?:mysql|mysqldump|mariadb|mysqladmin|mongosh|mongo|mongodump)\b(?:[^;&|\r\n]|&(?!&))*/gi
const MYSQL_MONGO_GLUED_PASSWORD =
  /(\s)(-p|--password=)(?:"([^"\r\n]+)"|'([^'\r\n]+)'|([^\s'"`]+))/g
const MYSQL_MONGO_SPACED_PASSWORD =
  /(\s)(-p|--password)(\s+)(?:"([^"\r\n]+)"|'([^'\r\n]+)'|([^\s-][^\s'"`]*))/g

const REDIS_COMMAND = /\bredis-cli\b(?:[^;&|\r\n]|&(?!&))*/gi
const REDIS_GLUED_PASSWORD = /(\s)(-a|--pass=)(?:"([^"\r\n]+)"|'([^'\r\n]+)'|([^\s'"`]+))/g
const REDIS_SPACED_PASSWORD =
  /(\s)(-a|--pass)(\s+)(?:"([^"\r\n]+)"|'([^'\r\n]+)'|([^\s-][^\s'"`]*))/g

const CURL_COMMAND = /\bcurl\b(?:[^;&|\r\n]|&(?!&))*/gi
const CURL_USER_CRED =
  /(\s)(-[uU]|--(?:proxy-)?user)(?:(=|\s+)|(?=\S))(?:"([^":\r\n]*):([^"\r\n]+)"|'([^':\r\n]*):([^'\r\n]+)'|([^\s:'"`]*):([^\s'"`]+))/g

const AUTH_HEADER =
  /\b(authorization|proxy-authorization)"?\s*:\s*"?(bearer|basic|token|digest)?\s*[^\r\n,;"]+/gi

const COOKIE_HEADER = /\b(set-cookie|cookie)("?\s*:\s*)(?:"([^"\r\n]*)"|'([^'\r\n]*)'|([^\r\n]+))/gi

const BEARER_VALUE = /\bbearer\s+[A-Za-z0-9._\-+/=]{8,}/gi

const PROVIDER_KEY =
  /sk-ant-[A-Za-z0-9_-]{16,}|sk-[A-Za-z0-9_-]{20,}|(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}|whsec_[A-Za-z0-9]{20,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{16,}|npm_[A-Za-z0-9]{20,}|pypi-[A-Za-z0-9_-]{20,}|AKIA[0-9A-Z]{16}|ASIA[0-9A-Z]{16}|xai-[A-Za-z0-9]{20,}|hf_[A-Za-z0-9]{20,}|pplx-[A-Za-z0-9]{20,}|dop_v1_[A-Za-z0-9]{32,}|nvapi-[A-Za-z0-9_-]{20,}|xox[baprse]-[A-Za-z0-9-]{10,}|https:\/\/hooks\.slack\.com\/services\/[A-Za-z0-9]+\/[A-Za-z0-9]+\/[A-Za-z0-9]+|AIza[0-9A-Za-z_-]{35}|eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}/g

const ASSIGNMENT =
  /([A-Za-z][A-Za-z0-9]*(?:[_-][A-Za-z0-9]+)*)(['"]?\s*[:=]\s*)(?:"([^"\r\n]*)"|'([^'\r\n]*)'|([^\s,;}\])"']+))/gi

const URL_USERINFO = /([a-zA-Z][a-zA-Z0-9+.-]*:\/\/)([^\s/@:]*):([^\s/@]+)@/g

const BLOB = new RegExp(`[A-Za-z0-9+/=_-]{${BLOB_MIN_LEN},}`, 'g')

const SENSITIVE_NAMES = new Set([
  'access_token',
  'api_key',
  'apikey',
  'auth_token',
  'client_secret',
  'cookie',
  'credentials',
  'passphrase',
  'passwd',
  'password',
  'private_key',
  'refresh_token',
  'secret',
  'secret_key',
  'session_id',
  'set_cookie',
  'token',
  'x_api_key',
  'x_auth_token'
])

const SENSITIVE_TAILS = new Set([
  'credential',
  'credentials',
  'passwd',
  'password',
  'pwd',
  'secret',
  'token'
])

const SENSITIVE_PAIRS: ReadonlyArray<readonly [string, string]> = [
  ['access', 'key'],
  ['api', 'key'],
  ['client', 'key'],
  ['encryption', 'key'],
  ['private', 'key'],
  ['secret', 'key'],
  ['signing', 'key']
]

export function isSensitiveCredentialName(raw: string): boolean {
  const normalized = raw
    .replace(/([a-z0-9])([A-Z])/g, '$1_$2')
    .replace(/([A-Z]+)([A-Z][a-z])/g, '$1_$2')
    .toLowerCase()
    .replaceAll('-', '_')
  if (SENSITIVE_NAMES.has(normalized)) return true
  const parts = normalized.split('_').filter((part) => part.length > 0)
  const last = parts[parts.length - 1]
  if (!last) return false
  if (SENSITIVE_TAILS.has(last)) return true
  if (parts.length >= 2) {
    const penultimate = parts[parts.length - 2]
    if (SENSITIVE_PAIRS.some(([first, second]) => first === penultimate && second === last)) {
      return true
    }
  }
  return false
}

export interface RedactedTextResult {
  text: string
  redactions: number
}

/**
 * Redact credentials and encoded blobs from exported text.
 */
export function redactExportText(input: string): RedactedTextResult {
  let redactions = 0
  const bump = (): void => {
    redactions += 1
  }

  let out = stripSentinels(input)

  out = out.replace(PEM_BLOCK, (match) => {
    if (alreadyMasked(match)) return match
    bump()
    return mask('private-key')
  })

  const maskQuotedOrBare = (
    prefix: string,
    doubleQuoted: string | undefined,
    singleQuoted: string | undefined,
    kind: string
  ): string => {
    const masked = mask(kind)
    if (doubleQuoted !== undefined) return `${prefix}"${masked}"`
    if (singleQuoted !== undefined) return `${prefix}'${masked}'`
    return `${prefix}${masked}`
  }

  out = out.replace(MYSQL_MONGO_COMMAND, (cmd) =>
    cmd
      .replace(
        MYSQL_MONGO_GLUED_PASSWORD,
        (
          match,
          space: string,
          flag: string,
          doubleQuoted: string | undefined,
          singleQuoted: string | undefined
        ) => {
          if (alreadyMasked(match)) return match
          bump()
          return maskQuotedOrBare(`${space}${flag}`, doubleQuoted, singleQuoted, 'password')
        }
      )
      .replace(
        MYSQL_MONGO_SPACED_PASSWORD,
        (
          match,
          space: string,
          flag: string,
          gap: string,
          doubleQuoted: string | undefined,
          singleQuoted: string | undefined
        ) => {
          if (alreadyMasked(match)) return match
          bump()
          return maskQuotedOrBare(`${space}${flag}${gap}`, doubleQuoted, singleQuoted, 'password')
        }
      )
  )

  out = out.replace(REDIS_COMMAND, (cmd) =>
    cmd
      .replace(
        REDIS_GLUED_PASSWORD,
        (
          match,
          space: string,
          flag: string,
          doubleQuoted: string | undefined,
          singleQuoted: string | undefined
        ) => {
          if (alreadyMasked(match)) return match
          bump()
          return maskQuotedOrBare(`${space}${flag}`, doubleQuoted, singleQuoted, 'password')
        }
      )
      .replace(
        REDIS_SPACED_PASSWORD,
        (
          match,
          space: string,
          flag: string,
          gap: string,
          doubleQuoted: string | undefined,
          singleQuoted: string | undefined
        ) => {
          if (alreadyMasked(match)) return match
          bump()
          return maskQuotedOrBare(`${space}${flag}${gap}`, doubleQuoted, singleQuoted, 'password')
        }
      )
  )

  out = out.replace(CURL_COMMAND, (cmd) =>
    cmd.replace(
      CURL_USER_CRED,
      (
        match,
        space: string,
        flag: string,
        sep: string | undefined,
        dqUser: string | undefined,
        _dqPass: string | undefined,
        sqUser: string | undefined,
        _sqPass: string | undefined,
        bareUser: string | undefined
      ) => {
        if (alreadyMasked(match)) return match
        bump()
        const prefix = `${space}${flag}${sep ?? ''}`
        const masked = mask('password')
        if (dqUser !== undefined) return `${prefix}"${dqUser}:${masked}"`
        if (sqUser !== undefined) return `${prefix}'${sqUser}:${masked}'`
        return `${prefix}${bareUser ?? ''}:${masked}`
      }
    )
  )

  out = out.replace(AUTH_HEADER, (match, headerName: string, scheme: string | undefined) => {
    if (alreadyMasked(match)) return match
    bump()
    const masked = mask('credential')
    return scheme ? `${headerName}: ${scheme} ${masked}` : `${headerName}: ${masked}`
  })

  out = out.replace(
    COOKIE_HEADER,
    (
      match,
      headerName: string,
      separator: string,
      doubleQuoted: string | undefined,
      singleQuoted: string | undefined
    ) => {
      if (alreadyMasked(match)) return match
      bump()
      return maskQuotedOrBare(`${headerName}${separator}`, doubleQuoted, singleQuoted, 'credential')
    }
  )

  out = out.replace(BEARER_VALUE, (match) => {
    if (alreadyMasked(match)) return match
    bump()
    return `Bearer ${mask('credential')}`
  })

  out = out.replace(
    ASSIGNMENT,
    (
      match,
      name: string,
      separator: string,
      doubleQuoted: string | undefined,
      singleQuoted: string | undefined
    ) => {
      if (alreadyMasked(match) || !isSensitiveCredentialName(name)) return match
      bump()
      const masked = mask('credential')
      if (doubleQuoted !== undefined) return `${name}${separator}"${masked}"`
      if (singleQuoted !== undefined) return `${name}${separator}'${masked}'`
      return `${name}${separator}${masked}`
    }
  )

  out = out.replace(PROVIDER_KEY, (match) => {
    if (alreadyMasked(match)) return match
    bump()
    return mask('api-key')
  })

  out = out.replace(URL_USERINFO, (match, scheme: string, user: string) => {
    if (alreadyMasked(match)) return match
    bump()
    return `${scheme}${user}:${mask('credential')}@`
  })

  out = out.replace(BLOB, (match) => {
    if (alreadyMasked(match)) return match
    bump()
    return `${MASK_OPEN}omitted:blob:${match.length}b${MASK_CLOSE}`
  })

  return {
    text: unwrapMasks(out),
    redactions
  }
}
