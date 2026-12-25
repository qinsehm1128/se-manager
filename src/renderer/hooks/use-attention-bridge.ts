import { useEffect } from 'react'
import { type PendingPermission, useAcpStore } from '@/features/agent-session/stores/acp-store'
import { toast } from '@/hooks/use-toast'
import { i18n } from '@/i18n'
import { logFrontendError } from '@/lib/log-api'
import { focusPaneSurface } from '@/lib/pane-navigation'
import { sendDesktopNotification } from '@/lib/tauri-notification-api'
import { isTauriContext } from '@/lib/tauri-runtime'
import { getCurrentWindow } from '@/lib/tauri-window'
import { terminalApi } from '@/lib/terminal-api'
import {
  onTrayJumpToTerminal,
  type TrayStatusEntry,
  type TrayStatusSnapshot,
  updateTrayStatus
} from '@/lib/tray-status-api'
import { type AgentHookRuntimeState, useAgentHookStateStore } from '@/stores/agent-hook-state-store'
import {
  type AttentionItem,
  type AttentionSoundPrefs,
  isAttentionItemMuted,
  isFailureAttentionItem,
  isUrgentAttentionKind,
  selectOrderedAttentionItems,
  selectUnreadAttentionCount,
  useAttentionStore
} from '@/stores/attention-store'
import {
  canShortcutRunInContext,
  matchesShortcut,
  shouldAppHandleTerminalShortcut,
  useKeyboardShortcutsStore
} from '@/stores/keyboard-shortcuts-store'
import { useProjectStore } from '@/stores/project-store'
import { useTerminalStore } from '@/stores/terminal-store'
import { findPaneContainingTab, useWorkspaceStore } from '@/stores/workspace-store'

export const JUMP_TO_NEXT_ATTENTION_EVENT = 'se:jump-to-next-attention'
export const TOGGLE_ATTENTION_INBOX_EVENT = 'se:toggle-attention-inbox'

const ACP_APPROVAL_ITEM_PREFIX = 'acp-approval:'

function isTerminalInView(ptyId: string, terminalId: string): boolean {
  if (!isWindowFocusedAndVisible()) return false
  if (terminalId === useTerminalStore.getState().activeTerminalId) return true
  // A focused split can have several terminals in view at once.
  for (const pane of document.querySelectorAll<HTMLElement>('[data-visible-pty]')) {
    if (pane.dataset.visiblePty === ptyId && pane.getClientRects().length) return true
  }
  return false
}

export function handleTerminalNotify(ptyId: string, title: string | null, body: string): void {
  const terminal = useTerminalStore.getState().findTerminalByPtyId(ptyId)
  if (!terminal || !body || isTerminalInView(ptyId, terminal.id)) return
  const attention = useAttentionStore.getState()
  const id = `shell-notify:${terminal.id}`
  const previous = attention.items[id]
  if (previous && Date.now() - previous.updatedAt < 1000) return
  const item = attention.upsertItem({
    id,
    kind: 'done',
    terminalId: terminal.id,
    projectId: terminal.projectId ?? '',
    worktreeId: terminal.worktreeId,
    title: title || terminal.name,
    detail: body,
    read: false
  })
  void notifyAttentionWithFallback(item).catch(() => {
    void logFrontendError({
      level: 'warn',
      source: 'attention',
      message: 'Terminal notification failed'
    })
  })
}

// Only the host's live event can notify. xterm also parses transcripts,
// reattached buffers and replay frames; none of those may dispatch attention.
export function handleLongCommand(ptyId: string, exitCode: number, durationMs: number): void {
  if (!Number.isFinite(durationMs) || durationMs <= 10_000) return
  const store = useTerminalStore.getState()
  const terminal = store.findTerminalByPtyId(ptyId)
  if (!terminal) return
  if (isTerminalInView(ptyId, terminal.id)) return
  const attention = useAttentionStore.getState()
  const item = attention.upsertItem({
    id: `shell-command:${terminal.id}`,
    kind: exitCode === 0 ? 'done' : 'error',
    projectId: terminal.projectId ?? '',
    terminalId: terminal.id,
    worktreeId: terminal.worktreeId,
    exitCode,
    read: false,
    title: i18n.t('commands.finished', {
      ns: 'terminal',
      seconds: Math.round(durationMs / 1000),
      code: exitCode
    })
  })
  void notifyAttentionWithFallback(item).catch(() => {
    void logFrontendError({
      level: 'warn',
      source: 'attention',
      message: 'Command notification failed'
    })
  })
}

