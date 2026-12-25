import type { HookStateDto } from '@shared/types/agent-hooks.types'
import { act, renderHook } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const {
  mockSendDesktopNotification,
  mockToast,
  mockIsTauriContext,
  mockSetBadgeCount,
  mockLogFrontendError,
  mockUpdateTrayStatus,
  mockOnTrayJumpToTerminal
} = vi.hoisted(() => ({
  mockSendDesktopNotification: vi.fn().mockResolvedValue(undefined),
  mockToast: vi.fn(),
  mockIsTauriContext: vi.fn(() => false),
  mockSetBadgeCount: vi.fn().mockResolvedValue(undefined),
  mockLogFrontendError: vi.fn().mockResolvedValue(undefined),
  mockUpdateTrayStatus: vi.fn().mockResolvedValue(true),
  mockOnTrayJumpToTerminal: vi.fn(() => vi.fn())
}))

vi.mock('@/lib/tauri-notification-api', () => ({
  sendDesktopNotification: mockSendDesktopNotification
}))

vi.mock('@/hooks/use-toast', () => ({
  toast: mockToast
}))

vi.mock('@/lib/log-api', () => ({
  logFrontendError: mockLogFrontendError
}))

vi.mock('@/lib/tray-status-api', () => ({
  updateTrayStatus: mockUpdateTrayStatus,
  onTrayJumpToTerminal: mockOnTrayJumpToTerminal
}))

vi.mock('@/lib/tauri-runtime', () => ({
  isTauriContext: mockIsTauriContext
}))

vi.mock('@/lib/tauri-window', () => ({
  getCurrentWindow: () => ({
    setBadgeCount: mockSetBadgeCount
  })
}))

import { useAcpStore } from '@/features/agent-session/stores/acp-store'
import { useAgentHookStateStore } from '@/stores/agent-hook-state-store'
import {
  DEFAULT_ATTENTION_SOUND_PREFS,
  hasUnreadTerminalFailure,
  useAttentionStore
} from '@/stores/attention-store'
import { useProjectStore } from '@/stores/project-store'
import { useTerminalStore } from '@/stores/terminal-store'
import { useWorkspaceStore } from '@/stores/workspace-store'
import {
  _resetAttentionAudioContextForTesting,
  buildTrayStatusSnapshot,
  handleLongCommand,
  handleTerminalNotify,
  jumpToNextAttention,
  notifyAttentionWithFallback,
  playAttentionSound,
  syncDockBadge,
  TOGGLE_ATTENTION_INBOX_EVENT,
  useAttentionBridge
} from './use-attention-bridge'

function makeHookState(
  overrides: Partial<HookStateDto> & { state: HookStateDto['state'] }
): HookStateDto {
  return {
    instance_id: 'inst-1',
    terminal_id: 'term-1',
    generation: 1,
    adapter_install_id: 'claude-code',
    agent_session_id: 'sess-1',
    project_id: 'proj-1',
    restore_state: 'confirmed',
    revision: 1,
    identity: {
      adapter_id: 'claude-code',
      agent_session_id: 'sess-1',
      transcript_path: null,
      cwd: '/repo',
      source: 'hook',
      descriptor_id: null,
      resume_argv: null
    },
    ...overrides
  }
}

