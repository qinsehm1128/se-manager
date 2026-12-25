import { motion, useReducedMotion } from 'framer-motion'
import { ChevronRight } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { CollapsibleTrigger } from '@/components/ui/collapsible'
import { ShimmerText } from '@/components/ui/shimmer-text'
import { cn } from '@/lib/utils'
import { CHEVRON_TRANSITION } from './chat-motion'
import { formatTurnDuration } from './format-turn-duration'

export interface WorkProcessSummaryProps {
  open: boolean
  active: boolean
  durationMs: number | null
  stepCount: number
  awaitingApproval: boolean
  hasFailedStep: boolean
  attentionRequired: boolean
}

/**
 * Single-line summary bar for a turn's work process (tool calls + thoughts).
 * Displays elapsed duration, step count, and awaiting-approval / failure cues.
 */
export function WorkProcessSummary({
  open,
  active,
  durationMs,
  stepCount,
  awaitingApproval,
  hasFailedStep,
  attentionRequired
}: WorkProcessSummaryProps): React.JSX.Element {
  const { t } = useTranslation('chat')
  const reduced = useReducedMotion() ?? false

  const duration = formatTurnDuration(durationMs)
  const statusLabel = active
    ? t('turn.working', 'Working…')
    : duration
      ? t('turn.workedFor', 'Worked for {{duration}}', { duration })
      : t('turn.worked', 'Worked')
  const stepsLabel = stepCount > 0 ? t('turn.steps', { count: stepCount }) : null

  return (
    <CollapsibleTrigger
      data-press-feedback="off"
      className={cn(
        'flex min-h-8 w-full cursor-pointer items-center gap-1.5 text-left text-xs text-muted-foreground outline-none transition-colors hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-background',
        hasFailedStep && !active && 'text-destructive',
        !hasFailedStep && awaitingApproval && !active && 'text-warning'
      )}
    >
      <motion.span
        aria-hidden="true"
        className="shrink-0"
        animate={{ rotate: open ? 90 : 0 }}
        transition={reduced ? { duration: 0 } : CHEVRON_TRANSITION}
      >
        <ChevronRight size={13} />
      </motion.span>
      <span className="font-medium">
        {active ? <ShimmerText text={statusLabel} /> : statusLabel}
      </span>
      {stepsLabel ? (
        <>
          {' '}
          <span className="tabular-nums opacity-80">· {stepsLabel}</span>
        </>
      ) : null}
      {awaitingApproval && !active ? (
        <>
          {' '}
          <span>{t('turn.awaitingApproval', '· awaiting approval')}</span>
        </>
      ) : (hasFailedStep || attentionRequired) && !active ? (
        <>
          {' '}
          <span>{t('turn.needsAttention', '· needs attention')}</span>
        </>
      ) : null}
    </CollapsibleTrigger>
  )
}
