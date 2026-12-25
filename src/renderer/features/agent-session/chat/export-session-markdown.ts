import {
  type ChatMessage,
  configIdFromReuseKey,
  useAcpStore
} from '@/features/agent-session/stores/acp-store'
import { useConversationStore } from '@/features/agent-session/stores/conversation-store'
import type { ContentBlock, SessionId, ToolCall } from '@/lib/acp-api'
import { loadSessionPayload, type SessionIndexEntry } from '@/lib/acp-history-persistence'
import { getAcpTransport } from '@/lib/acp-transport'
import { logFrontendError } from '@/lib/log-api'
import { saveMarkdownExport } from '@/lib/markdown-export-io'
import { redactExportText } from '@/lib/redact-export-text'
import { buildTimeline, consolidateThoughtGroups } from './chat-timeline'
import { describeToolCall } from './tool-call-summary'

export class SessionExportError extends Error {
  readonly code: 'HISTORY_LOAD_FAILED' | 'EMPTY_SESSION' | 'WRITE_FAILED'

  constructor(code: 'HISTORY_LOAD_FAILED' | 'EMPTY_SESSION' | 'WRITE_FAILED', message: string) {
    super(message)
    this.name = 'SessionExportError'
    this.code = code
  }
}

export interface SessionMarkdownInput {
  title: string
  agentName?: string | null
  exportedAt?: Date
  messages: ChatMessage[]
  toolCalls: ToolCall[]
}

export interface ExportSessionTarget {
  sessionId?: SessionId
  conversationId?: string
  title?: string
}

export type ExportSessionOutcome =
  | { status: 'exported'; fileName: string; path?: string; redactions: number }
  | { status: 'cancelled' }

function stripControlChars(value: string): string {
  let out = ''
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    out += code < 32 || code === 127 ? ' ' : value[i]
  }
  return out
}

