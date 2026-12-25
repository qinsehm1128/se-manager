import { fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const { mockIsTauriContext, mockSetBadgeCount } = vi.hoisted(() => ({
  mockIsTauriContext: vi.fn(() => true),
  mockSetBadgeCount: vi.fn().mockResolvedValue(undefined)
}))

vi.mock('@/lib/tauri-runtime', () => ({
  isTauriContext: mockIsTauriContext
}))

vi.mock('@/lib/tauri-window', () => ({
  getCurrentWindow: () => ({
    setBadgeCount: mockSetBadgeCount
  })
}))

import { useAttentionStore } from '@/stores/attention-store'
import { AttentionNotificationsSettings } from './AttentionNotificationsSettings'

describe('AttentionNotificationsSettings', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    mockIsTauriContext.mockReturnValue(true)
    useAttentionStore.getState().reset()
  })

  afterEach(() => {
    useAttentionStore.getState().reset()
  })

  it('toggles foreground sound policy and supports per-row reset', () => {
    render(<AttentionNotificationsSettings />)

    const soundToggle = screen.getByRole('switch', { name: 'Notification sounds' })
    const foregroundToggle = screen.getByRole('switch', {
      name: 'Play sound while viewing terminal'
    })

    expect(soundToggle).toHaveAttribute('data-state', 'checked')
    expect(foregroundToggle).toHaveAttribute('data-state', 'unchecked')
    expect(foregroundToggle).not.toBeDisabled()

    fireEvent.click(foregroundToggle)
    expect(useAttentionStore.getState().soundPrefs.playWhenViewing).toBe(true)

    // Per-row reset restores default false
    const resetButtons = screen.getAllByRole('button', {
      name: 'Reset Play sound while viewing terminal'
    })
    expect(resetButtons).toHaveLength(1)
    fireEvent.click(resetButtons[0])
    expect(useAttentionStore.getState().soundPrefs.playWhenViewing).toBe(false)

    // Disabling notification sounds disables the foreground toggle
    fireEvent.click(soundToggle)
    expect(useAttentionStore.getState().soundPrefs.enabled).toBe(false)
    expect(foregroundToggle).toBeDisabled()
  })

  it('toggles Dock badge on desktop and clears badge immediately when turned off', () => {
    useAttentionStore.getState().upsertItem({
      kind: 'done',
      projectId: 'proj-1',
      terminalId: 'term-1',
      title: 'Done'
    })

    render(<AttentionNotificationsSettings />)
    const dockToggle = screen.getByRole('switch', { name: 'Dock badge' })
    expect(dockToggle).toHaveAttribute('data-state', 'checked')
    expect(dockToggle).not.toBeDisabled()

    fireEvent.click(dockToggle)
    expect(useAttentionStore.getState().soundPrefs.dockBadgeEnabled).toBe(false)
    expect(mockSetBadgeCount).toHaveBeenCalledWith(undefined)

    // Turning back on restores unread count
    fireEvent.click(dockToggle)
    expect(useAttentionStore.getState().soundPrefs.dockBadgeEnabled).toBe(true)
    expect(mockSetBadgeCount).toHaveBeenLastCalledWith(1)
  })

  it('hides the Dock badge row outside Tauri desktop context', () => {
    mockIsTauriContext.mockReturnValue(false)
    render(<AttentionNotificationsSettings />)

    expect(screen.queryByRole('switch', { name: 'Dock badge' })).not.toBeInTheDocument()
    expect(screen.queryByText('Dock badge')).not.toBeInTheDocument()
    expect(mockSetBadgeCount).not.toHaveBeenCalled()
  })
})