type WebAudioContextCtor = new () => AudioContext

let sharedAudioContext: AudioContext | null = null

function getAudioContext(): AudioContext | null {
  if (typeof window === 'undefined') return null
  const ctor =
    (window as unknown as { AudioContext?: WebAudioContextCtor }).AudioContext ??
    (window as unknown as { webkitAudioContext?: WebAudioContextCtor }).webkitAudioContext
  if (!ctor) return null
  if (!sharedAudioContext) {
    try {
      sharedAudioContext = new ctor()
    } catch {
      return null
    }
  }
  return sharedAudioContext
}

/** @internal Testing helper to reset cached AudioContext between tests. */
export function _resetAttentionAudioContextForTesting(): void {
  sharedAudioContext = null
}

/**
 * Check whether the application window is actively visible AND focused.
 * Respects both `document.visibilityState` and `document.hasFocus()`.
 */
export function isWindowFocusedAndVisible(): boolean {
  if (typeof document === 'undefined') return false
  if (document.visibilityState === 'hidden') return false
  if (typeof document.hasFocus === 'function' && !document.hasFocus()) return false
  return true
}

/**
 * Play a subtle, synthesized WebAudio tone for an attention event.
 * Uses soft sine envelopes scaled by `prefs.volume` so notifications never startle.
 */
export function playAttentionSound(
  category: 'approval' | 'done',
  prefs: AttentionSoundPrefs
): boolean {
  if (!prefs.enabled || prefs.volume <= 0) return false
  const toneChoice = category === 'approval' ? prefs.approvalSound : prefs.doneSound
  if (toneChoice === 'none') return false

  const ctx = getAudioContext()
  if (!ctx) return false

  try {
    if (ctx.state === 'suspended' && typeof ctx.resume === 'function') {
      void ctx.resume().catch(() => undefined)
    }

    const now = ctx.currentTime
    const peakGain = Math.min(0.22, Math.max(0.01, prefs.volume * 0.16))

    const scheduleNote = (freq: number, startOffset: number, duration: number, gainScale = 1) => {
      const osc = ctx.createOscillator()
      const gain = ctx.createGain()
      osc.type = 'sine'
      osc.frequency.setValueAtTime(freq, now + startOffset)
      gain.gain.setValueAtTime(0.0001, now + startOffset)
      gain.gain.exponentialRampToValueAtTime(
        Math.max(0.0002, peakGain * gainScale),
        now + startOffset + 0.015
      )
      gain.gain.exponentialRampToValueAtTime(0.0001, now + startOffset + duration)
      osc.connect(gain)
      gain.connect(ctx.destination)
      osc.start(now + startOffset)
      osc.stop(now + startOffset + duration + 0.01)
    }

    if (category === 'approval') {
      if (toneChoice === 'ping') {
        scheduleNote(880, 0, 0.18)
      } else if (toneChoice === 'bell') {
        scheduleNote(784, 0, 0.22)
        scheduleNote(1046.5, 0.09, 0.26, 0.85)
      } else {
        // 'chime': warm two-note ascending fifth
        scheduleNote(587.33, 0, 0.16)
        scheduleNote(880, 0.08, 0.24, 0.9)
      }
    } else if (toneChoice === 'chime') {
      scheduleNote(523.25, 0, 0.14, 0.8)
      scheduleNote(659.25, 0.07, 0.18, 0.75)
    } else {
      // 'soft': single gentle completion note
      scheduleNote(523.25, 0, 0.16, 0.7)
    }

    return true
  } catch {
    return false
  }
}

/**
 * Decide whether an attention sound should play given whether the user is
 * currently viewing the target terminal and their sound preferences.
 * Silent by default while viewing the terminal unless `playWhenViewing` is on.
 */
export function shouldPlayAttentionSound(
  isViewingThisTerminal: boolean,
  prefs: Pick<AttentionSoundPrefs, 'playWhenViewing'>
): boolean {
  return !isViewingThisTerminal || prefs.playWhenViewing
}

