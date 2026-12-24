import {
  buildPortableResumeCommand,
  buildResumeShellCommand,
  copyTextToClipboard,
  isQinAgentIdentifier
} from './resume-command'
import type { SeHostBridge } from './types'

export interface TerminalJumpSession {
  session_id: string
  working_dir?: string | null
  title?: string | null
}

export interface HostUiTerminal {
  id: string
  name?: string | null
  projectId?: string | null
  cwd?: string | null
  gitBranch?: string | null
  healthStatus?: string | null
  agentState?: Record<string, unknown> | string | null
  isHidden?: boolean
}

export interface HostLiveAgent {
  terminalId?: string | null
  terminal_id?: string | null
  tty?: string | null
  sessionId?: string | null
  session_id?: string | null
  agent?: string | null
  agentKind?: string | null
  agent_kind?: string | null
  name?: string | null
  command?: string | null
  cmdline?: string | null
  args?: string[] | string | null
  cwd?: string | null
}

export interface HostProjectSummary {
  id: string
  name?: string | null
  path?: string | null
}

export type TerminalJumpOutcome =
  | { ok: true; action: 'focused'; terminalId: string; projectId?: string | null }
  | { ok: true; action: 'spawned'; terminalId: string; projectId?: string | null; command: string }
  | { ok: true; action: 'project_copied'; projectId?: string | null; terminalId?: string | null; command: string }
  | { ok: true; action: 'copied'; command: string }
  | { ok: false; action: 'none'; command: string }

export function normalizeDirPath(raw: string | null | undefined): string {
  if (!raw || typeof raw !== 'string') return ''
  const trimmed = raw.trim()
  if (!trimmed) return ''
  if (trimmed === '/') return '/'
  return trimmed.replace(/\/+$/, '')
}

export function canJumpToHostTerminal(se?: SeHostBridge | null, isRemote = false): boolean {
  if (isRemote) return false
  if (!se?.host || typeof se.host.invoke !== 'function') return false
  if (se.host.platform === 'ios') return false
  return true
}

function asString(v: unknown): string {
  return typeof v === 'string' ? v.trim() : ''
}

function liveAgentTextBlob(agent: HostLiveAgent): string {
  const parts = [
    asString(agent.agent),
    asString(agent.agentKind),
    asString(agent.agent_kind),
    asString(agent.name),
    asString(agent.command),
    asString(agent.cmdline),
    Array.isArray(agent.args) ? agent.args.join(' ') : asString(agent.args)
  ].filter(Boolean)
  return parts.join(' ')
}

function terminalAgentBlob(term: HostUiTerminal): string {
  const parts: string[] = [asString(term.name)]
  if (typeof term.agentState === 'string') {
    parts.push(term.agentState)
  } else if (term.agentState && typeof term.agentState === 'object') {
    try {
      parts.push(JSON.stringify(term.agentState))
    } catch {
      // ignore unserializable agent state
    }
  }
  return parts.filter(Boolean).join(' ')
}

function liveAgentTerminalId(agent: HostLiveAgent): string {
  return asString(agent.terminalId) || asString(agent.terminal_id)
}

function liveAgentSessionId(agent: HostLiveAgent): string {
  return asString(agent.sessionId) || asString(agent.session_id)
}

/**
 * Finds the best existing Se Manager terminal matching a `qin`/`qin-code` session:
 * 1. Exact `session_id` match via `detectLiveAgents` or terminal metadata/name/cmdline.
 * 2. Matching normalized `cwd` with a running `qin` / `qin-code` live agent.
 */
