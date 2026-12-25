import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { ChatMessage } from '@/features/agent-session/stores/acp-store'
import type { ToolCall } from '@/lib/acp-api'

const {
  mockSaveDialog,
  mockWriteTextFile,
  mockLoadSessionPayload,
  mockHistoryMode,
  mockIsTauri,
  mockLogFrontendError,
  mockAcpState,
  mockConversationState
} = vi.hoisted(() => ({
  mockSaveDialog: vi.fn(),
  mockWriteTextFile: vi.fn(),
  mockLoadSessionPayload: vi.fn(),
  mockHistoryMode: vi.fn<() => 'tauri_store' | 'server' | 'live_only'>(() => 'tauri_store'),
  mockIsTauri: vi.fn(() => true),
  mockLogFrontendError: vi.fn(),
  mockAcpState: {
    sessions: {} as Record<
      string,
      { id: string; agentId: string; title?: string; conversationId?: string }
    >,
    agents: {} as Record<string, { config?: { name?: string } }>,
    agentConfigs: [] as Array<{ id: string; name: string }>,
    messages: {} as Record<string, ChatMessage[]>,
    toolCalls: {} as Record<string, ToolCall[]>,
    sessionIndex: [] as Array<{
      id: string
      conversationId?: string
      title?: string
      messageCount?: number
      lastSeq?: number
      agentName?: string
    }>,
    historyBackfill: {} as Record<string, { complete: boolean; errorCode?: string }>
  },
  mockConversationState: {
    summariesById: {} as Record<string, { title?: string | null; lastSeq?: number }>
  }
}))

vi.mock('@tauri-apps/plugin-dialog', () => ({
  save: (...args: unknown[]) => mockSaveDialog(...args)
}))

vi.mock('@tauri-apps/plugin-fs', () => ({
  writeTextFile: (...args: unknown[]) => mockWriteTextFile(...args)
}))

vi.mock('@/lib/acp-history-persistence', () => ({
  loadSessionPayload: (...args: unknown[]) => mockLoadSessionPayload(...args)
}))

vi.mock('@/lib/acp-transport', () => ({
  getAcpTransport: () => ({
    historyMode: () => mockHistoryMode()
  })
}))

vi.mock('@/lib/tauri-runtime', () => ({
  isTauriContext: () => mockIsTauri()
}))

vi.mock('@/lib/log-api', () => ({
  logFrontendError: (...args: unknown[]) => mockLogFrontendError(...args)
}))

vi.mock('@/features/agent-session/stores/acp-store', () => ({
  configIdFromReuseKey: (key: string) => key.split(':')[0] ?? key,
  useAcpStore: {
    getState: () => mockAcpState
  }
}))

vi.mock('@/features/agent-session/stores/conversation-store', () => ({
  useConversationStore: {
    getState: () => mockConversationState
  }
}))

import {
  exportSessionToMarkdown,
  formatSessionAsMarkdown,
  SessionExportError,
  sanitizeExportFileName
} from './export-session-markdown'

function msg(id: string, role: ChatMessage['role'], text: string, seq: number): ChatMessage {
  return {
    id,
    role,
    blocks: [{ type: 'text', text }],
    streaming: false,
    timestamp: seq * 1000,
    seq
  }
}

describe('sanitizeExportFileName', () => {
  it('sanitizes unsafe path characters and appends .md', () => {
    expect(sanitizeExportFileName('Fix / auth: bug?')).toBe('Fix-auth-bug.md')
    expect(sanitizeExportFileName('   ')).toBe('conversation.md')
    expect(sanitizeExportFileName('notes.md')).toBe('notes.md')
  })
})

