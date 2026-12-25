import { expect, it, vi } from 'vitest'
import { webShellIntent } from './web-terminal-api'

vi.mock('./shell-integration-env', () => ({ isShellIntegrationEnabled: () => false }))

it('only sends a scoped host intent and a boolean opt-out for web shells', () => {
  expect(
    webShellIntent({
      projectId: 'p',
      shell: 'bash',
      cwd: '/local',
      env: { PATH: '/bin' }
    })
  ).toEqual({ projectId: 'p', cols: 80, rows: 24, shellIntegration: false })
})

it('does not translate an unsupported direct program into a shell', () => {
  const direct = { program: 'test', projectId: 'p' }
  expect(webShellIntent(direct)).toBe(direct)
})
