import { describe, expect, it } from 'vitest'
import type { ListeningPort } from './worktree-ops-api'
import {
  isBrowserOpenablePortUrl,
  portHostAddress,
  resolvePortBrowserAccess
} from './worktree-port-preview'

function listeningPort(overrides: Partial<ListeningPort> = {}): ListeningPort {
  return {
    port: 5037,
    pid: 4242,
    processName: 'adb',
    url: 'tcp://127.0.0.1:5037',
    protocol: 'tcp',
    ...overrides
  }
}

describe('isBrowserOpenablePortUrl', () => {
  it('accepts only well-formed http/https URLs', () => {
    expect(isBrowserOpenablePortUrl('http://localhost:3000')).toBe(true)
    expect(isBrowserOpenablePortUrl('https://127.0.0.1:8443/path')).toBe(true)
    expect(isBrowserOpenablePortUrl('HTTP://127.0.0.1:3000')).toBe(true)
  })

  it('rejects tcp and dangerous or non-web schemes', () => {
    for (const url of [
      'tcp://127.0.0.1:5037',
      'file:///etc/passwd',
      'javascript:alert(1)',
      'data:text/html,<script>1</script>',
      'ftp://127.0.0.1:21',
      'vnc://127.0.0.1:5900',
      'ws://127.0.0.1:8080'
    ]) {
      expect(isBrowserOpenablePortUrl(url), url).toBe(false)
    }
  })

  it('rejects unparsable input', () => {
    expect(isBrowserOpenablePortUrl('')).toBe(false)
    expect(isBrowserOpenablePortUrl(':5037')).toBe(false)
    expect(isBrowserOpenablePortUrl('127.0.0.1:5037')).toBe(false)
  })
})

describe('resolvePortBrowserAccess', () => {
  it('lets regular http/https dev servers through unchanged', () => {
    const dev = listeningPort({
      port: 3000,
      pid: 7,
      processName: 'node',
      url: 'http://127.0.0.1:3000',
      protocol: 'http'
    })
    expect(resolvePortBrowserAccess(dev)).toEqual({
      kind: 'web',
      url: 'http://127.0.0.1:3000'
    })

    const tls = listeningPort({
      port: 8443,
      pid: 8,
      processName: 'ruby',
      url: 'https://127.0.0.1:8443',
      protocol: 'https'
    })
    expect(resolvePortBrowserAccess(tls)).toEqual({
      kind: 'web',
      url: 'https://127.0.0.1:8443'
    })
  })

  it('keeps adb 5037 (tcp) out of any browser and offers the host address instead', () => {
    expect(resolvePortBrowserAccess(listeningPort())).toEqual({
      kind: 'non-web',
      protocol: 'tcp',
      hostAddress: '127.0.0.1:5037'
    })
  })

  it('blocks adb even when an older host still labels it http', () => {
    const legacy = listeningPort({ url: 'http://127.0.0.1:5037', protocol: 'http' })
    expect(resolvePortBrowserAccess(legacy)).toEqual({
      kind: 'non-web',
      protocol: 'tcp',
      hostAddress: '127.0.0.1:5037'
    })
  })

  it('treats dangerous schemes and unparsable URLs as non-web with a loopback address', () => {
    expect(
      resolvePortBrowserAccess(listeningPort({ url: 'file:///etc/passwd', protocol: 'file' }))
    ).toEqual({
      kind: 'non-web',
      protocol: 'file',
      hostAddress: '127.0.0.1:5037'
    })
    expect(resolvePortBrowserAccess(listeningPort({ url: '', protocol: '' }))).toEqual({
      kind: 'non-web',
      protocol: 'tcp',
      hostAddress: '127.0.0.1:5037'
    })
  })

  it('respects an explicit tcp protocol even when an older host still builds an http(s) URL', () => {
    const declared = listeningPort({ url: 'http://127.0.0.1:5037', protocol: 'tcp' })
    expect(resolvePortBrowserAccess(declared)).toEqual({
      kind: 'non-web',
      protocol: 'tcp',
      hostAddress: '127.0.0.1:5037'
    })

    const upper = listeningPort({ url: 'https://127.0.0.1:5037', protocol: ' TCP ' })
    expect(resolvePortBrowserAccess(upper)).toEqual({
      kind: 'non-web',
      protocol: 'tcp',
      hostAddress: '127.0.0.1:5037'
    })
  })

  it('keeps valid http(s) URLs openable when the host sends a blank or missing protocol', () => {
    const blank = listeningPort({ url: 'http://127.0.0.1:3000', protocol: '', processName: 'node' })
    expect(resolvePortBrowserAccess(blank)).toEqual({ kind: 'web', url: 'http://127.0.0.1:3000' })

    const missing = { port: 8443, processName: 'ruby', url: 'https://127.0.0.1:8443' }
    expect(resolvePortBrowserAccess(missing)).toEqual({
      kind: 'web',
      url: 'https://127.0.0.1:8443'
    })
  })

  it('recognises adb by full path or .exe but not other binaries in the same folder', () => {
    for (const processName of ['/usr/local/bin/adb', 'adb.exe', 'C:\\platform-tools\\adb.EXE']) {
      const legacy = listeningPort({
        url: 'http://127.0.0.1:5037',
        protocol: 'http',
        processName
      })
      expect(resolvePortBrowserAccess(legacy), processName).toEqual({
        kind: 'non-web',
        protocol: 'tcp',
        hostAddress: '127.0.0.1:5037'
      })
    }

    const node = listeningPort({
      url: 'http://127.0.0.1:3000',
      protocol: 'http',
      processName: '/usr/local/bin/node'
    })
    expect(resolvePortBrowserAccess(node)).toEqual({ kind: 'web', url: 'http://127.0.0.1:3000' })
  })
})

describe('portHostAddress', () => {
  it('returns host:port for web and tcp URLs and keeps IPv6 brackets', () => {
    expect(portHostAddress({ url: 'http://localhost:3000', port: 3000 })).toBe('localhost:3000')
    expect(portHostAddress({ url: 'tcp://127.0.0.1:5037', port: 5037 })).toBe('127.0.0.1:5037')
    expect(portHostAddress({ url: 'tcp://[::1]:5037', port: 5037 })).toBe('[::1]:5037')
  })

  it('falls back to the loopback address when the URL has no host', () => {
    expect(portHostAddress({ url: 'javascript:alert(1)', port: 5900 })).toBe('127.0.0.1:5900')
  })
})
