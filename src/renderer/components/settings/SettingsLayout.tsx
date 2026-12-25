import { ChevronLeft, ChevronRight, Search, X } from 'lucide-react'
import {
  createContext,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState
} from 'react'
import { useTranslation } from 'react-i18next'
import { type SettingsSearchEntry, searchSettings } from '@/lib/settings-search'
import { cn } from '@/lib/utils'

function escapeSelectorId(value: string): string {
  if (typeof CSS !== 'undefined' && typeof CSS.escape === 'function') {
    return CSS.escape(value)
  }
  return value.replace(/[^A-Za-z0-9_-]/g, '\\$&')
}

function isNarrowViewport(): boolean {
  return (
    typeof window === 'undefined' ||
    typeof window.matchMedia !== 'function' ||
    !window.matchMedia('(min-width: 768px)').matches
  )
}

/** A settings page listed in the left sidebar. */
export interface SettingsCategory {
  /** Stable id; also the `?section=` deep link and `data-settings-section` value. */
  id: string
  /** Sidebar label. */
  label: string
  /** Optional icon rendered before the label. */
  icon?: React.ReactNode
  /** Heading this page is listed under; adjacent pages with the same group share it. */
  group?: string
}

interface SettingsLayoutProps {
  /** Pages to list in the sidebar, in display order. */
  categories: SettingsCategory[]
  /** Flat search index across every page. */
  searchIndex: readonly SettingsSearchEntry[]
  /** Page content: one {@link SettingsSection} per category. */
  children: React.ReactNode
  /** Optional extra content rendered at the bottom of the sidebar. */
  sidebarFooter?: React.ReactNode
  /** Page to open, e.g. from a deep link. */
  initialSectionId?: string
  /** Element id to scroll to, e.g. from a `#hash` deep link. */
  initialAnchorId?: string
  /** Changes on every navigation so a repeated ?section= or #hash link opens again. */
  sectionRequestKey?: string
}

interface PageTarget {
  id: string
  /** Element inside the page to land on; the page's top when omitted. */
  anchorId?: string
}

const ActivePageContext = createContext<string | undefined>(undefined)

/**
 * One settings page. Inactive pages are hidden, not unmounted, so half-typed
 * forms survive moving between pages.
 */
export function SettingsSection({
  id,
  children,
  className
}: {
  id: string
  children: React.ReactNode
  className?: string
}): React.JSX.Element {
  const activeId = useContext(ActivePageContext)
  return (
    <section
      id={`settings-section-${id}`}
      data-settings-section={id}
      className={cn(
        'scroll-mt-6',
        className,
        activeId !== undefined && activeId !== id && 'hidden'
      )}
    >
      {children}
    </section>
  )
}

/**
 * Shared settings shell: grouped pages and a search box on the left, the open
 * page on the right. Below `md` the two take turns: the list fills the width,
 * and a page opens over it with a way back.
 */
