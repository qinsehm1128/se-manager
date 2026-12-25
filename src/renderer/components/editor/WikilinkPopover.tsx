import { FileText } from 'lucide-react'
import { useEffect, useRef } from 'react'
import { useTranslation } from 'react-i18next'
import type { MarkdownFileEntry } from '@/lib/markdown-wikilink'
import { cn } from '@/lib/utils'

interface AnchorCoords {
  left: number
  top: number
}

interface WikilinkCompletionMenuProps {
  items: MarkdownFileEntry[]
  allFiles: MarkdownFileEntry[]
  selectedIndex: number
  anchor: AnchorCoords
  onSelect: (entry: MarkdownFileEntry) => void
  onHover: (index: number) => void
  onClose: () => void
}

function clampPopoverPosition(anchor: AnchorCoords): { left: number; top: number } {
  if (typeof window === 'undefined') return anchor
  const maxWidth = 320
  const maxHeight = 240
  const left = Math.max(8, Math.min(anchor.left, window.innerWidth - maxWidth - 8))
  const top =
    anchor.top + maxHeight + 12 > window.innerHeight
      ? Math.max(8, anchor.top - maxHeight - 8)
      : Math.max(8, anchor.top + 6)
  return { left, top }
}

export function WikilinkCompletionMenu({
  items,
  allFiles,
  selectedIndex,
  anchor,
  onSelect,
  onHover,
  onClose
}: WikilinkCompletionMenuProps): React.JSX.Element {
  const { t } = useTranslation('settings')
  const menuRef = useRef<HTMLDivElement>(null)
  const pos = clampPopoverPosition(anchor)

  const duplicateStems = new Set<string>()
  const seenStems = new Set<string>()
  for (const file of allFiles) {
    const key = file.stem.toLowerCase()
    if (seenStems.has(key)) duplicateStems.add(key)
    else seenStems.add(key)
  }

  useEffect(() => {
    const onPointerDown = (event: MouseEvent): void => {
      if (menuRef.current && !menuRef.current.contains(event.target as Node)) {
        onClose()
      }
    }
    window.addEventListener('mousedown', onPointerDown)
    return () => window.removeEventListener('mousedown', onPointerDown)
  }, [onClose])

  return (
    <div
      ref={menuRef}
      role="listbox"
      aria-label={t('editor.wikilinkCompletions')}
      data-testid="wikilink-completion-menu"
      className="fixed z-50 max-h-60 w-80 overflow-y-auto rounded-md border border-border bg-popover p-1 text-popover-foreground shadow-md"
      style={{ left: pos.left, top: pos.top }}
    >
      {items.length === 0 ? (
        <div className="px-2 py-1.5 text-xs text-muted-foreground">
          {t('editor.wikilinkNoMatches')}
        </div>
      ) : (
        items.slice(0, 30).map((entry, idx) => {
          const isDuplicate = duplicateStems.has(entry.stem.toLowerCase())
          const active = idx === selectedIndex
          return (
            <button
              key={entry.path}
              type="button"
              role="option"
              aria-selected={active}
              onMouseDown={(event) => {
                event.preventDefault()
                onSelect(entry)
              }}
              onMouseEnter={() => onHover(idx)}
              className={cn(
                'flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-xs transition-colors',
                active ? 'bg-accent text-accent-foreground' : 'hover:bg-accent/60'
              )}
            >
              <FileText size={13} className="shrink-0 text-muted-foreground" />
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-1.5">
                  <span className="truncate font-medium">{entry.stem}</span>
                  {isDuplicate && (
                    <span className="shrink-0 rounded bg-muted px-1 py-0.5 text-3xs text-muted-foreground">
                      {entry.dir || '/'}
                    </span>
                  )}
                </div>
                <div className="truncate font-mono text-2xs text-muted-foreground">
                  {entry.relativePath}
                </div>
              </div>
            </button>
          )
        })
      )}
    </div>
  )
}

interface WikilinkDisambiguationMenuProps {
  query: string
  candidates: MarkdownFileEntry[]
  anchor: AnchorCoords
  onPick: (entry: MarkdownFileEntry) => void
  onClose: () => void
}

export function WikilinkDisambiguationMenu({
  query,
  candidates,
  anchor,
  onPick,
  onClose
}: WikilinkDisambiguationMenuProps): React.JSX.Element {
  const { t } = useTranslation('settings')
  const menuRef = useRef<HTMLDivElement>(null)
  const pos = clampPopoverPosition(anchor)

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') onClose()
    }
    const onPointerDown = (event: MouseEvent): void => {
      if (menuRef.current && !menuRef.current.contains(event.target as Node)) {
        onClose()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    window.addEventListener('mousedown', onPointerDown)
    return () => {
      window.removeEventListener('keydown', onKeyDown)
      window.removeEventListener('mousedown', onPointerDown)
    }
  }, [onClose])

  return (
    <div
      ref={menuRef}
      role="dialog"
      aria-label={t('editor.wikilinkDisambiguateTitle', { target: query })}
      data-testid="wikilink-disambiguation-menu"
      className="fixed z-50 max-h-60 w-80 overflow-y-auto rounded-md border border-border bg-popover p-1 text-popover-foreground shadow-md"
      style={{ left: pos.left, top: pos.top }}
    >
      <div className="border-b border-border/60 px-2 py-1 text-2xs font-medium text-muted-foreground">
        {t('editor.wikilinkDisambiguateTitle', { target: query })}
      </div>
      {candidates.map((entry) => (
        <button
          key={entry.path}
          type="button"
          onClick={() => onPick(entry)}
          className="flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-xs transition-colors hover:bg-accent hover:text-accent-foreground"
        >
          <FileText size={13} className="shrink-0 text-muted-foreground" />
          <span className="min-w-0 flex-1 truncate font-mono">{entry.relativePath}</span>
        </button>
      ))}
    </div>
  )
}
