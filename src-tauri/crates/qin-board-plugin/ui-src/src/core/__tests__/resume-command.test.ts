import React from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
import { BoardView } from '../../components/BoardView'
import { CopyResumeButton, OpenTerminalButton } from '../../components/CopyResumeButton'
import { buildModel, DEFAULT_COMMANDER_CONFIG } from '../board-model'
import {
  buildPortableResumeCommand,
  buildResumeShellCommand,
  copyTextToClipboard,
  isQinAgentIdentifier,
  quotePosixShellArg,
  triggerCopyResumeCommand
} from '../resume-command'
import { findMatchingHostTerminal, openSessionInTerminal } from '../terminal-jump'
import type { SeHostBridge } from '../types'

describe('buildResumeShellCommand, qin/qin-code compatibility & POSIX shell quoting', () => {
  it('prefers qin --resume and supports explicit qin-code fallback + portable shell command', () => {
    expect(
      buildResumeShellCommand({
        session_id: 'session_mouse_1796120944886_fa32bcd4',
        working_dir: '/Users/qs/project/ns/ruby/ns_auth'
      })
    ).toBe('cd /Users/qs/project/ns/ruby/ns_auth && qin --resume session_mouse_1796120944886_fa32bcd4')

    expect(
      buildResumeShellCommand(
        { session_id: 'ses-1', working_dir: '  /Users/qs/project/my-repo_v2.1  ' },
        { binary: 'qin-code' }
      )
    ).toBe('cd /Users/qs/project/my-repo_v2.1 && qin-code --resume ses-1')

    expect(buildPortableResumeCommand({ session_id: 'ses-1' })).toBe(
      'if command -v qin >/dev/null 2>&1; then qin --resume ses-1; else qin-code --resume ses-1; fi'
    )

    expect(isQinAgentIdentifier('qin')).toBe(true)
    expect(isQinAgentIdentifier('qin-code --resume abc')).toBe(true)
    expect(isQinAgentIdentifier('/Users/qs/.local/bin/qin')).toBe(true)
    expect(isQinAgentIdentifier('bash')).toBe(false)
  })

  it('safely single-quotes paths containing spaces, single quotes, $, or shell metacharacters', () => {
    expect(
      buildResumeShellCommand({
        session_id: 'ses_app',
        working_dir: '/Users/qs/Library/Application Support/Se Manager'
      })
    ).toBe("cd '/Users/qs/Library/Application Support/Se Manager' && qin --resume ses_app")

    expect(
      buildResumeShellCommand({
        session_id: 'ses_quote',
        working_dir: "/Users/qs/it's $HOME; rm -rf /"
      })
    ).toBe("cd '/Users/qs/it'\\''s $HOME; rm -rf /' && qin --resume ses_quote")

    expect(quotePosixShellArg('-leading-dash')).toBe("'-leading-dash'")
    expect(quotePosixShellArg('plain/path_1')).toBe('plain/path_1')
  })

  it('falls back to qin --resume <session_id> when working_dir is missing or blank', () => {
    expect(buildResumeShellCommand({ session_id: 'ses_only' })).toBe('qin --resume ses_only')
    expect(buildResumeShellCommand({ session_id: 'ses_null', working_dir: null })).toBe('qin --resume ses_null')
    expect(buildResumeShellCommand({ session_id: 'ses_ws', working_dir: '   ' })).toBe('qin --resume ses_ws')
    expect(buildResumeShellCommand({ session_id: '  ', working_dir: '/tmp' })).toBe('')
  })
})

