import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { SettingsRow } from './SettingsGroup'

describe('SettingsRow', () => {
  it('marks a changed row and restores its default', () => {
    const onReset = vi.fn()
    const { container } = render(
      <SettingsRow label="Font size" onReset={onReset}>
        <span>18px</span>
      </SettingsRow>
    )
    expect(container.querySelector('[data-setting-modified="true"]')).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'Reset Font size' }))
    expect(onReset).toHaveBeenCalledTimes(1)
  })

  it('shows neither the dot nor the button at the default value', () => {
    const { container } = render(
      <SettingsRow label="Font size">
        <span>14px</span>
      </SettingsRow>
    )
    expect(container.querySelector('[data-setting-modified="true"]')).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /^Reset/ })).not.toBeInTheDocument()
  })

  it('includes the setting label in the per-row reset button accessible name', () => {
    render(
      <SettingsRow label="Font size" onReset={vi.fn()}>
        <span>18px</span>
      </SettingsRow>
    )
    expect(screen.getByRole('button', { name: 'Reset Font size' })).toBeInTheDocument()
  })
})
