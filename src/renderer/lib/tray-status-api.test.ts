import { beforeEach, describe, expect, it, vi } from 'vitest'

const { mockInvoke, mockListen, mockIsTauriContext, mockLogFrontendError } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
  mockListen: vi.fn(),
  mockIsTauriContext: vi.fn(() => false),
  mockLogFrontendError: vi.fn().mockResolvedValue(undefined)
}))

vi.mock('@tauri-apps/api/core', () => ({
  invoke: mockInvoke
}))

vi.mock('@tauri-apps/api/event', () => ({
  listen: mockListen
}))

vi.mock('@/lib/tauri-runtime', () => ({
  isTauriContext: mockIsTauriContext
}))

vi.mock('@/lib/log-api', () => ({
  logFrontendError: mockLogFrontendError
}))

import { onTrayJumpToTerminal, TRAY_JUMP_TERMINAL_EVENT, updateTrayStatus } from './tray-status-api'

describe('tray-status-api', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    mockIsTauriContext.mockReturnValue(false)
  })

  it('is a safe no-op outside Tauri desktop context', async () => {
    const result = await updateTrayStatus({
      needsYou: [{ terminalId: 'term-1', title: 'Claude 1' }],
      working: []
    })
    expect(result).toBe(false)
    expect(mockInvoke).not.toHaveBeenCalled()

    const unsub = onTrayJumpToTerminal(vi.fn())
    expect(mockListen).not.toHaveBeenCalled()
    expect(() => unsub()).not.toThrow()
  })

  it('invokes update_tray_status and subscribes to jump events in Tauri desktop context', async () => {
    mockIsTauriContext.mockReturnValue(true)
    mockInvoke.mockResolvedValueOnce(true)

    const snapshot = {
      needsYou: [{ terminalId: 'term-1', projectId: 'proj-1', title: 'Claude 1' }],
      working: [{ terminalId: 'term-2', projectId: 'proj-1', title: 'Codex 2' }]
    }
    expect(await updateTrayStatus(snapshot)).toBe(true)
    expect(mockInvoke).toHaveBeenCalledWith('update_tray_status', { snapshot })

    const unlisten = vi.fn()
    let capturedCb:
      | ((event: { payload: { terminalId: string; projectId?: string } }) => void)
      | null = null
    mockListen.mockImplementationOnce(async (_event: string, cb: typeof capturedCb) => {
      capturedCb = cb
      return unlisten
    })

    const handler = vi.fn()
    const cleanup = onTrayJumpToTerminal(handler)
    await Promise.resolve()
    expect(mockListen).toHaveBeenCalledWith(TRAY_JUMP_TERMINAL_EVENT, expect.any(Function))

    capturedCb?.({ payload: { terminalId: 'term-1', projectId: 'proj-1' } })
    expect(handler).toHaveBeenCalledWith({ terminalId: 'term-1', projectId: 'proj-1' })

    cleanup()
    expect(unlisten).toHaveBeenCalledTimes(1)
  })

  it('logs warnings and degrades gracefully when invoke or listen rejects', async () => {
    mockIsTauriContext.mockReturnValue(true)
    mockInvoke.mockRejectedValueOnce(new Error('ipc down'))

    expect(await updateTrayStatus({ needsYou: [], working: [] })).toBe(false)
    expect(mockLogFrontendError).toHaveBeenCalledWith(
      expect.objectContaining({ level: 'warn', source: 'tray-status' })
    )

    mockListen.mockRejectedValueOnce(new Error('listen denied'))
    const cleanup = onTrayJumpToTerminal(vi.fn())
    await Promise.resolve()
    await Promise.resolve()
    expect(mockLogFrontendError).toHaveBeenCalledWith(
      expect.objectContaining({ level: 'warn', source: 'tray-status' })
    )
    cleanup()
  })
})
