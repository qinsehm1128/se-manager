import type { TFunction } from 'i18next'
import {
  AlertCircle,
  Bell,
  BellOff,
  Check,
  CheckCheck,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  HelpCircle,
  LayoutGrid,
  ShieldAlert,
  Terminal,
  Volume2,
  VolumeX,
  X
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useShallow } from 'zustand/shallow'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'
import {
  pickPrimaryAllowOption,
  pickRejectOption
} from '@/features/agent-session/chat/tool-call-format'
import type { PendingPermission } from '@/features/agent-session/stores/acp-store'
import * as acpStoreModule from '@/features/agent-session/stores/acp-store'
import { jumpToAttentionItem, TOGGLE_ATTENTION_INBOX_EVENT } from '@/hooks/use-attention-bridge'
import { toast } from '@/hooks/use-toast'
import { logFrontendError } from '@/lib/log-api'
import { cn } from '@/lib/utils'
import {
  type AttentionItem,
  isUrgentAttentionKind,
  selectOrderedAttentionItems,
  selectUrgentAttentionCount,
  useAttentionStore
} from '@/stores/attention-store'
import * as projectStoreModule from '@/stores/project-store'
import type { Project } from '@/types/project'

const EMPTY_PROJECTS: Project[] = []
function resolveProjectStoreHook(): typeof projectStoreModule.useProjectStore | null {
  try {
    return typeof projectStoreModule.useProjectStore === 'function'
      ? projectStoreModule.useProjectStore
      : null
  } catch {
    return null
  }
}
const projectStoreHook = resolveProjectStoreHook()
const useSafeProjects: () => Project[] = projectStoreHook
  ? () => projectStoreHook((state) => state.projects)
  : () => EMPTY_PROJECTS

const EMPTY_PENDING_PERMISSIONS: Record<string, PendingPermission> = {}
function resolveAcpStoreHook(): typeof acpStoreModule.useAcpStore | null {
  try {
    return typeof acpStoreModule.useAcpStore === 'function' ? acpStoreModule.useAcpStore : null
  } catch {
    return null
  }
}
const acpStoreHook = resolveAcpStoreHook()
const useSafePendingPermissions: () => Record<string, PendingPermission> = acpStoreHook
  ? () => acpStoreHook((state) => state.pendingPermissions ?? EMPTY_PENDING_PERMISSIONS)
  : () => EMPTY_PENDING_PERMISSIONS

const MAX_COLLAPSED_OTHER_ITEMS = 5
/** Y/N are ignored this long after focus moved because its item disappeared. */
const FOCUS_SETTLE_MS = 500

/**
 * Resolve the live ACP `PendingPermission` for an attention approval item.
 * Only items backed by an active ACP permission can be approved/denied inline;
 * observation-only CLI hook approvals return `null` so keyboard shortcuts never
 * fake-approve or inject raw terminal input.
 */
export function resolveActionableApproval(
  item: AttentionItem | undefined,
  pendingPermissions: Readonly<Record<string, PendingPermission>>
): PendingPermission | null {
  if (item?.kind !== 'approval') return null
  if (item.permissionRequestId) {
    return pendingPermissions[item.permissionRequestId] ?? null
  }
  if (item.sessionId) {
    const matches = Object.values(pendingPermissions).filter((p) => p.sessionId === item.sessionId)
    return matches.length === 1 ? matches[0] : null
  }
  return null
}

function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false
  const tag = target.tagName
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return true
  return target.isContentEditable
}

function isAuxControlTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false
  return Boolean(target.closest('[data-attention-aux-control="true"]'))
}

function optionDomId(itemId: string): string {
  return `attention-option-${itemId.replace(/[^a-zA-Z0-9_-]/g, '_')}`
}

export interface AttentionInboxPopoverProps {
  /** Optional custom jump handler (defaults to `jumpToAttentionItem`). */
  onJump?: (item: AttentionItem) => void
  /** Optional callback to open the global 3-column Agent Status Drawer. */
  onOpenStatusDrawer?: () => void
  /** Optional controlled open state. */
  open?: boolean
  onOpenChange?: (open: boolean) => void
  className?: string
}

