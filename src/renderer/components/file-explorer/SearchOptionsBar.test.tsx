import type { FileSearchOptions } from '@shared/types/filesystem.types'
import { fireEvent, render, screen } from '@testing-library/react'
import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'
import '@/i18n'
import { parsePathPatterns, SearchOptionsBar } from './SearchOptionsBar'

function setup(initial: FileSearchOptions = {}): ReturnType<typeof vi.fn> {
  const changed = vi.fn()
  function Host(): React.JSX.Element {
    const [options, setOptions] = useState(initial)
    return (
      <SearchOptionsBar
        options={options}
        onChange={(next) => {
          changed(next)
          setOptions(next)
        }}
      />
    )
  }
  render(<Host />)
  return changed
}

describe('SearchOptionsBar', () => {
  it('toggles each way of matching', () => {
    const changed = setup()
    for (const [name, key] of [
      ['Match case', 'caseSensitive'],
      ['Match whole word', 'wholeWord'],
      ['Use regular expression', 'regex']
    ]) {
      const button = screen.getByRole('button', { name })
      fireEvent.click(button)
      expect(changed).toHaveBeenLastCalledWith(expect.objectContaining({ [key]: true }))
      expect(button).toHaveAttribute('aria-pressed', 'true')
      fireEvent.click(button)
      expect(changed).toHaveBeenLastCalledWith(expect.objectContaining({ [key]: false }))
    }
  })

  it('keeps the text as typed while passing on the patterns', () => {
    const changed = setup()
    expect(screen.queryByRole('textbox')).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Filter paths' }))
    const include = screen.getByRole('textbox', { name: /^Include/ })
    fireEvent.change(include, { target: { value: 'src, ' } })
    expect(include).toHaveValue('src, ')
    expect(changed).toHaveBeenLastCalledWith({ include: ['src'] })
  })

  it('shows path filters that are already in use', () => {
    setup({ exclude: ['dist'] })
    expect(screen.getByRole('textbox', { name: /^Exclude/ })).toHaveValue('dist')
  })

  it('splits patterns at commas outside braces', () => {
    expect(parsePathPatterns(' src, *.{ts,tsx} ,, docs/** ')).toEqual([
      'src',
      '*.{ts,tsx}',
      'docs/**'
    ])
    expect(parsePathPatterns('  ')).toEqual([])
  })
})