/**
 * Sync the macOS/desktop Dock badge count via the Tauri window API.
 * Safe no-op on web or runtimes without `setBadgeCount`.
 */
export async function syncDockBadge(count: number, enabled: boolean): Promise<void> {
  if (!isTauriContext()) return
  try {
    const win = getCurrentWindow() as { setBadgeCount?: (count?: number) => Promise<void> }
    if (typeof win.setBadgeCount !== 'function') return
    await win.setBadgeCount(enabled && count > 0 ? count : undefined)
  } catch (error) {
    // Best-effort badge sync; log failure without interrupting caller.
    void logFrontendError({
      level: 'warn',
      source: 'attention-dock-badge',
      message: `Dock badge sync failed: ${error instanceof Error ? error.message : String(error)}`
    })
  }
}

/**
 * Check whether OS notifications are explicitly blocked/unavailable in the current runtime.
 */
export function isOsNotificationBlocked(): boolean {
  if (isTauriContext()) return false
  if (typeof Notification === 'undefined') return true
  return Notification.permission === 'denied'
}

/**
 * Dispatch an OS notification for an attention item, falling back to an in-app toast
 * when OS notifications are blocked and `soundPrefs.inAppToastFallback` is enabled.
 */
export async function notifyAttentionWithFallback(
  item: AttentionItem,
  options?: { projectName?: string; osBlocked?: boolean }
): Promise<void> {
  const { mutedScopeIds, soundPrefs } = useAttentionStore.getState()
  if (isAttentionItemMuted(item, mutedScopeIds)) return

  const project = useProjectStore.getState().projects.find((p) => p.id === item.projectId)
  const heading = options?.projectName ?? project?.name ?? 'Se'
  const body = item.detail ? `${item.title} — ${item.detail}` : item.title
  const blocked = options?.osBlocked ?? isOsNotificationBlocked()

  if (blocked) {
    if (soundPrefs.inAppToastFallback) {
      toast({
        title: heading,
        description: body,
        variant: item.kind === 'error' ? 'destructive' : 'default'
      })
    }
    return
  }

  await sendDesktopNotification(heading, body)
}

/**
 * Jump directly to a terminal by ID (e.g. from the system tray menu),
 * selecting its project/worktree, focusing its pane, and marking non-approval
 * attention items for that terminal read.
 */
export function jumpToTerminalById(terminalId: string, projectId?: string): boolean {
  if (!terminalId) return false
  const terminalStore = useTerminalStore.getState()
  const terminal = terminalStore.terminals.find((t) => t.id === terminalId)
  const resolvedProjectId = projectId || terminal?.projectId || ''
  const projectStore = useProjectStore.getState()
  if (resolvedProjectId && projectStore.projects.some((p) => p.id === resolvedProjectId)) {
    projectStore.selectProject(resolvedProjectId)
    if (terminal?.worktreeId) {
      projectStore.setActiveWorktree(resolvedProjectId, terminal.worktreeId)
    }
  }

  const workspaceStore = useWorkspaceStore.getState()
  if (terminal) {
    terminalStore.selectTerminal(terminalId)
    terminalStore.setTerminalNeedsAttention(terminalId, false)
  }

  const tabId = `term-${terminalId}`
  const existingPane = findPaneContainingTab(workspaceStore.root, tabId)
  if (existingPane) {
    workspaceStore.setActiveTab(existingPane.id, tabId)
    workspaceStore.setActivePane(existingPane.id)
    focusPaneSurface(existingPane.id)
  } else if (terminal) {
    workspaceStore.ensureTerminalTab(terminalId, undefined, true)
    const nextPane = findPaneContainingTab(useWorkspaceStore.getState().root, tabId)
    if (nextPane) {
      focusPaneSurface(nextPane.id)
    }
  }

  useAttentionStore.getState().markTerminalRead(terminalId)
  return Boolean(terminal || existingPane)
}

/**
 * Build the current Needs You / Working terminal snapshot for the desktop system tray.
 */
