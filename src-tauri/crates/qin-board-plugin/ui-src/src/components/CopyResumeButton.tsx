import { Check, Copy, Folder, Loader2, Terminal } from 'lucide-react'
import React, { useEffect, useRef, useState } from 'react'
import { buildResumeShellCommand, triggerCopyResumeCommand } from '@qb/core/resume-command'
import { openSessionInTerminal } from '@qb/core/terminal-jump'
import { basename, cn } from '@qb/core/utils'

export interface CopyResumeButtonProps {
  session: { session_id: string; working_dir?: string | null; title?: string | null }
  onNotice?: (message: string) => void
  size?: 'xs' | 'sm' | 'md'
  className?: string
}

/**
 * Minimalist auxiliary icon button that copies `cd <working_dir> && qin --resume <session_id>`
 * with tooltip feedback and `stopPropagation()` so it is safe inside clickable cards.
 */
export function CopyResumeButton({
  session,
  onNotice,
  size = 'sm',
  className
}: CopyResumeButtonProps) {
  const [copied, setCopied] = useState(false)
  const timerRef = useRef<number | null>(null)
  const cmd = buildResumeShellCommand(session)

  useEffect(() => {
    return () => {
      if (timerRef.current != null) window.clearTimeout(timerRef.current)
    }
  }, [])

  if (!cmd) return null

  const boxClass =
    size === 'xs'
      ? 'size-6 rounded-md'
      : size === 'md'
        ? 'size-8 rounded-lg border border-border/80 bg-background/60'
        : 'size-7 rounded-lg'
  const iconClass = size === 'xs' ? 'size-3' : 'size-3.5'

  return (
    <button
      type="button"
      onClick={(e) => {
        void triggerCopyResumeCommand(e, session, {
          onCopied: () => {
            setCopied(true)
            if (timerRef.current != null) window.clearTimeout(timerRef.current)
            timerRef.current = window.setTimeout(() => setCopied(false), 1600)
          },
          onNotice
        })
      }}
      title={copied ? '已复制恢复命令' : `复制终端恢复命令：${cmd}`}
      aria-label="复制终端恢复命令"
      className={cn(
        'inline-flex shrink-0 items-center justify-center text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground',
        copied && 'text-[var(--qb-run)] hover:text-[var(--qb-run)]',
        boxClass,
        className
      )}
    >
      {copied ? <Check className={iconClass} /> : <Copy className={iconClass} />}
    </button>
  )
}

export interface OpenTerminalButtonProps {
  session: { session_id: string; working_dir?: string | null; title?: string | null }
  isRemote?: boolean
  onNotice?: (message: string) => void
  size?: 'xs' | 'sm' | 'md'
  showLabel?: boolean
  label?: string
  className?: string
}

/**
 * Clickable button that jumps directly to the matching Se Manager terminal (focusing an
 * existing terminal or spawning a new one with `qin --resume`), and gracefully falls back
 * to copying the resume command on remote/iOS surfaces.
 */
export function OpenTerminalButton({
  session,
  isRemote = false,
  onNotice,
  size = 'sm',
  showLabel = false,
  label = '打开终端',
  className
}: OpenTerminalButtonProps) {
  const [busy, setBusy] = useState(false)
  const cmd = buildResumeShellCommand(session)
  if (!cmd) return null

  const boxClass = showLabel
    ? size === 'xs'
      ? 'h-6 gap-1 rounded-md px-1.5 text-[11px]'
      : size === 'md'
        ? 'h-8 gap-1.5 rounded-lg border border-border/80 bg-background/60 px-2.5 text-[12px]'
        : 'h-7 gap-1 rounded-lg border border-border/70 bg-secondary/45 px-2 text-[11.5px]'
    : size === 'xs'
      ? 'size-6 rounded-md'
      : size === 'md'
        ? 'size-8 rounded-lg border border-border/80 bg-background/60'
        : 'size-7 rounded-lg'
  const iconClass = size === 'xs' ? 'size-3' : 'size-3.5'

  return (
    <button
      type="button"
      disabled={busy}
      data-testid="open-terminal-btn"
      onClick={(e) => {
        e.stopPropagation()
        e.preventDefault()
        if (busy) return
        setBusy(true)
        void openSessionInTerminal(session, { isRemote, onNotice }).finally(() => setBusy(false))
      }}
      title={
        session.working_dir
          ? `在 Se Manager 终端中打开\n${session.working_dir}\n${cmd}`
          : `在 Se Manager 终端中打开\n${cmd}`
      }
      aria-label="在终端中打开会话"
      className={cn(
        'inline-flex shrink-0 items-center justify-center text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground disabled:opacity-50',
        showLabel && 'text-foreground',
        boxClass,
        className
      )}
    >
      {busy ? <Loader2 className={cn(iconClass, 'animate-spin')} /> : <Terminal className={iconClass} />}
      {showLabel ? <span>{label}</span> : null}
    </button>
  )
}

/** Clickable session working-directory pill that opens/focuses the session terminal in Se Manager. */
export function SessionDirChip({
  session,
  isRemote = false,
  onNotice,
  maxWidthClass = 'max-w-[180px]',
  className
}: {
  session: { session_id: string; working_dir?: string | null; title?: string | null }
  isRemote?: boolean
  onNotice?: (message: string) => void
  maxWidthClass?: string
  className?: string
}) {
  const dir = session.working_dir?.trim()
  if (!dir) return null
  return (
    <button
      type="button"
      data-testid="session-dir-chip"
      onClick={(e) => {
        e.stopPropagation()
        e.preventDefault()
        void openSessionInTerminal(session, { isRemote, onNotice })
      }}
      title={`点击在 Se Manager 终端中打开：${dir}`}
      className={cn(
        'inline-flex min-w-0 items-center gap-1 truncate rounded-md bg-secondary/60 px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground transition-colors hover:bg-primary/14 hover:text-primary',
        maxWidthClass,
        className
      )}
    >
      <Folder className="size-3 shrink-0" />
      <span className="truncate">{basename(dir) || dir}</span>
    </button>
  )
}