function AttentionKindIcon({ kind }: { kind: AttentionItem['kind'] }): React.JSX.Element {
  switch (kind) {
    case 'approval':
      return <ShieldAlert className="size-3.5 shrink-0 text-warning" aria-hidden="true" />
    case 'question':
      return <HelpCircle className="size-3.5 shrink-0 text-warning" aria-hidden="true" />
    case 'error':
      return <AlertCircle className="size-3.5 shrink-0 text-destructive" aria-hidden="true" />
    case 'exited':
      return <Terminal className="size-3.5 shrink-0 text-destructive" aria-hidden="true" />
    case 'done':
      return <CheckCircle2 className="size-3.5 shrink-0 text-connection" aria-hidden="true" />
  }
}

function formatAge(timestamp: number, t: TFunction<'workspace'>): string {
  const deltaSec = Math.max(0, Math.floor((Date.now() - timestamp) / 1000))
  if (deltaSec < 60) return t('attention.ageNow')
  const deltaMin = Math.floor(deltaSec / 60)
  if (deltaMin < 60) return t('attention.ageMinutes', { count: deltaMin })
  const deltaHr = Math.floor(deltaMin / 60)
  if (deltaHr < 24) return t('attention.ageHours', { count: deltaHr })
  return t('attention.ageDays', { count: Math.floor(deltaHr / 24) })
}

/**
 * Compact "Needs You" Attention Queue inbox popover (P0-5 / 3.18).
 *
 * - Opens via trigger button or global shortcut (`openAttentionInbox`).
 * - Supports Up/Down/Home/End navigation with a clear focus indicator, Enter to jump.
 * - Actionable ACP approvals can be approved (`Y`) or denied (`N`) through `useAcpStore.respondPermission`,
 *   guarded against key-repeat, modifiers, input focus, and Enter mis-approvals.
 */
