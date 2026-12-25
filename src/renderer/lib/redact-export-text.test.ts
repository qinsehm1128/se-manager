import { describe, expect, it } from 'vitest'
import { isSensitiveCredentialName, redactExportText } from './redact-export-text'

describe('isSensitiveCredentialName', () => {
  it('matches known credential names, tails, and two-part pairs', () => {
    expect(isSensitiveCredentialName('GITHUB_TOKEN')).toBe(true)
    expect(isSensitiveCredentialName('api_key')).toBe(true)
    expect(isSensitiveCredentialName('AWS_SECRET_ACCESS_KEY')).toBe(true)
    expect(isSensitiveCredentialName('db-password')).toBe(true)
  })

  it('does not flag ordinary non-secret identifiers', () => {
    expect(isSensitiveCredentialName('sort_key')).toBe(false)
    expect(isSensitiveCredentialName('cache_key')).toBe(false)
    expect(isSensitiveCredentialName('authentication')).toBe(false)
  })
})

describe('redactExportText', () => {
  it('redacts PEM keys, auth headers, bearer tokens, provider keys, assignments, CLI passwords, URLs, and blobs', () => {
    const blob = 'A'.repeat(520)
    const sample = [
      '-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA123456\n-----END RSA PRIVATE KEY-----',
      'Authorization: Bearer super_secret_token_123456',
      'GITHUB_TOKEN=ghp_1234567890abcdefghij123456',
      '{"api_key": "sk-ant-1234567890abcdef123456"}',
      'mysql -u root -pmyDbPass123 appdb',
      'https://alice:topsecret@example.com/repo.git',
      `payload: ${blob}`
    ].join('\n')

    const { text, redactions } = redactExportText(sample)
    expect(redactions).toBeGreaterThanOrEqual(7)
    expect(text).toContain('[redacted:private-key]')
    expect(text).not.toContain('MIIEowIBAAKCAQEA123456')
    expect(text).not.toContain('super_secret_token_123456')
    expect(text).not.toContain('ghp_1234567890abcdefghij123456')
    expect(text).not.toContain('sk-ant-1234567890abcdef123456')
    expect(text).not.toContain('myDbPass123')
    expect(text).not.toContain('topsecret')
    expect(text).toContain('[omitted:blob:520b]')
  })

  it('preserves ordinary text and flags like --port=5432, and is idempotent', () => {
    const input =
      'psql --port=5432 -U user\nsort_key: name\nauthentication: failed\nAPI_KEY=secret123'
    const first = redactExportText(input)
    expect(first.text).toContain('psql --port=5432 -U user')
    expect(first.text).toContain('sort_key: name')
    expect(first.text).toContain('authentication: failed')
    expect(first.text).toContain('API_KEY=[redacted:credential]')
    expect(first.text).not.toContain('secret123')

    const second = redactExportText(first.text)
    expect(second.text).toBe(first.text)
    expect(second.redactions).toBe(0)
  })
})