export function buildTrayStatusSnapshot(): TrayStatusSnapshot {
  const { items, mutedScopeIds } = useAttentionStore.getState()
  const hookStates = useAgentHookStateStore.getState().states
  const terminals = useTerminalStore.getState().terminals
  const terminalById = new Map(terminals.map((t) => [t.id, t]))

  const needsYou: TrayStatusEntry[] = []
  const working: TrayStatusEntry[] = []
  const placedTerminals = new Set<string>()

  const orderedAttention = selectOrderedAttentionItems(items, mutedScopeIds, {
    includeRead: false,
    includeMuted: false
  })
  for (const item of orderedAttention) {
    if (!item.terminalId || placedTerminals.has(item.terminalId)) continue
    if (isUrgentAttentionKind(item.kind) || isFailureAttentionItem(item)) {
      placedTerminals.add(item.terminalId)
      needsYou.push({
        terminalId: item.terminalId,
        projectId: item.projectId || undefined,
        title: item.title,
        detail: item.toolName ?? item.detail
      })
    }
  }

  for (const hook of Object.values(hookStates)) {
    if (
      (hook.state === 'needs_approval' || hook.state === 'blocked' || hook.state === 'error') &&
      !placedTerminals.has(hook.terminal_id)
    ) {
      placedTerminals.add(hook.terminal_id)
      const terminal = terminalById.get(hook.terminal_id)
      const projectId = hook.project_id || terminal?.projectId || undefined
      needsYou.push({
        terminalId: hook.terminal_id,
        projectId,
        title: terminal?.name ?? hook.identity.adapter_id ?? 'Agent',
        detail: hook.tool_name
      })
    }
  }

  for (const hook of Object.values(hookStates)) {
    if (hook.state === 'busy' && !placedTerminals.has(hook.terminal_id)) {
      placedTerminals.add(hook.terminal_id)
      const terminal = terminalById.get(hook.terminal_id)
      const projectId = hook.project_id || terminal?.projectId || undefined
      working.push({
        terminalId: hook.terminal_id,
        projectId,
        title: terminal?.name ?? hook.identity.adapter_id ?? 'Agent',
        detail: hook.tool_name
      })
    }
  }

  for (const terminal of terminals) {
    if (terminal.agentState === 'working' && !placedTerminals.has(terminal.id)) {
      placedTerminals.add(terminal.id)
      working.push({
        terminalId: terminal.id,
        projectId: terminal.projectId || undefined,
        title: terminal.agentName ?? terminal.name
      })
    }
  }

  return { needsYou, working }
}

/**
 * Jump directly to an attention item's project, worktree, and terminal or chat pane,
 * focusing the surface and marking non-approval items read.
 */
export function jumpToAttentionItem(item: AttentionItem): boolean {
  const projectStore = useProjectStore.getState()
  if (item.projectId && projectStore.projects.some((p) => p.id === item.projectId)) {
    projectStore.selectProject(item.projectId)
    if (item.worktreeId) {
      projectStore.setActiveWorktree(item.projectId, item.worktreeId)
    }
  }

  if (item.terminalId) {
    const terminalStore = useTerminalStore.getState()
    const workspaceStore = useWorkspaceStore.getState()
    const terminalExists = terminalStore.terminals.some((t) => t.id === item.terminalId)
    if (terminalExists) {
      terminalStore.selectTerminal(item.terminalId)
      terminalStore.setTerminalNeedsAttention(item.terminalId, false)
    }

    const tabId = `term-${item.terminalId}`
    const existingPane = findPaneContainingTab(workspaceStore.root, tabId)
    if (existingPane) {
      workspaceStore.setActiveTab(existingPane.id, tabId)
      workspaceStore.setActivePane(existingPane.id)
      focusPaneSurface(existingPane.id)
    } else if (terminalExists) {
      workspaceStore.ensureTerminalTab(item.terminalId, undefined, true)
      const nextPane = findPaneContainingTab(useWorkspaceStore.getState().root, tabId)
      if (nextPane) {
        focusPaneSurface(nextPane.id)
      }
    }
  } else if (item.sessionId) {
    const workspaceStore = useWorkspaceStore.getState()
    if (typeof workspaceStore.addAgentChatTab === 'function') {
      workspaceStore.addAgentChatTab(item.sessionId)
    }
  }

  // Pending approvals stay unread until explicitly answered/dismissed.
  if (item.kind !== 'approval') {
    useAttentionStore.getState().markRead(item.id)
  }

  return true
}

/**
 * Jump to the next unread, unmuted attention target (prioritizing approvals >
 * questions > errors > exited > done) and cycle on repeated invocations.
 */
