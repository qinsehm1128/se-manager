import { fireEvent, render, screen, within } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { SettingsSearchEntry } from '@/lib/settings-search'
import { type SettingsCategory, SettingsLayout, SettingsSection } from './SettingsLayout'

// jsdom does not implement this; the layout uses it to land on a page or anchor.
window.HTMLElement.prototype.scrollIntoView = vi.fn()

beforeEach(() => {
  ;(window.HTMLElement.prototype.scrollIntoView as ReturnType<typeof vi.fn>).mockClear()
})

const categories: SettingsCategory[] = [
  { id: 'appearance', label: 'Appearance' },
  { id: 'shell', label: 'Shell' },
  { id: 'mcp-servers', label: 'MCP Servers' },
  { id: 'updates', label: 'Updates' }
]

const searchIndex: SettingsSearchEntry[] = [
  { categoryId: 'appearance', label: 'Font Family', description: 'monospace font' },
  { categoryId: 'shell', label: 'Default Shell', keywords: ['bash'] },
  {
    categoryId: 'mcp-servers',
    label: 'MCP Servers',
    description: 'Manage stdio, HTTP, and SSE servers.',
    keywords: ['model context protocol']
  },
  { categoryId: 'updates', label: 'Auto-update', description: 'check for updates' }
]

function renderLayout(initialSectionId?: string) {
  return render(
    <SettingsLayout
      categories={categories}
      searchIndex={searchIndex}
      initialSectionId={initialSectionId}
    >
      <SettingsSection id="appearance">
        <h2>Appearance</h2>
      </SettingsSection>
      <SettingsSection id="shell">
        <h2>Shell</h2>
      </SettingsSection>
      <SettingsSection id="mcp-servers">
        <h2>MCP Servers</h2>
      </SettingsSection>
      <SettingsSection id="updates">
        <h2>Updates</h2>
      </SettingsSection>
    </SettingsLayout>
  )
}

