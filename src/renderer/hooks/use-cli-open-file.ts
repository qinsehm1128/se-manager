import { useEffect, useRef } from 'react'
import {
  EDITOR_REVEAL_LINE_EVENT,
  PENDING_REVEAL_LINE_GLOBAL,
  type PendingRevealLineWindow
} from '@/lib/editor-events'
import { showOpenedFile } from '@/lib/file-open-target'
import { getPreviewKind, isTextPreview } from '@/lib/file-preview'
import { logFrontendError } from '@/lib/log-api'
import { listen, type UnlistenFn } from '@/lib/tauri-event'
import { isTauriContext } from '@/lib/tauri-runtime'
import { useEditorStore } from '@/stores/editor-store'
import { useWorkspaceStore } from '@/stores/workspace-store'

/** Desktop host event for `termul open PATH[:LINE[:COLUMN]]`. */
export const CLI_OPEN_FILE_EVENT = 'se:cli-open-file'

/** Host-validated request carried by {@link CLI_OPEN_FILE_EVENT}. */
export interface CliOpenFilePayload {
  projectId: string
  /** Absolute path the host resolved inside `projectId`'s roots. */
  filePath: string
  /** 1-based line, or null when only the path was given. */
  line: number | null
  /** 1-based column, or null. */
  column: number | null
}

/** What the hook needs from the workspace shell; injectable for tests. */
export interface CliOpenFileOptions {
  activateProject: (projectId: string) => void
  navigate: (path: string) => void
  /** Live route pathname: the project workspace lives at `/`. */
  pathRef: { current: string }
}

function positiveInteger(value: unknown): number | null {
  return typeof value === 'number' && Number.isInteger(value) && value > 0 ? value : null
}

/** Park and dispatch a reveal-line request for `line`, placing the caret at `column`. */
function revealLine(filePath: string, line: number, column: number): void {
  const editor = useEditorStore.getState()
  // Rendered views have no lines to reveal; jump to the source instead.
  if (/\.md$/i.test(filePath) || isTextPreview(getPreviewKind(filePath))) {
    editor.setViewMode(filePath, 'code')
  }
  editor.updateCursorPosition(filePath, line, column)
  const detail = { filePath, lineNumber: line, column }
  ;(window as unknown as PendingRevealLineWindow)[PENDING_REVEAL_LINE_GLOBAL] = detail
  window.dispatchEvent(new CustomEvent(EDITOR_REVEAL_LINE_EVENT, { detail }))
  // The tab's editor can mount after this dispatch; replay once it has had a frame.
  requestAnimationFrame(() => {
    window.dispatchEvent(new CustomEvent(EDITOR_REVEAL_LINE_EVENT, { detail }))
  })
}

/** Activate the owning project, open `filePath`, and jump to its line/column. */
export async function openCliFile(
  payload: CliOpenFilePayload,
  options: CliOpenFileOptions
): Promise<void> {
  if (!payload || typeof payload !== 'object') return
  const projectId = typeof payload.projectId === 'string' ? payload.projectId : ''
  const filePath = typeof payload.filePath === 'string' ? payload.filePath : ''
  if (!projectId || !filePath) {
    void logFrontendError({
      source: 'CliOpenFile',
      level: 'warn',
      message: 'CLI open-file event ignored: missing project or file path'
    })
    return
  }
  const line = positiveInteger(payload.line)
  const column = positiveInteger(payload.column) ?? 1

  useWorkspaceStore.getState().hideAgentLauncher()
  options.activateProject(projectId)
  if (options.pathRef.current !== '/') options.navigate('/')

  try {
    await useEditorStore.getState().openFile(filePath)
  } catch (error) {
    void logFrontendError({
      source: 'CliOpenFile',
      message: `CLI open-file failed: ${error instanceof Error ? error.message : String(error)}`
    })
    return
  }
  // openFile refuses the file when every editor tab is dirty; nothing to show then.
  if (!useEditorStore.getState().openFiles.has(filePath)) return
  showOpenedFile(filePath)
  if (line !== null) revealLine(filePath, line, column)
}

/** Listen for `termul open` requests while the desktop workspace is mounted. */
export function useCliOpenFile(options: CliOpenFileOptions): void {
  const optionsRef = useRef(options)
  optionsRef.current = options

  useEffect(() => {
    if (!isTauriContext()) return
    let cancelled = false
    let unlisten: UnlistenFn | undefined
    const unavailable = (error: unknown): void => {
      void logFrontendError({
        source: 'CliOpenFile',
        level: 'warn',
        message: `CLI open-file listener unavailable: ${error instanceof Error ? error.message : String(error)}`
      })
    }
    try {
      void listen<CliOpenFilePayload>(CLI_OPEN_FILE_EVENT, (event) => {
        if (cancelled) return
        void openCliFile(event.payload, optionsRef.current)
      })
        .then((dispose) => {
          if (cancelled) dispose()
          else unlisten = dispose
        })
        .catch(unavailable)
    } catch (error) {
      unavailable(error)
    }
    return () => {
      cancelled = true
      unlisten?.()
    }
  }, [])
}