describe('copyTextToClipboard & non-bubbling terminal action buttons', () => {
  it('uses navigator.clipboard.writeText first and falls back to execCommand(copy) when unavailable or rejected', async () => {
    const writeText = vi.fn(async () => {})
    expect(await copyTextToClipboard('cd /a && qin --resume s1', { clipboard: { writeText }, doc: null })).toBe(true)
    expect(writeText).toHaveBeenCalledWith('cd /a && qin --resume s1')

    const appendChild = vi.fn()
    const removeChild = vi.fn()
    const focus = vi.fn()
    const select = vi.fn()
    const setSelectionRange = vi.fn()
    const setAttribute = vi.fn()
    const execCommand = vi.fn(() => true)
    const fakeTextarea = {
      value: '',
      style: {} as Record<string, string>,
      setAttribute,
      focus,
      select,
      setSelectionRange
    }
    const fakeDoc = {
      createElement: vi.fn(() => fakeTextarea),
      body: { appendChild, removeChild },
      execCommand
    } as unknown as Document

    const ok = await copyTextToClipboard('cd /a && qin --resume s2', {
      clipboard: {
        writeText: async () => {
          throw new Error('NotAllowedError')
        }
      },
      doc: fakeDoc
    })
    expect(ok).toBe(true)
    expect(fakeTextarea.value).toBe('cd /a && qin --resume s2')
    expect(appendChild).toHaveBeenCalledWith(fakeTextarea)
    expect(select).toHaveBeenCalledTimes(1)
    expect(execCommand).toHaveBeenCalledWith('copy')
    expect(removeChild).toHaveBeenCalledWith(fakeTextarea)
  })

  it('triggers copy with stopPropagation + preventDefault so parent card clicks never fire', async () => {
    const stopPropagation = vi.fn()
    const preventDefault = vi.fn()
    const copy = vi.fn(async () => true)
    const onCopied = vi.fn()
    const onNotice = vi.fn()

    const res = await triggerCopyResumeCommand(
      { stopPropagation, preventDefault },
      { session_id: 'session_abc', working_dir: '/Users/qs/my app' },
      { copy, onCopied, onNotice }
    )

    expect(stopPropagation).toHaveBeenCalledTimes(1)
    expect(preventDefault).toHaveBeenCalledTimes(1)
    expect(copy).toHaveBeenCalledWith("cd '/Users/qs/my app' && qin --resume session_abc")
    expect(onCopied).toHaveBeenCalledWith("cd '/Users/qs/my app' && qin --resume session_abc")
    expect(onNotice).toHaveBeenCalledWith('已复制恢复命令')
    expect(res).toEqual({ ok: true, command: "cd '/Users/qs/my app' && qin --resume session_abc" })
  })

  it('renders open-terminal and copy-resume buttons + clickable dir chip on BoardView cards', () => {
    const openHtml = renderToStaticMarkup(
      React.createElement(OpenTerminalButton, {
        session: { session_id: 'ses_1', working_dir: '/Users/qs/repo' },
        showLabel: true
      })
    )
    expect(openHtml).toContain('aria-label="在终端中打开会话"')
    expect(openHtml).toContain('打开终端')

    const copyHtml = renderToStaticMarkup(
      React.createElement(CopyResumeButton, {
        session: { session_id: 'ses_1', working_dir: '/Users/qs/repo' }
      })
    )
    expect(copyHtml).toContain('aria-label="复制终端恢复命令"')
    expect(copyHtml).toContain('title="复制终端恢复命令：cd /Users/qs/repo &amp;&amp; qin --resume ses_1"')

    const model = buildModel(
      [
        {
          session_id: 'ses_cmd',
          kind: 'root',
          role: 'hub-commander',
          is_commander: true,
          working_dir: '/Users/qs/.qin-code/hub',
          title: 'Hub Commander',
          state: 'idle',
          live: true
        },
        {
          session_id: 'ses_offline',
          kind: 'root',
          working_dir: '/Users/qs/project/ns/ruby/ns_auth',
          title: 'Offline Session',
          state: 'idle',
          live: false
        }
      ],
      { filter: 'all' }
    )

    const boardHtml = renderToStaticMarkup(
      React.createElement(BoardView, {
        model,
        problem: null,
        commanderConfig: DEFAULT_COMMANDER_CONFIG,
        commanderLaunching: false,
        onSelectDir: () => {},
        onOpenSession: () => {},
        onOpenCommander: () => {},
        onOpenCommanderSettings: () => {},
        onRestartService: () => {},
        onRetry: () => {}
      })
    )
    expect(boardHtml).toContain('cd /Users/qs/.qin-code/hub &amp;&amp; qin --resume ses_cmd')
    expect(boardHtml).toContain('cd /Users/qs/project/ns/ruby/ns_auth &amp;&amp; qin --resume ses_offline')
    expect(boardHtml).toContain('data-testid="open-terminal-btn"')
    expect(boardHtml).toContain('data-testid="session-dir-chip"')
  })
})

