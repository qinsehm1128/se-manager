import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import '@/i18n'

const mocks = vi.hoisted(() => ({
  applied: 'dracula',
  update: vi.fn(async () => {}),
  apply: vi.fn(),
  write: vi.fn()
}))
vi.mock('@/hooks/use-app-settings', () => ({ useUpdateAppSettings: () => mocks.update }))
vi.mock('@/hooks/use-color-theme', () => ({ useEffectiveColorThemeId: () => mocks.applied }))
vi.mock('@/lib/log-api', () => ({ logFrontendError: vi.fn(async () => {}) }))
vi.mock('@/lib/persistence-api', () => ({
  CUSTOM_THEMES_KEY: 'themes/custom',
  persistenceApi: { read: vi.fn(), write: mocks.write }
}))
vi.mock('@/lib/themes', async (original) => ({
  ...(await original<typeof import('@/lib/themes')>()),
  applyColorTheme: mocks.apply
}))

import { getColorThemeDefinition } from '@/lib/themes'
import { getCustomColorThemes, setCustomColorThemes } from '@/lib/themes/custom-theme-registry'
import { DEFAULT_APP_SETTINGS } from '@/types/settings'
import { ThemeLibrary } from './ThemeLibrary'

const DEFAULT_THEME = {
  colorTheme: DEFAULT_APP_SETTINGS.colorTheme,
  appearanceMode: DEFAULT_APP_SETTINGS.appearanceMode
}

beforeEach(() => {
  mocks.applied = 'dracula'
  mocks.update.mockClear()
  mocks.apply.mockClear()
  mocks.write.mockReset().mockResolvedValue({ success: true, data: undefined })
  setCustomColorThemes([
    { ...getColorThemeDefinition('dracula'), id: 'sunset', name: 'Sunset', familyId: 'sunset' }
  ])
})

describe('ThemeLibrary', () => {
  it('previews on hover, restores on leave and keeps a click', () => {
    render(<ThemeLibrary />)
    const card = screen.getByRole('button', { name: 'Sunset' })
    fireEvent.mouseEnter(card)
    expect(mocks.apply).toHaveBeenLastCalledWith('sunset')
    fireEvent.mouseLeave(screen.getByRole('list'))
    expect(mocks.apply).toHaveBeenLastCalledWith('dracula')

    fireEvent.mouseEnter(card)
    fireEvent.click(card)
    expect(mocks.update).toHaveBeenCalledWith({ colorTheme: 'sunset', appearanceMode: 'dark' })
    const calls = mocks.apply.mock.calls.length
    fireEvent.mouseLeave(screen.getByRole('list'))
    expect(mocks.apply).toHaveBeenCalledTimes(calls)
  })

  it('restores the applied theme when the page is left during a preview', () => {
    const view = render(<ThemeLibrary />)
    fireEvent.mouseEnter(screen.getByRole('button', { name: 'Sunset' }))
    view.unmount()
    expect(mocks.apply).toHaveBeenLastCalledWith('dracula')
  })

  it('deletes only imported themes, after confirmation, and leaves a deleted one', async () => {
    mocks.applied = 'sunset'
    render(<ThemeLibrary />)
    expect(screen.queryByRole('button', { name: 'Delete Dracula' })).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Delete Sunset' }))
    expect(mocks.write).not.toHaveBeenCalled()
    fireEvent.click(screen.getByRole('button', { name: 'Delete' }))
    await waitFor(() => expect(mocks.update).toHaveBeenCalledWith(DEFAULT_THEME))
    expect(getCustomColorThemes()).toEqual([])
  })

  it('shows why a file could not be imported', async () => {
    render(<ThemeLibrary />)
    fireEvent.change(screen.getByLabelText(/^Import theme/, { selector: 'input' }), {
      target: { files: [Object.assign(new File([], 'x.toml'), { text: async () => 'nonsense' })] }
    })
    expect(await screen.findByRole('alert')).toHaveTextContent(/Ghostty or Alacritty/)
    expect(mocks.update).not.toHaveBeenCalled()
  })
})
