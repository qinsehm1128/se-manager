import { act, fireEvent, render, screen } from '@testing-library/react'
import { useEffect } from 'react'
import { MemoryRouter } from 'react-router-dom'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { useBroadcastInputStore } from '@/stores/broadcast-input-store'
import { useTerminalStore } from '@/stores/terminal-store'
import { terminalTabId, useWorkspaceStore } from '@/stores/workspace-store'
import type { PaneNode } from '@/types/workspace.types'

const mountCounts = new Map<string, number>()
const unmountCounts = new Map<string, number>()

vi.mock('@/components/terminal/ConnectedTerminal', () => ({
  ConnectedTerminal: ({ terminalId, isVisible }: { terminalId?: string; isVisible?: boolean }) => {
    useEffect(() => {
      const key = terminalId ?? 'unknown'
      mountCounts.set(key, (mountCounts.get(key) ?? 0) + 1)
      return () => {
        unmountCounts.set(key, (unmountCounts.get(key) ?? 0) + 1)
      }
    }, [terminalId])
    return (
      <div data-testid={`mock-terminal-${terminalId}`} data-visible={String(Boolean(isVisible))} />
    )
  }
}))

vi.mock('@/components/terminal/TerminalAgentSurface', () => ({
  TerminalAgentSurface: ({
    isVisible,
    children
  }: {
    isVisible: boolean
    children: (visible: boolean) => React.ReactNode
  }) => <>{children(isVisible)}</>,
  dispatchTerminalAgentViewAction: vi.fn()
}))

vi.mock('./WorkspaceTabBar', () => ({
  WorkspaceTabBar: ({ paneId }: { paneId: string }) => <div data-testid={`mock-tabbar-${paneId}`} />
}))

vi.mock('@/hooks/use-mobile-web-shell', () => ({
  useMobileWebShell: () => false
}))

vi.mock('@/hooks/use-pane-dnd', () => ({
  usePaneDnd: () => ({ isDragging: false, previewTarget: null })
}))

vi.mock('@/hooks/use-command-history', () => ({
  useAddCommand: () => vi.fn()
}))

vi.mock('@/components/ui/resizable', () => ({
  ResizablePanelGroup: ({ children, id }: { children: React.ReactNode; id?: string }) => (
    <div data-testid={`panel-group-${id}`}>{children}</div>
  ),
  ResizablePanel: ({
    children,
    id,
    className,
    ...rest
  }: {
    children: React.ReactNode
    id?: string
    className?: string
    [key: string]: unknown
  }) => (
    <div data-testid={`panel-${id}`} className={className} {...rest}>
      {children}
    </div>
  ),
  ResizableHandle: ({ className }: { className?: string }) => (
    <div data-testid="panel-handle" className={className} />
  )
}))

import { PaneRenderer } from './PaneRenderer'