describe('Se Manager terminal jump (focus existing -> spawn resume -> remote fallback)', () => {
  function makeHost(handler: (op: string, params: Record<string, unknown>) => Promise<any>): SeHostBridge {
    return {
      ready: Promise.resolve(),
      host: {
        embedded: false,
        platform: 'desktop',
        invoke: async (op, params = {}) => ({ op, data: await handler(op, params) })
      },
      invoke: vi.fn(async () => ({})),
      theme: { get: async () => null, onChange: () => () => {} },
      storage: { get: async () => null, set: async () => null },
      context: { snapshot: async () => null, onEvent: () => () => {} },
      onInvalidate: () => () => {},
      onResyncRequired: () => () => {}
    }
  }

  it('matches live terminal by exact session_id or cwd+qin/qin-code agent and focuses it (switching project & reopening hidden view)', async () => {
    const calls: Array<{ op: string; params: Record<string, unknown> }> = []
    const host = makeHost(async (op, params) => {
      calls.push({ op, params })
      if (op === 'se.terminal.ui.list') {
        return {
          activeTerminalId: 'term-other',
          terminals: [
            { id: 'term-other', name: 'zsh', projectId: 'proj-a', cwd: '/repo/a', isHidden: false },
            { id: 'term-hit', name: 'qin-code', projectId: 'proj-b', cwd: '/repo/b', isHidden: true }
          ]
        }
      }
      if (op === 'se.terminals.detectLiveAgents') {
        return {
          agents: [
            { terminalId: 'term-hit', sessionId: 'ses-target', agent: 'qin', cwd: '/repo/b' }
          ]
        }
      }
      if (op === 'se.projects.list') {
        return { projects: [{ id: 'proj-b', path: '/repo/b' }] }
      }
      return { ok: true }
    })

    const onNotice = vi.fn()
    const outcome = await openSessionInTerminal(
      { session_id: 'ses-target', working_dir: '/repo/b', title: 'Target' },
      { se: host, onNotice }
    )

    expect(outcome).toEqual({
      ok: true,
      action: 'focused',
      terminalId: 'term-hit',
      projectId: 'proj-b'
    })
    expect(calls.some((c) => c.op === 'se.projects.select' && c.params.projectId === 'proj-b')).toBe(true)
    expect(calls.some((c) => c.op === 'se.terminal.ui.reopen' && c.params.terminalId === 'term-hit')).toBe(true)
    expect(calls.some((c) => c.op === 'se.terminal.ui.select' && c.params.terminalId === 'term-hit')).toBe(true)
    expect(onNotice).toHaveBeenCalledWith('已切换到对应终端')

    // Also matches by cwd + qin/qin-code agent name when session_id is not exposed in agent metadata
    expect(
      findMatchingHostTerminal(
        { session_id: 'ses-xyz', working_dir: '/repo/b/' },
        [{ id: 't-qin', name: 'qin', cwd: '/repo/b', projectId: 'proj-b' }]
      )?.id
    ).toBe('t-qin')
  })

  it('spawns a new terminal with portable qin/qin-code resume command when no matching terminal is open', async () => {
    const calls: Array<{ op: string; params: Record<string, unknown> }> = []
    const host = makeHost(async (op, params) => {
      calls.push({ op, params })
      if (op === 'se.terminal.ui.list') return { activeTerminalId: null, terminals: [] }
      if (op === 'se.terminals.detectLiveAgents') throw new Error('CAPABILITY_UNAVAILABLE')
      if (op === 'se.terminal.list') return []
      if (op === 'se.projects.list') return { projects: [{ id: 'proj-termul', path: '/Users/qs/project/me/termul' }] }
      if (op === 'se.terminal.spawn') return { terminalId: 'term-new-1', projectId: 'proj-termul' }
      return { ok: true }
    })

    const onNotice = vi.fn()
    const outcome = await openSessionInTerminal(
      { session_id: 'ses-spawn', working_dir: '/Users/qs/project/me/termul', title: 'Termul' },
      { se: host, onNotice }
    )

    expect(outcome).toMatchObject({
      ok: true,
      action: 'spawned',
      terminalId: 'term-new-1',
      projectId: 'proj-termul'
    })
    const spawnCall = calls.find((c) => c.op === 'se.terminal.spawn')
    expect(spawnCall?.params).toMatchObject({
      cwd: '/Users/qs/project/me/termul',
      projectId: 'proj-termul'
    })
    expect(String(spawnCall?.params.command)).toContain('qin --resume ses-spawn')
    expect(String(spawnCall?.params.command)).toContain('qin-code --resume ses-spawn')
    expect(calls.some((c) => c.op === 'se.terminal.ui.select' && c.params.terminalId === 'term-new-1')).toBe(true)
  })

  it('gracefully degrades to copying resume command on iOS/remote or when host lacks spawn capability', async () => {
    const copy = vi.fn(async () => true)
    const onNotice = vi.fn()

    const remoteRes = await openSessionInTerminal(
      { session_id: 'ses-mobile', working_dir: '/Users/qs/repo' },
      { isRemote: true, copy, onNotice }
    )
    expect(remoteRes).toEqual({
      ok: true,
      action: 'copied',
      command: 'cd /Users/qs/repo && qin --resume ses-mobile'
    })
    expect(copy).toHaveBeenCalledWith('cd /Users/qs/repo && qin --resume ses-mobile')
    expect(onNotice).toHaveBeenCalledWith('当前环境不支持直连终端，已复制恢复命令')

    // Host without se.terminal.spawn focuses matching project and copies command
    const calls: string[] = []
    const legacyHost = makeHost(async (op) => {
      calls.push(op)
      if (op === 'se.terminal.ui.list') return { terminals: [] }
      if (op === 'se.projects.list') return { projects: [{ id: 'proj-1', path: '/Users/qs/repo' }] }
      if (op === 'se.terminal.spawn') throw new Error('CAPABILITY_UNAVAILABLE')
      if (op === 'se.projects.select') return { activeProjectId: 'proj-1' }
      return {}
    })
    const fallbackRes = await openSessionInTerminal(
      { session_id: 'ses-legacy', working_dir: '/Users/qs/repo' },
      { se: legacyHost, copy, onNotice }
    )
    expect(fallbackRes).toMatchObject({
      ok: true,
      action: 'project_copied',
      projectId: 'proj-1'
    })
    expect(calls).toContain('se.projects.select')
  })
})
