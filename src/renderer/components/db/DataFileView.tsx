import type { DataCell, DataPage } from '@shared/types/data-browser.types'
import { useVirtualizer } from '@tanstack/react-virtual'
import { ArrowDown, ArrowUp, RefreshCw } from 'lucide-react'
import {
  type KeyboardEvent,
  type MouseEvent,
  memo,
  useCallback,
  useEffect,
  useRef,
  useState
} from 'react'
import { useTranslation } from 'react-i18next'
import { Button } from '@/components/ui/button'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue
} from '@/components/ui/select'
import { readDataPage } from '@/lib/data-browser-api'
import { logFrontendError } from '@/lib/log-api'
import { cn } from '@/lib/utils'

const ROW_HEIGHT = 28
const PAGE_ROWS = 200
const MAX_PAGE_ROWS = 500
/** Load the next page when this few rows are left below. */
const LOAD_AHEAD = 50
const FILTER_DELAY = 300
/** A file being appended to is read again once writing pauses. */
const CHANGE_DELAY = 1000

const ERROR_KEYS = {
  NOT_A_DATABASE: 'dataFile.notDatabase',
  QUERY_TIMEOUT: 'dataFile.timeout',
  DATABASE_BUSY: 'dataFile.busy'
} as const

interface Loaded {
  page: DataPage
  rows: DataCell[][]
  widths: number[]
}

interface Failure {
  code?: string
  message: string
  /** Only the next page failed; the rows already shown stay. */
  more: boolean
}

function cellText(value: DataCell): string {
  if (value === null) return 'NULL'
  if (typeof value !== 'object') return String(value)
  return 'blob' in value ? `BLOB ${value.blob.toLocaleString()} B` : `${value.text}…`
}

function columnWidths(page: DataPage): number[] {
  return page.columns.map((column, index) => {
    let longest = 0
    for (const text of [
      column.name,
      ...page.rows.slice(0, 50).map((row) => cellText(row[index]))
    ]) {
      let width = 0
      for (const character of text.slice(0, 60)) width += character > '\u2e7f' ? 2 : 1
      longest = Math.max(longest, width)
    }
    return Math.min(Math.max(longest * 7.5 + 28, 72), 320)
  })
}

interface DataFileViewProps {
  filePath: string
  /** Changes when the file changes on disk. */
  version: number
  /** The source buffer has edits the saved file does not have yet. */
  unsaved?: boolean
}