describe('PaneRenderer maximize/restore & broadcast indicators', () => {
  const splitTree: PaneNode = {
    type: 'split',
    id: 'split-root',
    direction: 'horizontal',
    sizes: [50, 50],
    children: [
      {
        type: 'leaf',
        id: 'pane-a',
        tabs: [{ type: 'terminal', id: terminalTabId('t-a'), terminalId: 't-a' }],
        activeTabId: terminalTabId('t-a')
      },
      {
        type: 'leaf',
        id: 'pane-b',
        tabs: [{ type: 'terminal', id: terminalTabId('t-b'), terminalId: 't-b' }],
        activeTabId: terminalTabId('t-b')
      }
    ]
  }

  beforeEach(() => {
    mountCounts.clear()
    unmountCounts.clear()
    useBroadcastInputStore.setState({ enabled: false })
    useTerminalStore.setState({
      terminals: [
        {
          id: 't-a',
          ptyId: 'pty-a',
          name: 'Shell A',
          projectId: 'proj-a',
          shell: '/bin/zsh',
          healthStatus: 'running'
        },
        {
          id: 't-b',
          ptyId: 'pty-b',
          name: 'Shell B',
          projectId: 'proj-a',
          shell: '/bin/zsh',
          healthStatus: 'running'
        }
      ],
      activeTerminalId: 't-a'
    })
    useWorkspaceStore.setState({
      root: splitTree,
      activePaneId: 'pane-a',
      fullscreenPaneId: null,
      activeScopeKey: 'proj-a',
      fullscreenPaneByScope: {}
    })
  })

  it('maximizes and restores a pane without unmounting or remounting any terminal', async () => {
    render(
      <MemoryRouter>
        <PaneRenderer node={splitTree} />
      </MemoryRouter>
    )

    expect(await screen.findByTestId('mock-terminal-pty-a')).toBeInTheDocument()
    expect(await screen.findByTestId('mock-terminal-pty-b')).toBeInTheDocument()
    expect(mountCounts.get('pty-a')).toBe(1)
    expect(mountCounts.get('pty-b')).toBe(1)

    // Maximize pane-a
    act(() => {
      useWorkspaceStore.getState().togglePaneFullscreen('pane-a')
    })

    expect(screen.getByTestId('panel-pane-a')).toHaveAttribute(
      'data-pane-zoom-state',
      'zoomed-branch'
    )
    expect(screen.getByTestId('panel-pane-b')).toHaveAttribute(
      'data-pane-zoom-state',
      'hidden-by-zoom'
    )
    expect(screen.getByTestId('mock-terminal-pty-a')).toHaveAttribute('data-visible', 'true')
    expect(screen.getByTestId('mock-terminal-pty-b')).toHaveAttribute('data-visible', 'false')
    // Neither terminal unmounted or remounted!
    expect(mountCounts.get('pty-a')).toBe(1)
    expect(mountCounts.get('pty-b')).toBe(1)
    expect(unmountCounts.get('pty-a') ?? 0).toBe(0)
    expect(unmountCounts.get('pty-b') ?? 0).toBe(0)

    // Restore split layout
    act(() => {
      useWorkspaceStore.getState().togglePaneFullscreen('pane-a')
    })

    expect(screen.getByTestId('panel-pane-a')).not.toHaveAttribute('data-pane-zoom-state')
    expect(screen.getByTestId('panel-pane-b')).not.toHaveAttribute('data-pane-zoom-state')
    expect(screen.getByTestId('mock-terminal-pty-a')).toHaveAttribute('data-visible', 'true')
    expect(screen.getByTestId('mock-terminal-pty-b')).toHaveAttribute('data-visible', 'true')
    expect(mountCounts.get('pty-a')).toBe(1)
    expect(mountCounts.get('pty-b')).toBe(1)
    expect(unmountCounts.get('pty-a') ?? 0).toBe(0)
    expect(unmountCounts.get('pty-b') ?? 0).toBe(0)
  })

  it('isolates fullscreen pane state across project switches even when pane IDs match', () => {
    const store = useWorkspaceStore.getState()
    store.togglePaneFullscreen('pane-a')
    expect(useWorkspaceStore.getState().fullscreenPaneId).toBe('pane-a')

    // Switch to project B with identically named panes pane-a / pane-b
    store.setActiveWorkspaceScope('proj-b')
    expect(useWorkspaceStore.getState().fullscreenPaneId).toBeNull()
    store.loadProjectWorkspace(splitTree, 'pane-b')
    expect(useWorkspaceStore.getState().fullscreenPaneId).toBeNull()

    // Switch back to project A -> restores pane-a fullscreen state
    store.setActiveWorkspaceScope('proj-a')
    store.loadProjectWorkspace(splitTree, 'pane-a')
    expect(useWorkspaceStore.getState().fullscreenPaneId).toBe('pane-a')
  })

  it('renders broadcast target indicators on every visible terminal pane and stops on click', async () => {
    render(
      <MemoryRouter>
        <PaneRenderer node={splitTree} />
      </MemoryRouter>
    )

    await screen.findByTestId('mock-terminal-pty-a')
    expect(screen.queryAllByTestId('broadcast-target-badge')).toHaveLength(0)

    act(() => {
      useBroadcastInputStore.getState().setEnabled(true)
    })

    const badges = screen.getAllByTestId('broadcast-target-badge')
    expect(badges).toHaveLength(2)

    const stopButtons = screen.getAllByRole('button', { name: /stop broadcast input/i })
    fireEvent.click(stopButtons[0])

    expect(useBroadcastInputStore.getState().enabled).toBe(false)
    expect(screen.queryAllByTestId('broadcast-target-badge')).toHaveLength(0)
  })
})
