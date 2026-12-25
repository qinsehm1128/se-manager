import type { ProcessEntry, ProcessSnapshot } from '@shared/types/process.types'
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import '@/i18n'

const { list, end, toastError } = vi.hoisted(() => ({
  list: vi.fn(),
  end: vi.fn(),
  toastError: vi.fn()
}))
vi.mock('@/lib/process-api', () => ({ processApi: { list, end } }))
vi.mock('@/lib/log-api', () => ({ logFrontendError: vi.fn(async () => {}) }))
vi.mock('sonner', () => ({ toast: { error: toastError } }))

import { ProcessPanel } from './ProcessPanel'

const entry = (patch: Partial<ProcessEntry>): ProcessEntry => ({
  pid: 10,
  startTime: 100,
  name: 'node',
  command: 'node server.js',
  cpu: 1,
  memory: 50 * 1024 ** 2,
  fromApp: true,
  canEnd: true,
  ...patch
})
const node = entry({})
const cargo = entry({ pid: 11, name: 'cargo', command: 'cargo build', cpu: 90 })
const system = entry({ pid: 12, name: 'launchd', command: '', fromApp: false, canEnd: false })
const snapshot = (processes: ProcessEntry[]) => ({
  success: true,
  data: {
    processes,
    cpu: 12,
    memoryUsed: 8 * 1024 ** 3,
    memoryTotal: 16 * 1024 ** 3
  } satisfies ProcessSnapshot
})
const names = (): Array<string | null> =>
  screen
    .getAllByRole('row')
    .slice(1)
    .map((row) => row.querySelector('td')?.firstChild?.textContent ?? null)
/** The dialog comes after the toolbar, which has a button of the same name. */
const press = (name: string): void => {
  const buttons = screen.getAllByRole('button', { name })
  fireEvent.click(buttons[buttons.length - 1])
}

beforeEach(() => {
  list.mockReset().mockResolvedValue(snapshot([node, cargo, system]))
  end.mockReset().mockResolvedValue({ success: true, data: { ended: true } })
  toastError.mockReset()
  // jsdom has no layout, and the virtual list renders only what fits.
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(400)
  vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(800)
})
afterEach(() => {
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('ProcessPanel', () => {
  it('lists the processes of the app by CPU use, and all of them on request', async () => {
    render(<ProcessPanel isVisible />)
    await screen.findByText('cargo')
    expect(names()).toEqual(['cargo', 'node'])
    fireEvent.click(screen.getByRole('button', { name: 'All processes' }))
    expect(names()).toContain('launchd')
    fireEvent.click(screen.getByRole('button', { name: 'Name' }))
    expect(names()).toEqual(['cargo', 'launchd', 'node'])
    fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'server.js' } })
    expect(names()).toEqual(['node'])
  })

  it('ends the selected process only after confirmation', async () => {
    render(<ProcessPanel isVisible />)
    fireEvent.click(await screen.findByText('node'))
    fireEvent.keyDown(screen.getByRole('grid'), { key: 'Delete' })
    expect(screen.getByText('End node (10)?')).toBeInTheDocument()
    expect(end).not.toHaveBeenCalled()
    press('End process')
    await waitFor(() => expect(end).toHaveBeenCalledWith({ pid: 10, startTime: 100, force: false }))
    await waitFor(() => expect(list).toHaveBeenCalledTimes(2))
    expect(toastError).not.toHaveBeenCalled()
  })

  it('offers to force a process that keeps running', async () => {
    end.mockResolvedValueOnce({ success: true, data: { ended: false } })
    render(<ProcessPanel isVisible />)
    fireEvent.click(await screen.findByText('node'))
    press('End process')
    press('End process')
    await screen.findByText('node (10) is still running')
    expect(end).toHaveBeenCalledTimes(1)
    press('Force end')
    await waitFor(() =>
      expect(end).toHaveBeenLastCalledWith({ pid: 10, startTime: 100, force: true })
    )
  })

  it('reports a refusal but not a process that is already gone', async () => {
    end.mockResolvedValueOnce({ success: false, error: 'gone', code: 'PROCESS_GONE' })
    render(<ProcessPanel isVisible />)
    fireEvent.click(await screen.findByText('node'))
    press('End process')
    press('End process')
    await waitFor(() => expect(list).toHaveBeenCalledTimes(2))
    expect(toastError).not.toHaveBeenCalled()

    end.mockResolvedValueOnce({ success: false, error: 'no', code: 'NOT_PERMITTED' })
    press('End process')
    await screen.findByText('End node (10)?')
    press('End process')
    await waitFor(() => expect(toastError).toHaveBeenCalledWith('Could not end node'))
  })

  it('does not offer to end a protected process', async () => {
    list.mockResolvedValue(snapshot([entry({ name: 'se', canEnd: false })]))
    render(<ProcessPanel isVisible />)
    fireEvent.click(await screen.findByText('se'))
    expect(screen.getByRole('button', { name: 'End process' })).toBeDisabled()
    fireEvent.keyDown(screen.getByRole('grid'), { key: 'Delete' })
    expect(screen.queryByText('End se (10)?')).toBeNull()
  })

  it('keeps the selection on the process when the order changes', async () => {
    vi.useFakeTimers()
    render(<ProcessPanel isVisible />)
    await act(() => vi.advanceTimersByTimeAsync(0))
    fireEvent.click(screen.getByText('node'))
    list.mockResolvedValue(snapshot([entry({ cpu: 99 }), cargo]))
    await act(() => vi.advanceTimersByTimeAsync(2000))
    expect(names()).toEqual(['node', 'cargo'])
    expect(screen.getByRole('row', { selected: true })).toHaveTextContent('node')
  })

  it('stops refreshing while hidden', async () => {
    vi.useFakeTimers()
    const view = render(<ProcessPanel isVisible />)
    await act(() => vi.advanceTimersByTimeAsync(4000))
    const calls = list.mock.calls.length
    expect(calls).toBeGreaterThan(1)
    view.rerender(<ProcessPanel isVisible={false} />)
    await act(() => vi.advanceTimersByTimeAsync(10_000))
    expect(list).toHaveBeenCalledTimes(calls)
  })

  it('shows why the list could not be read and retries', async () => {
    list.mockResolvedValueOnce({ success: false, error: 'No access', code: 'FORBIDDEN' })
    render(<ProcessPanel isVisible />)
    expect(await screen.findByRole('alert')).toHaveTextContent('No access')
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }))
    expect(await screen.findByText('cargo')).toBeInTheDocument()
  })

  it('shows a visible keyboard focus ring on the process grid', async () => {
    render(<ProcessPanel isVisible />)
    const grid = await screen.findByRole('grid', { name: 'Processes' })
    expect(grid).toHaveClass(
      'focus-visible:ring-1',
      'focus-visible:ring-inset',
      'focus-visible:ring-ring'
    )
  })
})
