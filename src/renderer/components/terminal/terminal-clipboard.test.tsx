import { act, renderHook } from '@testing-library/react'
import { Terminal } from '@xterm/xterm'
import { afterEach, expect, it, vi } from 'vitest'
import { useTerminalClipboard } from '@/hooks/use-terminal-clipboard'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { installOscClipboard } from './osc-clipboard'
import { TerminalPastePolicy, useTerminalPastePolicy } from './TerminalPastePolicy'

const mocks = vi.hoisted(() => ({
  confirm: vi.fn(),
  writeText: vi.fn(async () => ({ success: true })),
  readText: vi.fn()
}))
vi.mock('@/lib/in-app-confirm', () => ({ requestConfirm: mocks.confirm }))
vi.mock('@/lib/api', () => ({ clipboardApi: mocks }))
vi.mock('@/lib/log-api', () => ({ logFrontendError: vi.fn() }))
afterEach(() => {
  useAppSettingsStore.getState().resetToDefaults()
  vi.clearAllMocks()
  vi.useRealTimers()
})

it('guards normalized, raw and trailing line breaks before writing, unless disabled', async () => {
  const { result } = renderHook(useTerminalPastePolicy, { wrapper: TerminalPastePolicy })
  mocks.confirm.mockResolvedValueOnce(false).mockResolvedValueOnce(true)
  expect(await result.current?.('ordinary')).toBe(true)
  expect(await result.current?.('one\rtwo')).toBe(false)
  expect(await result.current?.('cmd\n')).toBe(true)
  useAppSettingsStore.getState().updateSetting('confirmMultilinePaste', false)
  expect(await result.current?.('cmd\r\n')).toBe(true)
  expect(mocks.confirm).toHaveBeenCalledTimes(2)
})

it('copies only the final selection when explicitly enabled', async () => {
  vi.useFakeTimers()
  let select = () => {}
  const terminal = {
    hasSelection: () => true,
    getSelection: () => 'abc',
    onSelectionChange: (listener: () => void) => {
      select = listener
      return { dispose: vi.fn() }
    }
  } as unknown as Terminal
  const { rerender } = renderHook(
    (copyOnSelect: boolean) => useTerminalClipboard({ terminal, copyOnSelect }),
    { initialProps: false }
  )
  act(() => select())
  await vi.advanceTimersByTimeAsync(150)
  expect(mocks.writeText).not.toHaveBeenCalled()
  rerender(true)
  act(() => {
    select()
    select()
  })
  await vi.advanceTimersByTimeAsync(150)
  expect(mocks.writeText).toHaveBeenCalledExactlyOnceWith('abc')
})

it('accepts split OSC 52 only for permitted live writes; rejects queries, oversize and malformed inputs', async () => {
  const terminal = new Terminal({ allowProposedApi: true })
  const send = (data: string) => new Promise<void>((resolve) => terminal.write(data, resolve))
  const reply = vi.fn()
  terminal.onData(reply)
  let focused = true
  installOscClipboard(terminal, () => focused)
  await send('\x1b]52;c;YQ==\x07')
  useAppSettingsStore.getState().updateSetting('allowOsc52', true)
  await send('\x1b]52;c;?\x07\x1b]52;c;/w==\x07')
  await send(`\x1b]52;c;${'A'.repeat(90000)}\x07`)
  focused = false
  await send('\x1b]52;c;YQ==\x07')
  expect(mocks.writeText).not.toHaveBeenCalled()
  focused = true
  await send('\x1b]5')
  await send('2;c;YW')
  await send('Jj\x1b\\')
  expect(mocks.writeText).toHaveBeenCalledExactlyOnceWith('abc')
  expect(reply).not.toHaveBeenCalled()
  expect(mocks.readText).not.toHaveBeenCalled()
  terminal.dispose()
})

it('does not let a replay become live merely because xterm parses it asynchronously', async () => {
  const terminal = new Terminal({ allowProposedApi: true })
  const send = (data: string) => new Promise<void>((resolve) => terminal.write(data, resolve))
  let replaying = true
  useAppSettingsStore.getState().updateSetting('allowOsc52', true)
  installOscClipboard(terminal, () => !replaying)
  await send('\x1b]52;c;YQ==\x07')
  replaying = false
  await send('\x1b]52;c;Yg==\x07')
  expect(mocks.writeText).toHaveBeenCalledExactlyOnceWith('b')
  terminal.dispose()
})