/** Read-only table over a SQLite, CSV or JSON Lines file. */
export function DataFileView({ filePath, version, unsaved }: DataFileViewProps): React.JSX.Element {
  const { t } = useTranslation('settings')
  const [table, setTable] = useState<string>()
  const [sort, setSort] = useState<{ column: number; descending: boolean } | null>(null)
  const [filterText, setFilterText] = useState('')
  const [filter, setFilter] = useState('')
  const [loaded, setLoaded] = useState<Loaded | null>(null)
  const [failure, setFailure] = useState<Failure | null>(null)
  const [busy, setBusy] = useState(true)
  const [selected, setSelected] = useState<{ row: number; column: number } | null>(null)
  const scrollRef = useRef<HTMLDivElement>(null)
  const request = useRef(0)
  const rowCount = useRef(0)
  const shownVersion = useRef(version)

  const load = useCallback(
    async (offset: number, limit = PAGE_ROWS): Promise<void> => {
      const current = ++request.current
      setBusy(true)
      const result = await readDataPage({
        path: filePath,
        table,
        offset,
        limit,
        sort: sort?.column,
        descending: sort?.descending,
        filter: filter || undefined
      })
      if (current !== request.current) return
      setBusy(false)
      if (!result.success) {
        setFailure({ code: result.code, message: result.error, more: offset > 0 })
        void logFrontendError({
          level: 'warn',
          source: 'data-file.load',
          message: `page failed code=${result.code ?? 'unknown'} offset=${offset}`
        })
        return
      }
      const page = result.data
      setFailure(null)
      setLoaded((before) =>
        offset > 0 && before
          ? {
              ...before,
              page: { ...before.page, hasMore: page.hasMore },
              rows: [...before.rows, ...page.rows]
            }
          : { page, rows: page.rows, widths: columnWidths(page) }
      )
    },
    [filePath, table, sort, filter]
  )

  useEffect(() => {
    setSelected(null)
    if (scrollRef.current) scrollRef.current.scrollTop = 0
    void load(0)
    return () => {
      request.current++
    }
  }, [load])

  useEffect(() => {
    if (filterText === filter) return
    const timer = setTimeout(() => setFilter(filterText), FILTER_DELAY)
    return () => clearTimeout(timer)
  }, [filterText, filter])

  // Keep the rows the reader has scrolled through, as far as one page reaches.
  const refresh = useCallback(
    () => void load(0, Math.min(Math.max(rowCount.current, PAGE_ROWS), MAX_PAGE_ROWS)),
    [load]
  )

  useEffect(() => {
    if (version === shownVersion.current) return
    const timer = setTimeout(() => {
      shownVersion.current = version
      refresh()
    }, CHANGE_DELAY)
    return () => clearTimeout(timer)
  }, [version, refresh])

  const rows = loaded?.rows ?? []
  rowCount.current = rows.length
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 12
  })
  const items = virtualizer.getVirtualItems()
  const lastShown = items.at(-1)?.index ?? 0
  const wantsMore = loaded?.page.hasMore === true && lastShown >= rows.length - LOAD_AHEAD

  useEffect(() => {
    if (wantsMore && !busy && !failure) void load(rowCount.current)
  }, [wantsMore, busy, failure, load])

  useEffect(() => {
    if (!selected) return
    scrollRef.current
      ?.querySelector('[aria-selected="true"]')
      ?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' })
  }, [selected])

  const errorText = (error: Failure): string =>
    error.code && Object.hasOwn(ERROR_KEYS, error.code)
      ? t(ERROR_KEYS[error.code as keyof typeof ERROR_KEYS])
      : error.message

  if (!loaded) {
    return (
      <div className="flex h-full w-full flex-col items-center justify-center gap-3 p-6 text-center text-sm text-muted-foreground">
        {failure ? (
          <>
            <p role="alert" className="max-w-md break-words">
              {errorText(failure)}
            </p>
            <Button variant="outline" size="sm" disabled={busy} onClick={() => void load(0)}>
              {t('editor.previewRetry')}
            </Button>
          </>
        ) : (
          t('editor.loading')
        )}
      </div>
    )
  }

  const { page, widths } = loaded
  const { columns } = page
  const template = widths.map((width) => `${width}px`).join(' ')
  const tableWidth = widths.reduce((sum, width) => sum + width, 0)
  const selectedValue = selected ? rows[selected.row]?.[selected.column] : undefined

  const toggleSort = (column: number): void =>
    setSort((before) => {
      if (before?.column !== column) return { column, descending: false }
      return before.descending ? null : { column, descending: true }
    })

  const onClick = (event: MouseEvent<HTMLElement>): void => {
    const cell = (event.target as HTMLElement).closest<HTMLElement>('td[data-column]')
    if (!cell) return
    setSelected({ row: Number(cell.dataset.row), column: Number(cell.dataset.column) })
  }

  const onKeyDown = (event: KeyboardEvent<HTMLElement>): void => {
    if (event.target !== event.currentTarget || rows.length === 0) return
    if (event.key === 'Escape') {
      setSelected(null)
      return
    }
    const step = { ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1] }[
      event.key
    ]
    if (!step) return
    event.preventDefault()
    setSelected((before) =>
      before
        ? {
            row: Math.min(Math.max(before.row + step[0], 0), rows.length - 1),
            column: Math.min(Math.max(before.column + step[1], 0), columns.length - 1)
          }
        : { row: items[0]?.index ?? 0, column: 0 }
    )
  }

  const notes = [
    unsaved && t('editor.htmlPreviewUnsaved'),
    page.partial && t('dataFile.partial'),
    page.skippedLines > 0 && t('dataFile.skippedLines', { lines: page.skippedLines })
  ].filter(Boolean)

  return (
    <div className="flex h-full w-full flex-col bg-background">
      <div className="flex shrink-0 items-center gap-2 border-b border-border/70 px-2.5 py-1">
        {page.tables.length > 0 && (
          <Select
            value={table ?? page.table ?? undefined}
            onValueChange={(name) => {
              setTable(name)
              setSort(null)
              setFilterText('')
              setFilter('')
            }}
          >
            <SelectTrigger className="h-6 w-44 text-xs" aria-label={t('dataFile.table')}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {page.tables.map((entry) => (
                <SelectItem key={entry.name} value={entry.name}>
                  {entry.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        )}
        <input
          type="search"
          value={filterText}
          onChange={(event) => setFilterText(event.target.value)}
          placeholder={t('dataFile.filter')}
          aria-label={t('dataFile.filter')}
          className="h-6 w-40 min-w-0 rounded bg-secondary/50 px-2 text-xs outline-none focus-visible:ring-1 focus-visible:ring-ring"
        />
        <span className="ml-auto shrink-0 text-xs tabular-nums text-muted-foreground">
          {page.total === null
            ? t('dataFile.rowsAtLeast', { total: rows.length.toLocaleString() })
            : t('dataFile.rows', { total: page.total.toLocaleString() })}
        </span>
        <button
          type="button"
          title={t('dataFile.refresh')}
          aria-label={t('dataFile.refresh')}
          onClick={refresh}
          className="flex size-6 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-secondary hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
        >
          <RefreshCw size={14} aria-hidden="true" className={cn(busy && 'animate-spin')} />
        </button>
      </div>
      {notes.length > 0 && (
        <p className="shrink-0 border-b border-border/70 px-3 py-1.5 text-2xs text-muted-foreground">
          {notes.join(' ')}
        </p>
      )}

      {failure && !failure.more ? (
        <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-3 p-6 text-center text-sm text-muted-foreground">
          <p role="alert" className="max-w-md break-words">
            {errorText(failure)}
          </p>
          <Button variant="outline" size="sm" disabled={busy} onClick={() => void load(0)}>
            {t('editor.previewRetry')}
          </Button>
        </div>
      ) : (
        <div ref={scrollRef} className="min-h-0 flex-1 overflow-auto">
          <table
            // biome-ignore lint/a11y/noNoninteractiveElementToInteractiveRole: a table with cell selection is the ARIA grid pattern
            role="grid"
            aria-label={page.table ?? (filePath.split(/[/\\]/).pop() || t('dataFile.table'))}
            aria-rowcount={page.total === null ? -1 : page.total + 1}
            aria-busy={busy}
            tabIndex={0}
            onClick={onClick}
            onKeyDown={onKeyDown}
            className="grid text-xs outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring"
            style={{ width: tableWidth }}
          >
            <thead className="sticky top-0 z-10 grid bg-background">
              <tr className="grid" style={{ gridTemplateColumns: template }}>
                {columns.map((column, index) => {
                  const direction = sort?.column === index ? sort : null
                  return (
                    <th
                      key={index}
                      scope="col"
                      aria-sort={
                        direction ? (direction.descending ? 'descending' : 'ascending') : 'none'
                      }
                      className="min-w-0 border-b border-r border-border/60 p-0 text-left font-medium"
                    >
                      <button
                        type="button"
                        title={
                          column.dataType ? `${column.name} · ${column.dataType}` : column.name
                        }
                        onClick={() => toggleSort(index)}
                        className="flex h-7 w-full items-center gap-1 px-2 hover:bg-secondary/60 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring"
                      >
                        <span className="min-w-0 truncate">{column.name}</span>
                        {direction &&
                          (direction.descending ? (
                            <ArrowDown size={12} aria-hidden="true" className="shrink-0" />
                          ) : (
                            <ArrowUp size={12} aria-hidden="true" className="shrink-0" />
                          ))}
                      </button>
                    </th>
                  )
                })}
              </tr>
            </thead>
            <tbody className="relative grid" style={{ height: virtualizer.getTotalSize() }}>
              {items.map((item) => (
                <Row
                  key={item.index}
                  index={item.index}
                  cells={rows[item.index]}
                  template={template}
                  top={item.start}
                  selected={selected?.row === item.index ? selected.column : -1}
                />
              ))}
            </tbody>
          </table>
          {rows.length === 0 && (
            <p className="p-6 text-center text-sm text-muted-foreground">{t('dataFile.empty')}</p>
          )}
        </div>
      )}

      {failure?.more && (
        <div className="flex shrink-0 items-center gap-2 border-t border-border/70 px-2.5 py-1 text-xs text-muted-foreground">
          <p role="alert" className="min-w-0 flex-1 truncate">
            {errorText(failure)}
          </p>
          <Button
            variant="outline"
            size="sm"
            className="h-6"
            disabled={busy}
            onClick={() => void load(rows.length)}
          >
            {t('editor.previewRetry')}
          </Button>
        </div>
      )}
      {selectedValue !== undefined && (
        <pre className="max-h-40 shrink-0 select-text overflow-auto whitespace-pre-wrap break-words border-t border-border/70 px-3 py-2 font-mono text-xs">
          {cellText(selectedValue)}
        </pre>
      )}
    </div>
  )
}

const Row = memo(function Row({
  index,
  cells,
  template,
  top,
  selected
}: {
  index: number
  cells: DataCell[]
  template: string
  top: number
  /** Selected column, -1 for none. */
  selected: number
}): React.JSX.Element {
  return (
    <tr
      aria-rowindex={index + 2}
      className="absolute left-0 top-0 grid hover:bg-secondary/40"
      style={{
        gridTemplateColumns: template,
        height: ROW_HEIGHT,
        transform: `translateY(${top}px)`
      }}
    >
      {cells.map((value, column) => (
        // biome-ignore lint/a11y/useAriaPropsSupportedByRole: cells of a grid are gridcells, which can be selected
        <td
          key={column}
          data-row={index}
          data-column={column}
          aria-selected={selected === column}
          className={cn(
            'min-w-0 scroll-mt-7 truncate border-b border-r border-border/40 px-2 leading-7',
            typeof value === 'number' && 'text-right tabular-nums',
            (value === null || (typeof value === 'object' && 'blob' in value)) &&
              'text-muted-foreground/60',
            selected === column && 'ring-1 ring-inset ring-primary'
          )}
        >
          {/* A cell shows one line; the whole value appears below when selected. */}
          {cellText(value).slice(0, 200)}
        </td>
      ))}
    </tr>
  )
})
