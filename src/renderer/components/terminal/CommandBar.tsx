import type { Terminal } from '@xterm/xterm'
import { ChevronDown, ChevronUp, Copy } from 'lucide-react'
import { useEffect, useReducer } from 'react'
import { useTranslation } from 'react-i18next'
import { toast } from '@/hooks/use-toast'
import { clipboardApi } from '@/lib/api'
import { logFrontendError } from '@/lib/log-api'
import { commandBlocks } from './command-blocks'

const button =
  'grid size-7 shrink-0 place-items-center rounded hover:bg-secondary focus-visible:ring-1 focus-visible:ring-ring disabled:opacity-35'

export function CommandBar({ terminal }: { terminal: Terminal | null }) {
  const { t } = useTranslation('terminal')
  const index = commandBlocks(terminal)
  const [, refresh] = useReducer((n) => n + 1, 0)
  useEffect(() => {
    if (!index) return
    let frame = 0
    const unsubscribe = index.subscribe(() => {
      if (!frame)
        frame = requestAnimationFrame(() => {
          frame = 0
          refresh()
        })
    })
    refresh()
    return () => {
      cancelAnimationFrame(frame)
      unsubscribe()
    }
  }, [index])

  const view = index?.view()
  if (!view || !index) return null
  const { previous, next, current, sticky } = view
  if (!previous && !next && !current?.end && !sticky?.command) return null

  const copy = async () => {
    const output = current && index.copyText(current)
    if (!output) return
    try {
      const result = await clipboardApi.writeText(output)
      if (result.success) return
    } catch {
      // Clipboard providers can reject instead of returning a failure result.
    }
    void logFrontendError({ level: 'warn', source: 'command-blocks', message: 'Copy failed' })
    toast({ title: t('commands.copyFailed'), variant: 'destructive' })
  }

  return (
    <div className="absolute right-3 top-1 z-20 flex max-w-[calc(100%-1rem)] items-center gap-0.5 rounded-md border border-border/60 bg-card/95 px-1 text-xs text-foreground shadow-sm">
      {sticky?.command && (
        <button
          type="button"
          dir="auto"
          className="min-w-0 truncate px-1 font-mono"
          onClick={() => index.jump(sticky)}
        >
          {sticky.command}
        </button>
      )}
      {current?.code !== undefined && (
        <span
          className={`shrink-0 px-1 tabular-nums ${current.code ? 'text-destructive' : 'text-muted-foreground'}`}
        >
          {t('commands.exit', { code: current.code })}
          {current.duration !== undefined &&
            ` · ${current.duration < 1000 ? `${current.duration}ms` : `${(current.duration / 1000).toFixed(1)}s`}`}
        </span>
      )}
      {current?.end && (
        <button
          type="button"
          title={t('commands.copy')}
          aria-label={t('commands.copy')}
          className={button}
          onClick={copy}
        >
          <Copy size={14} />
        </button>
      )}
      <button
        type="button"
        title={t('commands.previous')}
        aria-label={t('commands.previous')}
        className={button}
        disabled={!previous}
        onClick={() => previous && index.jump(previous)}
      >
        <ChevronUp size={15} />
      </button>
      <button
        type="button"
        title={t('commands.next')}
        aria-label={t('commands.next')}
        className={button}
        disabled={!next}
        onClick={() => next && index.jump(next)}
      >
        <ChevronDown size={15} />
      </button>
    </div>
  )
}