export function jumpToNextAttention(): AttentionItem | null {
  const currentTerminalId = useTerminalStore.getState().activeTerminalId || null
  const target = useAttentionStore.getState().getNextAttentionTarget(currentTerminalId)
  if (!target) return null
  jumpToAttentionItem(target)
  return target
}

function isEditableEventTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false
  const tag = target.tagName
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return true
  return target.isContentEditable
}

function buildHookAttentionLabel(
  hookState: AgentHookRuntimeState,
  terminalName: string | undefined
): { title: string; detail?: string } {
  const baseTitle = terminalName ?? hookState.identity.adapter_id ?? 'Agent'
  if (hookState.state === 'needs_approval') {
    return {
      title: baseTitle,
      detail: hookState.tool_name ? `Approval needed: ${hookState.tool_name}` : 'Approval needed'
    }
  }
  if (hookState.state === 'blocked') {
    return { title: baseTitle, detail: 'Waiting for input' }
  }
  if (hookState.state === 'error') {
    return { title: baseTitle, detail: 'Agent error' }
  }
  return { title: baseTitle, detail: 'Completed' }
}

function describeAcpToolCall(toolCall: unknown): string | undefined {
  if (!toolCall || typeof toolCall !== 'object') return undefined
  const record = toolCall as { title?: unknown; toolCallId?: unknown; name?: unknown }
  if (typeof record.title === 'string' && record.title.trim()) return record.title.trim()
  if (typeof record.name === 'string' && record.name.trim()) return record.name.trim()
  if (typeof record.toolCallId === 'string' && record.toolCallId.trim()) {
    return record.toolCallId.trim()
  }
  return undefined
}

// ---------------------------------------------------------------------------
// Ref-counted module-level singleton subscription engine
// ---------------------------------------------------------------------------

let bridgeRefCount = 0
let bridgeTeardown: (() => void) | null = null

