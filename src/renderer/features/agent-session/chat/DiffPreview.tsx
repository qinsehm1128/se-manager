import { AlignLeft, Columns2, FileDiff } from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import { useRuntimeTranslation } from '@/i18n/use-runtime-translation'
import type { DiffContent } from '@/lib/acp-api'
import {
  type GitDiffViewMode,
  loadGitDiffViewMode,
  type ParsedDiffLine,
  saveGitDiffViewMode
} from '@/lib/parse-unified-diff'
import { cn } from '@/lib/utils'
import {
  buildChatDiffModel,
  CHAT_DIFF_SPLIT_MIN_WIDTH_PX,
  resolveEffectiveDiffViewMode
} from './diff-preview-model'

interface DiffPreviewProps {
  diff: DiffContent
  /** Optional initial view mode override (defaults to persisted preference). */
  initialMode?: GitDiffViewMode
}

function splitCellClass(cell: ParsedDiffLine | null): string {
  if (!cell) return 'bg-muted/20 text-muted-foreground/40'
  if (cell.kind === 'addition') return 'bg-success/10 text-success'
  if (cell.kind === 'deletion') return 'bg-destructive/10 text-destructive'
  return 'text-muted-foreground'
}

function SplitDiffCell({
  cell,
  side
}: {
  cell: ParsedDiffLine | null
  side: 'left' | 'right'
}): React.JSX.Element {
  const lineNumber = side === 'left' ? cell?.oldLineNumber : cell?.newLineNumber
  const prefix = cell?.kind === 'addition' ? '+' : cell?.kind === 'deletion' ? '−' : cell ? ' ' : ''

  return (
    <div
      data-diff-side={side}
      className={cn(
        'flex min-w-0 items-start gap-1.5 px-1.5 py-px',
        side === 'left' && 'border-r border-border/40',
        splitCellClass(cell)
      )}
    >
      <span className="w-7 shrink-0 select-none text-right tabular-nums opacity-50">
        {lineNumber ?? ''}
      </span>
      <span className="w-3 shrink-0 select-none text-center opacity-60">{prefix}</span>
      <span className="min-w-0 flex-1 whitespace-pre-wrap break-all">{cell?.text ?? ''}</span>
    </div>
  )
}

/**
 * File-diff renderer supporting both stacked (inline) and side-by-side (split)
 * modes backed by `parseUnifiedDiffSplit`. Automatically falls back to stacked
 * mode when the container width is narrower than `CHAT_DIFF_SPLIT_MIN_WIDTH_PX`.
 */
