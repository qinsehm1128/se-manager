import { fireEvent, render, screen } from '@testing-library/react'
import type { ISearchResultChangeEvent, SearchAddon } from '@xterm/addon-search'
import type { Terminal } from '@xterm/xterm'
import { expect, it, vi } from 'vitest'
import { TerminalSearchBar } from './TerminalSearchBar'

vi.mock('@/lib/log-api', () => ({ logFrontendError: vi.fn() }))
vi.mock('react-i18next', () => {
  const t = (key: string) => key
  return { useTranslation: () => ({ t }) }
})

function setup() {
  let report: (r: ISearchResultChangeEvent) => void
  const dispose = vi.fn()
  const addon = {
    onDidChangeResults: (listener: typeof report) => {
      report = listener
      return { dispose }
    },
    clearDecorations: vi.fn(),
    findNext: vi.fn(() => report({ resultIndex: 1, resultCount: 3 })),
    findPrevious: vi.fn(() => report({ resultIndex: 0, resultCount: 3 }))
  }
  const terminal = { focus: vi.fn(), clearSelection: vi.fn() }
  const onClose = vi.fn()
  const view = render(
    <TerminalSearchBar
      terminal={terminal as unknown as Terminal}
      addon={addon as unknown as SearchAddon}
      onClose={onClose}
    />
  )
  return { addon, terminal, dispose, onClose, view, input: screen.getByRole('textbox') }
}

it('navigates decorated results, switches case and regex modes and returns focus', () => {
  const { input, addon, terminal, dispose, onClose, view } = setup()
  expect(document.activeElement).toBe(input)
  fireEvent.change(input, { target: { value: 'a+' } })
  fireEvent.click(screen.getByLabelText('search.case'))
  fireEvent.click(screen.getByLabelText('search.regex'))
  fireEvent.keyDown(input, { key: 'Enter' })
  expect(addon.findNext).toHaveBeenCalledWith(
    'a+',
    expect.objectContaining({ caseSensitive: true, regex: true, incremental: false })
  )
  expect(screen.getByText('2/3')).toBeTruthy()
  fireEvent.keyDown(input, { key: 'Enter', shiftKey: true })
  expect(screen.getByText('1/3')).toBeTruthy()
  fireEvent.keyDown(input, { key: 'Escape' })
  expect(onClose).toHaveBeenCalled()
  expect(terminal.focus).toHaveBeenCalled()
  view.unmount()
  expect(dispose).toHaveBeenCalled()
  expect(addon.clearDecorations).toHaveBeenCalled()
})

it('blocks invalid patterns before passing them to xterm, and recovers', () => {
  const { input, addon } = setup()
  fireEvent.click(screen.getByLabelText('search.regex'))
  fireEvent.change(input, { target: { value: '[' } })
  expect(screen.getByText('search.invalidRegex')).toBeTruthy()
  expect(addon.findNext).not.toHaveBeenCalled()
  fireEvent.change(input, { target: { value: '[abc]' } })
  expect(screen.getByText('2/3')).toBeTruthy()
})
