import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const { mockToast, mockLogFrontendError } = vi.hoisted(() => ({
  mockToast: vi.fn(),
  mockLogFrontendError: vi.fn().mockResolvedValue(undefined)
}))

vi.mock('@/hooks/use-toast', () => ({
  toast: mockToast
}))

vi.mock('@/lib/log-api', () => ({
  logFrontendError: mockLogFrontendError
}))

import { useAcpStore } from '@/features/agent-session/stores/acp-store'
import { TOGGLE_ATTENTION_INBOX_EVENT } from '@/hooks/use-attention-bridge'
import { useAttentionStore } from '@/stores/attention-store'
import { useProjectStore } from '@/stores/project-store'
import { AttentionInboxPopover } from './AttentionInboxPopover'

describe('AttentionInboxPopover', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    useAttentionStore.getState().reset()
    useAcpStore.setState({ pendingPermissions: {} })
    useProjectStore.setState({
      projects: [
        { id: 'proj-1', name: 'Alpha', color: 'blue' },
        { id: 'proj-2', name: 'Beta', color: 'green' }
      ],
      activeProjectId: 'proj-1'
    })
  })

  afterEach(() => {
    vi.restoreAllMocks()
    useAttentionStore.getState().reset()
    useAcpStore.setState({ pendingPermissions: {} })
    useProjectStore.setState({ projects: [], activeProjectId: '' })
  })

  it('pins approvals at top without collapsing them and caps other items at 5 with Show N more', () => {
    const store = useAttentionStore.getState()
    // 2 pinned approvals
    store.upsertItem({
      id: 'approval-1',
      kind: 'approval',
      projectId: 'proj-1',
      terminalId: 't-a1',
      title: 'Bash Approval 1',
      toolName: 'Bash',
      createdAt: 100
    })
    store.upsertItem({
      id: 'approval-2',
      kind: 'approval',
      projectId: 'proj-1',
      terminalId: 't-a2',
      title: 'Edit Approval 2',
      toolName: 'Edit',
      createdAt: 200
    })
    // 7 non-pinned done items
    for (let i = 1; i <= 7; i += 1) {
      store.upsertItem({
        id: `done-${i}`,
        kind: 'done',
        projectId: 'proj-2',
        terminalId: `t-d${i}`,
        title: `Done Task ${i}`,
        createdAt: 300 + i * 10
      })
    }

    render(<AttentionInboxPopover open={true} onOpenChange={vi.fn()} />)

    // Badge shows total 9 unread
    expect(screen.getByTestId('attention-inbox-badge')).toHaveTextContent('9')

    // Both pinned approvals are visible
    const pinnedSection = screen.getByTestId('attention-pinned-section')
    expect(pinnedSection).toHaveTextContent('Bash Approval 1')
    expect(pinnedSection).toHaveTextContent('Edit Approval 2')

    // Other section capped at 5 initially
    const otherSection = screen.getByTestId('attention-other-section')
    expect(otherSection.querySelectorAll('[data-testid^="attention-item-"]')).toHaveLength(5)
    expect(screen.getByTestId('attention-show-more')).toHaveTextContent('Show 2 more')

    // Expanding shows all 7 non-pinned items
    fireEvent.click(screen.getByTestId('attention-show-more'))
    expect(otherSection.querySelectorAll('[data-testid^="attention-item-"]')).toHaveLength(7)
    expect(screen.getByTestId('attention-show-more')).toHaveTextContent('Show less')
  })

  it('supports one-click jump, dismiss, per-project mute, and sound toggle/volume controls', () => {
    const onJump = vi.fn()
    const onOpenChange = vi.fn()
    const store = useAttentionStore.getState()
    store.upsertItem({
      id: 'approval-1',
      kind: 'approval',
      projectId: 'proj-1',
      terminalId: 't-1',
      title: 'Run tests',
      toolName: 'Bash'
    })
    store.upsertItem({
      id: 'done-1',
      kind: 'done',
      projectId: 'proj-2',
      terminalId: 't-2',
      title: 'Build finished'
    })

    render(<AttentionInboxPopover open={true} onOpenChange={onOpenChange} onJump={onJump} />)

    // One-click jump
    fireEvent.click(screen.getByText('Run tests'))
    expect(onJump).toHaveBeenCalledTimes(1)
    expect(onJump.mock.calls[0][0].id).toBe('approval-1')
    expect(onOpenChange).toHaveBeenCalledWith(false)

    // Dismiss item
    fireEvent.click(screen.getByTestId('attention-dismiss-done-1'))
    expect(useAttentionStore.getState().items['done-1']).toBeUndefined()

    // Per-project mute toggle
    fireEvent.click(screen.getByTestId('attention-mute-proj-1'))
    expect(useAttentionStore.getState().mutedScopeIds).toContain('proj-1')
    expect(screen.getByTestId('attention-inbox-empty')).toBeInTheDocument()

    // Unmute via chip
    fireEvent.click(screen.getByTestId('attention-unmute-chip-proj-1'))
    expect(useAttentionStore.getState().mutedScopeIds).not.toContain('proj-1')

    // Sound volume + mute toggle
    const volumeInput = screen.getByTestId('attention-sound-volume')
    fireEvent.change(volumeInput, { target: { value: '40' } })
    expect(useAttentionStore.getState().soundPrefs.volume).toBeCloseTo(0.4, 2)

    fireEvent.click(screen.getByTestId('attention-sound-toggle'))
    expect(useAttentionStore.getState().soundPrefs.enabled).toBe(false)
    expect(screen.queryByTestId('attention-sound-volume')).not.toBeInTheDocument()
  })

  it('resolves worktree names instead of raw UUIDs in muted scope chips', () => {
    useProjectStore.setState({
      projects: [
        {
          id: 'proj-1',
          name: 'Alpha',
          color: 'blue',
          worktrees: [
            {
              id: 'wt-uuid-1234',
              name: 'feat-auth',
              branch: 'feat/auth',
              path: '/repo/alpha-wt'
            }
          ]
        }
      ],
      activeProjectId: 'proj-1'
    })
    useAttentionStore.getState().toggleMuteScope('wt-uuid-1234')

    render(<AttentionInboxPopover open={true} onOpenChange={vi.fn()} />)

    const chip = screen.getByTestId('attention-unmute-chip-wt-uuid-1234')
    expect(chip).toHaveTextContent('feat-auth')
    expect(chip).not.toHaveTextContent('wt-uuid-1234')
  })

  it('toggles open via TOGGLE_ATTENTION_INBOX_EVENT, navigates with arrows, and jumps with Enter without approving', () => {
    const onJump = vi.fn()
    const respondSpy = vi.spyOn(useAcpStore.getState(), 'respondPermission').mockResolvedValue()
    const store = useAttentionStore.getState()
    useAcpStore.setState({
      pendingPermissions: {
        'req-1': {
          requestId: 'req-1',
          agentId: 'claude-code',
          sessionId: 'sess-1',
          toolCall: { title: 'Bash' },
          options: [
            { optionId: 'allow-once', name: 'Allow once', kind: 'allow_once' },
            { optionId: 'reject-once', name: 'Reject', kind: 'reject_once' }
          ]
        }
      }
    })
    store.upsertItem({
      id: 'acp-approval:req-1',
      kind: 'approval',
      projectId: 'proj-1',
      sessionId: 'sess-1',
      permissionRequestId: 'req-1',
      title: 'Approve command',
      toolName: 'Bash',
      createdAt: 100
    })
    store.upsertItem({
      id: 'done-1',
      kind: 'done',
      projectId: 'proj-2',
      terminalId: 't-2',
      title: 'Build finished',
      createdAt: 200
    })

    render(<AttentionInboxPopover onJump={onJump} />)
    expect(screen.queryByTestId('attention-inbox-popover')).not.toBeInTheDocument()

    // Toggle open via custom shortcut event
    act(() => {
      window.dispatchEvent(new CustomEvent(TOGGLE_ATTENTION_INBOX_EVENT))
    })
    const popover = screen.getByTestId('attention-inbox-popover')
    expect(popover).toBeInTheDocument()

    const firstRow = screen.getByTestId('attention-item-acp-approval:req-1')
    const secondRow = screen.getByTestId('attention-item-done-1')
    expect(firstRow).toHaveAttribute('data-focused', 'true')
    expect(firstRow.className).toContain('ring-2')
    expect(secondRow).toHaveAttribute('data-focused', 'false')

    // ArrowDown moves focus cleanly to second item
    fireEvent.keyDown(popover, { key: 'ArrowDown' })
    expect(firstRow).toHaveAttribute('data-focused', 'false')
    expect(secondRow).toHaveAttribute('data-focused', 'true')

    // ArrowUp moves focus back to first item (approval)
    fireEvent.keyDown(popover, { key: 'ArrowUp' })
    expect(firstRow).toHaveAttribute('data-focused', 'true')

    // Enter ALWAYS jumps and NEVER approves
    fireEvent.keyDown(popover, { key: 'Enter' })
    expect(onJump).toHaveBeenCalledTimes(1)
    expect(onJump.mock.calls[0][0].id).toBe('acp-approval:req-1')
    expect(respondSpy).not.toHaveBeenCalled()
  })

  it('approves and denies focused ACP approvals via respondPermission while guarding against accidental approval', async () => {
    const respondMock = vi.fn().mockResolvedValue(undefined)
    useAcpStore.setState({
      respondPermission: respondMock,
      pendingPermissions: {
        'req-1': {
          requestId: 'req-1',
          agentId: 'claude-code',
          sessionId: 'sess-1',
          toolCall: { title: 'Edit file' },
          options: [
            { optionId: 'allow-always', name: 'Allow always', kind: 'allow_always' },
            { optionId: 'allow-once', name: 'Allow once', kind: 'allow_once' },
            { optionId: 'reject-once', name: 'Reject once', kind: 'reject_once' }
          ]
        },
        'req-2': {
          requestId: 'req-2',
          agentId: 'claude-code',
          sessionId: 'sess-2',
          toolCall: { title: 'Run shell' },
          options: [
            { optionId: 'allow-once', name: 'Allow once', kind: 'allow_once' },
            { optionId: 'reject-once', name: 'Reject once', kind: 'reject_once' }
          ]
        }
      }
    })

    const store = useAttentionStore.getState()
    store.upsertItem({
      id: 'acp-approval:req-1',
      kind: 'approval',
      projectId: 'proj-1',
      sessionId: 'sess-1',
      permissionRequestId: 'req-1',
      title: 'Edit file',
      createdAt: 100
    })
    store.upsertItem({
      id: 'acp-approval:req-2',
      kind: 'approval',
      projectId: 'proj-1',
      sessionId: 'sess-2',
      permissionRequestId: 'req-2',
      title: 'Run shell',
      createdAt: 200
    })
    // Observation-only CLI hook approval (no matching ACP PendingPermission)
    store.upsertItem({
      id: 'approval:term-cli',
      kind: 'approval',
      projectId: 'proj-2',
      terminalId: 'term-cli',
      title: 'CLI approval',
      createdAt: 300
    })

    render(<AttentionInboxPopover open={true} onOpenChange={vi.fn()} />)
    const popover = screen.getByTestId('attention-inbox-popover')

    // Guards: repeated key, modifier key, and input target must NOT trigger approval
    fireEvent.keyDown(popover, { key: 'y', repeat: true })
    fireEvent.keyDown(popover, { key: 'y', ctrlKey: true })
    fireEvent.keyDown(popover, { key: 'y', metaKey: true })
    fireEvent.keyDown(screen.getByTestId('attention-sound-volume'), { key: 'y' })
    expect(respondMock).not.toHaveBeenCalled()

    // Explicit unmodified Y approves focused ACP approval with narrowest allow_once option
    fireEvent.keyDown(popover, { key: 'y' })
    await waitFor(() => {
      expect(respondMock).toHaveBeenCalledWith('req-1', 'allow-once')
    })

    // Focused item is now req-2; explicit N denies with reject_once
    fireEvent.keyDown(popover, { key: 'n' })
    await waitFor(() => {
      expect(respondMock).toHaveBeenCalledWith('req-2', 'reject-once')
    })

    // Focused item is now observation-only CLI approval; Y/N must NOT call respondPermission
    respondMock.mockClear()
    fireEvent.keyDown(popover, { key: 'y' })
    fireEvent.keyDown(popover, { key: 'n' })
    expect(respondMock).not.toHaveBeenCalled()
  })

  it('keeps Y on the item the user focused when the list changes underneath', () => {
    const respondPermission = vi.fn().mockResolvedValue(undefined)
    const permission = (requestId: string) => ({
      requestId,
      sessionId: `session-${requestId}`,
      options: [{ optionId: `allow-${requestId}`, name: 'Allow', kind: 'allow_once' }]
    })
    const original = useAcpStore.getState().respondPermission
    useAcpStore.setState({
      pendingPermissions: { a: permission('a'), b: permission('b') } as never,
      respondPermission: respondPermission as never
    })
    const approval = (id: string, createdAt: number) => ({
      id: `approval-${id}`,
      kind: 'approval' as const,
      projectId: 'proj-1',
      permissionRequestId: id,
      title: `Run ${id}`,
      createdAt
    })
    const store = useAttentionStore.getState()
    store.upsertItem(approval('a', 100))

    render(<AttentionInboxPopover open={true} onOpenChange={vi.fn()} />)
    const popover = screen.getByTestId('attention-inbox-popover')
    expect(screen.getByTestId('attention-item-approval-a')).toHaveAttribute('data-focused', 'true')

    // Newer and older arrivals cover both sort directions.
    act(() => {
      store.upsertItem(approval('b', 200))
      store.upsertItem(approval('c', 50))
    })
    expect(screen.getByTestId('attention-item-approval-a')).toHaveAttribute('data-focused', 'true')

    // The focused item is answered elsewhere just before the key press.
    act(() => store.removeItem('approval-a'))
    fireEvent.keyDown(popover, { key: 'y' })
    expect(respondPermission).not.toHaveBeenCalled()

    useAcpStore.setState({ respondPermission: original })
  })

  it('logs and displays a toast when respondPermission fails, keeping the approval item visible', async () => {
    const respondMock = vi.fn().mockRejectedValue(new Error('transport offline'))
    useAcpStore.setState({
      respondPermission: respondMock,
      pendingPermissions: {
        'req-fail': {
          requestId: 'req-fail',
          agentId: 'claude-code',
          sessionId: 'sess-1',
          toolCall: { title: 'Bash' },
          options: [{ optionId: 'allow-once', name: 'Allow once', kind: 'allow_once' }]
        }
      }
    })
    useAttentionStore.getState().upsertItem({
      id: 'acp-approval:req-fail',
      kind: 'approval',
      projectId: 'proj-1',
      sessionId: 'sess-1',
      permissionRequestId: 'req-fail',
      title: 'Failing approval',
      createdAt: 100
    })

    render(<AttentionInboxPopover open={true} onOpenChange={vi.fn()} />)
    fireEvent.keyDown(screen.getByTestId('attention-inbox-popover'), { key: 'y' })

    await waitFor(() => {
      expect(mockLogFrontendError).toHaveBeenCalledWith(
        expect.objectContaining({ level: 'warn', source: 'attention-inbox-approval' })
      )
      expect(mockToast).toHaveBeenCalledWith(expect.objectContaining({ variant: 'destructive' }))
    })
    expect(useAttentionStore.getState().items['acp-approval:req-fail']).toBeDefined()
  })
})