export function DiffPreview({ diff, initialMode }: DiffPreviewProps): React.JSX.Element {
  const t = useRuntimeTranslation('chat')
  const containerRef = useRef<HTMLDivElement | null>(null)
  const [preferredMode, setPreferredMode] = useState<GitDiffViewMode>(
    () => initialMode ?? loadGitDiffViewMode()
  )
  const [containerWidth, setContainerWidth] = useState<number | null>(null)

  useEffect(() => {
    const el = containerRef.current
    if (!el) return

    const updateWidth = (width: number): void => {
      if (width > 0) {
        setContainerWidth(width)
      }
    }

    updateWidth(el.clientWidth || el.getBoundingClientRect().width)

    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver((entries) => {
      const entry = entries[0]
      if (!entry) return
      updateWidth(entry.contentRect.width)
    })
    observer.observe(el)
    return () => observer.disconnect()
  }, [])

  const model = useMemo(
    () => buildChatDiffModel({ oldText: diff.oldText, newText: diff.newText }),
    [diff.oldText, diff.newText]
  )
  const isNewFile = diff.oldText == null
  const isNarrow =
    containerWidth !== null && containerWidth > 0 && containerWidth < CHAT_DIFF_SPLIT_MIN_WIDTH_PX
  const effectiveMode = resolveEffectiveDiffViewMode(preferredMode, containerWidth)

  const handleSelectMode = (mode: GitDiffViewMode): void => {
    setPreferredMode(mode)
    saveGitDiffViewMode(mode)
  }

  return (
    <div
      ref={containerRef}
      data-diff-mode={effectiveMode}
      className="rounded border border-border/50 bg-background/50 text-xs"
    >
      <div className="flex items-center gap-2 border-b border-border/40 px-2 py-1">
        <FileDiff size={12} className="shrink-0 text-muted-foreground" />
        <span className="truncate font-mono text-2xs">{diff.path}</span>
        {isNewFile && (
          <span className="shrink-0 rounded bg-success/15 px-1 text-3xs text-success">
            {t('diff.newFile', 'new')}
          </span>
        )}
        <span className="ml-auto shrink-0 font-mono text-3xs text-muted-foreground">
          <span className="text-success">+{model.added}</span>{' '}
          <span className="text-destructive">−{model.removed}</span>
        </span>
        <div className="inline-flex shrink-0 items-center rounded border border-border/50 bg-background/70 p-0.5">
          <button
            type="button"
            onClick={() => handleSelectMode('inline')}
            aria-label={t('diff.inline', 'Inline diff')}
            aria-pressed={effectiveMode === 'inline'}
            title={t('diff.inline', 'Inline diff')}
            className={cn(
              'inline-flex h-5 w-5 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring',
              effectiveMode === 'inline' && 'bg-secondary text-foreground'
            )}
          >
            <AlignLeft size={11} />
          </button>
          <button
            type="button"
            disabled={isNarrow}
            onClick={() => handleSelectMode('split')}
            aria-label={t('diff.sideBySide', 'Side-by-side diff')}
            aria-pressed={effectiveMode === 'split'}
            title={
              isNarrow
                ? t('diff.narrowInlineOnly', 'Side-by-side diff requires a wider pane')
                : t('diff.sideBySide', 'Side-by-side diff')
            }
            className={cn(
              'inline-flex h-5 w-5 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-40',
              effectiveMode === 'split' && 'bg-secondary text-foreground'
            )}
          >
            <Columns2 size={11} />
          </button>
        </div>
      </div>
      <div className="max-h-56 overflow-auto font-mono text-2xs leading-snug">
        {model.inlineLines.length === 0 ? (
          <div className="px-2 py-2 text-muted-foreground">
            {t('diff.noChanges', 'No line changes')}
          </div>
        ) : effectiveMode === 'split' ? (
          <div className="divide-y divide-border/20">
            {model.splitRows.map((row, index) => {
              if (row.fullWidth) {
                return (
                  <div
                    key={index}
                    className="bg-muted/30 px-2 py-0.5 text-3xs text-muted-foreground/80"
                  >
                    {row.fullWidth.raw}
                  </div>
                )
              }
              return (
                <div key={index} className="grid grid-cols-2" data-testid="diff-split-row">
                  <SplitDiffCell cell={row.left} side="left" />
                  <SplitDiffCell cell={row.right} side="right" />
                </div>
              )
            })}
          </div>
        ) : (
          <div className="p-1.5">
            {model.inlineLines.map((line, index) => {
              if (line.kind === 'header' || line.kind === 'meta') {
                return (
                  <div
                    key={index}
                    className="my-0.5 rounded-sm bg-muted/30 px-1.5 py-0.5 text-3xs text-muted-foreground/80"
                  >
                    {line.raw}
                  </div>
                )
              }
              return (
                <div
                  key={index}
                  data-testid="diff-inline-row"
                  className={cn(
                    'flex items-start gap-1.5 whitespace-pre-wrap px-1',
                    line.kind === 'addition' && 'bg-success/10 text-success',
                    line.kind === 'deletion' && 'bg-destructive/10 text-destructive',
                    line.kind === 'context' && 'text-muted-foreground'
                  )}
                >
                  <span className="w-7 shrink-0 select-none text-right tabular-nums opacity-50">
                    {line.oldLineNumber ?? ''}
                  </span>
                  <span className="w-7 shrink-0 select-none text-right tabular-nums opacity-50">
                    {line.newLineNumber ?? ''}
                  </span>
                  <span className="w-3 shrink-0 select-none text-center opacity-60">
                    {line.kind === 'addition' ? '+' : line.kind === 'deletion' ? '−' : ' '}
                  </span>
                  <span className="min-w-0 flex-1 break-all">{line.text}</span>
                </div>
              )
            })}
          </div>
        )}
      </div>
    </div>
  )
}
