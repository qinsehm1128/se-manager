import { fireEvent, render, screen } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { DEFAULT_APP_SETTINGS } from '@/types/settings'
import { AgentChatDisplaySettings } from './AgentChatDisplaySettings'

const mockWriteDebounced = vi.fn(() => Promise.resolve({ success: true }))

vi.mock('@/lib/persistence-api', () => ({
  persistenceApi: {
    read: vi.fn(),
    write: vi.fn(() => Promise.resolve({ success: true })),
    writeDebounced: (...args: unknown[]) => mockWriteDebounced(...args)
  }
}))

describe('AgentChatDisplaySettings', () => {
  beforeEach(() => {
    mockWriteDebounced.mockClear()
    useAppSettingsStore.setState({ settings: { ...DEFAULT_APP_SETTINGS }, isLoaded: true })
  })

  it('toggles acpCollapseWorkProcess and offers reset when non-default', () => {
    render(<AgentChatDisplaySettings />)

    const toggle = screen.getByRole('switch', { name: 'Collapse completed work process' })
    expect(toggle).toHaveAttribute('aria-checked', 'true')
    expect(screen.queryByRole('button', { name: /Reset/i })).not.toBeInTheDocument()

    fireEvent.click(toggle)
    expect(useAppSettingsStore.getState().settings.acpCollapseWorkProcess).toBe(false)
    expect(mockWriteDebounced).toHaveBeenCalled()

    const resetBtn = screen.getByRole('button', { name: /Reset/i })
    fireEvent.click(resetBtn)
    expect(useAppSettingsStore.getState().settings.acpCollapseWorkProcess).toBe(true)
  })
})
