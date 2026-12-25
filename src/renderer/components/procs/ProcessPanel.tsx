import type { ProcessEntry, ProcessSnapshot } from '@shared/types/process.types'
import { useVirtualizer } from '@tanstack/react-virtual'
import { ArrowDown, ArrowUp } from 'lucide-react'
import { type KeyboardEvent, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { toast } from 'sonner'
import { ConfirmDialog } from '@/components/ConfirmDialog'
import { Button } from '@/components/ui/button'
import { logFrontendError } from '@/lib/log-api'
import { processApi } from '@/lib/process-api'
import { cn } from '@/lib/utils'

const REFRESH_MS = 2000
const ROW_HEIGHT = 28
const COLUMNS = ['name', 'cpu', 'memory', 'pid'] as const
const GRID_CLASS = 'grid grid-cols-[minmax(0,1fr)_4.5rem_5.5rem_4.5rem]'

type SortKey = (typeof COLUMNS)[number]

const keyOf = (process: ProcessEntry): string => `${process.pid}:${process.startTime}`

function formatMemory(bytes: number): string {
  const megabytes = bytes / 1024 ** 2
  return megabytes >= 1024 ? `${(megabytes / 1024).toFixed(1)} GB` : `${megabytes.toFixed(0)} MB`
}

function compare(a: ProcessEntry, b: ProcessEntry, key: SortKey): number {
  const order = key === 'name' ? a.name.localeCompare(b.name) : a[key] - b[key]
  return order || a.pid - b.pid
}

/** Processes of the host with their CPU and memory use, refreshed while visible. */
export function ProcessPanel({ isVisible }: { isVisible: boolean }): React.JSX.Element {
  const { t } = useTranslation('workspace')
  const [snapshot, setSnapshot] = useState<ProcessSnapshot | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [query, setQuery] = useState('')
  const [everything, setEverything] = useState(false)
  const [sort, setSort] = useState<{ key: SortKey; descending: boolean }>({
    key: 'cpu',
    descending: true
  })
  const [selected, setSelected] = useState<string | null>(null)
  const [ending, setEnding] = useState<{ process: ProcessEntry; force: boolean } | null>(null)
  const [busy, setBusy] = useState(false)
  const scrollRef = useRef<HTMLDivElement>(null)
  const request = useRef(0)
  const failing = useRef(false)

  const load = useCallback(async (): Promise<void> => {
    const current = ++request.current
    const result = await processApi.list()
    if (current !== request.current) return
    if (result.success) {
      failing.current = false
      setSnapshot(result.data)
      setError(null)
      return
    }
    setError(result.error)
    // The list is polled: report a failure once, not every two seconds.
    if (failing.current) return
    failing.current = true
    void logFrontendError({
      level: 'warn',
      source: 'processes.list',
      message: `list failed code=${result.code ?? 'unknown'}`
    })
  }, [])

  useEffect(() => {
    if (!isVisible) return
    let stopped = false
    let timer: ReturnType<typeof setTimeout> | undefined
    const tick = async (): Promise<void> => {
      if (document.visibilityState !== 'hidden') await load()
      if (!stopped) timer = setTimeout(() => void tick(), REFRESH_MS)
    }
    void tick()
    return () => {
      stopped = true
      clearTimeout(timer)
      request.current++
    }
  }, [isVisible, load])

  const rows = useMemo(() => {
    const needle = query.trim().toLowerCase()
    const direction = sort.descending ? -1 : 1
    return (snapshot?.processes ?? [])
      .filter(
        (process) =>
          (everything || process.fromApp) &&
          (needle === '' ||
            process.name.toLowerCase().includes(needle) ||
            process.command.toLowerCase().includes(needle) ||
            String(process.pid) === needle)
      )
      .sort((a, b) => direction * compare(a, b, sort.key))
  }, [snapshot, query, everything, sort])

  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 12
  })
  const selectedIndex = rows.findIndex((process) => keyOf(process) === selected)
  const selectedProcess = rows[selectedIndex]

  const askToEnd = (process: ProcessEntry | undefined): void => {
    if (process?.canEnd) setEnding({ process, force: false })
  }

  const confirmEnd = async (): Promise<void> => {
    if (!ending) return
    const { process, force } = ending
    setBusy(true)
    const result = await processApi.end({ pid: process.pid, startTime: process.startTime, force })
    setBusy(false)
    if (result.success && !result.data.ended && !force) {
      setEnding({ process, force: true })
      return
    }
    setEnding(null)
    if (result.success ? !result.data.ended : result.code !== 'PROCESS_GONE') {
      toast.error(t('processes.endFailed', { name: process.name }))
      void logFrontendError({
        level: 'warn',
        source: 'processes.end',
        message: `end failed force=${force} code=${result.success ? 'STILL_RUNNING' : result.code}`
      })
    }
    void load()
  }

  const onKeyDown = (event: KeyboardEvent<HTMLElement>): void => {
    if (event.target !== event.currentTarget) return
    if (event.key === 'Delete' || event.key === 'Backspace') {
      event.preventDefault()
      askToEnd(selectedProcess)
      return
    }
    if ((event.key !== 'ArrowUp' && event.key !== 'ArrowDown') || rows.length === 0) return
    event.preventDefault()
    const step = event.key === 'ArrowUp' ? -1 : 1
    const next =
      selectedIndex === -1 ? 0 : Math.min(Math.max(selectedIndex + step, 0), rows.length - 1)
    setSelected(keyOf(rows[next]))
    virtualizer.scrollToIndex(next)
  }

  if (!snapshot) {
    return (
      <div className="flex h-full w-full flex-col items-center justify-center gap-3 p-6 text-center text-sm text-muted-foreground">
        {error ? (
          <>
            <p role="alert" className="max-w-md break-words">
              {error}
            </p>
            <Button variant="outline" size="sm" onClick={() => void load()}>
              {t('processes.retry')}
            </Button>
          </>
        ) : (
          t('processes.loading')
        )}
      </div>
    )
  }

  return (
    <div className="flex h-full w-full flex-col bg-background">
      <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-border/70 px-2.5 py-1">
        <input
          type="search"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          placeholder={t('processes.filter')}
          aria-label={t('processes.filter')}
          className="h-6 w-40 min-w-0 rounded bg-secondary/50 px-2 text-xs outline-none focus-visible:ring-1 focus-visible:ring-ring"
        />
        <Button
          variant="ghost"
          size="sm"
          aria-pressed={everything}
          className={cn('h-6 px-2 text-xs', everything && 'bg-secondary text-foreground')}
          onClick={() => setEverything((value) => !value)}
        >
          {t('processes.showAll')}
        </Button>
        <span className="ml-auto text-xs tabular-nums text-muted-foreground">
          {t('processes.summary', {
            cpu: snapshot.cpu.toFixed(0),
            used: formatMemory(snapshot.memoryUsed),
            total: formatMemory(snapshot.memoryTotal)
          })}
        </span>
        <Button
          variant="outline"
          size="sm"
          className="h-6 px-2 text-xs"
          disabled={!selectedProcess?.canEnd}
          onClick={() => askToEnd(selectedProcess)}
        >
          {t('processes.end')}
        </Button>
      </div>
      {error && (
        <p
          role="alert"
          className="shrink-0 truncate border-b border-border/70 px-3 py-1.5 text-2xs text-muted-foreground"
        >
          {error}
        </p>
      )}

      <div ref={scrollRef} className="min-h-0 flex-1 overflow-y-auto">
        <table
          // biome-ignore lint/a11y/noNoninteractiveElementToInteractiveRole: a table with row selection is the ARIA grid pattern
          role="grid"
          aria-label={t('tabs.processes')}
          aria-rowcount={rows.length + 1}
          tabIndex={0}
          onKeyDown={onKeyDown}
          className="grid w-full text-xs outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring"
        >
          <thead className="sticky top-0 z-10 grid bg-background">
            <tr className={GRID_CLASS}>
              {COLUMNS.map((key) => {
                const active = sort.key === key
                const Arrow = sort.descending ? ArrowDown : ArrowUp
                return (
                  <th
                    key={key}
                    scope="col"
                    aria-sort={active ? (sort.descending ? 'descending' : 'ascending') : 'none'}
                    className="min-w-0 border-b border-border/60 p-0 font-medium"
                  >
                    <button
                      type="button"
                      onClick={() =>
                        setSort({ key, descending: active ? !sort.descending : key !== 'name' })
                      }
                      className={cn(
                        'flex h-7 w-full items-center gap-1 px-2 hover:bg-secondary/60 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring',
                        key !== 'name' && 'justify-end'
                      )}
                    >
                      {t(`processes.${key}`)}
                      {active && <Arrow size={12} aria-hidden="true" className="shrink-0" />}
                    </button>
                  </th>
                )
              })}
            </tr>
          </thead>
          <tbody className="relative grid" style={{ height: virtualizer.getTotalSize() }}>
            {virtualizer.getVirtualItems().map((item) => {
              const process = rows[item.index]
              const key = keyOf(process)
              return (
                <tr
                  key={key}
                  aria-rowindex={item.index + 2}
                  aria-selected={key === selected}
                  onClick={() => setSelected(key)}
                  className={cn(
                    GRID_CLASS,
                    'absolute left-0 top-0 w-full leading-7 hover:bg-secondary/40',
                    key === selected && 'bg-secondary'
                  )}
                  style={{ height: ROW_HEIGHT, transform: `translateY(${item.start}px)` }}
                >
                  <td className="truncate px-2" title={process.command || process.name}>
                    {process.name}
                    {process.command && (
                      <span className="ml-2 text-muted-foreground/70">{process.command}</span>
                    )}
                  </td>
                  <td className="px-2 text-right tabular-nums">{process.cpu.toFixed(1)}%</td>
                  <td className="px-2 text-right tabular-nums">{formatMemory(process.memory)}</td>
                  <td className="px-2 text-right tabular-nums text-muted-foreground">
                    {process.pid}
                  </td>
                </tr>
              )
            })}
          </tbody>
        </table>
        {rows.length === 0 && (
          <p className="p-6 text-center text-sm text-muted-foreground">{t('processes.empty')}</p>
        )}
      </div>

      <ConfirmDialog
        isOpen={ending !== null}
        variant="danger"
        title={t(ending?.force ? 'processes.forceTitle' : 'processes.endTitle', {
          name: ending?.process.name ?? '',
          pid: ending?.process.pid ?? ''
        })}
        message={t(ending?.force ? 'processes.forceMessage' : 'processes.endMessage')}
        confirmLabel={t(ending?.force ? 'processes.force' : 'processes.end')}
        cancelLabel={t('cancel')}
        isLoading={busy}
        onConfirm={() => void confirmEnd()}
        onCancel={() => {
          if (!busy) setEnding(null)
        }}
      />
    </div>
  )
}
