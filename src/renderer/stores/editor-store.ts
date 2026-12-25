import { toast } from 'sonner'
import { create } from 'zustand'
import { useShallow } from 'zustand/shallow'
import { runtimeT } from '@/i18n/runtime'
import { filesystemApi } from '@/lib/api'
import {
  cancelAllAutoSaves,
  cancelAutoSave,
  clearAutoSaveFailure,
  scheduleAutoSave
} from '@/lib/editor-auto-save'
import { checkedEditorSave } from '@/lib/editor-checked-save'
import { flushEditorContent } from '@/lib/editor-content-flush'
import { editorLineEndings, mergeEditorText } from '@/lib/editor-merge'
import { markEditorSelfSave } from '@/lib/editor-self-save'
import { getPreviewKind, isDiskPreview } from '@/lib/file-preview'
import { logFrontendError } from '@/lib/log-api'
import { scheduleGitStatusRefreshForPath } from '@/lib/schedule-git-status-refresh'

const EDITOR_TAB_LIMIT = 15
// Preview reads contain no editable buffer, but their timestamps still belong
// to one tab/request lifetime. Late metadata must not resurrect or regress it.
const previewRequests = new Map<string, symbol>()
// File-tree rename/delete owns these paths until its disk and buffer updates finish.
export const changingEditorPaths = new Set<string>()

function getExtname(filePath: string): string {
  const name = filePath.split(/[\\/]/).pop() || filePath
  const dotIndex = name.lastIndexOf('.')
  if (dotIndex <= 0) return ''
  return name.slice(dotIndex)
}

function detectLanguage(filePath: string): string {
  const ext = getExtname(filePath).slice(1).toLowerCase()
  const map: Record<string, string> = {
    ts: 'typescript',
    tsx: 'typescript',
    js: 'javascript',
    jsx: 'javascript',
    json: 'json',
    css: 'css',
    scss: 'css',
    html: 'html',
    htm: 'html',
    md: 'markdown',
    yaml: 'yaml',
    yml: 'yaml',
    xml: 'xml',
    svg: 'xml',
    sh: 'shell',
    bash: 'shell',
    py: 'python',
    rs: 'rust',
    go: 'go',
    toml: 'toml'
  }
  return map[ext] || ''
}

export type EditorViewMode = 'code' | 'markdown' | 'preview'

function getDefaultViewMode(filePath: string): EditorViewMode {
  const ext = getExtname(filePath).slice(1).toLowerCase()
  if (ext === 'md') return 'markdown'
  return getPreviewKind(filePath) ? 'preview' : 'code'
}

/**
 * Reads what a tab needs from disk. Images and media have no text buffer: the
 * preview loads them itself, so only their modification time is read.
 */
async function readEditorSource(
  path: string
): Promise<
  | { success: true; content: string; modifiedAt: number; sourceUnavailable?: true }
  | { success: false; error: string }
> {
  const kind = getPreviewKind(path)
  if (isDiskPreview(kind)) {
    const info = await filesystemApi.getFileInfo(path)
    if (!info.success) return { success: false, error: info.error }
    return { success: true, content: '', modifiedAt: info.data.modifiedAt }
  }
  const result = await filesystemApi.readFile(path)
  if (!result.success) {
    // Too large or not text for the editor, but the table reads it page by page.
    const info = kind === 'table' ? await filesystemApi.getFileInfo(path) : null
    if (!info?.success) return { success: false, error: result.error }
    return {
      success: true,
      content: '',
      modifiedAt: info.data.modifiedAt,
      sourceUnavailable: true
    }
  }
  return { success: true, content: result.data.content, modifiedAt: result.data.modifiedAt }
}

export interface EditorFileState {
  filePath: string
  content: string
  originalContent: string
  isDirty: boolean
  language: string
  lastModified: number
  viewMode: EditorViewMode
  cursorPosition: { line: number; col: number }
  scrollTop: number
  operationStatus: 'idle' | 'saving' | 'reloading' | 'saved'
  /** The buffer does not hold the file's text, so it must never be edited or written back. */
  sourceUnavailable?: true
  autoSavePaused?: boolean
  saveRequest?: symbol
}