export function AttentionInboxPopover({
  onJump,
  onOpenStatusDrawer,
  open: controlledOpen,
  onOpenChange,
  className
}: AttentionInboxPopoverProps): React.JSX.Element {
  const { t } = useTranslation('workspace')
  const [uncontrolledOpen, setUncontrolledOpen] = useState(false)
  const [showAllOther, setShowAllOther] = useState(false)
  // Focus follows the item, not its position: a new approval lands at the top,
  // and Y must never answer a row the user was not looking at.
  const [focusedId, setFocusedId] = useState<string | null>(null)
  const lastFocusedIndexRef = useRef(0)
  const answeredIdRef = useRef<string | null>(null)
  const focusMovedAtRef = useRef(0)
  const pointerRef = useRef<{ x: number; y: number } | null>(null)
  const listRef = useRef<HTMLDivElement | null>(null)
  const rowRefs = useRef<Map<string, HTMLDivElement>>(new Map())
  const inFlightApprovalsRef = useRef<Set<string>>(new Set())

  const open = controlledOpen ?? uncontrolledOpen
  const openRef = useRef(open)
  openRef.current = open

  const setOpen = useCallback(
    (next: boolean): void => {
      setUncontrolledOpen(next)
      onOpenChange?.(next)
    },
    [onOpenChange]
  )

  useEffect(() => {
    const handleToggle = (): void => {
      setOpen(!openRef.current)
    }
    window.addEventListener(TOGGLE_ATTENTION_INBOX_EVENT, handleToggle)
    return () => {
      window.removeEventListener(TOGGLE_ATTENTION_INBOX_EVENT, handleToggle)
    }
  }, [setOpen])

  const { items, mutedScopeIds, soundPrefs } = useAttentionStore(
    useShallow((state) => ({
      items: state.items,
      mutedScopeIds: state.mutedScopeIds,
      soundPrefs: state.soundPrefs
    }))
  )
  const { dismissItem, markAllRead, toggleMuteScope, updateSoundPrefs } = useAttentionStore(
    useShallow((state) => ({
      dismissItem: state.dismissItem,
      markAllRead: state.markAllRead,
      toggleMuteScope: state.toggleMuteScope,
      updateSoundPrefs: state.updateSoundPrefs
    }))
  )
  const projects = useSafeProjects()
  const pendingPermissions = useSafePendingPermissions()

  const projectNames = useMemo(
    () => new Map(projects.map((project) => [project.id, project.name])),
    [projects]
  )

  const scopeNames = useMemo(() => {
    const map = new Map<string, string>()
    for (const project of projects) {
      map.set(project.id, project.name)
      for (const worktree of project.worktrees ?? []) {
        map.set(worktree.id, worktree.name || worktree.branch)
      }
    }
    return map
  }, [projects])

  const orderedItems = useMemo(
    () =>
      selectOrderedAttentionItems(items, mutedScopeIds, {
        includeRead: false,
        includeMuted: false
      }),
    [items, mutedScopeIds]
  )

  const urgentCount = useMemo(
    () => selectUrgentAttentionCount(items, mutedScopeIds),
    [items, mutedScopeIds]
  )

  const pinnedItems = useMemo(
    () => orderedItems.filter((item) => item.pinned || isUrgentAttentionKind(item.kind)),
    [orderedItems]
  )
  const otherItems = useMemo(
    () => orderedItems.filter((item) => !item.pinned && !isUrgentAttentionKind(item.kind)),
    [orderedItems]
  )

  const visibleOtherItems = showAllOther
    ? otherItems
    : otherItems.slice(0, MAX_COLLAPSED_OTHER_ITEMS)
  const hiddenOtherCount = Math.max(0, otherItems.length - MAX_COLLAPSED_OTHER_ITEMS)
  const totalUnread = orderedItems.length

  const visibleItems = useMemo(
    () => [...pinnedItems, ...visibleOtherItems],
    [pinnedItems, visibleOtherItems]
  )

  const foundIndex = focusedId ? visibleItems.findIndex((item) => item.id === focusedId) : -1
  const focusedIndex =
    foundIndex >= 0 ? foundIndex : Math.min(lastFocusedIndexRef.current, visibleItems.length - 1)

  useEffect(() => {
    if (!open) {
      lastFocusedIndexRef.current = 0
      setFocusedId(null)
      return
    }
    if (foundIndex >= 0) {
      lastFocusedIndexRef.current = foundIndex
      return
    }
    const next = visibleItems[focusedIndex]
    if (!next) return
    // The focused item went away without the user answering it here.
    if (focusedId && focusedId !== answeredIdRef.current) focusMovedAtRef.current = Date.now()
    setFocusedId(next.id)
  }, [open, visibleItems, focusedId, foundIndex, focusedIndex])

  useEffect(() => {
    if (!open) return
    const focused = visibleItems[focusedIndex]
    if (!focused) return
    const node = rowRefs.current.get(focused.id)
    if (node && typeof node.scrollIntoView === 'function') {
      node.scrollIntoView({ block: 'nearest' })
    }
  }, [open, focusedIndex, visibleItems])

  const focusedItem = visibleItems[focusedIndex]
  const focusedApproval = useMemo(
    () => resolveActionableApproval(focusedItem, pendingPermissions),
    [focusedItem, pendingPermissions]
  )

  const handleJump = useCallback(
    (item: AttentionItem): void => {
      if (onJump) {
        onJump(item)
      } else {
        jumpToAttentionItem(item)
      }
      setOpen(false)
    },
    [onJump, setOpen]
  )

  const handleApprovalDecision = useCallback(
    async (
      item: AttentionItem,
      permission: PendingPermission,
      decision: 'approve' | 'deny'
    ): Promise<void> => {
      if (inFlightApprovalsRef.current.has(permission.requestId)) return
      const respond = acpStoreHook?.getState().respondPermission
      if (typeof respond !== 'function') return

      let optionId: string | undefined
      if (decision === 'approve') {
        const allowOption = pickPrimaryAllowOption(permission.options)
        if (!allowOption) return
        optionId = allowOption.optionId
      } else {
        const rejectOption = pickRejectOption(permission.options)
        optionId = rejectOption?.optionId
      }

      inFlightApprovalsRef.current.add(permission.requestId)
      answeredIdRef.current = item.id
      try {
        await respond(permission.requestId, optionId)
        useAttentionStore.getState().removeItem(item.id)
      } catch (error) {
        void logFrontendError({
          level: 'warn',
          source: 'attention-inbox-approval',
          message: `Approval ${decision} failed: ${error instanceof Error ? error.message : String(error)}`
        })
        toast({
          title: t('attention.approvalFailed'),
          variant: 'destructive'
        })
      } finally {
        inFlightApprovalsRef.current.delete(permission.requestId)
      }
    },
    [t]
  )

  const handlePopoverKeyDown = useCallback(
    (event: React.KeyboardEvent<HTMLDivElement>): void => {
      if (!open || visibleItems.length === 0) return
      if (isEditableTarget(event.target)) return

      if (event.key === 'ArrowDown') {
        event.preventDefault()
        setFocusedId(visibleItems[(focusedIndex + 1) % visibleItems.length].id)
        return
      }
      if (event.key === 'ArrowUp') {
        event.preventDefault()
        setFocusedId(
          visibleItems[(focusedIndex - 1 + visibleItems.length) % visibleItems.length].id
        )
        return
      }
      if (event.key === 'Home') {
        event.preventDefault()
        setFocusedId(visibleItems[0].id)
        return
      }
      if (event.key === 'End') {
        event.preventDefault()
        setFocusedId(visibleItems[visibleItems.length - 1].id)
        return
      }

      if (isAuxControlTarget(event.target)) return

      const current = visibleItems[focusedIndex]
      if (!current) return

      if (event.key === 'Enter') {
        if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return
        event.preventDefault()
        handleJump(current)
        return
      }

      // Keyboard approval / denial requires an explicit non-repeated unmodified Y/N
      // on a focused item backed by a live ACP PendingPermission.
      if (event.repeat || event.ctrlKey || event.metaKey || event.altKey) return
      const lowerKey = event.key.toLowerCase()
      if (lowerKey !== 'y' && lowerKey !== 'n') return
      if (Date.now() - focusMovedAtRef.current < FOCUS_SETTLE_MS) return

      const livePermission = resolveActionableApproval(current, pendingPermissions)
      if (!livePermission) return

      event.preventDefault()
      void handleApprovalDecision(current, livePermission, lowerKey === 'y' ? 'approve' : 'deny')
    },
    [open, visibleItems, focusedIndex, handleJump, pendingPermissions, handleApprovalDecision]
  )

  const indexById = useMemo(() => {
    const map = new Map<string, number>()
    visibleItems.forEach((item, index) => {
      map.set(item.id, index)
    })
    return map
  }, [visibleItems])

  const renderRow = (item: AttentionItem) => {
    const isMuted = mutedScopeIds.includes(item.projectId)
    const projectName = projectNames.get(item.projectId)
    const isUrgent = item.pinned || isUrgentAttentionKind(item.kind)
    const rowIndex = indexById.get(item.id) ?? -1
    const isFocused = rowIndex === focusedIndex
    const actionableApproval = resolveActionableApproval(item, pendingPermissions)
    const canApprove = Boolean(
      actionableApproval && pickPrimaryAllowOption(actionableApproval.options)
    )

    return (
      <div
        key={item.id}
        id={optionDomId(item.id)}
        ref={(node) => {
          if (node) {
            rowRefs.current.set(item.id, node)
          } else {
            rowRefs.current.delete(item.id)
          }
        }}
        role="option"
        tabIndex={-1}
        aria-selected={isFocused}
        data-focused={isFocused ? 'true' : 'false'}
        data-testid={`attention-item-${item.id}`}
        data-attention-kind={item.kind}
        onMouseMove={(event) => {
          // Rows sliding under a resting pointer are not the user pointing at them.
          const last = pointerRef.current
          pointerRef.current = { x: event.clientX, y: event.clientY }
          if (last && last.x === event.clientX && last.y === event.clientY) return
          setFocusedId(item.id)
        }}
        className={cn(
          'group flex items-start gap-2 rounded-sm border-l-2 px-2 py-1.5 transition-colors hover:bg-secondary/60',
          isUrgent
            ? 'border-l-warning bg-warning/5'
            : item.kind === 'error' || item.kind === 'exited'
              ? 'border-l-destructive bg-transparent'
              : 'border-l-connection bg-transparent',
          isFocused && 'bg-accent/80 ring-2 ring-ring ring-inset'
        )}
      >
        <button
          type="button"
          onFocus={() => setFocusedId(item.id)}
          onClick={() => handleJump(item)}
          className="flex min-w-0 flex-1 items-start gap-2 text-left focus:outline-none focus-visible:ring-1 focus-visible:ring-ring"
        >
          <span className="mt-0.5">
            <AttentionKindIcon kind={item.kind} />
          </span>
          <span className="min-w-0 flex-1">
            <span className="flex items-center gap-1.5">
              <span className="truncate text-xs font-medium text-foreground">{item.title}</span>
              <span className="ml-auto shrink-0 font-mono text-3xs text-muted-foreground">
                {formatAge(item.createdAt, t)}
              </span>
            </span>
            <span className="mt-0.5 flex items-center gap-1.5 text-2xs text-muted-foreground">
              {projectName && <span className="truncate">{projectName}</span>}
              {item.toolName && (
                <span className="shrink-0 rounded-sm bg-secondary px-1 font-mono text-3xs text-secondary-foreground">
                  {item.toolName}
                </span>
              )}
              {!item.toolName && item.detail && (
                <span className="truncate text-muted-foreground/80">{item.detail}</span>
              )}
            </span>
          </span>
        </button>

        <div className="flex shrink-0 items-center gap-0.5 pt-0.5">
          {actionableApproval && (
            <>
              {canApprove && (
                <button
                  type="button"
                  data-attention-aux-control="true"
                  onClick={() => void handleApprovalDecision(item, actionableApproval, 'approve')}
                  title={`${t('attention.approve')} (Y)`}
                  aria-label={t('attention.approveItem', { title: item.title })}
                  data-testid={`attention-approve-${item.id}`}
                  className="inline-flex h-5 items-center gap-0.5 rounded-sm bg-primary/15 px-1.5 text-3xs font-medium text-primary transition-colors hover:bg-primary/25 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                >
                  <Check className="size-3" aria-hidden="true" />
                  <span className="font-mono">Y</span>
                </button>
              )}
              <button
                type="button"
                data-attention-aux-control="true"
                onClick={() => void handleApprovalDecision(item, actionableApproval, 'deny')}
                title={`${t('attention.deny')} (N)`}
                aria-label={t('attention.denyItem', { title: item.title })}
                data-testid={`attention-deny-${item.id}`}
                className="inline-flex h-5 items-center gap-0.5 rounded-sm bg-destructive/15 px-1.5 text-3xs font-medium text-destructive transition-colors hover:bg-destructive/25 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
              >
                <X className="size-3" aria-hidden="true" />
                <span className="font-mono">N</span>
              </button>
            </>
          )}
          {item.projectId && (
            <button
              type="button"
              data-attention-aux-control="true"
              onClick={() => toggleMuteScope(item.projectId)}
              title={isMuted ? t('attention.unmuteProject') : t('attention.muteProject')}
              aria-label={
                isMuted
                  ? t('attention.unmuteScopeAria', {
                      name: projectName ?? t('attention.projectFallback')
                    })
                  : t('attention.muteScopeAria', {
                      name: projectName ?? t('attention.projectFallback')
                    })
              }
              data-testid={`attention-mute-${item.projectId}`}
              className="inline-flex size-5 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
            >
              {isMuted ? <Bell className="size-3" /> : <BellOff className="size-3" />}
            </button>
          )}
          <button
            type="button"
            data-attention-aux-control="true"
            onClick={() => dismissItem(item.id)}
            title={t('attention.dismiss')}
            aria-label={t('attention.dismissItem', { title: item.title })}
            data-testid={`attention-dismiss-${item.id}`}
            className="inline-flex size-5 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
          >
            <X className="size-3" />
          </button>
        </div>
      </div>
    )
  }

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <button
          type="button"
          className={cn(
            'relative inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors duration-150 ease-[var(--ease-out)] hover:bg-sidebar-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring',
            urgentCount > 0 && 'text-warning hover:text-warning',
            className
          )}
          title={
            totalUnread > 0
              ? t('attention.titleWithCount', { count: totalUnread })
              : t('attention.title')
          }
          aria-label={
            totalUnread > 0
              ? t('attention.inboxUnreadAria', { count: totalUnread })
              : t('attention.inboxAria')
          }
          data-testid="attention-inbox-trigger"
        >
          <Bell size={14} aria-hidden="true" />
          {totalUnread > 0 && (
            <span
              data-testid="attention-inbox-badge"
              className={cn(
                'pointer-events-none absolute -right-0.5 -top-0.5 inline-flex min-w-3.5 items-center justify-center rounded-full px-1 font-mono text-4xs font-semibold leading-3.5',
                urgentCount > 0
                  ? 'bg-warning text-warning-foreground'
                  : 'bg-connection text-accent-foreground'
              )}
            >
              {totalUnread > 99 ? '99+' : totalUnread}
            </span>
          )}
        </button>
      </PopoverTrigger>

      <PopoverContent
        align="end"
        sideOffset={6}
        className="w-80 p-0"
        data-testid="attention-inbox-popover"
        onOpenAutoFocus={(event) => {
          event.preventDefault()
          listRef.current?.focus()
        }}
        onKeyDown={handlePopoverKeyDown}
      >
        {/* Header */}
        <div className="flex h-9 items-center justify-between border-b border-border/70 px-2.5">
          <div className="flex items-center gap-1.5">
            <span className="text-xs font-semibold text-foreground">{t('attention.title')}</span>
            {totalUnread > 0 && (
              <span className="rounded-full bg-secondary px-1.5 font-mono text-3xs text-secondary-foreground">
                {totalUnread}
              </span>
            )}
          </div>
          <div className="flex items-center gap-0.5">
            <button
              type="button"
              data-attention-aux-control="true"
              onClick={() => updateSoundPrefs({ enabled: !soundPrefs.enabled })}
              title={soundPrefs.enabled ? t('attention.muteSound') : t('attention.enableSound')}
              aria-label={
                soundPrefs.enabled ? t('attention.muteSoundAria') : t('attention.enableSoundAria')
              }
              aria-pressed={soundPrefs.enabled}
              data-testid="attention-sound-toggle"
              className="inline-flex size-6 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
            >
              {soundPrefs.enabled ? (
                <Volume2 className="size-3.5" />
              ) : (
                <VolumeX className="size-3.5" />
              )}
            </button>
            {totalUnread > 0 && (
              <button
                type="button"
                data-attention-aux-control="true"
                onClick={markAllRead}
                title={t('attention.markAllRead')}
                aria-label={t('attention.markAllRead')}
                data-testid="attention-mark-all-read"
                className="inline-flex size-6 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
              >
                <CheckCheck className="size-3.5" />
              </button>
            )}
            {onOpenStatusDrawer && (
              <button
                type="button"
                data-attention-aux-control="true"
                onClick={() => {
                  setOpen(false)
                  onOpenStatusDrawer()
                }}
                title={t('attention.agentStatus')}
                aria-label={t('attention.openAgentStatusDrawer')}
                data-testid="attention-open-drawer"
                className="inline-flex size-6 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
              >
                <LayoutGrid className="size-3.5" />
              </button>
            )}
          </div>
        </div>

        {/* Compact volume bar when sound is enabled */}
        {soundPrefs.enabled && (
          <div className="flex items-center gap-2 border-b border-border/50 px-2.5 py-1.5">
            <span className="text-3xs text-muted-foreground">{t('attention.volumeShort')}</span>
            <input
              type="range"
              min={0}
              max={100}
              step={5}
              value={Math.round(soundPrefs.volume * 100)}
              onChange={(e) => updateSoundPrefs({ volume: Number(e.target.value) / 100 })}
              aria-label={t('attention.volumeAria')}
              data-testid="attention-sound-volume"
              className="h-1 flex-1 cursor-pointer accent-primary"
            />
            <span className="w-7 text-right font-mono text-3xs text-muted-foreground">
              {Math.round(soundPrefs.volume * 100)}%
            </span>
          </div>
        )}

        {/* Body */}
        <div
          ref={listRef}
          tabIndex={0}
          role="listbox"
          aria-label={t('attention.listAria')}
          aria-activedescendant={focusedItem ? optionDomId(focusedItem.id) : undefined}
          data-testid="attention-inbox-list"
          className="max-h-80 space-y-1 overflow-y-auto p-1.5 focus:outline-none"
        >
          {totalUnread === 0 ? (
            <div
              className="flex h-16 items-center justify-center text-xs text-muted-foreground"
              data-testid="attention-inbox-empty"
            >
              {t('attention.allClear')}
            </div>
          ) : (
            <>
              {pinnedItems.length > 0 && (
                <div className="space-y-1" data-testid="attention-pinned-section">
                  {pinnedItems.map(renderRow)}
                </div>
              )}

              {pinnedItems.length > 0 && otherItems.length > 0 && (
                <div className="my-1 border-t border-border/50" />
              )}

              {visibleOtherItems.length > 0 && (
                <div className="space-y-1" data-testid="attention-other-section">
                  {visibleOtherItems.map(renderRow)}
                </div>
              )}

              {hiddenOtherCount > 0 && (
                <button
                  type="button"
                  data-attention-aux-control="true"
                  onClick={() => setShowAllOther((prev) => !prev)}
                  data-testid="attention-show-more"
                  className="flex h-7 w-full items-center justify-center gap-1 rounded-sm text-2xs font-medium text-muted-foreground transition-colors hover:bg-secondary/60 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                >
                  {showAllOther ? (
                    <>
                      <ChevronUp className="size-3" aria-hidden="true" />
                      {t('attention.showLess')}
                    </>
                  ) : (
                    <>
                      <ChevronDown className="size-3" aria-hidden="true" />
                      {t('attention.showMore', { count: hiddenOtherCount })}
                    </>
                  )}
                </button>
              )}
            </>
          )}
        </div>

        {/* Minimal keyboard hint strip */}
        {visibleItems.length > 0 && (
          <div
            data-testid="attention-kbd-hint"
            className="flex items-center justify-between border-t border-border/60 px-2.5 py-1 font-mono text-4xs text-muted-foreground"
          >
            <span>{t('attention.kbdNav')}</span>
            {focusedApproval && <span>{t('attention.kbdApproval')}</span>}
          </div>
        )}

        {/* Muted projects quick restore strip */}
        {mutedScopeIds.length > 0 && (
          <div className="flex flex-wrap items-center gap-1 border-t border-border/60 px-2.5 py-1.5">
            <span className="text-3xs text-muted-foreground">{t('attention.mutedLabel')}</span>
            {mutedScopeIds.map((scopeId) => (
              <button
                key={scopeId}
                type="button"
                data-attention-aux-control="true"
                onClick={() => toggleMuteScope(scopeId)}
                data-testid={`attention-unmute-chip-${scopeId}`}
                className="inline-flex items-center gap-1 rounded-sm bg-secondary px-1.5 py-0.5 text-3xs text-secondary-foreground transition-colors hover:bg-secondary/80"
              >
                <span className="max-w-24 truncate">{scopeNames.get(scopeId) ?? scopeId}</span>
                <X className="size-2.5" aria-hidden="true" />
              </button>
            ))}
          </div>
        )}
      </PopoverContent>
    </Popover>
  )
}