function startAttentionBridgeSingleton(): () => void {
  let prevHookStates: Record<string, AgentHookRuntimeState> = {}
  let prevAcpPermissionIds = new Set<string>()
  let lastBadgeCount: number | null = null
  let lastBadgeEnabled: boolean | null = null
  let lastTraySnapshotKey: string | null = null

  const syncTrayStatusFromStores = (): void => {
    if (!isTauriContext()) return
    const snapshot = buildTrayStatusSnapshot()
    const key = JSON.stringify(snapshot)
    if (key === lastTraySnapshotKey) return
    lastTraySnapshotKey = key
    void updateTrayStatus(snapshot)
  }

  const processAcpPermissions = (
    pendingPermissions: Record<string, PendingPermission> | undefined
  ): void => {
    const permissions = pendingPermissions ?? {}
    const attention = useAttentionStore.getState()
    const acpSessions = useAcpStore.getState()?.sessions ?? {}
    const nextIds = new Set(Object.keys(permissions))

    for (const [requestId, pending] of Object.entries(permissions)) {
      if (prevAcpPermissionIds.has(requestId)) continue
      const session = acpSessions[pending.sessionId]
      const projectId = session?.projectId ?? ''
      const toolLabel = describeAcpToolCall(pending.toolCall)
      const upserted = attention.upsertItem({
        id: `${ACP_APPROVAL_ITEM_PREFIX}${requestId}`,
        kind: 'approval',
        projectId,
        sessionId: pending.sessionId,
        permissionRequestId: requestId,
        agentId: pending.agentId,
        title: session?.title || pending.agentId || 'Agent',
        detail: toolLabel ? `Approval needed: ${toolLabel}` : 'Approval needed',
        toolName: toolLabel,
        pinned: true,
        read: false
      })
      const windowVisibleAndFocused = isWindowFocusedAndVisible()
      if (!isAttentionItemMuted(upserted, attention.mutedScopeIds)) {
        if (shouldPlayAttentionSound(windowVisibleAndFocused, attention.soundPrefs)) {
          playAttentionSound('approval', attention.soundPrefs)
        }
        if (!windowVisibleAndFocused) {
          void notifyAttentionWithFallback(upserted)
        }
      }
    }

    for (const item of Object.values(useAttentionStore.getState().items)) {
      if (
        item.id.startsWith(ACP_APPROVAL_ITEM_PREFIX) &&
        item.permissionRequestId &&
        !nextIds.has(item.permissionRequestId)
      ) {
        attention.removeItem(item.id)
      }
    }

    prevAcpPermissionIds = nextIds
  }

  // 1. Bridge agent-hook runtime state transitions into attention-store
  const processHookStates = (hookStates: Record<string, AgentHookRuntimeState>): void => {
    const prev = prevHookStates
    const attention = useAttentionStore.getState()
    const terminals = useTerminalStore.getState().terminals
    const terminalsById = new Map(terminals.map((t) => [t.id, t]))
    const currentActiveTerminalId = useTerminalStore.getState().activeTerminalId
    const windowVisibleAndFocused = isWindowFocusedAndVisible()

    for (const [key, nextState] of Object.entries(hookStates)) {
      const prevState = prev[key]
      const stateChanged =
        !prevState ||
        prevState.state !== nextState.state ||
        prevState.ready !== nextState.ready ||
        prevState.tool_name !== nextState.tool_name

      if (!stateChanged) continue

      const terminal = terminalsById.get(nextState.terminal_id)
      const projectId = nextState.project_id || terminal?.projectId || ''
      const worktreeId = terminal?.worktreeId
      const worktreePath = terminal?.cwd ?? nextState.identity.cwd ?? undefined
      const { title, detail } = buildHookAttentionLabel(nextState, terminal?.name)
      const isViewingThisTerminal =
        Boolean(currentActiveTerminalId) &&
        currentActiveTerminalId === nextState.terminal_id &&
        windowVisibleAndFocused

      if (nextState.state === 'needs_approval') {
        const upserted = attention.upsertItem({
          kind: 'approval',
          projectId,
          terminalId: nextState.terminal_id,
          sessionId: nextState.agent_session_id,
          worktreeId,
          worktreePath,
          title,
          detail,
          toolName: nextState.tool_name,
          agentId: nextState.identity.adapter_id,
          pinned: true,
          read: false
        })
        if (!isAttentionItemMuted(upserted, attention.mutedScopeIds)) {
          if (shouldPlayAttentionSound(isViewingThisTerminal, attention.soundPrefs)) {
            playAttentionSound('approval', attention.soundPrefs)
          }
          if (!isViewingThisTerminal) {
            void notifyAttentionWithFallback(upserted)
          }
        }
      } else if (nextState.state === 'blocked') {
        const upserted = attention.upsertItem({
          kind: 'question',
          projectId,
          terminalId: nextState.terminal_id,
          sessionId: nextState.agent_session_id,
          worktreeId,
          worktreePath,
          title,
          detail,
          agentId: nextState.identity.adapter_id,
          pinned: true,
          read: false
        })
        if (!isAttentionItemMuted(upserted, attention.mutedScopeIds)) {
          if (shouldPlayAttentionSound(isViewingThisTerminal, attention.soundPrefs)) {
            playAttentionSound('approval', attention.soundPrefs)
          }
          if (!isViewingThisTerminal) {
            void notifyAttentionWithFallback(upserted)
          }
        }
      } else if (nextState.state === 'error') {
        attention.removeByTerminal(nextState.terminal_id, ['approval', 'question'])
        const upserted = attention.upsertItem({
          kind: 'error',
          projectId,
          terminalId: nextState.terminal_id,
          sessionId: nextState.agent_session_id,
          worktreeId,
          worktreePath,
          title,
          detail,
          agentId: nextState.identity.adapter_id,
          read: isViewingThisTerminal
        })
        if (!isAttentionItemMuted(upserted, attention.mutedScopeIds)) {
          if (shouldPlayAttentionSound(isViewingThisTerminal, attention.soundPrefs)) {
            playAttentionSound('done', attention.soundPrefs)
          }
          if (!isViewingThisTerminal) {
            void notifyAttentionWithFallback(upserted)
          }
        }
      } else if (nextState.state === 'busy') {
        // Agent resumed work — clear any prior pending approvals/questions/done/failures for this terminal.
        attention.removeByTerminal(nextState.terminal_id, [
          'approval',
          'question',
          'done',
          'error',
          'exited'
        ])
      } else if (nextState.state === 'idle' && nextState.ready) {
        attention.removeByTerminal(nextState.terminal_id, ['approval', 'question'])
        if (prevState?.state === 'busy' || prevState?.state === 'needs_approval') {
          const upserted = attention.upsertItem({
            kind: 'done',
            projectId,
            terminalId: nextState.terminal_id,
            sessionId: nextState.agent_session_id,
            worktreeId,
            worktreePath,
            title,
            detail,
            agentId: nextState.identity.adapter_id,
            read: isViewingThisTerminal
          })
          if (!isAttentionItemMuted(upserted, attention.mutedScopeIds)) {
            if (shouldPlayAttentionSound(isViewingThisTerminal, attention.soundPrefs)) {
              playAttentionSound('done', attention.soundPrefs)
            }
            if (!isViewingThisTerminal) {
              void notifyAttentionWithFallback(upserted)
            }
          }
        }
      } else if (nextState.state === 'ended') {
        attention.removeByTerminal(nextState.terminal_id, ['approval', 'question'])
      }
    }

    // Clear approval/question entries for hook sessions that were tombstoned/removed
    for (const [key, prevState] of Object.entries(prev)) {
      if (!(key in hookStates)) {
        attention.removeByTerminal(prevState.terminal_id, ['approval', 'question'])
      }
    }

    prevHookStates = hookStates
  }

  // 2. Read-on-screen auto-clear when active terminal is visible & window focused
  const clearActiveIfOnScreen = (terminalId: string): void => {
    if (!terminalId) return
    if (!isWindowFocusedAndVisible()) return
    useAttentionStore.getState().markTerminalRead(terminalId)
    const terminal = useTerminalStore.getState().terminals.find((t) => t.id === terminalId)
    if (terminal?.needsAttention) {
      useTerminalStore.getState().setTerminalNeedsAttention(terminalId, false)
    }
  }

  const handleVisibilityOrFocus = (): void => {
    clearActiveIfOnScreen(useTerminalStore.getState().activeTerminalId)
  }

  // 3. Sync macOS Dock badge count with unread unmuted attention items
  const syncDockBadgeFromStore = (): void => {
    const { items, mutedScopeIds, soundPrefs } = useAttentionStore.getState()
    const unreadCount = selectUnreadAttentionCount(items, mutedScopeIds)
    const enabled = soundPrefs.dockBadgeEnabled
    if (unreadCount === lastBadgeCount && enabled === lastBadgeEnabled) {
      return
    }
    lastBadgeCount = unreadCount
    lastBadgeEnabled = enabled
    void syncDockBadge(unreadCount, enabled)
  }

  // 4. Listen for jumpToNextAttention (`Mod+Shift+U`) & openAttentionInbox (`Mod+Shift+Y`) shortcuts
  const handleKeyDown = (event: KeyboardEvent): void => {
    if (event.defaultPrevented) return
    const shortcutStore = useKeyboardShortcutsStore.getState()
    const inTextField = isEditableEventTarget(event.target)

    const inboxShortcut = shortcutStore.shortcuts.openAttentionInbox
    const inboxKey = inboxShortcut?.customKey ?? inboxShortcut?.defaultKey
    if (
      inboxKey &&
      matchesShortcut(event, inboxKey) &&
      canShortcutRunInContext(inboxShortcut, { inTextField }) &&
      shouldAppHandleTerminalShortcut('openAttentionInbox', shortcutStore.terminalShortcutPolicy)
    ) {
      event.preventDefault()
      window.dispatchEvent(new CustomEvent(TOGGLE_ATTENTION_INBOX_EVENT))
      return
    }

    const shortcut = shortcutStore.shortcuts.jumpToNextAttention
    const activeKey = shortcut?.customKey ?? shortcut?.defaultKey
    if (!activeKey || !matchesShortcut(event, activeKey)) return

    if (!canShortcutRunInContext(shortcut, { inTextField })) return
    if (
      !shouldAppHandleTerminalShortcut('jumpToNextAttention', shortcutStore.terminalShortcutPolicy)
    ) {
      return
    }

    const target = jumpToNextAttention()
    if (target) {
      event.preventDefault()
    }
  }

  const handleCustomJump = (): void => {
    jumpToNextAttention()
  }

  // Initial sync on first mount
  processHookStates(useAgentHookStateStore.getState().states)
  processAcpPermissions(useAcpStore.getState()?.pendingPermissions)
  clearActiveIfOnScreen(useTerminalStore.getState().activeTerminalId)
  syncDockBadgeFromStore()
  syncTrayStatusFromStores()

  // Store subscriptions (imperative — zero React re-renders in callers!)
  const unsubLongCommand = terminalApi.onLongCommandFinished?.(handleLongCommand)
  const unsubNotify = terminalApi.onTerminalNotify?.(handleTerminalNotify)
  const unsubHookStates = useAgentHookStateStore.subscribe((state, prev) => {
    if (state.states !== prev.states) {
      processHookStates(state.states)
      syncTrayStatusFromStores()
    }
  })

  const unsubAcpPermissions =
    typeof useAcpStore.subscribe === 'function'
      ? useAcpStore.subscribe((state, prev) => {
          if (state.pendingPermissions !== prev.pendingPermissions) {
            processAcpPermissions(state.pendingPermissions)
          }
        })
      : () => {}

  const unsubTerminal = useTerminalStore.subscribe((state, prev) => {
    if (state.activeTerminalId !== prev.activeTerminalId) {
      clearActiveIfOnScreen(state.activeTerminalId)
    }
    if (state.terminals !== prev.terminals) {
      syncTrayStatusFromStores()
    }
  })

  const unsubAttention = useAttentionStore.subscribe((state, prev) => {
    if (
      state.items !== prev.items ||
      state.mutedScopeIds !== prev.mutedScopeIds ||
      state.soundPrefs.dockBadgeEnabled !== prev.soundPrefs.dockBadgeEnabled
    ) {
      syncDockBadgeFromStore()
      syncTrayStatusFromStores()
    }
  })

  const unsubTrayJump = onTrayJumpToTerminal((target) => {
    jumpToTerminalById(target.terminalId, target.projectId)
  })

  window.addEventListener('focus', handleVisibilityOrFocus)
  document.addEventListener('visibilitychange', handleVisibilityOrFocus)
  window.addEventListener('keydown', handleKeyDown)
  window.addEventListener(JUMP_TO_NEXT_ATTENTION_EVENT, handleCustomJump)

  return () => {
    unsubHookStates()
    unsubAcpPermissions()
    unsubLongCommand?.()
    unsubNotify?.()
    unsubTerminal()
    unsubAttention()
    unsubTrayJump()
    window.removeEventListener('focus', handleVisibilityOrFocus)
    document.removeEventListener('visibilitychange', handleVisibilityOrFocus)
    window.removeEventListener('keydown', handleKeyDown)
    window.removeEventListener(JUMP_TO_NEXT_ATTENTION_EVENT, handleCustomJump)
  }
}