describe('formatSessionAsMarkdown', () => {
  it('renders title, roles, bodies, thoughts, and tool call summaries with redaction applied', () => {
    const { markdown, redactions } = formatSessionAsMarkdown({
      title: 'Debug API_KEY=supersecretvalue',
      agentName: 'Claude Agent',
      exportedAt: new Date('2026-12-26T00:00:00.000Z'),
      messages: [
        msg(
          'u1',
          'user',
          'Check Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signature123',
          1
        ),
        msg('th1', 'thought', 'Inspecting src/app.ts', 2),
        msg('a1', 'agent', 'Updated config. GITHUB_TOKEN=ghp_1234567890abcdefghij123456', 4)
      ],
      toolCalls: [
        {
          toolCallId: 'tc-1',
          kind: 'edit',
          status: 'completed',
          title: 'Edit file',
          rawInput: { file_path: 'src/app.ts' },
          content: [{ type: 'diff', path: 'src/app.ts', oldText: 'a\n', newText: 'b\nc\n' }],
          timestamp: 3000,
          seq: 3
        }
      ]
    })

    expect(redactions).toBeGreaterThanOrEqual(3)
    expect(markdown).toContain('# Debug API_KEY=[redacted:credential]')
    expect(markdown).toContain('_Agent: Claude Agent · Exported: 2026-12-26T00:00:00.000Z_')
    expect(markdown).toContain('## User')
    expect(markdown).toContain('### Thinking')
    expect(markdown).toContain('### Tool Calls')
    expect(markdown).toContain('`app.ts`')
    expect(markdown).toContain('`completed`')
    expect(markdown).toContain('## Assistant (Claude Agent)')
    expect(markdown).not.toContain('supersecretvalue')
    expect(markdown).not.toContain('ghp_1234567890abcdefghij123456')
    expect(markdown).not.toContain('signature123')
  })
})

