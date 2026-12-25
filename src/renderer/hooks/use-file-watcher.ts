import type { FileChangeEvent } from '@shared/types/filesystem.types'
import { useEffect } from 'react'
import { toast } from 'sonner'
import { runtimeT } from '@/i18n/runtime'
import { filesystemApi } from '@/lib/api'
import { flushEditorContent, hasEditorContentFlusher } from '@/lib/editor-content-flush'
import { consumeEditorSelfSave } from '@/lib/editor-self-save'
import { logFrontendError } from '@/lib/log-api'
import { scheduleGitStatusRefreshForPath } from '@/lib/schedule-git-status-refresh'
import { fileTabIds } from '@/lib/workspace-file-tabs'
import { useEditorStore } from '@/stores/editor-store'
import { useFileExplorerStore } from '@/stores/file-explorer-store'
import { useWorkspaceStore } from '@/stores/workspace-store'

function getDirname(filePath: string): string {
  const normalized = filePath.replace(/\\/g, '/')
  const lastSlash = normalized.lastIndexOf('/')
  if (lastSlash < 0) return normalized
  if (lastSlash === 0) return '/'
  return normalized.slice(0, lastSlash)
}

export function useFileWatcher(): void {
  useEffect(() => {
    const pendingRefreshDirs = new Set<string>()
    let flushTimer: ReturnType<typeof setTimeout> | null = null

    function scheduleRefresh(dir: string): void {
      const explorerState = useFileExplorerStore.getState()
      if (!explorerState.expandedDirs.has(dir)) return

      pendingRefreshDirs.add(dir)

      if (flushTimer) clearTimeout(flushTimer)
      flushTimer = setTimeout(() => {
        const explorerState = useFileExplorerStore.getState()
        for (const dirPath of pendingRefreshDirs) {
          if (explorerState.expandedDirs.has(dirPath)) {
            explorerState.refreshDirectory(dirPath)
          }
        }
        pendingRefreshDirs.clear()
        flushTimer = null
      }, 300)
    }

    const handleFileChanged = async (event: FileChangeEvent): Promise<void> => {
      const { path } = event

      scheduleGitStatusRefreshForPath(path)

      // Debounced refresh for file explorer
      const parentDir = getDirname(path)
      scheduleRefresh(parentDir)

      // Handle open editor files (immediate — not debounced)
      if (hasEditorContentFlusher(path)) {
        try {
          await flushEditorContent(path)
        } catch {
          void logFrontendError({ source: 'editor.watch', message: 'Cannot flush pending changes' })
          return
        }
      }
      const editorState = useEditorStore.getState()
      const fileState = editorState.openFiles.get(path)
      if (fileState && fileState.operationStatus !== 'saving' && !fileState.autoSavePaused) {
        if (consumeEditorSelfSave(path)) {
          return
        }

        // Skip if we just saved this file (within 2 seconds)
        if (Date.now() - fileState.lastModified < 2000) {
          return
        }

        if (!fileState.isDirty) {
          void editorState.reloadFile(path)
        } else {
          toast(runtimeT('terminal', 'fileWatcher.changedExternally', 'File changed externally'), {
            description: path.split(/[\\/]/).pop() || path,
            action: {
              label: runtimeT('workspace', 'tabs.save', 'Save'),
              onClick: () => {
                void useEditorStore.getState().saveFile(path)
              }
            }
          })
        }
      }
    }

    const handleFileCreated = (event: FileChangeEvent): void => {
      scheduleGitStatusRefreshForPath(event.path)
      const parentDir = getDirname(event.path)
      scheduleRefresh(parentDir)
    }

    const handleFileDeleted = async (event: FileChangeEvent): Promise<void> => {
      scheduleGitStatusRefreshForPath(event.path)
      const parentDir = getDirname(event.path)
      scheduleRefresh(parentDir)

      // Defense in depth (GH-539): only a genuine unlink may close an open
      // tab. The facade now dispatches unlink-only events here, but guard at
      // this level too so a save-generated 'change' event can never race the
      // saving→saved transition and drop the user back to the terminal.
      if (event.type !== 'unlink') return

      // Never discard a draft on unlink (including an editor's debounced changes).
      if (hasEditorContentFlusher(event.path)) {
        try {
          await flushEditorContent(event.path)
        } catch {
          void logFrontendError({ source: 'editor.watch', message: 'Cannot flush before unlink' })
          return
        }
      }
      const editorState = useEditorStore.getState()
      if (editorState.openFiles.get(event.path)?.isDirty) {
        toast(
          runtimeT('workspace', 'tabs.diskMissing', 'File unavailable. Your edits are still open.'),
          { id: `unlink:${event.path}` }
        )
        return
      }
      if (editorState.openFiles.has(event.path)) {
        const didClose = editorState.closeFileIfIdle(event.path)
        if (didClose) {
          for (const id of fileTabIds(event.path)) useWorkspaceStore.getState().removeTab(id)
        }
      }
    }

    const unsubChanged = filesystemApi.onFileChanged(handleFileChanged)
    const unsubCreated = filesystemApi.onFileCreated(handleFileCreated)
    const unsubDeleted = filesystemApi.onFileDeleted(handleFileDeleted)

    return () => {
      if (flushTimer) clearTimeout(flushTimer)
      pendingRefreshDirs.clear()
      unsubChanged()
      unsubCreated()
      unsubDeleted()
    }
  }, [])
}
