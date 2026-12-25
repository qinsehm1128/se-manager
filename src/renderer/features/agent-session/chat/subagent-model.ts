import type { ToolCall, ToolCallContent, ToolCallStatus } from '@/lib/acp-api'
import { describeToolCall, firstString, isSubagentCall, readableOutput } from './tool-call-summary'

export interface SubagentChildStep {
  toolCallId: string
  label: string
  status: ToolCallStatus
}

/**
 * Read-only view model of a subagent invocation derived strictly from real
 * fields present in ACP `ToolCall` / `ToolCallUpdate` payloads. Optional fields
 * are left `undefined` whenever the agent did not provide them.
 */
export interface SubagentRun {
  /** ACP `toolCallId` of the subagent dispatch call. */
  id: string
  /** Human-readable task/subagent title derived from `rawInput` or `title`. */
  title: string
  /** Real ACP execution status (`pending | in_progress | completed | failed`). */
  status: ToolCallStatus
  /** Subagent role/type when supplied by the agent (`rawInput.subagent_type`, etc.). */
  subagentType?: string
  /** Parent tool-call identifier when explicitly supplied in `_meta` or payload. */
  parentToolCallId?: string
  /** Child session or agent task identifier when explicitly supplied by the agent. */
  childSessionId?: string
  /** Task prompt supplied in `rawInput.prompt`, if present. */
  prompt?: string
  /** Output text from structured `content` or `rawOutput`, if present. */
  output?: string
  /** Child tool calls whose real parent identifier links to this subagent call. */
  childCalls: SubagentChildStep[]
  /** Arrival timestamp, if recorded. */
  timestamp?: number
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null
}

function extractMeta(toolCall: ToolCall): Record<string, unknown> | null {
  return asRecord(toolCall._meta)
}

function extractParentToolCallId(toolCall: ToolCall): string | undefined {
  const direct = firstString(asRecord(toolCall), [
    'parentToolCallId',
    'parent_tool_call_id',
    'parentToolUseId',
    'parent_tool_use_id'
  ])
  if (direct) return direct

  const meta = extractMeta(toolCall)
  const fromMeta = firstString(meta, [
    'parentToolCallId',
    'parent_tool_call_id',
    'parentToolUseId',
    'parent_tool_use_id'
  ])
  if (fromMeta) return fromMeta

  const claudeMeta = asRecord(meta?.claudeCode)
  const fromClaudeMeta = firstString(claudeMeta, [
    'parentToolUseId',
    'parent_tool_use_id',
    'parentToolCallId'
  ])
  if (fromClaudeMeta) return fromClaudeMeta

  const input = asRecord(toolCall.rawInput)
  return firstString(input, [
    'parentToolCallId',
    'parent_tool_call_id',
    'parentToolUseId',
    'parent_tool_use_id'
  ])
}

function extractSubagentType(toolCall: ToolCall): string | undefined {
  const input = asRecord(toolCall.rawInput)
  const fromInput = firstString(input, ['subagent_type', 'subagentType', 'agent_type', 'agentType'])
  if (fromInput) return fromInput

  const meta = extractMeta(toolCall)
  return firstString(meta, ['subagent_type', 'subagentType', 'agent_type', 'agentType'])
}

function extractChildSessionId(toolCall: ToolCall): string | undefined {
  const meta = extractMeta(toolCall)
  const fromMeta = firstString(meta, [
    'childSessionId',
    'child_session_id',
    'subagentSessionId',
    'subagent_session_id',
    'subagentId',
    'subagent_id'
  ])
  if (fromMeta) return fromMeta

  const output = asRecord(toolCall.rawOutput)
  const fromOutput = firstString(output, [
    'childSessionId',
    'child_session_id',
    'subagentSessionId',
    'subagent_session_id',
    'subagentId',
    'subagent_id',
    'agentId',
    'agent_id',
    'sessionId',
    'session_id'
  ])
  if (fromOutput) return fromOutput

  const outputMeta = asRecord(output?.metadata)
  return firstString(outputMeta, [
    'childSessionId',
    'subagentSessionId',
    'subagentId',
    'agentId',
    'sessionId'
  ])
}

function extractStructuredContentText(content: ToolCallContent[] | undefined): string {
  if (!content || content.length === 0) return ''
  const parts: string[] = []
  for (const item of content) {
    if (item.type === 'content') {
      const block = (item as { content?: { type?: string; text?: string } }).content
      if (block?.type === 'text' && typeof block.text === 'string' && block.text.trim()) {
        parts.push(block.text.trim())
      }
      continue
    }
    const text = firstString(asRecord(item), ['text', 'output', 'result', 'message'])
    if (text) parts.push(text)
  }
  return parts.join('\n\n')
}

function extractSubagentOutput(toolCall: ToolCall): string | undefined {
  const fromContent = extractStructuredContentText(toolCall.content)
  if (fromContent.length > 0) return fromContent
  const fromRaw = readableOutput(toolCall.rawOutput)
  return fromRaw.length > 0 ? fromRaw : undefined
}

function isExplicitSubagentToolCall(toolCall: ToolCall): boolean {
  if (isSubagentCall(toolCall)) return true
  if (extractSubagentType(toolCall)) return true
  const meta = extractMeta(toolCall)
  if (
    firstString(meta, [
      'childSessionId',
      'child_session_id',
      'subagentSessionId',
      'subagent_session_id',
      'subagentId',
      'subagent_id'
    ])
  ) {
    return true
  }
  return false
}

function formatChildStepLabel(toolCall: ToolCall): string {
  const summary = describeToolCall(toolCall)
  const parts = [summary.verb, summary.primary].filter((s) => s.length > 0)
  const base = parts.join(' ')
  if (base.length > 0) {
    return summary.detail ? `${base} · ${summary.detail}` : base
  }
  return toolCall.title?.trim() || toolCall.toolCallId
}

/**
 * Extract real subagent runs from a session's ACP tool calls.
 *
 * Returns an empty array when the session/agent provides no subagent tool-call
 * data so the UI hides the subagent entry completely.
 */
export function extractSubagentRuns(toolCalls: ToolCall[]): SubagentRun[] {
  if (toolCalls.length === 0) return []

  const runsById = new Map<string, SubagentRun>()
  const runOrder: string[] = []

  for (const tc of toolCalls) {
    if (!isExplicitSubagentToolCall(tc)) continue
    const input = asRecord(tc.rawInput)
    const title =
      firstString(input, ['description', 'task', 'name', 'title']) ??
      tc.title?.trim() ??
      tc.toolCallId
    const run: SubagentRun = {
      id: tc.toolCallId,
      title,
      status: tc.status ?? 'pending',
      subagentType: extractSubagentType(tc),
      parentToolCallId: extractParentToolCallId(tc),
      childSessionId: extractChildSessionId(tc),
      prompt: firstString(input, ['prompt']),
      output: extractSubagentOutput(tc),
      childCalls: [],
      timestamp: typeof tc.timestamp === 'number' ? tc.timestamp : undefined
    }
    runsById.set(tc.toolCallId, run)
    runOrder.push(tc.toolCallId)
  }

  if (runsById.size === 0) return []

  for (const tc of toolCalls) {
    const parentId = extractParentToolCallId(tc)
    if (!parentId || parentId === tc.toolCallId) continue
    const parentRun = runsById.get(parentId)
    if (!parentRun) continue
    parentRun.childCalls.push({
      toolCallId: tc.toolCallId,
      label: formatChildStepLabel(tc),
      status: tc.status ?? 'pending'
    })
  }

  return runOrder
    .map((id) => runsById.get(id))
    .filter((run): run is SubagentRun => run !== undefined)
}