export interface EditorState {
  openFiles: Map<string, EditorFileState>
  activeFilePath: string | null

  openFile: (
    path: string,
    options?: { activate?: boolean; isCurrent?: () => boolean }
  ) => Promise<void>
  closeFile: (path: string) => void
  closeFileIfIdle: (path: string) => boolean
  updateContent: (path: string, content: string) => void
  saveFile: (path: string, auto?: boolean) => Promise<boolean>
  saveAllDirty: () => Promise<void>
  setViewMode: (path: string, mode: EditorViewMode) => void
  updateCursorPosition: (path: string, line: number, col: number) => void
  updateScrollTop: (path: string, scrollTop: number) => void
  reloadFile: (path: string) => Promise<void>
  setActiveFilePath: (path: string | null) => void
  clearAllFiles: () => void
  hasDirtyFiles: () => boolean
  getDirtyFileCount: () => number
  getOpenFilePaths: () => string[]
}

export const useEditorStore = create<EditorState>((set, get) => ({
  openFiles: new Map<string, EditorFileState>(),
  activeFilePath: null,

  openFile: async (path, { activate = true, isCurrent } = {}): Promise<void> => {
    const { openFiles } = get()

    // Already open, just activate if requested
    if (openFiles.has(path)) {
      if (activate) set({ activeFilePath: path })
      return
    }

    // Read file content. readFile() now performs size + binary checks in a
    // single IPC round-trip pair (stat + readTextFile), avoiding the previous
    // getFileInfo() pre-check that doubled the IPC cost (issue #378).
    const previewRequest = isDiskPreview(getPreviewKind(path)) ? Symbol(path) : null
    if (previewRequest) previewRequests.set(path, previewRequest)
    let result: Awaited<ReturnType<typeof readEditorSource>>
    try {
      result = await readEditorSource(path)
    } catch (error) {
      if (previewRequest && previewRequests.get(path) !== previewRequest) return
      if (previewRequest) previewRequests.delete(path)
      throw error
    }
    if (previewRequest && previewRequests.get(path) !== previewRequest) return
    if (previewRequest) previewRequests.delete(path)
    if (isCurrent && !isCurrent()) return
    if (!result.success) {
      throw new Error(result.error)
    }

    const newFiles = new Map(get().openFiles)
    // Another owner may have loaded and edited this file while the disk read was pending.
    // Reuse that live buffer rather than replacing its draft with the stale read result.
    if (newFiles.has(path)) {
      if (activate) set({ activeFilePath: path })
      return
    }

    // Check tab limit - close oldest inactive non-dirty tab
    if (newFiles.size >= EDITOR_TAB_LIMIT) {
      const { activeFilePath } = get()
      let oldestPath: string | null = null
      let oldestTime = Infinity

      newFiles.forEach((file, filePath) => {
        if (
          filePath !== activeFilePath &&
          !changingEditorPaths.has(filePath) &&
          !file.isDirty &&
          file.lastModified < oldestTime
        ) {
          oldestTime = file.lastModified
          oldestPath = filePath
        }
      })

      if (oldestPath) {
        previewRequests.delete(oldestPath)
        newFiles.delete(oldestPath)
      } else {
        toast.warning(runtimeT('workspace', 'tabs.tooManyTitle', 'Too many open tabs'), {
          description: runtimeT(
            'workspace',
            'tabs.tooManyDescription',
            'Close a tab or save your changes to open more files.'
          )
        })
        return
      }
    }

    const fileState: EditorFileState = {
      filePath: path,
      content: result.content,
      originalContent: result.content,
      isDirty: false,
      language: detectLanguage(path),
      lastModified: result.modifiedAt,
      viewMode: getDefaultViewMode(path),
      cursorPosition: { line: 1, col: 1 },
      scrollTop: 0,
      operationStatus: 'idle',
      sourceUnavailable: result.sourceUnavailable
    }

    newFiles.set(path, fileState)
    set(activate ? { openFiles: newFiles, activeFilePath: path } : { openFiles: newFiles })
  },

  closeFile: (path: string): void => {
    previewRequests.delete(path)
    cancelAutoSave(path)
    const { openFiles, activeFilePath } = get()
    const newFiles = new Map(openFiles)
    newFiles.delete(path)

    let newActive = activeFilePath
    if (activeFilePath === path) {
      const paths = Array.from(newFiles.keys())
      newActive = paths.length > 0 ? paths[paths.length - 1] : null
    }

    set({ openFiles: newFiles, activeFilePath: newActive })
  },

  closeFileIfIdle: (path: string): boolean => {
    if (changingEditorPaths.has(path)) return false
    const { openFiles } = get()
    const file = openFiles.get(path)
    if (!file) return false

    if (file.operationStatus === 'saving' || file.operationStatus === 'reloading') {
      return false
    }

    const { openFiles: openFiles2, activeFilePath } = get()
    previewRequests.delete(path)
    const newFiles = new Map(openFiles2)
    newFiles.delete(path)
    cancelAutoSave(path)

    let newActive = activeFilePath
    if (activeFilePath === path) {
      const paths = Array.from(newFiles.keys())
      newActive = paths.length > 0 ? paths[paths.length - 1] : null
    }

    set({ openFiles: newFiles, activeFilePath: newActive })
    return true
  },

  updateContent: (path: string, content: string): void => {
    const { openFiles } = get()
    const file = openFiles.get(path)
    if (!file || file.sourceUnavailable) return

    const newFiles = new Map(openFiles)
    content = editorLineEndings(file.originalContent, content)
    const isDirty = content !== file.originalContent
    newFiles.set(path, {
      ...file,
      content,
      isDirty
    })
    set({ openFiles: newFiles })

    // Auto-save (GH-539): every real buffer change pushes the debounce window;
    // returning to the original content clears it (and any pending timer).
    if (content !== file.content) {
      clearAutoSaveFailure(path)
      if (isDirty && !changingEditorPaths.has(path)) {
        scheduleAutoSave(path)
      } else {
        cancelAutoSave(path)
      }
    }
  },

  saveFile: async (path: string, auto = false): Promise<boolean> => {
    await flushEditorContent(path)
    if (changingEditorPaths.has(path)) return false

    const { openFiles } = get()
    const file = openFiles.get(path)
    if (!file) return false
    // Nothing to save: writing the empty buffer would erase the file.
    if (file.sourceUnavailable || isDiskPreview(getPreviewKind(path))) return true
    if (
      file.operationStatus === 'saving' ||
      file.operationStatus === 'reloading' ||
      (auto && file.autoSavePaused)
    )
      return false

    const snapshotContent = file.content
    const saveRequest = Symbol(path)
    const currentRequest = () => get().openFiles.get(path)?.saveRequest === saveRequest
    const newFiles = new Map(get().openFiles)
    newFiles.set(path, { ...file, operationStatus: 'saving', saveRequest })
    set({ openFiles: newFiles })

    try {
      const result = await checkedEditorSave(
        path,
        file.originalContent,
        snapshotContent,
        auto,
        currentRequest
      )
      if (!currentRequest()) return false
      if (!result.saved) {
        const resetFiles = new Map(get().openFiles)
        const current = resetFiles.get(path)
        if (current) {
          resetFiles.set(path, {
            ...current,
            operationStatus: 'idle',
            saveRequest: undefined,
            autoSavePaused: current.autoSavePaused || result.pause
          })
          set({ openFiles: resetFiles })
          if (result.pause) {
            cancelAutoSave(path)
            if (auto)
              toast.warning(
                runtimeT(
                  'workspace',
                  'tabs.savePaused',
                  'Auto save paused. Save manually to resolve changes.'
                ),
                { description: path.split(/[\\/]/).pop() }
              )
          }
        }
        return false
      }

      // Include edits still in CodeMirror/BlockNote debounce before replacing the buffer.
      await flushEditorContent(path)
      if (!currentRequest()) return false
      const updatedFiles = new Map(get().openFiles)
      const current = updatedFiles.get(path)
      if (!current) return false

      // Rebase edits typed during I/O. If they overlap, retain both the
      // draft and its old baseline so the next save cannot undo the merge.
      const rebased = mergeEditorText(snapshotContent, current.content, result.content)
      const clean = rebased === result.content
      updatedFiles.set(path, {
        ...current,
        content: rebased ?? current.content,
        originalContent: rebased === null ? snapshotContent : result.content,
        isDirty: !clean,
        autoSavePaused: false,
        saveRequest: undefined,
        lastModified: Date.now(),
        operationStatus: clean ? 'saved' : 'idle'
      })
      set({ openFiles: updatedFiles })
      markEditorSelfSave(path)
      scheduleGitStatusRefreshForPath(path)

      window.setTimeout(() => {
        const latest = get().openFiles.get(path)
        if (latest?.operationStatus === 'saved') {
          const resetFiles = new Map(get().openFiles)
          const entry = resetFiles.get(path)
          if (entry) {
            resetFiles.set(path, { ...entry, operationStatus: 'idle' })
            set({ openFiles: resetFiles })
          }
        }
      }, 1500)

      // Undoing to the old baseline during I/O may have cancelled the pending timer.
      if (!clean) scheduleAutoSave(path)
      return clean || auto
    } catch {
      void logFrontendError({ source: 'editor.save', message: 'Editor save failed' })
      if (!currentRequest()) return false
      const resetFiles = new Map(get().openFiles)
      const current = resetFiles.get(path)
      if (current) {
        resetFiles.set(path, { ...current, operationStatus: 'idle', saveRequest: undefined })
        set({ openFiles: resetFiles })
      }
      return false
    }
  },

  saveAllDirty: async (): Promise<void> => {
    const { openFiles } = get()
    const dirtyPaths: string[] = []
    openFiles.forEach((file, path) => {
      if (file.isDirty) dirtyPaths.push(path)
    })

    for (const path of dirtyPaths) {
      await get().saveFile(path)
    }
  },

  setViewMode: (path: string, mode: EditorViewMode): void => {
    const { openFiles } = get()
    const file = openFiles.get(path)
    if (!file) return

    const newFiles = new Map(openFiles)
    newFiles.set(path, { ...file, viewMode: mode })
    set({ openFiles: newFiles })
  },

  updateCursorPosition: (path: string, line: number, col: number): void => {
    const { openFiles } = get()
    const file = openFiles.get(path)
    if (!file) return

    const newFiles = new Map(openFiles)
    newFiles.set(path, { ...file, cursorPosition: { line, col } })
    set({ openFiles: newFiles })
  },

  updateScrollTop: (path: string, scrollTop: number): void => {
    const { openFiles } = get()
    const file = openFiles.get(path)
    if (!file) return

    const newFiles = new Map(openFiles)
    newFiles.set(path, { ...file, scrollTop })
    set({ openFiles: newFiles })
  },

  reloadFile: async (path: string): Promise<void> => {
    const { openFiles } = get()
    const file = openFiles.get(path)
    if (!file) return

    // Don't reload dirty files silently
    if (file.isDirty || changingEditorPaths.has(path)) return

    const previewRequest = isDiskPreview(getPreviewKind(path)) ? Symbol(path) : null
    if (previewRequest) previewRequests.set(path, previewRequest)
    const isCurrentRequest = (): boolean =>
      !previewRequest || previewRequests.get(path) === previewRequest
    const snapshotContent = file.content
    const newFiles = new Map(get().openFiles)
    newFiles.set(path, { ...file, operationStatus: 'reloading' })
    set({ openFiles: newFiles })

    try {
      const result = await readEditorSource(path)
      if (!isCurrentRequest()) return
      if (!result.success) {
        const resetFiles = new Map(get().openFiles)
        const current = resetFiles.get(path)
        if (current) {
          resetFiles.set(path, { ...current, operationStatus: 'idle' })
          set({ openFiles: resetFiles })
        }
        return
      }

      const updatedFiles = new Map(get().openFiles)
      const current = updatedFiles.get(path)
      if (!current) return

      // Only replace buffer if it hasn't changed since the snapshot
      const bufferUnchanged = current.content === snapshotContent
      if (bufferUnchanged) {
        updatedFiles.set(path, {
          ...current,
          content: result.content,
          originalContent: result.content,
          isDirty: false,
          lastModified: result.modifiedAt,
          operationStatus: 'idle',
          sourceUnavailable: result.sourceUnavailable
        })
      } else {
        updatedFiles.set(path, {
          ...current,
          operationStatus: 'idle'
        })
      }
      set({ openFiles: updatedFiles })
    } catch {
      if (!isCurrentRequest()) return
      const resetFiles = new Map(get().openFiles)
      const current = resetFiles.get(path)
      if (current) {
        resetFiles.set(path, { ...current, operationStatus: 'idle' })
        set({ openFiles: resetFiles })
      }
    } finally {
      if (previewRequest && isCurrentRequest()) previewRequests.delete(path)
    }
  },

  setActiveFilePath: (path: string | null): void => {
    set({ activeFilePath: path })
  },

  clearAllFiles: (): void => {
    previewRequests.clear()
    cancelAllAutoSaves()
    set({ openFiles: new Map(), activeFilePath: null })
  },

  hasDirtyFiles: (): boolean => {
    const { openFiles } = get()
    let hasDirty = false
    openFiles.forEach((file) => {
      if (file.isDirty) hasDirty = true
    })
    return hasDirty
  },

  getDirtyFileCount: (): number => {
    const { openFiles } = get()
    let count = 0
    openFiles.forEach((file) => {
      if (file.isDirty) count++
    })
    return count
  },

  getOpenFilePaths: (): string[] => {
    return Array.from(get().openFiles.keys())
  }
}))

