import {
  AlertCircle,
  Bot,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Circle,
  Loader2
} from 'lucide-react'
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { ToolCall, ToolCallStatus } from '@/lib/acp-api'
import { cn } from '@/lib/utils'
import { CHAT_GUTTER_X } from './chat-layout'
import { extractSubagentRuns, type SubagentRun } from './subagent-model'

export interface SubagentFollowPanelProps {
  toolCalls: ToolCall[]
}

function SubagentStatusIcon({ status }: { status: ToolCallStatus }): React.JSX.Element {
  if (status === 'completed') {
    return <CheckCircle2 size={13} className="shrink-0 text-success" aria-hidden="true" />
  }
  if (status === 'failed') {
    return <AlertCircle size={13} className="shrink-0 text-destructive" aria-hidden="true" />
  }
  if (status === 'in_progress') {
    return (
      <Loader2
        size={13}
        className="shrink-0 animate-spin text-warning motion-reduce:animate-none"
        aria-hidden="true"
      />
    )
  }
  return <Circle size={13} className="shrink-0 text-muted-foreground/70" aria-hidden="true" />
}

function statusLabelKey(
  status: ToolCallStatus
):
  | 'subagents.status.running'
  | 'subagents.status.completed'
  | 'subagents.status.failed'
  | 'subagents.status.pending' {
  if (status === 'in_progress') return 'subagents.status.running'
  if (status === 'completed') return 'subagents.status.completed'
  if (status === 'failed') return 'subagents.status.failed'
  return 'subagents.status.pending'
}

function SubagentReadOnlyDetail({ run }: { run: SubagentRun }): React.JSX.Element {
  const { t } = useTranslation('chat')
  const isSettled = run.status === 'completed' || run.status === 'failed'

  return (
    <div
      data-testid={`subagent-detail-${run.id}`}
      className="mt-2 space-y-2 rounded-md border border-border/60 bg-background/70 p-2.5 text-xs"
    >
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-2xs text-muted-foreground">
        <span className="font-mono">
          {t('subagents.idLabel')}: {run.id}
        </span>
        {run.parentToolCallId ? (
          <span className="font-mono">
            {t('subagents.parentLabel')}: {run.parentToolCallId}
          </span>
        ) : null}
        {run.childSessionId ? (
          <span className="font-mono">
            {t('subagents.sessionLabel')}: {run.childSessionId}
          </span>
        ) : null}
        {run.subagentType ? (
          <span className="rounded bg-muted px-1.5 py-px font-mono text-3xs text-foreground/80">
            {run.subagentType}
          </span>
        ) : null}
        <span className="ml-auto font-medium text-foreground/80">
          {t(statusLabelKey(run.status))}
        </span>
      </div>

      {run.prompt ? (
        <div className="space-y-1">
          <div className="text-3xs font-medium uppercase tracking-wide text-muted-foreground">
            {t('subagents.prompt')}
          </div>
          <pre className="max-h-32 overflow-auto whitespace-pre-wrap break-words rounded border border-border/40 bg-muted/25 px-2 py-1.5 font-mono text-2xs text-foreground/85">
            {run.prompt}
          </pre>
        </div>
      ) : null}

      {run.childCalls.length > 0 ? (
        <div className="space-y-1">
          <div className="text-3xs font-medium uppercase tracking-wide text-muted-foreground">
            {t('subagents.steps', { count: run.childCalls.length })}
          </div>
          <ul className="space-y-1">
            {run.childCalls.map((step) => (
              <li
                key={step.toolCallId}
                className="flex items-center gap-1.5 rounded bg-muted/20 px-2 py-1 text-2xs text-foreground/85"
              >
                <SubagentStatusIcon status={step.status} />
                <span className="min-w-0 flex-1 truncate font-mono">{step.label}</span>
              </li>
            ))}
          </ul>
        </div>
      ) : null}

      <div className="space-y-1">
        <div className="text-3xs font-medium uppercase tracking-wide text-muted-foreground">
          {t('subagents.output')}
        </div>
        {run.output ? (
          <pre className="max-h-56 overflow-auto whitespace-pre-wrap break-words rounded border border-border/40 bg-background/80 px-2 py-1.5 font-mono text-2xs leading-relaxed text-foreground/90">
            {run.output}
          </pre>
        ) : (
          <div className="text-2xs text-muted-foreground">
            {isSettled ? t('subagents.noOutput') : t('subagents.waitingOutput')}
          </div>
        )}
      </div>
    </div>
  )
}

