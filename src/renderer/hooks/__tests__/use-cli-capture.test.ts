import { expect, it, vi } from 'vitest'
import { answerCapture } from '../use-cli-capture'

const mocks = vi.hoisted(() => ({ invoke: vi.fn(), desktop: vi.fn(() => true) }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }))
vi.mock('@/lib/tauri-runtime', () => ({ isTauriContext: mocks.desktop }))
vi.mock('@/lib/tauri-event', () => ({ listen: vi.fn() }))
vi.mock('@/components/terminal/terminal-cache', () => ({ peekCachedTerminal: vi.fn() }))
vi.mock('@/stores/terminal-store', () => ({
  useTerminalStore: {
    getState: () => ({
      findTerminalByPtyId: (id: string) =>
        id === 'pty' ? { id: 'tab', projectId: 'p' } : undefined
    })
  }
}))
vi.mock('@/utils/terminal-registry', () => ({
  getTerminal: () => ({
    rows: 1,
    buffer: {
      active: { length: 3, getLine: (i: number) => ({ translateToString: () => String(i) }) }
    }
  })
}))
const request = { requestId: 'r', terminalId: 'pty', scrollback: false, lines: null }
it('reads only the current screen unless scrollback is requested', async () => {
  await answerCapture(request)
  expect(mocks.invoke).toHaveBeenLastCalledWith('cli_complete_capture', {
    requestId: 'r',
    projectId: 'p',
    text: '2'
  })
  await answerCapture({ ...request, scrollback: true, lines: 2 })
  expect(mocks.invoke).toHaveBeenLastCalledWith(
    'cli_complete_capture',
    expect.objectContaining({ text: '1\n2' })
  )
  await answerCapture({ ...request, terminalId: 'gone' })
  expect(mocks.invoke).toHaveBeenLastCalledWith(
    'cli_complete_capture',
    expect.objectContaining({ text: null })
  )
})
it('never invokes desktop IPC in a browser', async () => {
  mocks.invoke.mockClear()
  mocks.desktop.mockReturnValueOnce(false)
  await answerCapture(request)
  expect(mocks.invoke).not.toHaveBeenCalled()
})