describe('exportSessionToMarkdown', () => {
  beforeEach(() => {
    mockSaveDialog.mockReset()
    mockWriteTextFile.mockReset()
    mockLoadSessionPayload.mockReset()
    mockHistoryMode.mockReturnValue('tauri_store')
    mockIsTauri.mockReturnValue(true)
    mockLogFrontendError.mockReset()
    mockAcpState.sessions = {
      's-1': { id: 's-1', agentId: 'a-1', title: 'Full History Session' }
    }
    mockAcpState.agents = { 'a-1': { config: { name: 'Claude Agent' } } }
    mockAcpState.agentConfigs = []
    mockAcpState.messages = {
      's-1': [msg('m-live', 'agent', 'Latest live reply', 3)]
    }
    mockAcpState.toolCalls = { 's-1': [] }
    mockAcpState.sessionIndex = [
      { id: 's-1', title: 'Full History Session', messageCount: 3, lastSeq: 3 }
    ]
    mockAcpState.historyBackfill = {}
    mockConversationState.summariesById = {}
  })

  it('merges unloaded durable history with live messages and writes via Tauri save dialog on desktop', async () => {
    mockLoadSessionPayload.mockResolvedValue({
      metadata: { id: 's-1', title: 'Full History Session' },
      messages: [
        msg('m-old-1', 'user', 'Earlier unloaded question', 1),
        msg('m-old-2', 'agent', 'Earlier unloaded answer', 2)
      ],
      toolCalls: []
    })
    mockSaveDialog.mockResolvedValue('/tmp/full-history.md')
    mockWriteTextFile.mockResolvedValue(undefined)

    const outcome = await exportSessionToMarkdown({ sessionId: 's-1' })

    expect(outcome).toEqual({
      status: 'exported',
      fileName: 'Full-History-Session.md',
      path: '/tmp/full-history.md',
      redactions: 0
    })
    expect(mockSaveDialog).toHaveBeenCalledWith({
      defaultPath: 'Full-History-Session.md',
      filters: [{ name: 'Markdown', extensions: ['md'] }]
    })
    expect(mockWriteTextFile).toHaveBeenCalledTimes(1)
    const written = mockWriteTextFile.mock.calls[0]?.[1] as string
    expect(written).toContain('Earlier unloaded question')
    expect(written).toContain('Earlier unloaded answer')
    expect(written).toContain('Latest live reply')
  })

  it('returns cancelled without writing when user dismisses desktop save dialog', async () => {
    mockLoadSessionPayload.mockResolvedValue({
      metadata: { id: 's-1', title: 'Full History Session' },
      messages: [msg('m-old-1', 'user', 'Hello', 1)],
      toolCalls: []
    })
    mockSaveDialog.mockResolvedValue(null)

    const outcome = await exportSessionToMarkdown({ sessionId: 's-1' })

    expect(outcome).toEqual({ status: 'cancelled' })
    expect(mockWriteTextFile).not.toHaveBeenCalled()
  })

  it('fails closed without opening save dialog or producing a partial file when history load fails', async () => {
    mockLoadSessionPayload.mockRejectedValue(new Error('disk read failed'))

    await expect(exportSessionToMarkdown({ sessionId: 's-1' })).rejects.toMatchObject({
      name: 'SessionExportError',
      code: 'HISTORY_LOAD_FAILED'
    })
    expect(mockSaveDialog).not.toHaveBeenCalled()
    expect(mockWriteTextFile).not.toHaveBeenCalled()
    expect(mockLogFrontendError).toHaveBeenCalled()
  })

  it('refuses to export only the loaded part when older messages cannot be found', async () => {
    mockAcpState.messages = { 's-1': [msg('m-live', 'agent', 'Latest reply', 9)] }
    mockAcpState.historyBackfill = { 's-1': { complete: false } }
    mockLoadSessionPayload.mockResolvedValue(null)

    await expect(exportSessionToMarkdown({ sessionId: 's-1' })).rejects.toMatchObject({
      code: 'HISTORY_LOAD_FAILED'
    })
    expect(mockSaveDialog).not.toHaveBeenCalled()
    expect(mockWriteTextFile).not.toHaveBeenCalled()
  })

  it('triggers browser Blob download when not in Tauri desktop context', async () => {
    mockIsTauri.mockReturnValue(false)
    mockLoadSessionPayload.mockResolvedValue({
      metadata: { id: 's-1', title: 'Web Session' },
      messages: [msg('m-1', 'user', 'Hello web', 1)],
      toolCalls: []
    })

    const createObjectURL = vi.fn(() => 'blob:mock-export')
    const revokeObjectURL = vi.fn()
    const origCreate = URL.createObjectURL
    const origRevoke = URL.revokeObjectURL
    URL.createObjectURL = createObjectURL
    URL.revokeObjectURL = revokeObjectURL

    const clickSpy = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {})
    try {
      const outcome = await exportSessionToMarkdown({ sessionId: 's-1', title: 'Web Session' })
      expect(outcome).toEqual({
        status: 'exported',
        fileName: 'Web-Session.md',
        redactions: 0
      })
      expect(mockSaveDialog).not.toHaveBeenCalled()
      expect(createObjectURL).toHaveBeenCalledTimes(1)
      expect(clickSpy).toHaveBeenCalledTimes(1)
      expect(revokeObjectURL).toHaveBeenCalledWith('blob:mock-export')
    } finally {
      clickSpy.mockRestore()
      URL.createObjectURL = origCreate
      URL.revokeObjectURL = origRevoke
    }
  })

  it('fails closed in browser mode if durable history is missing for a persisted session', async () => {
    mockIsTauri.mockReturnValue(false)
    mockAcpState.messages['s-1'] = []
    mockLoadSessionPayload.mockResolvedValue(null)

    const createObjectURL = vi.fn(() => 'blob:should-not-happen')
    const origCreate = URL.createObjectURL
    URL.createObjectURL = createObjectURL
    try {
      await expect(exportSessionToMarkdown({ sessionId: 's-1' })).rejects.toBeInstanceOf(
        SessionExportError
      )
      expect(createObjectURL).not.toHaveBeenCalled()
    } finally {
      URL.createObjectURL = origCreate
    }
  })
})
