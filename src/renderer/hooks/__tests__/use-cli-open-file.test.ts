import { act, renderHook, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  EDITOR_REVEAL_LINE_EVENT,
  PENDING_REVEAL_LINE_GLOBAL,
  type PendingRevealLineWindow
} from '@/lib/editor-events'
import { type EditorFileState, useEditorStore } from '@/stores/editor-store'
import { getAllLeafPanes, useWorkspaceStore } from '@/stores/workspace-store'
import {
  CLI_OPEN_FILE_EVENT,
  type CliOpenFileOptions,
  type CliOpenFilePayload,
  openCliFile,
  useCliOpenFile
} from '../use-cli-open-file'

const mocks = vi.hoisted(() => ({
  listen: vi.fn(),
  logFrontendError: vi.fn(),
  desktop: { value: true }
}))

vi.mock('@/lib/tauri-event', () => ({ listen: mocks.listen }))
vi.mock('@/lib/tauri-runtime', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/lib/tauri-runtime')>()
  return { ...actual, isTauriContext: () => mocks.desktop.value }
})
vi.mock('@/lib/log-api', () => ({ logFrontendError: mocks.logFrontendError }))

const originalOpenFile = useEditorStore.getState().openFile
const originalWorkspace = useWorkspaceStore.getState()

function fileState(filePath: string, viewMode: EditorFileState['viewMode']): EditorFileState {
  return {
    filePath,
    content: '',
    originalContent: '',
    isDirty: false,
    language: '',
    lastModified: 1,
    viewMode,
    cursorPosition: { line: 1, col: 1 },
    scrollTop: 0,
    operationStatus: 'idle'
  }
}

function editorTabPaths(): string[] {
  return getAllLeafPanes(useWorkspaceStore.getState().root).flatMap((leaf) =>
    leaf.tabs.flatMap((tab) => (tab.type === 'editor' ? [tab.filePath] : []))
  )
}

function options(overrides: Partial<CliOpenFileOptions> = {}): CliOpenFileOptions {
  return {
    activateProject: vi.fn(),
    navigate: vi.fn(),
    pathRef: { current: '/' },
    ...overrides
  }
}

const payload: CliOpenFilePayload = {
  projectId: 'project-a',
  filePath: '/repo/src/app.ts',
  line: 12,
  column: 5
}

function revealListener(): { details: unknown[]; stop: () => void } {
  const details: unknown[] = []
  const handler = (event: Event): void => {
    details.push((event as CustomEvent).detail)
  }
  window.addEventListener(EDITOR_REVEAL_LINE_EVENT, handler)
  return { details, stop: () => window.removeEventListener(EDITOR_REVEAL_LINE_EVENT, handler) }
}

beforeEach(() => {
  mocks.listen.mockReset()
  mocks.logFrontendError.mockReset()
  mocks.desktop.value = true
  delete (window as unknown as PendingRevealLineWindow)[PENDING_REVEAL_LINE_GLOBAL]
  useEditorStore.setState({ openFiles: new Map(), activeFilePath: null })
  useEditorStore.setState({
    openFile: async (path: string) => {
      useEditorStore.setState((state) => {
        const openFiles = new Map(state.openFiles)
        openFiles.set(path, fileState(path, path.endsWith('.md') ? 'markdown' : 'code'))
        return { openFiles, activeFilePath: path }
      })
    }
  })
})

afterEach(() => {
  useEditorStore.setState({ openFile: originalOpenFile })
  useWorkspaceStore.setState(originalWorkspace)
  delete (window as unknown as PendingRevealLineWindow)[PENDING_REVEAL_LINE_GLOBAL]
  vi.restoreAllMocks()
})

