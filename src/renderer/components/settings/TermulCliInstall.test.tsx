import { fireEvent, render, screen } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { installTermulCli } from '@/lib/termul-cli-api'
import { TermulCliInstall } from './TermulCliInstall'

const { desktop, invoke, logError } = vi.hoisted(() => ({
  desktop: vi.fn(),
  invoke: vi.fn(),
  logError: vi.fn()
}))

vi.mock('@/lib/tauri-runtime', () => ({ isTauriContext: desktop }))
vi.mock('@tauri-apps/api/core', () => ({ invoke }))
vi.mock('@/lib/log-api', () => ({ logFrontendError: logError }))
vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, data?: { path?: string; directory?: string }) =>
      [key, data?.path ?? data?.directory].filter(Boolean).join(' ')
  })
}))

const directory = '/home/user/.local/bin'
const path = `${directory}/termul`

describe('TermulCliInstall', () => {
  beforeEach(() => {
    desktop.mockReturnValue(true)
    invoke.mockReset()
    logError.mockClear()
  })

  it('hides the action and rejects direct facade calls outside Tauri', async () => {
    desktop.mockReturnValue(false)
    render(<TermulCliInstall />)
    expect(screen.queryByRole('button')).toBeNull()
    await expect(installTermulCli()).resolves.toEqual({ code: 'unsupported' })
    expect(invoke).not.toHaveBeenCalled()
  })

  it('only installs on click, with no renderer-supplied paths or concurrent requests', async () => {
    invoke.mockResolvedValue({ directory, path, onPath: true })
    render(<TermulCliInstall />)
    const button = screen.getByRole('button', { name: 'termulCli.install' })
    expect(invoke).not.toHaveBeenCalled()
    fireEvent.click(button)
    expect(button).toBeDisabled()
    fireEvent.click(button)
    expect(invoke).toHaveBeenCalledTimes(1)
    expect(invoke).toHaveBeenCalledWith('install_termul_cli')
    expect(await screen.findByRole('status')).toHaveTextContent(`termulCli.installed ${path}`)
  })

  it('reports the exact directory to add when it is not already on PATH', async () => {
    invoke.mockResolvedValue({ directory, path, onPath: false })
    render(<TermulCliInstall />)
    fireEvent.click(screen.getByRole('button'))
    expect(await screen.findByRole('status')).toHaveTextContent(`termulCli.addToPath ${directory}`)
  })

  it('shows a non-overwrite conflict and allows retry after the user resolves it', async () => {
    invoke.mockRejectedValueOnce({ code: 'conflict', path })
    invoke.mockResolvedValueOnce({ directory, path, onPath: true })
    render(<TermulCliInstall />)
    fireEvent.click(screen.getByRole('button'))
    expect(await screen.findByRole('alert')).toHaveTextContent(`termulCli.conflict ${path}`)
    fireEvent.click(screen.getByRole('button'))
    expect(await screen.findByRole('status')).toHaveTextContent('termulCli.installed')
  })

  it.each([
    [{ code: 'missingBundle' }, 'missingBundle'],
    ['unexpected IPC detail', 'unavailable']
  ])('localizes and logs failures without raw IPC details: %j', async (error, code) => {
    invoke.mockRejectedValue(error)
    render(<TermulCliInstall />)
    fireEvent.click(screen.getByRole('button'))
    expect(await screen.findByRole('alert')).toHaveTextContent(`termulCli.${code}`)
    expect(logError).toHaveBeenCalledWith({ source: 'TermulCliInstall', message: code })
  })
})
