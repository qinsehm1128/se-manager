import { AlertTriangle, FileText, Folder, Lock, Search } from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Button } from '@/components/ui/button'
import {
  type ArchiveEntryInfo,
  type ArchiveEntryPreview,
  type ArchiveListing,
  listArchiveEntries,
  readArchiveEntry
} from '@/lib/document-preview-api'
import { cn } from '@/lib/utils'
import { PreviewFailure } from './FilePreview'

interface ArchivePreviewProps {
  filePath: string
}

const INITIAL_VISIBLE_LIMIT = 200

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

export function ArchivePreview({ filePath }: ArchivePreviewProps): React.JSX.Element {
  const [attempt, setAttempt] = useState(0)
  return (
    <ArchivePreviewSession
      key={`${filePath}:${attempt}`}
      filePath={filePath}
      onRetry={() => setAttempt((n) => n + 1)}
    />
  )
}

function ArchivePreviewSession({
  filePath,
  onRetry
}: {
  filePath: string
  onRetry: () => void
}): React.JSX.Element {
  const { t } = useTranslation('settings')
  const [listing, setListing] = useState<ArchiveListing | null>(null)
  const [failure, setFailure] = useState<{ code?: string; detail?: string } | null>(null)
  const [query, setQuery] = useState('')
  const [visibleLimit, setVisibleLimit] = useState(INITIAL_VISIBLE_LIMIT)
  const [selectedEntry, setSelectedEntry] = useState<ArchiveEntryInfo | null>(null)
  const [entryState, setEntryState] = useState<
    | { status: 'idle' }
    | { status: 'loading' }
    | { status: 'loaded'; preview: ArchiveEntryPreview }
    | { status: 'error'; code?: string; message: string }
  >({ status: 'idle' })

  useEffect(() => {
    const controller = new AbortController()
    let active = true
    void listArchiveEntries(filePath, controller.signal).then((result) => {
      if (!active) return
      if (!result.success || !result.data) {
        if (!result.success && result.code === 'ABORTED') return
        setFailure({
          code: result.success ? undefined : result.code,
          detail: result.success ? undefined : result.error
        })
        return
      }
      setListing(result.data)
    })
    return () => {
      active = false
      controller.abort()
    }
  }, [filePath])

  useEffect(() => {
    if (!selectedEntry) {
      setEntryState({ status: 'idle' })
      return
    }
    if (selectedEntry.isDir) {
      setEntryState({
        status: 'error',
        code: 'ENTRY_IS_DIRECTORY',
        message: t('editor.archiveDirectoryEntry')
      })
      return
    }
    if (selectedEntry.encrypted) {
      setEntryState({
        status: 'error',
        code: 'ENTRY_ENCRYPTED',
        message: t('editor.archiveEncryptedEntry')
      })
      return
    }
    const controller = new AbortController()
    let active = true
    setEntryState({ status: 'loading' })
    void readArchiveEntry(filePath, selectedEntry.path, controller.signal).then((result) => {
      if (!active) return
      if (!result.success || !result.data) {
        if (!result.success && result.code === 'ABORTED') return
        const code = result.success ? undefined : result.code
        const message =
          code === 'BINARY_ENTRY'
            ? t('editor.archiveBinaryEntry')
            : code === 'ENTRY_TOO_LARGE'
              ? t('editor.archiveEntryTooLarge')
              : code === 'ENTRY_ENCRYPTED'
                ? t('editor.archiveEncryptedEntry')
                : code === 'ENTRY_IS_DIRECTORY'
                  ? t('editor.archiveDirectoryEntry')
                  : result.success
                    ? t('editor.previewFailed')
                    : result.error
        setEntryState({ status: 'error', code, message })
        return
      }
      setEntryState({ status: 'loaded', preview: result.data })
    })
    return () => {
      active = false
      controller.abort()
    }
  }, [filePath, selectedEntry, t])

  const filteredEntries = useMemo(() => {
    if (!listing) return []
    const needle = query.trim().toLowerCase()
    if (!needle) return listing.entries
    return listing.entries.filter((entry) => entry.path.toLowerCase().includes(needle))
  }, [listing, query])

  if (failure) {
    const detail =
      failure.code === 'ARCHIVE_LIMIT_EXCEEDED'
        ? t('editor.archiveLimitExceeded')
        : failure.code === 'INVALID_ARCHIVE'
          ? t('editor.archiveCorrupt')
          : failure.detail
    return <PreviewFailure filePath={filePath} onRetry={onRetry} detail={detail} />
  }

  if (!listing) {
    return (
      <div
        role="status"
        className="flex h-full items-center justify-center text-sm text-muted-foreground"
      >
        {t('editor.loading')}
      </div>
    )
  }

  const visibleEntries = filteredEntries.slice(0, visibleLimit)

  return (
    <div className="flex h-full w-full flex-col overflow-hidden bg-background">
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border/70 px-3 py-1.5 text-xs">
        <div className="flex items-center gap-2 text-muted-foreground">
          <span className="rounded bg-secondary px-1.5 py-0.5 font-mono text-2xs uppercase text-foreground">
            {listing.format}
          </span>
          <span className="tabular-nums">
            {t('editor.archiveSummary', {
              count: listing.entryCount,
              size: formatBytes(listing.totalUncompressedSize)
            })}
          </span>
        </div>

        <div className="relative flex min-w-44 max-w-xs flex-1 items-center">
          <Search
            size={13}
            aria-hidden="true"
            className="pointer-events-none absolute left-2 text-muted-foreground"
          />
          <input
            type="search"
            value={query}
            onChange={(event) => {
              setQuery(event.target.value)
              setVisibleLimit(INITIAL_VISIBLE_LIMIT)
            }}
            placeholder={t('editor.archiveSearchPlaceholder')}
            aria-label={t('editor.archiveSearchPlaceholder')}
            className="h-6 w-full rounded border border-border bg-background pl-7 pr-2 text-xs text-foreground placeholder:text-muted-foreground focus:outline-none focus:ring-1 focus:ring-ring"
          />
        </div>
      </div>

      <div className="flex min-h-0 flex-1 flex-col md:flex-row">
        <div className="flex min-h-0 flex-1 flex-col overflow-auto border-b border-border/70 md:max-w-[46%] md:border-b-0 md:border-r">
          {visibleEntries.length === 0 ? (
            <div className="flex h-full items-center justify-center p-4 text-xs text-muted-foreground">
              {t('editor.archiveNoMatches')}
            </div>
          ) : (
            <ul className="divide-y divide-border/40">
              {visibleEntries.map((entry, idx) => {
                const active = selectedEntry?.path === entry.path
                return (
                  <li key={`${entry.path}:${idx}`}>
                    <button
                      type="button"
                      onClick={() => setSelectedEntry(entry)}
                      className={cn(
                        'flex w-full items-center gap-2 px-3 py-1.5 text-left text-xs transition-colors hover:bg-secondary/60',
                        active && 'bg-secondary text-foreground'
                      )}
                    >
                      {entry.isDir ? (
                        <Folder size={13} className="shrink-0 text-muted-foreground" />
                      ) : (
                        <FileText size={13} className="shrink-0 text-muted-foreground" />
                      )}
                      <span className="min-w-0 flex-1 truncate font-mono">{entry.path}</span>
                      {entry.hasTraversal && (
                        <span
                          title={t('editor.archiveTraversalPath')}
                          className="inline-flex shrink-0 items-center gap-0.5 rounded bg-warning/15 px-1 py-0.5 text-3xs text-warning"
                        >
                          <AlertTriangle size={10} />
                          <span>..</span>
                        </span>
                      )}
                      {entry.encrypted && (
                        <Lock
                          size={11}
                          aria-label={t('editor.archiveEncryptedEntry')}
                          className="shrink-0 text-muted-foreground"
                        />
                      )}
                      <span className="shrink-0 tabular-nums text-muted-foreground">
                        {entry.isDir ? '—' : formatBytes(entry.size)}
                      </span>
                    </button>
                  </li>
                )
              })}
            </ul>
          )}
          {filteredEntries.length > visibleLimit && (
            <div className="flex justify-center border-t border-border/50 p-2">
              <Button
                variant="outline"
                size="sm"
                className="h-6 text-xs"
                onClick={() => setVisibleLimit((n) => n + INITIAL_VISIBLE_LIMIT)}
              >
                {t('editor.archiveShowMore', {
                  remaining: filteredEntries.length - visibleLimit
                })}
              </Button>
            </div>
          )}
        </div>

        <div className="flex min-h-0 flex-1 flex-col overflow-hidden bg-muted/10">
          {entryState.status === 'idle' && (
            <div className="flex h-full items-center justify-center p-4 text-xs text-muted-foreground">
              {t('editor.archiveSelectEntry')}
            </div>
          )}
          {entryState.status === 'loading' && (
            <div
              role="status"
              className="flex h-full items-center justify-center p-4 text-xs text-muted-foreground"
            >
              {t('editor.loading')}
            </div>
          )}
          {entryState.status === 'error' && (
            <div
              role="alert"
              className="flex h-full items-center justify-center p-4 text-xs text-muted-foreground"
            >
              {entryState.message}
            </div>
          )}
          {entryState.status === 'loaded' && (
            <div className="flex h-full min-h-0 flex-col">
              <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border/60 bg-background/80 px-3 py-1 text-2xs text-muted-foreground">
                <span className="truncate font-mono text-foreground">
                  {entryState.preview.path}
                </span>
                <span className="shrink-0 tabular-nums">
                  {formatBytes(entryState.preview.size)}
                </span>
              </div>
              <pre
                data-testid="archive-entry-content"
                className="min-h-0 flex-1 overflow-auto p-3 font-mono text-xs leading-relaxed text-foreground whitespace-pre"
              >
                {entryState.preview.content}
              </pre>
            </div>
          )}
        </div>
      </div>
    </div>
  )
}