export function SettingsLayout({
  categories,
  searchIndex,
  children,
  sidebarFooter,
  initialSectionId,
  initialAnchorId,
  sectionRequestKey
}: SettingsLayoutProps): React.JSX.Element {
  const { t } = useTranslation('settings')
  const contentRef = useRef<HTMLDivElement | null>(null)
  const navRef = useRef<HTMLElement | null>(null)
  const backButtonRef = useRef<HTMLButtonElement | null>(null)
  const searchInputRef = useRef<HTMLInputElement | null>(null)
  const pendingFocusRef = useRef<'list' | 'detail' | null>(null)
  const handledAnchorRequestRef = useRef<string | null>(null)
  const isListed = (id: string | undefined): id is string =>
    id !== undefined && categories.some((category) => category.id === id)

  const [target, setTarget] = useState<PageTarget | undefined>(() =>
    isListed(initialSectionId) ? { id: initialSectionId, anchorId: initialAnchorId } : undefined
  )
  const [isListOpen, setIsListOpen] = useState(target === undefined)
  const [query, setQuery] = useState('')

  // Follow a new deep link while rendering, not in an effect: the page has to be
  // visible before scrolling to a #hash inside it.
  const request = `${sectionRequestKey ?? ''}:${initialSectionId ?? ''}:${initialAnchorId ?? ''}`
  const [handledRequest, setHandledRequest] = useState(request)
  if (request !== handledRequest) {
    setHandledRequest(request)
    if (isListed(initialSectionId)) {
      setTarget({ id: initialSectionId, anchorId: initialAnchorId })
      setIsListOpen(false)
    }
  }

  const activeId = isListed(target?.id) ? target.id : categories[0]?.id
  const results = useMemo(() => searchSettings(query, searchIndex), [query, searchIndex])
  const isSearching = query.trim().length > 0

  const groups = useMemo(() => {
    const grouped: Array<{ label?: string; pages: SettingsCategory[] }> = []
    for (const category of categories) {
      const last = grouped[grouped.length - 1]
      if (last && last.label === category.group) last.pages.push(category)
      else grouped.push({ label: category.group, pages: [category] })
    }
    return grouped
  }, [categories])

  // Resolve hash-only deep links (`#anchor` without `?section=`) by locating the
  // owning section in the mounted DOM; missing or platform-hidden anchors no-op.
  useLayoutEffect(() => {
    if (!initialAnchorId || categories.some((category) => category.id === initialSectionId)) return
    if (handledAnchorRequestRef.current === request) return
    handledAnchorRequestRef.current = request
    const root = contentRef.current
    if (!root) return
    const anchor = root.querySelector<HTMLElement>(`#${escapeSelectorId(initialAnchorId)}`)
    const sectionId =
      anchor?.closest<HTMLElement>('[data-settings-section]')?.dataset.settingsSection
    if (!sectionId || !categories.some((category) => category.id === sectionId)) return
    setTarget({ id: sectionId, anchorId: initialAnchorId })
    setIsListOpen(false)
  }, [request, initialAnchorId, initialSectionId, categories])

  useEffect(() => {
    const root = contentRef.current
    if (!target || !root) return
    const anchor = target.anchorId
      ? root.querySelector<HTMLElement>(`#${escapeSelectorId(target.anchorId)}`)
      : null
    const page = root.querySelector<HTMLElement>(
      `[data-settings-section="${escapeSelectorId(target.id)}"]`
    )
    ;(anchor ?? page)?.scrollIntoView({ block: 'start' })
  }, [target])

  useEffect(() => {
    if (pendingFocusRef.current === 'detail' && !isListOpen) {
      pendingFocusRef.current = null
      backButtonRef.current?.focus()
      return
    }
    if (pendingFocusRef.current === 'list' && isListOpen) {
      pendingFocusRef.current = null
      const activeButton = activeId
        ? navRef.current?.querySelector<HTMLButtonElement>(
            `[data-category-id="${escapeSelectorId(activeId)}"]`
          )
        : null
      const fallbackButton =
        navRef.current?.querySelector<HTMLButtonElement>('[data-category-button]')
      ;(activeButton ?? fallbackButton ?? searchInputRef.current)?.focus()
    }
  }, [isListOpen, activeId])

  const openPage = (id: string, anchorId?: string): void => {
    if (isListOpen && isNarrowViewport()) {
      pendingFocusRef.current = 'detail'
    }
    setTarget({ id, anchorId })
    setIsListOpen(false)
  }

  const returnToList = (): void => {
    pendingFocusRef.current = 'list'
    setIsListOpen(true)
  }

  const handlePageKeyDown = (event: React.KeyboardEvent<HTMLButtonElement>): void => {
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return
    event.preventDefault()
    const buttons = Array.from(
      navRef.current?.querySelectorAll<HTMLButtonElement>('[data-category-button]') ?? []
    )
    const step = event.key === 'ArrowDown' ? 1 : -1
    const next = (buttons.indexOf(event.currentTarget) + step + buttons.length) % buttons.length
    buttons[next]?.focus()
  }

  return (
    <div className="flex min-h-0 flex-1 overflow-hidden">
      <aside
        className={cn(
          'w-full flex-shrink-0 flex-col border-border/70 bg-sidebar md:flex md:w-56 md:border-r',
          isListOpen ? 'flex' : 'hidden'
        )}
      >
        <div className="shrink-0 px-2 pb-1 pt-2">
          <div className="relative">
            <Search
              size={14}
              className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-muted-foreground"
            />
            <input
              ref={searchInputRef}
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t('layout.searchPlaceholder')}
              aria-label={t('layout.searchAria')}
              className="h-9 w-full rounded-md border border-input/80 bg-secondary/35 pl-8 pr-8 text-xs text-foreground outline-none transition-[border-color,background-color] placeholder:text-muted-foreground/70 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35 md:h-7"
            />
            {query && (
              <button
                type="button"
                onClick={() => setQuery('')}
                aria-label={t('layout.clearSearch')}
                className="absolute right-1.5 top-1/2 flex size-6 -translate-y-1/2 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground focus:outline-none focus-visible:ring-1 focus-visible:ring-ring"
              >
                <X size={14} />
              </button>
            )}
          </div>
        </div>

        <nav
          ref={navRef}
          aria-label={t('layout.categoriesAria')}
          className="flex-1 space-y-4 overflow-y-auto p-2"
        >
          {isSearching ? (
            results.length === 0 ? (
              <p className="px-3 py-8 text-center text-2xs text-muted-foreground">
                {t('layout.noResults', { query: query.trim() })}
              </p>
            ) : (
              <div className="space-y-0.5">
                {results.map((result) => (
                  <button
                    key={`${result.categoryId}-${result.label}`}
                    type="button"
                    onClick={() => openPage(result.categoryId, result.anchorId)}
                    className="flex w-full flex-col items-start gap-0.5 rounded-md px-2 py-1.5 text-left text-xs text-foreground transition-colors hover:bg-secondary focus:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                  >
                    <span className="font-medium">{result.label}</span>
                    <span className="text-2xs text-muted-foreground">
                      {categories.find((c) => c.id === result.categoryId)?.label}
                    </span>
                  </button>
                ))}
              </div>
            )
          ) : (
            groups.map((group) => (
              <div key={group.pages[0].id} className="space-y-0.5">
                {group.label && (
                  <p className="px-2 pb-1 text-2xs font-medium text-muted-foreground">
                    {group.label}
                  </p>
                )}
                {group.pages.map((page) => {
                  const isActive = page.id === activeId
                  return (
                    <button
                      key={page.id}
                      type="button"
                      data-category-button
                      data-category-id={page.id}
                      aria-current={isActive ? 'true' : undefined}
                      onClick={() => openPage(page.id)}
                      onKeyDown={handlePageKeyDown}
                      className={cn(
                        'flex h-11 w-full items-center gap-2 rounded-md px-2 text-left text-sm transition-colors focus:outline-none focus-visible:ring-1 focus-visible:ring-ring md:h-8 md:text-xs',
                        isActive
                          ? 'text-foreground md:bg-foreground/10 md:font-medium'
                          : 'text-foreground hover:bg-secondary/60 md:text-muted-foreground md:hover:text-foreground'
                      )}
                    >
                      {page.icon && (
                        <span className="flex flex-shrink-0 items-center">{page.icon}</span>
                      )}
                      <span className="min-w-0 flex-1 truncate">{page.label}</span>
                      <ChevronRight
                        size={14}
                        aria-hidden="true"
                        className="shrink-0 text-muted-foreground md:hidden"
                      />
                    </button>
                  )
                })}
              </div>
            ))
          )}
        </nav>

        {sidebarFooter && <div className="border-t border-border/70 p-2">{sidebarFooter}</div>}
      </aside>

      <div
        className={cn(
          'min-w-0 flex-1 flex-col bg-background md:flex',
          isListOpen ? 'hidden' : 'flex'
        )}
      >
        <button
          ref={backButtonRef}
          type="button"
          onClick={returnToList}
          className="flex h-11 shrink-0 items-center gap-1 border-b border-border/70 px-3 text-sm text-foreground focus:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring md:hidden"
        >
          <ChevronLeft size={16} aria-hidden="true" />
          {t('layout.back')}
        </button>
        <div ref={contentRef} className="min-h-0 flex-1 overflow-y-auto px-4 py-6 pb-24 md:px-8">
          <div className="mx-auto max-w-[760px]">
            <ActivePageContext.Provider value={activeId}>{children}</ActivePageContext.Provider>
          </div>
        </div>
      </div>
    </div>
  )
}