describe('openCliFile', () => {
  it('activates the project, opens the file, and jumps to line and column', async () => {
    const reveal = revealListener()
    const opts = options({ pathRef: { current: '/quick-terminals' } })
    try {
      await openCliFile(payload, opts)

      expect(opts.activateProject).toHaveBeenCalledWith('project-a')
      expect(opts.navigate).toHaveBeenCalledWith('/')
      expect(editorTabPaths()).toContain(payload.filePath)
      expect(useEditorStore.getState().openFiles.get(payload.filePath)?.cursorPosition).toEqual({
        line: 12,
        col: 5
      })
      expect((window as unknown as PendingRevealLineWindow)[PENDING_REVEAL_LINE_GLOBAL]).toEqual({
        filePath: payload.filePath,
        lineNumber: 12,
        column: 5
      })
      expect(reveal.details).toContainEqual({
        filePath: payload.filePath,
        lineNumber: 12,
        column: 5
      })
      expect(mocks.logFrontendError).not.toHaveBeenCalled()
    } finally {
      reveal.stop()
    }
  })

  it('does not navigate when the workspace route is already active', async () => {
    const opts = options({ pathRef: { current: '/' } })

    await openCliFile(payload, opts)

    expect(opts.navigate).not.toHaveBeenCalled()
  })

  it('switches rendered markdown to the source view before revealing the line', async () => {
    const markdownPayload: CliOpenFilePayload = {
      projectId: 'project-a',
      filePath: '/repo/README.md',
      line: 3,
      column: null
    }

    await openCliFile(markdownPayload, options())

    const file = useEditorStore.getState().openFiles.get(markdownPayload.filePath)
    expect(file?.viewMode).toBe('code')
    expect(file?.cursorPosition).toEqual({ line: 3, col: 1 })
  })

  it('opens the file without jumping when no line was given', async () => {
    const plainPayload: CliOpenFilePayload = {
      projectId: 'project-a',
      filePath: '/repo/src/app.ts',
      line: null,
      column: null
    }

    await openCliFile(plainPayload, options())

    expect(editorTabPaths()).toContain(plainPayload.filePath)
    expect(useEditorStore.getState().openFiles.get(plainPayload.filePath)?.cursorPosition).toEqual({
      line: 1,
      col: 1
    })
    expect(
      (window as unknown as PendingRevealLineWindow)[PENDING_REVEAL_LINE_GLOBAL]
    ).toBeUndefined()
  })

  it('ignores a payload without a project or path', async () => {
    const openFile = vi.fn()
    useEditorStore.setState({ openFile })
    const opts = options()

    await openCliFile({ ...payload, filePath: '' }, opts)

    expect(openFile).not.toHaveBeenCalled()
    expect(opts.activateProject).not.toHaveBeenCalled()
    expect(mocks.logFrontendError).toHaveBeenCalledWith(
      expect.objectContaining({ source: 'CliOpenFile', level: 'warn' })
    )
  })

  it('logs and stops when the file cannot be read', async () => {
    useEditorStore.setState({
      openFile: async () => {
        throw new Error('binary file')
      }
    })
    const opts = options()

    await openCliFile(payload, opts)

    expect(editorTabPaths()).not.toContain(payload.filePath)
    expect(
      (window as unknown as PendingRevealLineWindow)[PENDING_REVEAL_LINE_GLOBAL]
    ).toBeUndefined()
    expect(mocks.logFrontendError).toHaveBeenCalledWith(
      expect.objectContaining({
        source: 'CliOpenFile',
        message: expect.stringContaining('binary file')
      })
    )
  })

  it('shows no tab when the editor refused the file at its tab limit', async () => {
    useEditorStore.setState({ openFile: async () => undefined })

    await openCliFile(payload, options())

    expect(editorTabPaths()).not.toContain(payload.filePath)
    expect(
      (window as unknown as PendingRevealLineWindow)[PENDING_REVEAL_LINE_GLOBAL]
    ).toBeUndefined()
  })
})

describe('useCliOpenFile', () => {
  it('handles the desktop open-file event', async () => {
    let handler: ((event: { payload: CliOpenFilePayload }) => void) | undefined
    mocks.listen.mockImplementation(async (event: string, next: typeof handler) => {
      if (event === CLI_OPEN_FILE_EVENT) handler = next
      return () => {}
    })
    const opts = options({ pathRef: { current: '/quick-terminals' } })

    const view = renderHook(() => useCliOpenFile(opts))
    await waitFor(() => expect(handler).toBeDefined())

    act(() => handler?.({ payload }))

    await waitFor(() => expect(editorTabPaths()).toContain(payload.filePath))
    expect(opts.activateProject).toHaveBeenCalledWith('project-a')
    expect(opts.navigate).toHaveBeenCalledWith('/')
    expect(useEditorStore.getState().openFiles.get(payload.filePath)?.cursorPosition).toEqual({
      line: 12,
      col: 5
    })
    view.unmount()
  })

  it('does not subscribe outside the desktop runtime', async () => {
    mocks.desktop.value = false

    renderHook(() => useCliOpenFile(options()))

    expect(mocks.listen).not.toHaveBeenCalled()
  })

  it('disposes a listener that resolves after unmount', async () => {
    const dispose = vi.fn()
    let resolveListen: ((unlisten: () => void) => void) | undefined
    mocks.listen.mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveListen = resolve
        })
    )

    const view = renderHook(() => useCliOpenFile(options()))
    view.unmount()
    await act(async () => resolveListen?.(dispose))

    expect(dispose).toHaveBeenCalledOnce()
  })

  it('logs when the listener cannot be registered', async () => {
    mocks.listen.mockRejectedValue(new Error('event bridge down'))

    renderHook(() => useCliOpenFile(options()))

    await waitFor(() =>
      expect(mocks.logFrontendError).toHaveBeenCalledWith(
        expect.objectContaining({ source: 'CliOpenFile', level: 'warn' })
      )
    )
  })
})
