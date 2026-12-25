import { act, createEvent, fireEvent, render, screen } from '@testing-library/react'
import { useEffect } from 'react'
import { MemoryRouter } from 'react-router-dom'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { useTerminalStore } from '@/stores/terminal-store'
import { terminalTabId, useWorkspaceStore } from '@/stores/workspace-store'
import { DEFAULT_APP_SETTINGS, isTabBarPosition } from '@/types/settings'
import type { LeafNode } from '@/types/workspace.types'
import { resolveEffectiveTabBarPosition } from './tab-bar-layout'

const mountCounts = new Map<string, number>()
const unmountCounts = new Map<string, number>()
const mockSetReorderPreview = vi.fn()
const mockHandleTabReorder = vi.fn()
const mockStartTabDrag = vi.fn()
const mockClearReorderPreview = vi.fn()

let mockDragPayload: { type: 'tab'; tabId: string; sourcePaneId: string } | null = null
let mockMobileShell = false
let mockPhoneWidth = false

vi.mock('@/components/terminal/ConnectedTerminal', () => ({
  ConnectedTerminal: ({ terminalId }: { terminalId?: string }) => {
    useEffect(() => {
      const key = terminalId ?? 'unknown'
      mountCounts.set(key, (mountCounts.get(key) ?? 0) + 1)
      return () => {
        unmountCounts.set(key, (unmountCounts.get(key) ?? 0) + 1)
      }
    }, [terminalId])
    return <div data-testid={`side-test-terminal-${terminalId}`} />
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

vi.mock('@/hooks/use-mobile-web-shell', () => ({
  MOBILE_WEB_SHELL_MAX_PX: 767,
  useMobileWebShell: () => mockMobileShell
}))

vi.mock('./tab-bar-layout', async (importOriginal) => {
  const actual = await importOriginal<typeof import('./tab-bar-layout')>()
  return {
    ...actual,
    useIsPhoneWidth: () => mockPhoneWidth
  }
})

vi.mock('@/hooks/use-pane-dnd', () => ({
  usePaneDnd: () => ({
    isDragging: Boolean(mockDragPayload),
    previewTarget: null,
    dragPayload: mockDragPayload,
    reorderPreview: null,
    startTabDrag: mockStartTabDrag,
    setReorderPreview: mockSetReorderPreview,
    clearReorderPreview: mockClearReorderPreview,
    handleTabReorder: mockHandleTabReorder
  })
}))

vi.mock('@/hooks/use-command-history', () => ({
  useAddCommand: () => vi.fn()
}))

vi.mock('@/lib/api', () => ({
  clipboardApi: { writeText: vi.fn().mockResolvedValue({ success: true }) },
  openerApi: { revealInFileManager: vi.fn().mockResolvedValue({ success: true }) },
  shellApi: {
    getAvailableShells: vi.fn().mockResolvedValue({ success: true, data: { available: [] } })
  }
}))

import { PaneContent } from './PaneContent'
import { WorkspaceTabBar } from './WorkspaceTabBar'

describe('Side tab bar position (Task 3.20)', () => {
  const pane: LeafNode = {
    type: 'leaf',
    id: 'pane-main',
    tabs: [
      { type: 'terminal', id: terminalTabId('t1'), terminalId: 't1', color: 'blue' },
      { type: 'terminal', id: terminalTabId('t2'), terminalId: 't2' }
    ],
    activeTabId: terminalTabId('t1')
  }

  beforeEach(() => {
    vi.clearAllMocks()
    mountCounts.clear()
    unmountCounts.clear()
    mockDragPayload = null
    mockMobileShell = false
    mockPhoneWidth = false
    useAppSettingsStore.getState().resetToDefaults()
    useTerminalStore.setState({
      terminals: [
        {
          id: 't1',
          ptyId: 'pty-1',
          name: 'Server',
          projectId: 'proj-1',
          shell: '/bin/zsh',
          cwd: '/repo',
          healthStatus: 'running',
          needsAttention: true
        },
        {
          id: 't2',
          ptyId: 'pty-2',
          name: 'Tests',
          projectId: 'proj-1',
          shell: '/bin/zsh',
          cwd: '/repo',
          healthStatus: 'running'
        }
      ],
      activeTerminalId: 't1'
    })
    useWorkspaceStore.setState({
      root: pane,
      activePaneId: 'pane-main',
      fullscreenPaneId: null
    })
  })

  it('defaults to top and enforces top layout on mobile web shell or phone width', () => {
    expect(DEFAULT_APP_SETTINGS.tabBarPosition).toBe('top')
    expect(isTabBarPosition('top')).toBe(true)
    expect(isTabBarPosition('left')).toBe(true)
    expect(isTabBarPosition('bottom')).toBe(false)
    expect(isTabBarPosition(null)).toBe(false)

    expect(resolveEffectiveTabBarPosition('left', false, false)).toBe('left')
    expect(resolveEffectiveTabBarPosition('left', true, false)).toBe('top')
    expect(resolveEffectiveTabBarPosition('left', false, true)).toBe('top')
  })

  it('switches between top and side tab bar without unmounting or remounting terminals', async () => {
    const { container } = render(
      <MemoryRouter>
        <PaneContent pane={pane} />
      </MemoryRouter>
    )

    expect(await screen.findByTestId('side-test-terminal-pty-1')).toBeInTheDocument()
    expect(mountCounts.get('pty-1')).toBe(1)
    expect(mountCounts.get('pty-2')).toBe(1)

    const paneEl = container.querySelector('[data-pane-id="pane-main"]')
    expect(paneEl).toHaveAttribute('data-tab-bar-position', 'top')
    expect(paneEl?.className).toContain('flex-col')

    // Switch to side tab bar
    act(() => {
      useAppSettingsStore.getState().updateSetting('tabBarPosition', 'left')
    })

    expect(paneEl).toHaveAttribute('data-tab-bar-position', 'left')
    expect(paneEl?.className).toContain('flex-row')
    expect(container.querySelector('[data-tab-bar-orientation="vertical"]')).not.toBeNull()
    // Terminals must never unmount or remount!
    expect(mountCounts.get('pty-1')).toBe(1)
    expect(mountCounts.get('pty-2')).toBe(1)
    expect(unmountCounts.get('pty-1') ?? 0).toBe(0)
    expect(unmountCounts.get('pty-2') ?? 0).toBe(0)

    // Switch back to top
    act(() => {
      useAppSettingsStore.getState().updateSetting('tabBarPosition', 'top')
    })

    expect(paneEl).toHaveAttribute('data-tab-bar-position', 'top')
    expect(mountCounts.get('pty-1')).toBe(1)
    expect(unmountCounts.get('pty-1') ?? 0).toBe(0)
  })

  it('keeps top/mobile layout at phone width even when setting is left', async () => {
    mockPhoneWidth = true
    useAppSettingsStore.getState().updateSetting('tabBarPosition', 'left')

    const { container } = render(
      <MemoryRouter>
        <PaneContent pane={pane} />
      </MemoryRouter>
    )

    await screen.findByTestId('side-test-terminal-pty-1')
    const paneEl = container.querySelector('[data-pane-id="pane-main"]')
    expect(paneEl).toHaveAttribute('data-tab-bar-position', 'top')
    expect(paneEl?.className).toContain('flex-col')
    expect(container.querySelector('[data-tab-bar-orientation="horizontal"]')).not.toBeNull()
  })

  it('supports vertical drag reordering, status marks, close, and vertical overflow scrolling in side mode', () => {
    const onCloseTerminal = vi.fn()
    mockDragPayload = { type: 'tab', tabId: terminalTabId('t1'), sourcePaneId: 'pane-main' }

    const { container } = render(
      <WorkspaceTabBar
        paneId="pane-main"
        tabs={pane.tabs}
        activeTabId={terminalTabId('t1')}
        onCloseTerminal={onCloseTerminal}
        orientation="vertical"
      />
    )

    const strip = container.querySelector('[data-tab-bar-orientation="vertical"]')
    expect(strip).not.toBeNull()

    // Status marks & color dot still rendered in vertical mode
    expect(container.querySelector('[data-tab-color="blue"]')).not.toBeNull()
    expect(screen.getByText('Server')).toBeInTheDocument()
    expect(screen.getByText('Tests')).toBeInTheDocument()

    // Vertical drag reorder uses clientY (top half -> before, bottom half -> after)
    const testsTab = screen.getByText('Tests').closest('[draggable]') as HTMLElement
    expect(testsTab).not.toBeNull()
    vi.spyOn(testsTab, 'getBoundingClientRect').mockReturnValue({
      top: 40,
      bottom: 72,
      left: 0,
      right: 176,
      width: 176,
      height: 32,
      x: 0,
      y: 40,
      toJSON: () => ({})
    })

    const dragOverEvent = createEvent.dragOver(testsTab, {
      dataTransfer: { dropEffect: '' }
    })
    Object.defineProperty(dragOverEvent, 'clientX', { value: 50, writable: false })
    Object.defineProperty(dragOverEvent, 'clientY', { value: 45, writable: false })
    fireEvent(testsTab, dragOverEvent)
    expect(mockSetReorderPreview).toHaveBeenCalledWith('pane-main', terminalTabId('t2'), 'before')

    const dropEvent = createEvent.drop(testsTab, {
      dataTransfer: { dropEffect: '' }
    })
    Object.defineProperty(dropEvent, 'clientX', { value: 50, writable: false })
    Object.defineProperty(dropEvent, 'clientY', { value: 68, writable: false })
    fireEvent(testsTab, dropEvent)
    expect(mockHandleTabReorder).toHaveBeenCalledWith('pane-main', terminalTabId('t2'), 'after')

    // Close works in vertical mode (middle-click)
    fireEvent.mouseUp(testsTab, { button: 1 })
    const closeButtons = container.querySelectorAll('button[aria-label]')
    const closeServerBtn = Array.from(closeButtons).find((btn) =>
      btn.getAttribute('aria-label')?.includes('Server')
    )
    expect(closeServerBtn).toBeDefined()
    if (closeServerBtn) fireEvent.click(closeServerBtn)
    expect(onCloseTerminal).toHaveBeenCalledWith('t1', terminalTabId('t1'))

    // Overflow scroll container uses vertical scrolling (overflow-y-auto)
    const scrollEl = screen.getByTestId('tab-bar-scroll-pane-main')
    expect(scrollEl.className).toContain('overflow-y-auto')
    Object.defineProperty(scrollEl, 'scrollHeight', { value: 400, configurable: true })
    Object.defineProperty(scrollEl, 'clientHeight', { value: 120, configurable: true })
    fireEvent(window, new Event('resize'))
    expect(screen.getByTestId('tab-bar-overflow-pane-main')).toBeInTheDocument()
  })
})
