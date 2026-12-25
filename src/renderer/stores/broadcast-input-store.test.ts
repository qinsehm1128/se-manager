import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { Terminal } from '@/types/project'
import type { PaneNode } from '@/types/workspace.types'
import { useProjectStore } from './project-store'
import { useTerminalStore } from './terminal-store'
import { terminalTabId, useWorkspaceStore } from './workspace-store'

const mockTerminalWrite = vi.fn()
const mockLogFrontendError = vi.fn().mockResolvedValue(undefined)

vi.mock('@/lib/api', () => ({
  terminalApi: {
    write: (...args: unknown[]) => mockTerminalWrite(...args)
  }
}))

vi.mock('@/lib/log-api', () => ({
  logFrontendError: (...args: unknown[]) => mockLogFrontendError(...args)
}))

import { isTerminalReport, writeTerminalInput } from '@/lib/broadcast-input'
import { getVisibleBroadcastTargets, useBroadcastInputStore } from './broadcast-input-store'

function makeTerminal(id: string, ptyId: string, overrides: Partial<Terminal> = {}): Terminal {
  return {
    id,
    ptyId,
    name: id,
    projectId: 'proj-a',
    shell: '/bin/zsh',
    healthStatus: 'running',
    ...overrides
  }
}

describe('broadcast-input-store & writeTerminalInput', () => {
  const twoPaneRoot: PaneNode = {
    type: 'split',
    id: 'split-1',
    direction: 'horizontal',
    sizes: [50, 50],
    children: [
      {
        type: 'leaf',
        id: 'pane-1',
        tabs: [
          { type: 'terminal', id: terminalTabId('t1'), terminalId: 't1' },
          { type: 'terminal', id: terminalTabId('t3'), terminalId: 't3' }
        ],
        activeTabId: terminalTabId('t1')
      },
      {
        type: 'leaf',
        id: 'pane-2',
        tabs: [{ type: 'terminal', id: terminalTabId('t2'), terminalId: 't2' }],
        activeTabId: terminalTabId('t2')
      }
    ]
  }

  beforeEach(() => {
    vi.clearAllMocks()
    mockTerminalWrite.mockResolvedValue({ success: true, data: undefined })
    useBroadcastInputStore.setState({ enabled: false })
    useProjectStore.setState({
      projects: [
        { id: 'proj-a', name: 'A', color: 'blue', path: '/a' },
        { id: 'proj-b', name: 'B', color: 'green', path: '/b' }
      ],
      activeProjectId: 'proj-a'
    })
    useTerminalStore.setState({
      terminals: [
        makeTerminal('t1', 'pty-1'),
        makeTerminal('t2', 'pty-2'),
        makeTerminal('t3', 'pty-3')
      ],
      activeTerminalId: 't1'
    })
    useWorkspaceStore.setState({
      root: twoPaneRoot,
      activePaneId: 'pane-1',
      fullscreenPaneId: null
    })
  })

  it('defaults to disabled and writes only to the focused PTY when off', async () => {
    expect(useBroadcastInputStore.getState().enabled).toBe(false)
    await writeTerminalInput('pty-1', 'ls\r')
    expect(mockTerminalWrite).toHaveBeenCalledTimes(1)
    expect(mockTerminalWrite).toHaveBeenCalledWith('pty-1', 'ls\r')
  })

  it('broadcasts typed input and bracketed paste to all visible terminals when enabled', async () => {
    useBroadcastInputStore.getState().setEnabled(true)

    await writeTerminalInput('pty-1', 'echo hi\r')
    expect(mockTerminalWrite).toHaveBeenCalledTimes(2)
    expect(mockTerminalWrite).toHaveBeenCalledWith('pty-1', 'echo hi\r')
    expect(mockTerminalWrite).toHaveBeenCalledWith('pty-2', 'echo hi\r')
    // Inactive tab t3 in pane-1 must NOT receive broadcast input
    expect(mockTerminalWrite).not.toHaveBeenCalledWith('pty-3', expect.anything())

    mockTerminalWrite.mockClear()
    const bracketedPaste = '\x1b[200~npm test\r\x1b[201~'
    await writeTerminalInput('pty-1', bracketedPaste)
    expect(mockTerminalWrite).toHaveBeenCalledTimes(2)
    expect(mockTerminalWrite).toHaveBeenCalledWith('pty-1', bracketedPaste)
    expect(mockTerminalWrite).toHaveBeenCalledWith('pty-2', bracketedPaste)
  })

  it('keeps what a terminal reports by itself out of the other terminals', async () => {
    useBroadcastInputStore.getState().setEnabled(true)
    const reports = [
      '\x1b[I',
      '\x1b[O',
      '\x1b[?1;2c',
      '\x1b[>0;276;0c',
      '\x1b[0n',
      '\x1b[12;40R',
      '\x1b[?2026;2$y',
      '\x1b[8;24;80t',
      '\x1b[?0u',
      '\x1b[<0;10;5M',
      '\x1b]11;rgb:0000/0000/0000\x1b\\',
      '\x1bP>|xterm.js(6.1.0)\x1b\\'
    ]
    for (const report of reports) {
      mockTerminalWrite.mockClear()
      await writeTerminalInput('pty-1', report)
      expect(mockTerminalWrite.mock.calls).toEqual([['pty-1', report]])
    }
  })

  it('keeps merged terminal reports out of every other terminal', async () => {
    useBroadcastInputStore.getState().setEnabled(true)
    const merged = '\x1b[?1;2c\x1b[0n'
    await writeTerminalInput('pty-1', merged)
    expect(mockTerminalWrite.mock.calls).toEqual([['pty-1', merged]])
  })

  it('trusts the origin that xterm tells over the shape of the data', async () => {
    useBroadcastInputStore.getState().setEnabled(true)
    // Ctrl+F3 looks like a cursor report, Alt+] like the start of an OSC answer.
    for (const key of ['\x1b[1;5R', '\x1b]', 'see \x1b[0n']) {
      mockTerminalWrite.mockClear()
      await writeTerminalInput('pty-1', key, 'user')
      expect(mockTerminalWrite).toHaveBeenCalledWith('pty-2', key)
    }
    mockTerminalWrite.mockClear()
    await writeTerminalInput('pty-1', '\x1b[<0;10;5M', 'user')
    await writeTerminalInput('pty-1', 'an answer of unknown shape', 'terminal')
    expect(mockTerminalWrite.mock.calls.map(([ptyId]) => ptyId)).toEqual(['pty-1', 'pty-1'])
  })

  it('still treats keys and pastes as input', () => {
    for (const key of [
      '\x1b',
      '\x1b[A',
      '\x1bOP',
      '\x1b[15~',
      '\x1b[1;5C',
      '\x1b[13;2u',
      '\x1bb'
    ]) {
      expect(isTerminalReport(key)).toBe(false)
    }
    expect(isTerminalReport('\x1b[200~\x1b[I\x1b[201~')).toBe(false)
  })

  it('does not broadcast from an out-of-workspace PTY (e.g. floating quick terminal)', async () => {
    useBroadcastInputStore.getState().setEnabled(true)
    await writeTerminalInput('pty-quick', 'pwd\r')
    expect(mockTerminalWrite).toHaveBeenCalledTimes(1)
    expect(mockTerminalWrite).toHaveBeenCalledWith('pty-quick', 'pwd\r')
  })

  it('enforces active-project ownership again at the write boundary', async () => {
    useBroadcastInputStore.getState().setEnabled(true)
    useTerminalStore.setState({
      terminals: [makeTerminal('t1', 'pty-1'), makeTerminal('t2', 'pty-2', { projectId: 'proj-b' })]
    })
    await writeTerminalInput('pty-1', 'echo isolated\r')
    expect(mockTerminalWrite.mock.calls).toEqual([['pty-1', 'echo isolated\r']])
  })

  it('keeps broadcast enabled on pane focus switch, but auto-disables on tab switch or project switch', () => {
    useBroadcastInputStore.getState().setEnabled(true)

    // Focusing another visible pane without changing any active tab keeps broadcast ON
    useWorkspaceStore.getState().setActivePane('pane-2')
    expect(useBroadcastInputStore.getState().enabled).toBe(true)

    // Switching tabs automatically disables broadcast
    useWorkspaceStore.getState().setActiveTab('pane-1', terminalTabId('t3'))
    expect(useBroadcastInputStore.getState().enabled).toBe(false)

    // Re-enable and switch projects -> automatically disables broadcast
    useBroadcastInputStore.getState().setEnabled(true)
    useProjectStore.setState({ activeProjectId: 'proj-b' })
    expect(useBroadcastInputStore.getState().enabled).toBe(false)
  })

  it('excludes disconnected/exited terminals and respects maximized pane when resolving targets', () => {
    const terminals = [
      makeTerminal('t1', 'pty-1'),
      makeTerminal('t2', 'pty-2', { healthStatus: 'disconnected' })
    ]
    expect(getVisibleBroadcastTargets(twoPaneRoot, null, terminals)).toEqual([
      { paneId: 'pane-1', tabId: terminalTabId('t1'), terminalId: 't1', ptyId: 'pty-1' }
    ])

    const allLive = [makeTerminal('t1', 'pty-1'), makeTerminal('t2', 'pty-2')]
    expect(getVisibleBroadcastTargets(twoPaneRoot, 'pane-2', allLive)).toEqual([
      { paneId: 'pane-2', tabId: terminalTabId('t2'), terminalId: 't2', ptyId: 'pty-2' }
    ])
  })

  it('logs warning without input payload when one target write fails and still returns source result', async () => {
    useBroadcastInputStore.getState().setEnabled(true)
    mockTerminalWrite.mockImplementation(async (ptyId: string) => {
      if (ptyId === 'pty-2') return { success: false, error: 'broken pipe' }
      return { success: true, data: undefined }
    })

    const res = await writeTerminalInput('pty-1', 'secret-token-should-not-log')
    expect(res).toEqual({ success: true, data: undefined })
    expect(mockLogFrontendError).toHaveBeenCalledTimes(1)
    const logged = JSON.stringify(mockLogFrontendError.mock.calls[0])
    expect(logged).toContain('pty-2')
    expect(logged).not.toContain('secret-token-should-not-log')
  })
})