describe('useAttentionBridge', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    _resetAttentionAudioContextForTesting()
    mockIsTauriContext.mockReturnValue(false)
    useAttentionStore.getState().reset()
    useAgentHookStateStore.getState().reset()
    useAcpStore.setState({ pendingPermissions: {}, sessions: {} })
    useProjectStore.setState({
      projects: [
        { id: 'proj-1', name: 'Repo One', color: 'blue', path: '/repo' },
        { id: 'proj-2', name: 'Repo Two', color: 'green', path: '/repo2' }
      ],
      activeProjectId: 'proj-1'
    })
    useTerminalStore.setState({
      terminals: [
        { id: 'term-1', name: 'Claude 1', projectId: 'proj-1', shell: 'zsh' },
        { id: 'term-2', name: 'Claude 2', projectId: 'proj-2', shell: 'zsh' }
      ],
      activeTerminalId: 'term-1'
    })
    useWorkspaceStore.getState().resetLayout()
  })

  afterEach(() => {
    vi.restoreAllMocks()
    _resetAttentionAudioContextForTesting()
    useAttentionStore.getState().reset()
    useAgentHookStateStore.getState().reset()
    useAcpStore.setState({ pendingPermissions: {}, sessions: {} })
  })

  it('routes live OSC notifications to the owning terminal and coalesces floods', () => {
    useTerminalStore.setState({
      terminals: [{ id: 'term-1', ptyId: 'pty', name: 'Shell', projectId: 'proj-1', shell: 'zsh' }]
    })
    handleTerminalNotify('missing', null, 'ignored')
    handleTerminalNotify('pty', 'Build', 'finished')
    handleTerminalNotify('pty', null, 'flood')
    expect(Object.values(useAttentionStore.getState().items)).toMatchObject([
      { id: 'shell-notify:term-1', title: 'Build', detail: 'finished', projectId: 'proj-1' }
    ])
  })

  it('drops OSC notifications of the terminal being viewed', () => {
    const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true)
    useTerminalStore.setState({
      activeTerminalId: 'term-1',
      terminals: [{ id: 'term-1', ptyId: 'pty', name: 'Shell', projectId: 'proj-1', shell: 'zsh' }]
    })
    handleTerminalNotify('pty', 'Build', 'finished')
    expect(useAttentionStore.getState().items).toEqual({})
    focus.mockReturnValue(false)
    handleTerminalNotify('pty', 'Build', 'finished')
    expect(Object.keys(useAttentionStore.getState().items)).toEqual(['shell-notify:term-1'])
  })

  it('only notifies for long commands outside the viewed terminal', () => {
    mockIsTauriContext.mockReturnValue(true)
    const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true)
    useTerminalStore.setState({
      terminals: [{ id: 'term-1', ptyId: 'pty', name: 'Shell', projectId: 'proj-1', shell: 'zsh' }]
    })
    handleLongCommand('pty', 0, 15_000)
    focus.mockReturnValue(false)
    handleLongCommand('pty', 0, 10_000)
    handleLongCommand('missing', 0, 15_000)
    expect(mockSendDesktopNotification).not.toHaveBeenCalled()
    handleLongCommand('pty', 1, 10_001)
    expect(mockSendDesktopNotification).toHaveBeenCalledTimes(1)
    expect(useAttentionStore.getState().items['shell-command:term-1']).toMatchObject({
      exitCode: 1,
      read: false,
      kind: 'error'
    })
    focus.mockReturnValue(true)
    useTerminalStore.setState({ activeTerminalId: 'term-2' })
    const split = document.createElement('div')
    split.dataset.visiblePty = 'pty'
    document.body.append(split)
    vi.spyOn(split, 'getClientRects').mockReturnValue({ length: 1 } as DOMRectList)
    handleLongCommand('pty', 0, 11_000)
    split.remove()
    expect(mockSendDesktopNotification).toHaveBeenCalledTimes(1)
    handleLongCommand('pty', 0, 11_000)
    expect(mockSendDesktopNotification).toHaveBeenCalledTimes(2)
  })

  it('bridges needs_approval and busy->idle(ready) hook transitions into attention-store', () => {
    const hasFocusSpy = vi.spyOn(document, 'hasFocus').mockReturnValue(false)
    renderHook(() => useAttentionBridge())

    // Transition to needs_approval
    act(() => {
      useAgentHookStateStore.getState().applySync({
        kind: 'snapshot',
        instance_id: 'inst-1',
        current_revision: 1,
        states: [
          makeHookState({
            terminal_id: 'term-2',
            project_id: 'proj-2',
            state: 'needs_approval',
            revision: 1
          })
        ],
        tombstones: []
      })
    })

    const approvalItem = useAttentionStore.getState().items['approval:term-2']
    expect(approvalItem).toBeDefined()
    expect(approvalItem.pinned).toBe(true)
    expect(approvalItem.read).toBe(false)

    // Transition to busy clears pending approval
    act(() => {
      useAgentHookStateStore.getState().applySync({
        kind: 'delta',
        instance_id: 'inst-1',
        current_revision: 2,
        states: [
          makeHookState({ terminal_id: 'term-2', project_id: 'proj-2', state: 'busy', revision: 2 })
        ],
        tombstones: []
      })
    })
    expect(useAttentionStore.getState().items['approval:term-2']).toBeUndefined()

    // Transition busy -> idle(ready=true) inserts done item
    act(() => {
      useAgentHookStateStore.getState().applySync({
        kind: 'delta',
        instance_id: 'inst-1',
        current_revision: 3,
        states: [
          makeHookState({
            terminal_id: 'term-2',
            project_id: 'proj-2',
            state: 'idle',
            ready: true,
            revision: 3
          })
        ],
        tombstones: []
      })
    })
    expect(useAttentionStore.getState().items['done:term-2']).toBeDefined()
    expect(useAttentionStore.getState().items['done:term-2'].read).toBe(false)
    hasFocusSpy.mockRestore()
  })

  it('auto-clears read-on-screen items only when document is visible and focused', () => {
    const hasFocusSpy = vi.spyOn(document, 'hasFocus').mockReturnValue(false)
    useAttentionStore.getState().upsertItem({
      id: 'done:term-1',
      kind: 'done',
      projectId: 'proj-1',
      terminalId: 'term-1',
      title: 'Claude 1'
    })

    renderHook(() => useAttentionBridge())
    // Window unfocused: must NOT clear yet
    expect(useAttentionStore.getState().items['done:term-1'].read).toBe(false)

    // Window regains focus: auto-clears active terminal's non-approval item
    hasFocusSpy.mockReturnValue(true)
    act(() => {
      window.dispatchEvent(new Event('focus'))
    })
    expect(useAttentionStore.getState().items['done:term-1'].read).toBe(true)
    hasFocusSpy.mockRestore()
  })

  it('plays synthesized WebAudio tone when sound is enabled and respects mute/volume', () => {
    const startMock = vi.fn()
    const stopMock = vi.fn()
    const setValueAtTime = vi.fn()
    const exponentialRampToValueAtTime = vi.fn()

    class FakeAudioContext {
      currentTime = 0
      state = 'running'
      destination = {}
      createOscillator() {
        return {
          type: 'sine',
          frequency: { setValueAtTime },
          connect: vi.fn(),
          start: startMock,
          stop: stopMock
        }
      }
      createGain() {
        return {
          gain: { setValueAtTime, exponentialRampToValueAtTime },
          connect: vi.fn()
        }
      }
    }

    vi.stubGlobal('AudioContext', FakeAudioContext)

    expect(playAttentionSound('approval', DEFAULT_ATTENTION_SOUND_PREFS)).toBe(true)
    expect(startMock).toHaveBeenCalledTimes(2)

    expect(playAttentionSound('done', { ...DEFAULT_ATTENTION_SOUND_PREFS, enabled: false })).toBe(
      false
    )

    vi.unstubAllGlobals()
  })

  it('syncs macOS Dock badge via Tauri window API when in Tauri context', async () => {
    mockIsTauriContext.mockReturnValue(true)

    await syncDockBadge(3, true)
    expect(mockSetBadgeCount).toHaveBeenCalledWith(3)

    await syncDockBadge(0, true)
    expect(mockSetBadgeCount).toHaveBeenLastCalledWith(undefined)

    await syncDockBadge(5, false)
    expect(mockSetBadgeCount).toHaveBeenLastCalledWith(undefined)
  })

  it('falls back to an in-app toast when OS notifications are blocked', async () => {
    const item = useAttentionStore.getState().upsertItem({
      id: 'approval:term-2',
      kind: 'approval',
      projectId: 'proj-2',
      terminalId: 'term-2',
      title: 'Claude 2',
      detail: 'Approval needed: Bash'
    })

    await notifyAttentionWithFallback(item, { osBlocked: true })
    expect(mockToast).toHaveBeenCalledWith(
      expect.objectContaining({
        title: 'Repo Two',
        description: 'Claude 2 — Approval needed: Bash'
      })
    )
    expect(mockSendDesktopNotification).not.toHaveBeenCalled()
  })

  it('jumps to the highest-priority unread attention item via jumpToNextAttention()', () => {
    useAttentionStore.getState().upsertItem({
      id: 'done:term-1',
      kind: 'done',
      projectId: 'proj-1',
      terminalId: 'term-1',
      title: 'Claude 1',
      createdAt: 10
    })
    useAttentionStore.getState().upsertItem({
      id: 'approval:term-2',
      kind: 'approval',
      projectId: 'proj-2',
      terminalId: 'term-2',
      title: 'Claude 2',
      createdAt: 20
    })

    const target = jumpToNextAttention()
    expect(target?.id).toBe('approval:term-2')
    expect(useProjectStore.getState().activeProjectId).toBe('proj-2')
    expect(useTerminalStore.getState().activeTerminalId).toBe('term-2')
  })

  it('suppresses approval and question sounds while viewing the target terminal by default, and plays when playWhenViewing is enabled', () => {
    const startMock = vi.fn()
    class FakeAudioContext {
      currentTime = 0
      state = 'running'
      destination = {}
      createOscillator() {
        return {
          type: 'sine',
          frequency: { setValueAtTime: vi.fn() },
          connect: vi.fn(),
          start: startMock,
          stop: vi.fn()
        }
      }
      createGain() {
        return {
          gain: { setValueAtTime: vi.fn(), exponentialRampToValueAtTime: vi.fn() },
          connect: vi.fn()
        }
      }
    }

    vi.stubGlobal('AudioContext', FakeAudioContext)
    const hasFocusSpy = vi.spyOn(document, 'hasFocus').mockReturnValue(true)

    renderHook(() => useAttentionBridge())

    // Viewing term-1 with playWhenViewing=false (default): approval and question stay silent
    act(() => {
      useAgentHookStateStore.getState().applySync({
        kind: 'snapshot',
        instance_id: 'inst-1',
        current_revision: 1,
        states: [
          makeHookState({
            terminal_id: 'term-1',
            project_id: 'proj-1',
            state: 'needs_approval',
            revision: 1
          })
        ],
        tombstones: []
      })
    })
    expect(startMock).not.toHaveBeenCalled()

    act(() => {
      useAgentHookStateStore.getState().applySync({
        kind: 'delta',
        instance_id: 'inst-1',
        current_revision: 2,
        states: [
          makeHookState({
            terminal_id: 'term-1',
            project_id: 'proj-1',
            state: 'blocked',
            revision: 2
          })
        ],
        tombstones: []
      })
    })
    expect(startMock).not.toHaveBeenCalled()

    // Background terminal term-2 still plays sound when playWhenViewing=false
    act(() => {
      useAgentHookStateStore.getState().applySync({
        kind: 'delta',
        instance_id: 'inst-1',
        current_revision: 3,
        states: [
          makeHookState({
            terminal_id: 'term-2',
            project_id: 'proj-2',
            state: 'needs_approval',
            revision: 3
          })
        ],
        tombstones: []
      })
    })
    expect(startMock).toHaveBeenCalledTimes(2)

    // Turning playWhenViewing on plays approval & question sounds even while viewing term-1
    startMock.mockClear()
    useAttentionStore.getState().updateSoundPrefs({ playWhenViewing: true })
    act(() => {
      useAgentHookStateStore.getState().applySync({
        kind: 'delta',
        instance_id: 'inst-1',
        current_revision: 4,
        states: [
          makeHookState({
            terminal_id: 'term-1',
            project_id: 'proj-1',
            state: 'needs_approval',
            tool_name: 'Bash',
            revision: 4
          })
        ],
        tombstones: []
      })
    })
    expect(startMock).toHaveBeenCalledTimes(2)

    startMock.mockClear()
    act(() => {
      useAgentHookStateStore.getState().applySync({
        kind: 'delta',
        instance_id: 'inst-1',
        current_revision: 5,
        states: [
          makeHookState({
            terminal_id: 'term-1',
            project_id: 'proj-1',
            state: 'blocked',
            revision: 5
          })
        ],
        tombstones: []
      })
    })
    expect(startMock).toHaveBeenCalledTimes(2)

    hasFocusSpy.mockRestore()
    vi.unstubAllGlobals()
  })

  it('clears the Dock badge immediately when dockBadgeEnabled is disabled and logs errors without throwing', async () => {
    mockIsTauriContext.mockReturnValue(true)
    useAttentionStore.getState().upsertItem({
      id: 'done:term-2',
      kind: 'done',
      projectId: 'proj-2',
      terminalId: 'term-2',
      title: 'Claude 2'
    })

    renderHook(() => useAttentionBridge())
    expect(mockSetBadgeCount).toHaveBeenLastCalledWith(1)

    act(() => {
      useAttentionStore.getState().updateSoundPrefs({ dockBadgeEnabled: false })
    })
    expect(mockSetBadgeCount).toHaveBeenLastCalledWith(undefined)

    // Failure path: setBadgeCount rejects -> logged via logFrontendError, does not throw
    mockSetBadgeCount.mockRejectedValueOnce(new Error('unsupported window'))
    await expect(syncDockBadge(2, true)).resolves.toBeUndefined()
    expect(mockLogFrontendError).toHaveBeenCalledWith(
      expect.objectContaining({
        level: 'warn',
        source: 'attention-dock-badge'
      })
    )
  })

  it('is a no-op for Dock badge outside Tauri context', async () => {
    mockIsTauriContext.mockReturnValue(false)
    await syncDockBadge(4, true)
    expect(mockSetBadgeCount).not.toHaveBeenCalled()
  })

  it('records unread error for background terminal and clears it when the user views that terminal or agent resumes busy', () => {
    const hasFocusSpy = vi.spyOn(document, 'hasFocus').mockReturnValue(true)
    renderHook(() => useAttentionBridge())

    // Background terminal term-2 enters error
    act(() => {
      useAgentHookStateStore.getState().applySync({
        kind: 'snapshot',
        instance_id: 'inst-1',
        current_revision: 1,
        states: [
          makeHookState({
            terminal_id: 'term-2',
            project_id: 'proj-2',
            state: 'error',
            revision: 1
          })
        ],
        tombstones: []
      })
    })
    expect(hasUnreadTerminalFailure(useAttentionStore.getState().items, 'term-2')).toBe(true)

    // Switching active terminal to term-2 while window is focused marks it read
    act(() => {
      useTerminalStore.getState().selectTerminal('term-2')
    })
    expect(hasUnreadTerminalFailure(useAttentionStore.getState().items, 'term-2')).toBe(false)

    // Switch back to term-1 and trigger another error on term-2, then resume busy
    act(() => {
      useTerminalStore.getState().selectTerminal('term-1')
    })
    act(() => {
      useAgentHookStateStore.getState().applySync({
        kind: 'delta',
        instance_id: 'inst-1',
        current_revision: 2,
        states: [
          makeHookState({
            terminal_id: 'term-2',
            project_id: 'proj-2',
            state: 'busy',
            revision: 2
          })
        ],
        tombstones: []
      })
    })
    expect(useAttentionStore.getState().items['error:term-2']).toBeUndefined()
    hasFocusSpy.mockRestore()
  })

  it('syncs deduplicated Needs You and Working snapshot to desktop tray and handles tray jump clicks', () => {
    mockIsTauriContext.mockReturnValue(true)
    let trayJumpHandler: ((target: { terminalId: string; projectId?: string }) => void) | null =
      null
    mockOnTrayJumpToTerminal.mockImplementationOnce((cb) => {
      trayJumpHandler = cb
      return vi.fn()
    })

    useTerminalStore.setState({
      terminals: [
        {
          id: 'term-1',
          name: 'Claude 1',
          projectId: 'proj-1',
          shell: 'zsh',
          agentState: 'working'
        },
        {
          id: 'term-2',
          name: 'Claude 2',
          projectId: 'proj-2',
          shell: 'zsh',
          agentState: 'working'
        }
      ],
      activeTerminalId: 'term-1'
    })
    useAttentionStore.getState().upsertItem({
      id: 'approval:term-2',
      kind: 'approval',
      projectId: 'proj-2',
      terminalId: 'term-2',
      title: 'Claude 2',
      toolName: 'Bash'
    })

    const snap = buildTrayStatusSnapshot()
    expect(snap.needsYou.map((e) => e.terminalId)).toEqual(['term-2'])
    expect(snap.working.map((e) => e.terminalId)).toEqual(['term-1'])

    renderHook(() => useAttentionBridge())
    expect(mockUpdateTrayStatus).toHaveBeenCalledWith(snap)

    // Tray click jumps to term-2 and switches active project
    act(() => {
      trayJumpHandler?.({ terminalId: 'term-2', projectId: 'proj-2' })
    })
    expect(useProjectStore.getState().activeProjectId).toBe('proj-2')
    expect(useTerminalStore.getState().activeTerminalId).toBe('term-2')
  })

  it('dispatches TOGGLE_ATTENTION_INBOX_EVENT when openAttentionInbox shortcut is pressed', () => {
    renderHook(() => useAttentionBridge())
    const toggleSpy = vi.fn()
    window.addEventListener(TOGGLE_ATTENTION_INBOX_EVENT, toggleSpy)

    try {
      act(() => {
        window.dispatchEvent(
          new KeyboardEvent('keydown', {
            key: 'Y',
            ctrlKey: true,
            shiftKey: true,
            bubbles: true,
            cancelable: true
          })
        )
      })
      expect(toggleSpy).toHaveBeenCalledTimes(1)
    } finally {
      window.removeEventListener(TOGGLE_ATTENTION_INBOX_EVENT, toggleSpy)
    }
  })

  it('bridges live ACP pendingPermissions into attention-store and removes them when resolved', () => {
    renderHook(() => useAttentionBridge())

    act(() => {
      useAcpStore.setState({
        sessions: {
          'sess-acp': { id: 'sess-acp', projectId: 'proj-2', title: 'ACP Chat' } as never
        },
        pendingPermissions: {
          'req-1': {
            requestId: 'req-1',
            agentId: 'claude-code',
            sessionId: 'sess-acp',
            toolCall: { title: 'Run pytest' },
            options: [
              { optionId: 'allow-once', name: 'Allow once', kind: 'allow_once' },
              { optionId: 'reject-once', name: 'Reject', kind: 'reject_once' }
            ]
          }
        }
      })
    })

    const item = useAttentionStore.getState().items['acp-approval:req-1']
    expect(item).toBeDefined()
    expect(item.kind).toBe('approval')
    expect(item.permissionRequestId).toBe('req-1')
    expect(item.projectId).toBe('proj-2')
    expect(item.toolName).toBe('Run pytest')

    act(() => {
      useAcpStore.setState({ pendingPermissions: {} })
    })
    expect(useAttentionStore.getState().items['acp-approval:req-1']).toBeUndefined()
  })
})