function acquireAttentionBridge(): () => void {
  bridgeRefCount += 1
  if (bridgeRefCount === 1) {
    bridgeTeardown = startAttentionBridgeSingleton()
  }

  let released = false
  return () => {
    if (released) return
    released = true
    bridgeRefCount = Math.max(0, bridgeRefCount - 1)
    if (bridgeRefCount === 0 && bridgeTeardown) {
      const teardown = bridgeTeardown
      bridgeTeardown = null
      teardown()
    }
  }
}

const STABLE_ATTENTION_BRIDGE_HANDLE = {
  jumpToNextAttention
} as const

/**
 * Central Attention Bridge hook (P0-5):
 * 1. Mirrors `useAgentHookStateStore` state transitions into `useAttentionStore`
 * 2. Auto-clears read-on-screen items when the target terminal is active & window focused
 * 3. Plays subtle synthesized WebAudio tones for approval / done events
 * 4. Syncs macOS Dock badge via Tauri window API
 * 5. Listens for `jumpToNextAttention` shortcut (`Mod+Shift+U`) & custom event
 *
 * Powered by a ref-counted module-level singleton using imperative Zustand
 * subscriptions so mounting this hook NEVER causes React re-renders in the
 * host layout and duplicate mounts never duplicate side effects.
 */
export function useAttentionBridge(): {
  jumpToNextAttention: () => AttentionItem | null
} {
  useEffect(() => acquireAttentionBridge(), [])
  return STABLE_ATTENTION_BRIDGE_HANDLE
}

/**
 * Compute whether a given attention item requires urgent user action.
 */
export function isUrgentAttentionItem(item: AttentionItem): boolean {
  return item.pinned || isUrgentAttentionKind(item.kind)
}
