import type { ISearchResultChangeEvent, SearchAddon } from '@xterm/addon-search'
import type { Terminal } from '@xterm/xterm'
import { CaseSensitive, ChevronDown, ChevronUp, Regex, X } from 'lucide-react'
import { useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { logFrontendError } from '@/lib/log-api'

const button =
  'grid size-7 shrink-0 place-items-center rounded hover:bg-secondary aria-pressed:bg-accent disabled:opacity-35'
export const searchDecorations = {
  matchBorder: '#d97706',
  activeMatchBorder: '#0284c7',
  matchOverviewRuler: '#d97706',
  activeMatchColorOverviewRuler: '#0284c7'
}

interface TerminalSearchBarProps {
  addon: SearchAddon
  terminal: Terminal
  onClose: () => void
}

export function TerminalSearchBar({ addon, terminal, onClose }: TerminalSearchBarProps) {
  const { t } = useTranslation('terminal')
  const [query, setQuery] = useState('')
  const [regex, setRegex] = useState(false)
  const [caseSensitive, setCaseSensitive] = useState(false)
  const [results, setResults] = useState<ISearchResultChangeEvent>()
  const [error, setError] = useState('')
  const inputRef = useRef<HTMLInputElement>(null)

  useEffect(() => {
    inputRef.current?.focus()
    const listener = addon.onDidChangeResults(setResults)
    return () => {
      listener.dispose()
      addon.clearDecorations()
      terminal.clearSelection()
    }
  }, [addon, terminal])

  const find = useCallback(
    (direction: 'next' | 'previous' | 'incremental') => {
      setError('')
      if (!query) {
        addon.clearDecorations()
        terminal.clearSelection()
        setResults(undefined)
        return
      }
      try {
        if (regex) new RegExp(query)
        const options = {
          regex,
          caseSensitive,
          incremental: direction === 'incremental',
          decorations: searchDecorations
        }
        if (direction === 'previous') addon.findPrevious(query, options)
        else addon.findNext(query, options)
      } catch (err) {
        addon.clearDecorations()
        terminal.clearSelection()
        setResults(undefined)
        const invalid = err instanceof SyntaxError
        setError(t(invalid ? 'search.invalidRegex' : 'search.failed'))
        void logFrontendError({
          level: 'warn',
          source: 'terminal-search',
          message: invalid ? 'Invalid regex' : 'Search failed'
        })
      }
    },
    [addon, terminal, query, regex, caseSensitive, t]
  )

  useEffect(() => {
    find('incremental')
  }, [find])

  const close = () => {
    onClose()
    terminal.focus()
  }
  const disabled = !query || Boolean(error)
  return (
    <form
      aria-label={t('search.label')}
      className="absolute top-1 right-2 z-30 flex max-w-[calc(100%-1rem)] flex-wrap items-center gap-1 rounded-md border border-border bg-popover p-1 text-foreground shadow-lg"
      onSubmit={(e) => e.preventDefault()}
      onKeyDown={(e) => {
        if (e.nativeEvent.isComposing) return
        if (e.key === 'Escape') {
          e.preventDefault()
          e.stopPropagation()
          close()
        } else if (e.key === 'Enter' && e.target === inputRef.current) {
          e.preventDefault()
          if (!disabled) find(e.shiftKey ? 'previous' : 'next')
        }
      }}
    >
      <input
        ref={inputRef}
        type="text"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        placeholder={t('search.placeholder')}
        aria-label={t('search.label')}
        aria-invalid={Boolean(error)}
        className="h-8 w-44 min-w-16 flex-auto rounded-md border border-input bg-secondary/35 px-2 text-sm"
      />
      <span aria-live="polite" className="text-xs tabular-nums">
        {error ||
          (results &&
            (results.resultCount
              ? results.resultIndex < 0
                ? `${results.resultCount}+`
                : `${results.resultIndex + 1}/${results.resultCount}`
              : t('search.noMatches')))}
      </span>
      <button
        type="button"
        className={button}
        title={t('search.case')}
        aria-label={t('search.case')}
        aria-pressed={caseSensitive}
        onClick={() => setCaseSensitive(!caseSensitive)}
      >
        <CaseSensitive size={16} />
      </button>
      <button
        type="button"
        className={button}
        title={t('search.regex')}
        aria-label={t('search.regex')}
        aria-pressed={regex}
        onClick={() => setRegex(!regex)}
      >
        <Regex size={16} />
      </button>
      <button
        type="button"
        className={button}
        title={t('search.previous')}
        aria-label={t('search.previous')}
        disabled={disabled}
        onClick={() => find('previous')}
      >
        <ChevronUp size={16} />
      </button>
      <button
        type="button"
        className={button}
        title={t('search.next')}
        aria-label={t('search.next')}
        disabled={disabled}
        onClick={() => find('next')}
      >
        <ChevronDown size={16} />
      </button>
      <button
        type="button"
        className={button}
        title={t('search.close')}
        aria-label={t('search.close')}
        onClick={close}
      >
        <X size={16} />
      </button>
    </form>
  )
}
