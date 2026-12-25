import { useState } from 'react'
import { CollapseExpandMotion } from '@/components/ui/collapse-expand-motion'
import { Collapsible, CollapsibleContent } from '@/components/ui/collapsible'
import type { FilePathResolutionContext } from '@/lib/file-path-links'
import { ChatMessage } from './ChatMessage'
import {
  countFailedTurnSteps,
  shouldCollapseTurnActivity,
  type TimelineItem
} from './chat-timeline'
import { ThoughtGroup } from './ThoughtGroup'
import { ToolCallCard } from './ToolCallCard'
import { WorkProcessSummary } from './WorkProcessSummary'

interface TurnActivityProps {
  items: TimelineItem[]
  active: boolean
  durationMs: number | null
  stepCount: number
  awaitingApproval: boolean
  hasFailedStep: boolean
  attentionRequired: boolean
  hasFinalResponse: boolean
  /** Whether completed turns auto-collapse into a single summary line. */
  collapseWorkProcess?: boolean
  /** Controlled user toggle override preserved across virtualizer unmounts. */
  openOverride?: boolean
  onOpenChange?: (open: boolean) => void
  shouldAnimateEnter: (id: string) => boolean
  /** Filesystem roots used for "Open file" actions on file tool calls. */
  filePathContext?: FilePathResolutionContext
}

/** Borderless, turn-level disclosure for reasoning, tools, and intermediate narration. */
export function TurnActivity({
  items,
  active,
  durationMs,
  stepCount,
  awaitingApproval,
  hasFailedStep,
  attentionRequired,
  hasFinalResponse,
  collapseWorkProcess = true,
  openOverride,
  onOpenChange,
  shouldAnimateEnter,
  filePathContext
}: TurnActivityProps): React.JSX.Element {
  const [localOverride, setLocalOverride] = useState<boolean | undefined>(undefined)
  const failedStepCount = countFailedTurnSteps(items, hasFailedStep)
  const [prevAlert, setPrevAlert] = useState({ awaitingApproval, failedStepCount })
  const [alertVersion, setAlertVersion] = useState(0)
  const [overrideAlertVersion, setOverrideAlertVersion] = useState(0)

  if (
    prevAlert.awaitingApproval !== awaitingApproval ||
    prevAlert.failedStepCount !== failedStepCount
  ) {
    const newlyAlerted =
      (awaitingApproval && !prevAlert.awaitingApproval) ||
      failedStepCount > prevAlert.failedStepCount
    setPrevAlert({ awaitingApproval, failedStepCount })
    if (newlyAlerted) {
      setAlertVersion((version) => version + 1)
      if (localOverride === false) {
        setLocalOverride(undefined)
      }
    }
  }

  const defaultOpen = !shouldCollapseTurnActivity(
    { active, awaitingApproval, hasFailedStep, attentionRequired, hasFinalResponse, stepCount },
    collapseWorkProcess
  )
  const effectiveOverride = onOpenChange ? openOverride : localOverride
  const overrideApplies =
    effectiveOverride !== undefined && (effectiveOverride || overrideAlertVersion === alertVersion)
  const open = overrideApplies ? effectiveOverride : defaultOpen

  const handleOpenChange = (next: boolean): void => {
    setOverrideAlertVersion(alertVersion)
    if (onOpenChange) {
      onOpenChange(next)
    } else {
      setLocalOverride(next)
    }
  }

  return (
    <Collapsible open={open} onOpenChange={handleOpenChange} className="my-1 min-w-0">
      <WorkProcessSummary
        open={open}
        active={active}
        durationMs={durationMs}
        stepCount={stepCount}
        awaitingApproval={awaitingApproval}
        hasFailedStep={hasFailedStep}
        attentionRequired={attentionRequired}
      />
      <CollapsibleContent forceMount>
        <CollapseExpandMotion open={open}>
          <div className="min-w-0 pb-1 pl-4">
            {items.map((item, index) => {
              if (item.kind === 'tool') {
                return (
                  <ToolCallCard
                    key={item.key}
                    toolCall={item.tool}
                    animateEnter={shouldAnimateEnter(item.tool.toolCallId)}
                    filePathContext={filePathContext}
                  />
                )
              }
              if (item.kind === 'thought-group') {
                return (
                  <ThoughtGroup
                    key={item.key}
                    messages={item.messages}
                    isLiveTail={active && index === items.length - 1}
                  />
                )
              }
              return (
                <ChatMessage
                  key={item.key}
                  message={item.message}
                  showHeader={false}
                  isLast={active && index === items.length - 1}
                  animateEnter={shouldAnimateEnter(item.message.id)}
                  filePathContext={filePathContext}
                />
              )
            })}
          </div>
        </CollapseExpandMotion>
      </CollapsibleContent>
    </Collapsible>
  )
}