// Selector hooks
export function useOpenFiles(): Map<string, EditorFileState> {
  return useEditorStore((state) => state.openFiles)
}

export function useOpenFilePaths(): string[] {
  return useEditorStore(useShallow((state) => Array.from(state.openFiles.keys())))
}

export function useOpenFile(filePath: string): EditorFileState | undefined {
  return useEditorStore((state) => state.openFiles.get(filePath))
}

export function useActiveFile(): EditorFileState | undefined {
  return useEditorStore((state) => {
    if (!state.activeFilePath) return undefined
    return state.openFiles.get(state.activeFilePath)
  })
}

export function useActiveFilePath(): string | null {
  return useEditorStore((state) => state.activeFilePath)
}

export function useEditorActions(): Pick<
  EditorState,
  | 'openFile'
  | 'closeFile'
  | 'updateContent'
  | 'saveFile'
  | 'saveAllDirty'
  | 'setViewMode'
  | 'updateCursorPosition'
  | 'updateScrollTop'
  | 'reloadFile'
  | 'setActiveFilePath'
  | 'clearAllFiles'
> {
  return useEditorStore(
    useShallow((state) => ({
      openFile: state.openFile,
      closeFile: state.closeFile,
      closeFileIfIdle: state.closeFileIfIdle,
      updateContent: state.updateContent,
      saveFile: state.saveFile,
      saveAllDirty: state.saveAllDirty,
      setViewMode: state.setViewMode,
      updateCursorPosition: state.updateCursorPosition,
      updateScrollTop: state.updateScrollTop,
      reloadFile: state.reloadFile,
      setActiveFilePath: state.setActiveFilePath,
      clearAllFiles: state.clearAllFiles
    }))
  )
}

export function useDirtyFiles(): string[] {
  return useEditorStore(
    useShallow((state) => {
      const dirty: string[] = []
      state.openFiles.forEach((file, path) => {
        if (file.isDirty) dirty.push(path)
      })
      return dirty
    })
  )
}

export { detectLanguage, getDefaultViewMode }