/**
 * Read-only subagent status list and follow-up view driven strictly by real
 * ACP subagent tool-call payloads. Renders nothing when the session/agent does
 * not provide any subagent data.
 */
export function SubagentFollowPanel({
  toolCalls
}: SubagentFollowPanelProps): React.JSX.Element | null {
  const { t } = useTranslation('chat')
  const runs = useMemo(() => extractSubagentRuns(toolCalls), [toolCalls])
  const [expanded, setExpanded] = useState(false)
  const [selectedId, setSelectedId] = useState<string | null>(null)

  if (runs.length === 0) return null

  const activeCount = runs.filter(
    (run) => run.status === 'in_progress' || run.status === 'pending'
  ).length
  const failedCount = runs.filter((run) => run.status === 'failed').length
  const selectedRun = runs.find((run) => run.id === selectedId) ?? (expanded ? runs[0] : undefined)

  return (
    <div
      data-testid="subagent-follow-panel"
      className={cn(CHAT_GUTTER_X, 'border-b border-border/50 bg-muted/15 py-1.5')}
    >
      <div className="mx-auto w-full max-w-3xl">
        <button
          type="button"
          onClick={() => setExpanded((prev) => !prev)}
          aria-expanded={expanded}
          className="flex min-h-7 w-full items-center gap-2 text-left text-xs text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          {expanded ? (
            <ChevronDown size={13} className="shrink-0" aria-hidden="true" />
          ) : (
            <ChevronRight size={13} className="shrink-0" aria-hidden="true" />
          )}
          <Bot size={13} className="shrink-0 text-primary" aria-hidden="true" />
          <span className="font-medium text-foreground/90">
            {t('subagents.title', { count: runs.length })}
          </span>
          {activeCount > 0 ? (
            <span className="inline-flex items-center gap-1 rounded bg-warning/15 px-1.5 py-px text-3xs font-medium text-warning">
              <Loader2
                size={10}
                className="animate-spin motion-reduce:animate-none"
                aria-hidden="true"
              />
              {t('subagents.runningCount', { count: activeCount })}
            </span>
          ) : null}
          {failedCount > 0 ? (
            <span className="rounded bg-destructive/15 px-1.5 py-px text-3xs font-medium text-destructive">
              {t('subagents.failedCount', { count: failedCount })}
            </span>
          ) : null}
          <span className="ml-auto text-3xs text-muted-foreground/80">
            {t('subagents.readOnly')}
          </span>
        </button>

        {expanded ? (
          <div className="mt-1.5 space-y-1.5">
            <ul className="flex flex-col gap-1" aria-label={t('subagents.listAria')}>
              {runs.map((run) => {
                const isSelected = selectedRun?.id === run.id
                return (
                  <li key={run.id}>
                    <button
                      type="button"
                      aria-pressed={isSelected}
                      onClick={() => setSelectedId(run.id)}
                      className={cn(
                        'flex w-full items-center gap-2 rounded-md border px-2 py-1.5 text-left text-xs transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring',
                        isSelected
                          ? 'border-primary/40 bg-accent/60 text-foreground'
                          : 'border-border/50 bg-background/40 text-muted-foreground hover:bg-accent/30 hover:text-foreground'
                      )}
                    >
                      <SubagentStatusIcon status={run.status} />
                      <span className="min-w-0 flex-1 truncate font-medium">{run.title}</span>
                      {run.subagentType ? (
                        <span className="shrink-0 rounded bg-muted px-1.5 py-px font-mono text-3xs text-muted-foreground">
                          {run.subagentType}
                        </span>
                      ) : null}
                      {run.childCalls.length > 0 ? (
                        <span className="shrink-0 tabular-nums text-3xs text-muted-foreground">
                          {t('subagents.steps', { count: run.childCalls.length })}
                        </span>
                      ) : null}
                      <span className="shrink-0 text-3xs text-muted-foreground">
                        {t(statusLabelKey(run.status))}
                      </span>
                    </button>
                  </li>
                )
              })}
            </ul>

            {selectedRun ? <SubagentReadOnlyDetail run={selectedRun} /> : null}
          </div>
        ) : null}
      </div>
    </div>
  )
}