describe('SettingsLayout', () => {
  it('renders all categories in the sidebar', () => {
    renderLayout()
    const nav = screen.getByRole('navigation', { name: /settings categories/i })
    expect(nav).toBeInTheDocument()
    for (const category of categories) {
      expect(screen.getByRole('button', { name: category.label })).toBeInTheDocument()
    }
  })

  it('marks the first category active by default', () => {
    renderLayout()
    expect(screen.getByRole('button', { name: 'Appearance' })).toHaveAttribute(
      'aria-current',
      'true'
    )
  })

  it('scrolls to a section and activates it when a category is clicked', () => {
    renderLayout()
    const shellButton = screen.getByRole('button', { name: 'Shell' })
    fireEvent.click(shellButton)
    expect(window.HTMLElement.prototype.scrollIntoView).toHaveBeenCalled()
    expect(shellButton).toHaveAttribute('aria-current', 'true')
  })

  it('opens at the section a deep link names', () => {
    const { container } = renderLayout('updates')
    const scroll = window.HTMLElement.prototype.scrollIntoView as ReturnType<typeof vi.fn>
    expect(scroll.mock.contexts).toContain(
      container.querySelector('[data-settings-section="updates"]')
    )
    expect(screen.getByRole('button', { name: 'Updates' })).toHaveAttribute('aria-current', 'true')
  })

  it('scrolls again when a new navigation repeats the same section link', () => {
    const scroll = window.HTMLElement.prototype.scrollIntoView as ReturnType<typeof vi.fn>
    const tree = (key: string) => (
      <SettingsLayout
        categories={categories}
        searchIndex={searchIndex}
        initialSectionId="updates"
        sectionRequestKey={key}
      >
        <SettingsSection id="appearance">
          <h2>Appearance</h2>
        </SettingsSection>
        <SettingsSection id="updates">
          <h2>Updates</h2>
        </SettingsSection>
      </SettingsLayout>
    )
    const { rerender } = render(tree('nav-1'))
    const before = scroll.mock.calls.length
    rerender(tree('nav-1'))
    expect(scroll.mock.calls.length).toBe(before)
    rerender(tree('nav-2'))
    expect(scroll.mock.calls.length).toBe(before + 1)
  })

  it('renders the section content tagged with the category id', () => {
    const { container } = renderLayout()
    expect(container.querySelector('[data-settings-section="appearance"]')).toBeInTheDocument()
    expect(container.querySelector('#settings-section-shell')).toBeInTheDocument()
  })

  it('filters to matching settings when searching', () => {
    renderLayout()
    const search = screen.getByLabelText('Search settings')
    fireEvent.change(search, { target: { value: 'font' } })
    expect(screen.getByText('Font Family')).toBeInTheDocument()
    // Non-matching categories are not shown as plain category buttons while searching.
    expect(screen.queryByRole('button', { name: 'Updates' })).not.toBeInTheDocument()
  })

  it('matches a setting via keywords', () => {
    renderLayout()
    const search = screen.getByLabelText('Search settings')
    fireEvent.change(search, { target: { value: 'bash' } })
    expect(screen.getByText('Default Shell')).toBeInTheDocument()
    fireEvent.change(search, { target: { value: 'model context protocol' } })
    expect(screen.getAllByText('MCP Servers').length).toBeGreaterThan(0)
  })

  it('shows an empty state when no settings match', () => {
    renderLayout()
    const search = screen.getByLabelText('Search settings')
    fireEvent.change(search, { target: { value: 'zzzzz' } })
    expect(screen.getByText(/no settings match/i)).toBeInTheDocument()
  })

  it('selecting a search result scrolls to its section', () => {
    renderLayout()
    const search = screen.getByLabelText('Search settings')
    fireEvent.change(search, { target: { value: 'font' } })
    fireEvent.click(screen.getByText('Font Family'))
    expect(window.HTMLElement.prototype.scrollIntoView).toHaveBeenCalled()
  })

  it('clears the search when the clear button is pressed', () => {
    renderLayout()
    const search = screen.getByLabelText('Search settings') as HTMLInputElement
    fireEvent.change(search, { target: { value: 'font' } })
    fireEvent.click(screen.getByLabelText('Clear search'))
    expect(search.value).toBe('')
    // Category buttons return after clearing.
    expect(screen.getByRole('button', { name: 'Updates' })).toBeInTheDocument()
  })

  it('shows only the open page and keeps what was typed in the others', () => {
    const { container } = render(
      <SettingsLayout categories={categories} searchIndex={searchIndex}>
        <SettingsSection id="appearance">
          <input aria-label="Draft" />
        </SettingsSection>
        <SettingsSection id="shell">
          <h2>Shell</h2>
        </SettingsSection>
      </SettingsLayout>
    )
    const page = (id: string) => container.querySelector(`[data-settings-section="${id}"]`)
    expect(page('appearance')).not.toHaveClass('hidden')
    expect(page('shell')).toHaveClass('hidden')

    fireEvent.change(screen.getByLabelText('Draft'), { target: { value: 'half typed' } })
    fireEvent.click(screen.getByRole('button', { name: 'Shell' }))
    expect(page('appearance')).toHaveClass('hidden')
    expect(page('shell')).not.toHaveClass('hidden')

    fireEvent.click(screen.getByRole('button', { name: 'Appearance' }))
    expect(screen.getByLabelText('Draft')).toHaveValue('half typed')
  })

  it('lists adjacent pages of one group under a single heading', () => {
    render(
      <SettingsLayout
        categories={[
          { id: 'appearance', label: 'Appearance', group: 'General' },
          { id: 'shell', label: 'Shell', group: 'General' },
          { id: 'updates', label: 'Updates', group: 'System' }
        ]}
        searchIndex={searchIndex}
      >
        <SettingsSection id="appearance">
          <h2>Appearance</h2>
        </SettingsSection>
      </SettingsLayout>
    )
    const general = screen.getByText('General').parentElement as HTMLElement
    expect(within(general).getAllByRole('button')).toHaveLength(2)
    const system = screen.getByText('System').parentElement as HTMLElement
    expect(within(system).getByRole('button', { name: 'Updates' })).toBeInTheDocument()
  })

  it('takes turns between the list and the page on a narrow screen', () => {
    const { container } = renderLayout()
    const list = container.querySelector('aside')
    // Without a deep link the list comes first; `md:flex` keeps both on wide screens.
    expect(list).toHaveClass('flex', 'md:flex')
    fireEvent.click(screen.getByRole('button', { name: 'Shell' }))
    expect(list).toHaveClass('hidden', 'md:flex')
    fireEvent.click(screen.getByRole('button', { name: 'All settings' }))
    expect(list).not.toHaveClass('hidden')
  })

  it('opens straight on the page a deep link names on a narrow screen', () => {
    const { container } = renderLayout('updates')
    expect(container.querySelector('aside')).toHaveClass('hidden', 'md:flex')
  })

  it('lands on the anchor a search result names', () => {
    const { container } = render(
      <SettingsLayout
        categories={categories}
        searchIndex={[{ categoryId: 'shell', anchorId: 'login-shell', label: 'Login shell' }]}
      >
        <SettingsSection id="appearance">
          <h2>Appearance</h2>
        </SettingsSection>
        <SettingsSection id="shell">
          <div id="login-shell" />
        </SettingsSection>
      </SettingsLayout>
    )
    fireEvent.change(screen.getByLabelText('Search settings'), { target: { value: 'login' } })
    fireEvent.click(screen.getByText('Login shell'))
    const scroll = window.HTMLElement.prototype.scrollIntoView as ReturnType<typeof vi.fn>
    expect(scroll.mock.contexts).toContain(container.querySelector('#login-shell'))
    expect(container.querySelector('[data-settings-section="shell"]')).not.toHaveClass('hidden')
  })

  it('moves between pages with the arrow keys and wraps around', () => {
    renderLayout()
    const first = screen.getByRole('button', { name: 'Appearance' })
    first.focus()
    fireEvent.keyDown(first, { key: 'ArrowUp' })
    const last = screen.getByRole('button', { name: 'Updates' })
    expect(last).toHaveFocus()
    fireEvent.keyDown(last, { key: 'ArrowDown' })
    expect(first).toHaveFocus()
  })

  it('switches to the section containing a hash-only anchor, repeats on re-navigation, and ignores hidden anchors', () => {
    const scroll = window.HTMLElement.prototype.scrollIntoView as ReturnType<typeof vi.fn>
    const tree = (anchor: string, key: string) => (
      <SettingsLayout
        categories={categories}
        searchIndex={searchIndex}
        initialAnchorId={anchor}
        sectionRequestKey={key}
      >
        <SettingsSection id="appearance">
          <h2>Appearance</h2>
        </SettingsSection>
        <SettingsSection id="shell">
          <div id="shell-anchor" />
        </SettingsSection>
      </SettingsLayout>
    )

    const { container, rerender } = render(tree('shell-anchor', 'nav-1'))
    expect(container.querySelector('[data-settings-section="shell"]')).not.toHaveClass('hidden')
    expect(screen.getByRole('button', { name: 'Shell' })).toHaveAttribute('aria-current', 'true')
    expect(scroll.mock.contexts).toContain(container.querySelector('#shell-anchor'))

    fireEvent.click(screen.getByRole('button', { name: 'Appearance' }))
    expect(container.querySelector('[data-settings-section="shell"]')).toHaveClass('hidden')

    scroll.mockClear()
    rerender(tree('shell-anchor', 'nav-2'))
    expect(container.querySelector('[data-settings-section="shell"]')).not.toHaveClass('hidden')
    expect(scroll.mock.contexts).toContain(container.querySelector('#shell-anchor'))

    expect(() => rerender(tree('platform-hidden-anchor', 'nav-3'))).not.toThrow()
  })

  it('moves focus sensibly when switching between list and detail on a narrow screen', () => {
    renderLayout()
    const shellButton = screen.getByRole('button', { name: 'Shell' })
    shellButton.focus()
    fireEvent.click(shellButton)
    const backButton = screen.getByRole('button', { name: 'All settings' })
    expect(backButton).toHaveFocus()

    fireEvent.click(backButton)
    expect(shellButton).toHaveFocus()
  })
})