/** Convert an arbitrary conversation title into a safe `.md` file name. */
export function sanitizeExportFileName(title: string): string {
  const cleaned = stripControlChars(title)
    .replace(/[<>:"/\\|?*]/g, ' ')
    .replace(/\s+/g, '-')
    .replace(/^\.+/, '')
    .replace(/-+/g, '-')
    .replace(/^-|-$/g, '')
    .slice(0, 80)

  const stem = cleaned.length > 0 ? cleaned : 'conversation'
  return stem.toLowerCase().endsWith('.md') ? stem : `${stem}.md`
}

function formatMessageBlocks(blocks: ContentBlock[]): string {
  const parts: string[] = []
  for (const block of blocks) {
    if (block.type === 'text') {
      const text = (block.text ?? '').trimEnd()
      if (text.length > 0) parts.push(text)
      continue
    }
    if (block.type === 'image') {
      const mime = block.mimeType ? ` (${block.mimeType})` : ''
      parts.push(`[Image attachment${mime}]`)
      continue
    }
    if (block.type === 'resource_link') {
      const label = block.name ?? block.title ?? block.uri ?? 'attachment'
      parts.push(`[Attachment: ${label}]`)
      continue
    }
    if (block.type === 'resource') {
      const resource = block.resource as { uri?: unknown } | undefined
      const uri = typeof resource?.uri === 'string' && resource.uri.length > 0 ? resource.uri : null
      parts.push(uri ? `[Embedded resource: ${uri}]` : '[Embedded resource]')
    }
  }
  return parts.join('\n\n')
}

function formatToolCallSummaryLine(toolCall: ToolCall): string {
  const summary = describeToolCall(toolCall)
  const parts: string[] = []
  if (summary.verb) parts.push(`**${summary.verb}**`)
  if (summary.primary) parts.push(`\`${summary.primary.replaceAll('`', "'")}\``)
  const headline = parts.join(' ') || toolCall.title || toolCall.kind || toolCall.toolCallId
  const detail = summary.detail ? ` (${summary.detail})` : ''
  const status = toolCall.status ? ` — \`${toolCall.status}\`` : ''
  return `- ${headline}${detail}${status}`
}

/**
 * Render a complete conversation transcript as redacted Markdown containing
 * title, roles, message bodies, thought blocks, and concise tool-call summaries.
 */
export function formatSessionAsMarkdown(input: SessionMarkdownInput): {
  markdown: string
  redactions: number
} {
  const title = input.title.trim() || 'Untitled Conversation'
  const exportedAt = (input.exportedAt ?? new Date()).toISOString()
  const sections: string[] = []

  sections.push(`# ${title}`)
  const metaParts: string[] = []
  if (input.agentName && input.agentName.trim().length > 0) {
    metaParts.push(`Agent: ${input.agentName.trim()}`)
  }
  metaParts.push(`Exported: ${exportedAt}`)
  sections.push(`_${metaParts.join(' · ')}_`)

  const timeline = consolidateThoughtGroups(buildTimeline(input.messages, input.toolCalls))
  let toolLines: string[] = []

  const flushTools = (): void => {
    if (toolLines.length === 0) return
    sections.push(`### Tool Calls\n\n${toolLines.join('\n')}`)
    toolLines = []
  }

  for (const item of timeline) {
    if (item.kind === 'tool') {
      toolLines.push(formatToolCallSummaryLine(item.tool))
      continue
    }

    flushTools()

    if (item.kind === 'thought-group') {
      const text = item.messages
        .map((m) => formatMessageBlocks(m.blocks))
        .filter((t) => t.trim().length > 0)
        .join('\n\n')
      if (text.length > 0) {
        sections.push(`### Thinking\n\n${text}`)
      }
      continue
    }

    const body = formatMessageBlocks(item.message.blocks)
    if (body.trim().length === 0) continue

    const roleHeading =
      item.message.role === 'user'
        ? '## User'
        : input.agentName && input.agentName.trim().length > 0
          ? `## Assistant (${input.agentName.trim()})`
          : '## Assistant'

    sections.push(`${roleHeading}\n\n${body}`)
  }

  flushTools()

  const rawMarkdown = `${sections.join('\n\n')}\n`
  const redacted = redactExportText(rawMarkdown)
  return {
    markdown: redacted.text,
    redactions: redacted.redactions
  }
}

function mergeMessages(persisted: ChatMessage[], live: ChatMessage[]): ChatMessage[] {
  const byId = new Map<string, ChatMessage>()
  for (const msg of persisted) {
    byId.set(msg.id, msg)
  }
  for (const msg of live) {
    byId.set(msg.id, msg)
  }
  return [...byId.values()]
}

function mergeToolCalls(persisted: ToolCall[], live: ToolCall[]): ToolCall[] {
  const byId = new Map<string, ToolCall>()
  for (const tc of persisted) {
    byId.set(tc.toolCallId, tc)
  }
  for (const tc of live) {
    const existing = byId.get(tc.toolCallId)
    byId.set(
      tc.toolCallId,
      existing
        ? {
            ...existing,
            ...tc,
            seq: tc.seq ?? existing.seq,
            timestamp: tc.timestamp ?? existing.timestamp
          }
        : tc
    )
  }
  return [...byId.values()]
}

function resolveSessionIdForTarget(target: ExportSessionTarget): {
  sessionId: SessionId | null
  indexEntry?: SessionIndexEntry
} {
  const acpState = useAcpStore.getState()
  if (target.sessionId) {
    const indexEntry = acpState.sessionIndex?.find((e) => e.id === target.sessionId)
    return { sessionId: target.sessionId, indexEntry }
  }
  if (target.conversationId) {
    const liveSession = Object.values(acpState.sessions ?? {}).find(
      (s) => s.conversationId === target.conversationId
    )
    if (liveSession) {
      const indexEntry =
        acpState.sessionIndex?.find((e) => e.id === liveSession.id) ??
        acpState.sessionIndex?.find((e) => e.conversationId === target.conversationId)
      return { sessionId: liveSession.id, indexEntry }
    }
    const indexEntry = acpState.sessionIndex?.find(
      (e) => e.conversationId === target.conversationId || e.id === target.conversationId
    )
    if (indexEntry) {
      return { sessionId: indexEntry.id, indexEntry }
    }
    return { sessionId: target.conversationId, indexEntry: undefined }
  }
  return { sessionId: null }
}

function resolveAgentName(sessionId: SessionId, indexEntry?: SessionIndexEntry): string | null {
  const state = useAcpStore.getState()
  const session = state.sessions?.[sessionId]
  const cfgId =
    indexEntry?.agentConfigId ??
    (session
      ? (() => {
          for (const [reuseKey, liveId] of Object.entries(state.configToLiveAgent ?? {})) {
            if (liveId === session.agentId) return configIdFromReuseKey(reuseKey)
          }
          return undefined
        })()
      : undefined)
  if (cfgId) {
    const cfg = state.agentConfigs?.find((c) => c.id === cfgId)
    if (cfg?.name) return cfg.name
  }
  return null
}

function logExportFailure(message: string, error?: unknown): void {
  const detail = error instanceof Error ? `${message}: ${error.message}` : message
  void logFrontendError({
    level: 'error',
    source: 'chat.exportMarkdown',
    message: detail,
    stack: error instanceof Error ? error.stack : undefined
  })
}

function isLiveTranscriptProvablyComplete(
  liveMessages: ChatMessage[],
  liveToolCalls: ToolCall[],
  expectedMessageCount: number,
  expectedLastSeq: number,
  backfillComplete: boolean
): boolean {
  const seqSet = new Set<number>()
  let minSeq = Number.POSITIVE_INFINITY
  let maxSeq = 0
  for (const message of liveMessages) {
    if (typeof message.seq === 'number' && Number.isInteger(message.seq) && message.seq > 0) {
      seqSet.add(message.seq)
      if (message.seq < minSeq) minSeq = message.seq
      if (message.seq > maxSeq) maxSeq = message.seq
    }
  }
  for (const toolCall of liveToolCalls) {
    if (typeof toolCall.seq === 'number' && Number.isInteger(toolCall.seq) && toolCall.seq > 0) {
      seqSet.add(toolCall.seq)
      if (toolCall.seq < minSeq) minSeq = toolCall.seq
      if (toolCall.seq > maxSeq) maxSeq = toolCall.seq
    }
  }

  // If the in-memory window starts after seq 1, earlier items are missing.
  if (seqSet.size > 0 && minSeq > 1) {
    return false
  }

  const expectsPersistedHistory = expectedMessageCount > 0 || expectedLastSeq > 0
  if (!expectsPersistedHistory) {
    return true
  }

  if (liveMessages.length === 0 && liveToolCalls.length === 0) {
    return false
  }
  if (expectedMessageCount > 0 && liveMessages.length < expectedMessageCount) {
    return false
  }
  if (expectedLastSeq > 0) {
    if (seqSet.size === 0 || maxSeq < expectedLastSeq) {
      return false
    }
    if (!backfillComplete) {
      for (let seq = 1; seq <= expectedLastSeq; seq += 1) {
        if (!seqSet.has(seq)) return false
      }
    }
  }

  return true
}

/**
 * Load the complete transcript (including unloaded older history) for export.
 * Fails closed on any durable history read failure so a partial file is never produced.
 */
export async function loadCompleteSessionForExport(
  target: ExportSessionTarget
): Promise<SessionMarkdownInput> {
  const { sessionId, indexEntry } = resolveSessionIdForTarget(target)
  if (!sessionId) {
    throw new SessionExportError('EMPTY_SESSION', 'No session available to export.')
  }

  const matchingIndexEntry = indexEntry?.id === sessionId ? indexEntry : undefined
  const acpState = useAcpStore.getState()
  const liveMessages = acpState.messages?.[sessionId] ?? []
  const liveToolCalls = acpState.toolCalls?.[sessionId] ?? []
  const backfill = acpState.historyBackfill?.[sessionId]
  const session = acpState.sessions?.[sessionId]
  const conversationSummary = target.conversationId
    ? useConversationStore.getState().summariesById?.[target.conversationId]
    : session?.conversationId
      ? useConversationStore.getState().summariesById?.[session.conversationId]
      : undefined

  const mode = getAcpTransport().historyMode?.()
  let persistedMessages: ChatMessage[] = []
  let persistedToolCalls: ToolCall[] = []
  let persistedTitle: string | undefined

  if (mode !== 'live_only') {
    let payload: Awaited<ReturnType<typeof loadSessionPayload>>
    try {
      payload = await loadSessionPayload(
        sessionId,
        matchingIndexEntry ? { metadata: matchingIndexEntry } : {}
      )
    } catch (error) {
      logExportFailure(`Failed to load full history for session export (${sessionId})`, error)
      throw new SessionExportError(
        'HISTORY_LOAD_FAILED',
        error instanceof Error ? error.message : String(error)
      )
    }

    if (payload) {
      if (payload.metadata?.id && payload.metadata.id !== sessionId) {
        logExportFailure(
          `Loaded history payload id mismatch for session export (expected=${sessionId} got=${payload.metadata.id})`
        )
        throw new SessionExportError(
          'HISTORY_LOAD_FAILED',
          'Loaded conversation history does not match the requested session.'
        )
      }
      persistedMessages = payload.messages ?? []
      persistedToolCalls = payload.toolCalls ?? []
      persistedTitle = payload.metadata?.title
    } else {
      // Older messages are known or suspected to be missing from what is loaded.
      const isPartlyLoaded = Boolean(backfill && !backfill.complete)
      const expectedMessageCount = matchingIndexEntry?.messageCount ?? 0
      const expectedLastSeq = Math.max(
        matchingIndexEntry?.lastSeq ?? 0,
        conversationSummary?.lastSeq ?? 0
      )
      const provablyComplete = isLiveTranscriptProvablyComplete(
        liveMessages,
        liveToolCalls,
        expectedMessageCount,
        expectedLastSeq,
        Boolean(backfill?.complete)
      )

      if (isPartlyLoaded || !provablyComplete) {
        logExportFailure(`Durable history missing for session export (${sessionId})`)
        throw new SessionExportError(
          'HISTORY_LOAD_FAILED',
          'Full conversation history could not be loaded.'
        )
      }
    }
  } else if (backfill && !backfill.complete) {
    logExportFailure(`History backfill incomplete in live_only mode (${sessionId})`)
    throw new SessionExportError(
      'HISTORY_LOAD_FAILED',
      'Conversation history is incomplete and cannot be exported.'
    )
  }

  const messages = mergeMessages(persistedMessages, liveMessages)
  const toolCalls = mergeToolCalls(persistedToolCalls, liveToolCalls)

  const title =
    target.title?.trim() ||
    conversationSummary?.title?.trim() ||
    persistedTitle?.trim() ||
    matchingIndexEntry?.title?.trim() ||
    session?.title?.trim() ||
    'Untitled Conversation'

  return {
    title,
    agentName: resolveAgentName(sessionId, matchingIndexEntry),
    messages,
    toolCalls
  }
}

/**
 * End-to-end session Markdown export:
 * 1. Loads complete transcript (including unloaded history); aborts on failure before any dialog/download.
 * 2. Renders & redacts Markdown according to existing redaction rules.
 * 3. Saves via native Tauri save dialog on desktop, or triggers browser download on web/remote/se-server.
 */
export async function exportSessionToMarkdown(
  target: ExportSessionTarget
): Promise<ExportSessionOutcome> {
  const transcript = await loadCompleteSessionForExport(target)
  const { markdown, redactions } = formatSessionAsMarkdown(transcript)
  const fileName = sanitizeExportFileName(transcript.title)

  try {
    const saved = await saveMarkdownExport(fileName, markdown)
    if (saved.status === 'cancelled') {
      return { status: 'cancelled' }
    }
    return {
      status: 'exported',
      fileName,
      path: saved.path,
      redactions
    }
  } catch (error) {
    logExportFailure('Failed to save exported Markdown', error)
    throw new SessionExportError(
      'WRITE_FAILED',
      error instanceof Error ? error.message : String(error)
    )
  }
}
