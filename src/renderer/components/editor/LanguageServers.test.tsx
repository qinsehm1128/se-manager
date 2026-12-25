import { fireEvent, render, screen } from '@testing-library/react'
import { expect, it, vi } from 'vitest'
import { LanguageServers } from '@/components/settings/LanguageServers'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { DEFAULT_APP_SETTINGS } from '@/types/settings'

vi.mock('@/lib/lsp-api', () => ({
  lspApi: {
    status: async () => [
      { language: 'rust', installed: false, server: 'rust-analyzer' },
      { language: 'python', installed: true, server: 'pyright-langserver' }
    ]
  }
}))
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }))
it('shows status even when disabled and resets only the language service setting', async () => {
  const store = useAppSettingsStore.getState()
  store.resetToDefaults()
  render(<LanguageServers onChange={(value) => store.updateSetting('languageServers', value)} />)
  expect(await screen.findByText('behavior.serverMissing')).toBeTruthy()
  expect(screen.getByText('behavior.serverInstalled')).toBeTruthy()
  fireEvent.click(screen.getByRole('switch'))
  expect(useAppSettingsStore.getState().settings.languageServers).toBe(true)
  fireEvent.click(screen.getByRole('button'))
  expect(useAppSettingsStore.getState().settings).toEqual(DEFAULT_APP_SETTINGS)
})
