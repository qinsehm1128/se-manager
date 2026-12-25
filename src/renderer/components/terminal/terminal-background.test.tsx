import { act, fireEvent, render, renderHook, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { TerminalBackgroundSettings } from '@/components/settings/TerminalBackgroundSettings'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { TerminalBackground, useTerminalBackground } from './TerminalBackground'
import { clampOpacity, loadBackground, saveBackground } from './terminal-background'

const mocks = vi.hoisted(() => ({
  read: vi.fn(),
  write: vi.fn(),
  delete: vi.fn(),
  toast: vi.fn(),
  log: vi.fn()
}))
vi.mock('@/lib/persistence-api', () => ({ persistenceApi: mocks }))
vi.mock('@/hooks/use-toast', () => ({ toast: mocks.toast }))
vi.mock('@/lib/log-api', () => ({ logFrontendError: mocks.log }))
vi.mock('@/hooks/use-app-settings', () => ({
  useUpdateAppSetting: () => useAppSettingsStore.getState().updateSetting
}))
vi.mock('react-i18next', () => {
  const t = (key: string) => key
  return { useTranslation: () => ({ t }) }
})
const image = 'data:image/jpeg;base64,/9j/AA=='
const file = new File(['test'], 'photo.jpg', { type: 'image/jpeg' })
beforeEach(() => {
  vi.stubGlobal(
    'Image',
    class {
      decode = vi.fn().mockResolvedValue(undefined)
    }
  )
  mocks.write.mockResolvedValue({ success: true })
  mocks.delete.mockResolvedValue({ success: true })
})
afterEach(() => {
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
  vi.clearAllMocks()
  act(() => useAppSettingsStore.getState().resetToDefaults())
})

it('imports a bounded static frame, changes opacity and removes the stored image', async () => {
  const bitmap = { width: 4096, height: 2048, close: vi.fn() }
  vi.stubGlobal('createImageBitmap', vi.fn().mockResolvedValue(bitmap))
  const drawImage = vi.fn()
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({
    drawImage
  } as unknown as CanvasRenderingContext2D)
  vi.spyOn(HTMLCanvasElement.prototype, 'toDataURL')
    .mockReturnValueOnce('x'.repeat(600000))
    .mockReturnValue(image)
  const { container } = render(<TerminalBackgroundSettings />)
  fireEvent.change(container.querySelector('input[type=file]') as HTMLInputElement, {
    target: { files: [file] }
  })
  await waitFor(() =>
    expect(useAppSettingsStore.getState().settings.terminalBackground).toBeTruthy()
  )
  expect(mocks.write).toHaveBeenCalledWith('themes/terminal-background', {
    revision: expect.any(String),
    image
  })
  expect(drawImage).toHaveBeenLastCalledWith(bitmap, 0, 0, 1280, 640)
  expect(bitmap.close).toHaveBeenCalled()
  fireEvent.change(screen.getByRole('slider'), { target: { value: 19 } })
  expect(useAppSettingsStore.getState().settings.terminalBackgroundOpacity).toBe(19)
  fireEvent.click(screen.getByText('appearance.clearBackground'))
  await waitFor(() => expect(screen.getByRole('slider')).toBeDisabled())
  expect(mocks.delete).toHaveBeenCalledWith('themes/terminal-background')
})

it('reports denied remote store access without persisting a selection', async () => {
  mocks.write.mockResolvedValueOnce({ success: false, code: 'FORBIDDEN' })
  vi.stubGlobal(
    'createImageBitmap',
    vi.fn().mockResolvedValue({ width: 20, height: 20, close: vi.fn() })
  )
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({
    drawImage: vi.fn()
  } as unknown as CanvasRenderingContext2D)
  vi.spyOn(HTMLCanvasElement.prototype, 'toDataURL').mockReturnValue(image)
  const { container } = render(<TerminalBackgroundSettings />)
  fireEvent.change(container.querySelector('input[type=file]') as HTMLInputElement, {
    target: { files: [file] }
  })
  await waitFor(() => expect(mocks.toast).toHaveBeenCalledOnce())
  expect(useAppSettingsStore.getState().settings.terminalBackground).toBeNull()
})

it('applies opacity only to a valid background and disables it at zero', async () => {
  mocks.read.mockResolvedValue({ success: true, data: { revision: '1', image } })
  useAppSettingsStore
    .getState()
    .updateSettings({ terminalBackground: '1', terminalBackgroundOpacity: 100 })
  const { result } = renderHook(useTerminalBackground, { wrapper: TerminalBackground })
  await waitFor(() =>
    expect(result.current).toMatchObject({
      '--terminal-wallpaper': `url("${image}")`,
      '--terminal-wallpaper-opacity': 0.25
    })
  )
  act(() => useAppSettingsStore.getState().updateSetting('terminalBackgroundOpacity', 0))
  expect(result.current).toBeUndefined()
  expect(clampOpacity(Number.NaN)).toBe(0)
  expect(clampOpacity(-1)).toBe(0)
})

it.each([
  { success: false },
  { success: true, data: { revision: 'other', image } },
  { success: true, data: { revision: '1', image: 'https://invalid.example/test' } }
])('falls back to solid color without logging image data', async (response) => {
  mocks.read.mockResolvedValue(response)
  useAppSettingsStore.getState().updateSetting('terminalBackground', '1')
  const { result } = renderHook(useTerminalBackground, { wrapper: TerminalBackground })
  await waitFor(() => expect(mocks.toast).toHaveBeenCalledOnce())
  expect(result.current).toBeUndefined()
  expect(JSON.stringify(mocks.log.mock.calls)).not.toContain(image)
})

it('rejects unsupported files and stored bytes that cannot decode', async () => {
  await expect(
    saveBackground(new File(['test'], 'x.svg', { type: 'image/svg+xml' }))
  ).rejects.toThrow()
  vi.stubGlobal(
    'Image',
    class {
      decode = vi.fn().mockRejectedValue(new Error('corrupt'))
    }
  )
  mocks.read.mockResolvedValue({ success: true, data: { revision: '1', image } })
  await expect(loadBackground('1')).rejects.toThrow('corrupt')
  expect(mocks.write).not.toHaveBeenCalled()
})