export function findMatchingHostTerminal(
  session: TerminalJumpSession,
  uiTerminals: readonly HostUiTerminal[],
  liveAgents: readonly HostLiveAgent[] = [],
  ptyTerminals: readonly Record<string, unknown>[] = []
): HostUiTerminal | null {
  const sid = session.session_id.trim()
  const targetCwd = normalizeDirPath(session.working_dir)
  const uiById = new Map(uiTerminals.map((t) => [t.id, t]))

  // Map TTY -> terminalId from ptyTerminals when available
  const ttyToTermId = new Map<string, string>()
  for (const pt of ptyTerminals) {
    const id = asString(pt.id) || asString(pt.terminalId) || asString(pt.terminal_id)
    const tty = asString(pt.tty) || asString(pt.ttyName) || asString(pt.tty_name)
    if (id && tty) ttyToTermId.set(tty, id)
  }

  const resolveUiTermForAgent = (agent: HostLiveAgent): HostUiTerminal | null => {
    const directId = liveAgentTerminalId(agent)
    if (directId && uiById.has(directId)) return uiById.get(directId)!
    const tty = asString(agent.tty)
    if (tty) {
      const mapped = ttyToTermId.get(tty)
      if (mapped && uiById.has(mapped)) return uiById.get(mapped)!
    }
    const agentCwd = normalizeDirPath(agent.cwd)
    if (agentCwd) {
      const byCwd = uiTerminals.find((t) => normalizeDirPath(t.cwd) === agentCwd)
      if (byCwd) return byCwd
    }
    return null
  }

  // Priority 1a: exact session_id in detectLiveAgents
  if (sid) {
    for (const agent of liveAgents) {
      const aSid = liveAgentSessionId(agent)
      const blob = liveAgentTextBlob(agent)
      if (aSid === sid || (blob && blob.includes(sid))) {
        const matched = resolveUiTermForAgent(agent)
        if (matched) return matched
      }
    }

    // Priority 1b: exact session_id in pty terminal command/args/title
    for (const pt of ptyTerminals) {
      const id = asString(pt.id) || asString(pt.terminalId) || asString(pt.terminal_id)
      if (!id || !uiById.has(id)) continue
      try {
        if (JSON.stringify(pt).includes(sid)) return uiById.get(id)!
      } catch {
        // ignore
      }
    }

    // Priority 1c: exact session_id in UI terminal name or agentState
    for (const term of uiTerminals) {
      if (terminalAgentBlob(term).includes(sid)) return term
    }
  }

  // Priority 2: matching cwd with an active qin / qin-code live agent
  if (targetCwd) {
    for (const agent of liveAgents) {
      const blob = liveAgentTextBlob(agent)
      if (!isQinAgentIdentifier(blob)) continue
      const matched = resolveUiTermForAgent(agent)
      if (matched && normalizeDirPath(matched.cwd) === targetCwd) return matched
      if (!matched && normalizeDirPath(agent.cwd) === targetCwd) {
        const directId = liveAgentTerminalId(agent)
        if (directId && uiById.has(directId)) return uiById.get(directId)!
      }
    }

    for (const term of uiTerminals) {
      if (normalizeDirPath(term.cwd) !== targetCwd) continue
      const blob = terminalAgentBlob(term)
      if (isQinAgentIdentifier(blob)) return term
    }
  }

  return null
}

function findMatchingProject(
  cwd: string,
  projects: readonly HostProjectSummary[]
): HostProjectSummary | null {
  if (!cwd) return null
  // Prefer exact path match, then deepest parent project directory
  const exact = projects.find((p) => normalizeDirPath(p.path) === cwd)
  if (exact) return exact
  let best: HostProjectSummary | null = null
  let bestLen = -1
  for (const p of projects) {
    const pPath = normalizeDirPath(p.path)
    if (!pPath) continue
    if (cwd.startsWith(`${pPath}/`) && pPath.length > bestLen) {
      best = p
      bestLen = pPath.length
    }
  }
  return best
}

async function safeInvoke<T = any>(
  se: SeHostBridge,
  op: string,
  params: Record<string, unknown> = {}
): Promise<{ ok: true; data: T } | { ok: false }> {
  if (!se.host?.invoke) return { ok: false }
  try {
    const reply = await se.host.invoke<T>(op, params)
    return { ok: true, data: reply?.data as T }
  } catch {
    return { ok: false }
  }
}

/**
 * Jumps directly to the matching Se Manager terminal for a `qin`/`qin-code` session:
 * 1. Focus an existing matching terminal (`se.terminal.ui.list` + `se.terminals.detectLiveAgents` -> `se.terminal.ui.select`).
 * 2. Otherwise spawn a new terminal in `cwd` running `qin --resume <sid>` (auto-fallback `qin-code`) via `se.terminal.spawn` and focus it.
 * 3. On remote/iOS or hosts without `se.terminal.spawn`, gracefully fall back to project focus (if available) + copying the resume command.
 */
