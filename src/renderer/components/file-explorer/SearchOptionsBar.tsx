import type { FileSearchOptions } from '@shared/types/filesystem.types'
import { CaseSensitive, ListFilter, Regex, Replace, WholeWord } from 'lucide-react'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { cn } from '@/lib/utils'

const TOGGLES = [
  ['caseSensitive', CaseSensitive],
  ['wholeWord', WholeWord],
  ['regex', Regex]
] as const

/** Commas separate patterns, except inside braces as in `*.{ts,tsx}`. */
export function parsePathPatterns(text: string): string[] {
  return text
    .split(/,(?![^{]*\})/)
    .map((pattern) => pattern.trim())
    .filter(Boolean)
}

interface SearchOptionsBarProps {
  options: FileSearchOptions
  onChange: (options: FileSearchOptions) => void
  /** Absent while there is nothing to replace. */
  onReplace?: () => void
}

export function SearchOptionsBar({
  options,
  onChange,
  onReplace
}: SearchOptionsBarProps): React.JSX.Element {
  const { t } = useTranslation('workspace')
  // The typed text is kept as is: rebuilding it from the patterns would eat a comma just typed.
  const [text, setText] = useState({
    include: options.include?.join(', ') ?? '',
    exclude: options.exclude?.join(', ') ?? ''
  })
  const filtered = Boolean(options.include?.length || options.exclude?.length)
  const [showPaths, setShowPaths] = useState(filtered)
  const buttonClass = (active: boolean): string =>
    cn(
      'inline-flex size-6 items-center justify-center rounded text-muted-foreground hover:bg-sidebar-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring',
      active && 'bg-sidebar-accent text-foreground'
    )

  return (
    <>
      <div className="mt-1 flex items-center gap-0.5">
        {TOGGLES.map(([key, Icon]) => (
          <button
            key={key}
            type="button"
            aria-pressed={Boolean(options[key])}
            aria-label={t(`fileExplorer.${key}`)}
            title={t(`fileExplorer.${key}`)}
            onClick={() => onChange({ ...options, [key]: !options[key] })}
            className={buttonClass(Boolean(options[key]))}
          >
            <Icon size={14} aria-hidden="true" />
          </button>
        ))}
        <button
          type="button"
          aria-label={t('fileExplorer.replace')}
          title={t('fileExplorer.replace')}
          disabled={!onReplace}
          onClick={onReplace}
          className={cn(
            buttonClass(false),
            'ml-auto disabled:pointer-events-none disabled:opacity-40'
          )}
        >
          <Replace size={14} aria-hidden="true" />
        </button>
        <button
          type="button"
          aria-expanded={showPaths}
          aria-label={t('fileExplorer.filterPaths')}
          title={t('fileExplorer.filterPaths')}
          onClick={() => setShowPaths((shown) => !shown)}
          className={buttonClass(filtered)}
        >
          <ListFilter size={14} aria-hidden="true" />
        </button>
      </div>
      {showPaths && (
        <div className="mt-1 space-y-1">
          {(['include', 'exclude'] as const).map((key) => (
            <input
              key={key}
              type="text"
              spellCheck={false}
              aria-label={t(`fileExplorer.${key}Paths`)}
              placeholder={t(`fileExplorer.${key}Paths`)}
              value={text[key]}
              onChange={(event) => {
                const value = event.target.value
                setText((current) => ({ ...current, [key]: value }))
                onChange({ ...options, [key]: parsePathPatterns(value) })
              }}
              className="h-7 w-full rounded border border-sidebar-border bg-transparent px-2 text-xs text-foreground outline-none placeholder:text-muted-foreground/60 focus-visible:ring-1 focus-visible:ring-ring/50"
            />
          ))}
        </div>
      )}
    </>
  )
}
