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

  it('redacts camelCase credentials, CLI password flags, username-less URLs, PGP blocks, cookies, and provider keys', () => {
    const npmToken = ['npm', 'AbCdEfGhIjKlMnOpQrStUvWx'].join('_')
    const stripeLive = ['sk', 'live', '1234567890abcdef1234'].join('_')
    const stripeTest = ['sk', 'test', 'abcdef1234567890abcd'].join('_')
    const stripeWebhook = ['whsec', '1234567890abcdefghij1234'].join('_')
    const pypiToken = ['pypi', 'AgEIcHlwaS5vcmc1234567890abcd'].join('-')
    const slackHook = [
      'https://hooks.slack.com',
      'services',
      'T00000001',
      'B00000002',
      'aBcDeFgHiJkLmNoPqRsTuVwX'
    ].join('/')
    const pgpBlock = [
      `-----BEGIN PGP ${'PRIVATE KEY'} BLOCK-----`,
      'lQOYBGFakeKeyMaterialLine1234567890',
      `-----END PGP ${'PRIVATE KEY'} BLOCK-----`
    ].join('\n')

    const sample = [
      '{"accessToken": "real_tok_1", "clientSecret": "sec_val_2", "refreshToken": "ref_3"}',
      '{"privateKey": "priv_4", "authToken": "auth_5", "dbPassword": "db_pass_6"}',
      'redis-cli -aMyRedisPass1 ping',
      'redis-cli -a MyRedisPass2 ping',
      'mysql -u root -p MyMysqlPass3 appdb',
      'curl -u alice:curlSecret4 https://api.example.com/v1',
      'redis://:redisUrlSecret5@127.0.0.1:6379/0',
      'Cookie: a=1; custom_session=cookieSecret6; theme=dark',
      'Set-Cookie: sid=setCookieSecret7; Path=/; HttpOnly',
      `tokens: ${npmToken} ${stripeLive} ${stripeTest} ${stripeWebhook} ${pypiToken}`,
      `webhook: ${slackHook}`,
      pgpBlock
    ].join('\n')

    const { text } = redactExportText(sample)
    for (const leaked of [
      'real_tok_1',
      'sec_val_2',
      'ref_3',
      'priv_4',
      'auth_5',
      'db_pass_6',
      'MyRedisPass1',
      'MyRedisPass2',
      'MyMysqlPass3',
      'curlSecret4',
      'redisUrlSecret5',
      'cookieSecret6',
      'setCookieSecret7',
      npmToken,
      stripeLive,
      stripeTest,
      stripeWebhook,
      pypiToken,
      slackHook,
      'lQOYBGFakeKeyMaterialLine1234567890'
    ]) {
      expect(text).not.toContain(leaked)
    }
    expect(text).toContain('redis://:[redacted:credential]@127.0.0.1:6379/0')
    expect(text).toContain('[redacted:private-key]')
    expect(redactExportText(text).redactions).toBe(0)
  })

  it('does not over-redact ordinary -p/-a flags or non-secret camelCase identifiers', () => {
    expect(isSensitiveCredentialName('sortKey')).toBe(false)
    expect(isSensitiveCredentialName('cacheKey')).toBe(false)
    expect(isSensitiveCredentialName('primaryKey')).toBe(false)

    const benign = [
      'mkdir -p /tmp/demo/sub',
      'ls -a /tmp',
      'docker run -p 8080:80 nginx',
      'psql -p 5432 -U postgres',
      'redis-cli -p 6379 -a MyRedisSecret ping',
      'mysql -u root -pMyMysqlSecret && mkdir -p /tmp/out',
      '{"sortKey": "createdAt", "cacheKey": "item-1"}'
    ].join('\n')

    const { text } = redactExportText(benign)
    expect(text).toContain('mkdir -p /tmp/demo/sub')
    expect(text).toContain('ls -a /tmp')
    expect(text).toContain('docker run -p 8080:80 nginx')
    expect(text).toContain('psql -p 5432 -U postgres')
    expect(text).toContain('redis-cli -p 6379 -a [redacted:password] ping')
    expect(text).toContain('mysql -u root -p[redacted:password] && mkdir -p /tmp/out')
    expect(text).toContain('{"sortKey": "createdAt", "cacheKey": "item-1"}')
    expect(text).not.toContain('MyRedisSecret')
    expect(text).not.toContain('MyMysqlSecret')
  })
})