export async function openSessionInTerminal(
  session: TerminalJumpSession,
  opts?: {
    se?: SeHostBridge | null
    isRemote?: boolean
    copy?: (text: string) => Promise<boolean>
    onNotice?: (message: string) => void
  }
): Promise<TerminalJumpOutcome> {
  const sid = session.session_id.trim()
  const copyCmd = buildResumeShellCommand(session)
  if (!sid || !copyCmd) return { ok: false, action: 'none', command: '' }

  const se = opts && 'se' in opts ? opts.se : typeof window !== 'undefined' ? window.se : null
  const copyFn = opts?.copy ?? copyTextToClipboard
  const targetCwd = normalizeDirPath(session.working_dir)

  if (!canJumpToHostTerminal(se, opts?.isRemote)) {
    const copied = await copyFn(copyCmd)
    if (copied) {
      opts?.onNotice?.('当前环境不支持直连终端，已复制恢复命令')
      return { ok: true, action: 'copied', command: copyCmd }
    }
    opts?.onNotice?.('复制恢复命令失败')
    return { ok: false, action: 'none', command: copyCmd }
  }

  const host = se!
  const [uiListRes, agentsRes, ptyListRes, projectsRes] = await Promise.all([
    safeInvoke<{ activeTerminalId?: string | null; terminals?: HostUiTerminal[] }>(
      host,
      'se.terminal.ui.list',
      {}
    ),
    safeInvoke<{ agents?: HostLiveAgent[]; terminals?: HostLiveAgent[] } | HostLiveAgent[]>(
      host,
      'se.terminals.detectLiveAgents',
      {}
    ),
    safeInvoke<{ terminals?: Record<string, unknown>[] } | Record<string, unknown>[]>(
      host,
      'se.terminal.list',
      {}
    ),
    safeInvoke<{ activeProjectId?: string | null; projects?: HostProjectSummary[] }>(
      host,
      'se.projects.list',
      {}
    )
  ])

  const uiTerminals = Array.isArray(uiListRes.ok ? uiListRes.data?.terminals : null)
    ? uiListRes.ok
      ? uiListRes.data.terminals!
      : []
    : []
  const liveAgents: HostLiveAgent[] = agentsRes.ok
    ? Array.isArray(agentsRes.data)
      ? agentsRes.data
      : Array.isArray(agentsRes.data?.agents)
        ? agentsRes.data.agents
        : Array.isArray(agentsRes.data?.terminals)
          ? agentsRes.data.terminals
          : []
    : []
  const ptyTerminals: Record<string, unknown>[] = ptyListRes.ok
    ? Array.isArray(ptyListRes.data)
      ? ptyListRes.data
      : Array.isArray(ptyListRes.data?.terminals)
        ? ptyListRes.data.terminals
        : []
    : []
  const projects = Array.isArray(projectsRes.ok ? projectsRes.data?.projects : null)
    ? projectsRes.ok
      ? projectsRes.data.projects!
      : []
    : []

  const matched = findMatchingHostTerminal(session, uiTerminals, liveAgents, ptyTerminals)
  if (matched) {
    if (matched.projectId) {
      await safeInvoke(host, 'se.projects.select', { projectId: matched.projectId })
    }
    if (matched.isHidden) {
      await safeInvoke(host, 'se.terminal.ui.reopen', { terminalId: matched.id })
    }
    const sel = await safeInvoke(host, 'se.terminal.ui.select', { terminalId: matched.id })
    if (sel.ok) {
      opts?.onNotice?.('已切换到对应终端')
      return { ok: true, action: 'focused', terminalId: matched.id, projectId: matched.projectId ?? null }
    }
  }

  // Step 2: Spawn a new terminal in `cwd` running `qin --resume <sid>` (with `qin-code` fallback)
  const matchedProject = findMatchingProject(targetCwd, projects)
  const portableCmd = buildPortableResumeCommand(session)
  const spawnParams: Record<string, unknown> = {
    command: portableCmd
  }
  if (targetCwd) spawnParams.cwd = targetCwd
  if (matchedProject?.id) spawnParams.projectId = matchedProject.id
  if (session.title?.trim()) spawnParams.title = session.title.trim()

  const spawned = await safeInvoke<{ terminalId?: string; id?: string; projectId?: string | null }>(
    host,
    'se.terminal.spawn',
    spawnParams
  )
  if (spawned.ok) {
    const newId = asString(spawned.data?.terminalId) || asString(spawned.data?.id)
    const projId = asString(spawned.data?.projectId) || matchedProject?.id || null
    if (projId) {
      await safeInvoke(host, 'se.projects.select', { projectId: projId })
    }
    if (newId) {
      await safeInvoke(host, 'se.terminal.ui.select', { terminalId: newId })
    }
    opts?.onNotice?.('已打开终端并恢复会话')
    return { ok: true, action: 'spawned', terminalId: newId, projectId: projId, command: portableCmd }
  }

  // Step 3: Graceful degradation when host hasn't wired `se.terminal.spawn` yet:
  // Focus matching project (and open cwd terminal if present) + copy resume command for instant paste.
  const cwdTerm = targetCwd ? uiTerminals.find((t) => normalizeDirPath(t.cwd) === targetCwd) || null : null
  const focusProjectId = cwdTerm?.projectId || matchedProject?.id || null
  let navigated = false
  if (focusProjectId) {
    const pSel = await safeInvoke(host, 'se.projects.select', { projectId: focusProjectId })
    if (pSel.ok) navigated = true
  }
  if (cwdTerm) {
    if (cwdTerm.isHidden) await safeInvoke(host, 'se.terminal.ui.reopen', { terminalId: cwdTerm.id })
    const tSel = await safeInvoke(host, 'se.terminal.ui.select', { terminalId: cwdTerm.id })
    if (tSel.ok) navigated = true
  }

  const copied = await copyFn(copyCmd)
  if (navigated && copied) {
    opts?.onNotice?.('已切换到项目工作区并复制恢复命令')
    return {
      ok: true,
      action: 'project_copied',
      projectId: focusProjectId,
      terminalId: cwdTerm?.id ?? null,
      command: copyCmd
    }
  }
  if (copied) {
    opts?.onNotice?.('已复制恢复命令')
    return { ok: true, action: 'copied', command: copyCmd }
  }
  opts?.onNotice?.('打开终端失败')
  return { ok: false, action: 'none', command: copyCmd }
}
