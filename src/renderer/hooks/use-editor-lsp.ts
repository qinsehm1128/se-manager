import type { EditorView } from '@codemirror/view'
import { useEffect, useState } from 'react'
import {
  EDITOR_REVEAL_LINE_EVENT,
  PENDING_REVEAL_LINE_GLOBAL,
  type PendingRevealLineWindow
} from '@/lib/editor-events'
import { showOpenedFile } from '@/lib/file-open-target'
import { logFrontendError } from '@/lib/log-api'
import { lspApi } from '@/lib/lsp-api'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { useEditorStore } from '@/stores/editor-store'
import { useActiveProject } from '@/stores/project-store'
import type { Project } from '@/types/project'
import { bindServer, type Definition, serverLanguage } from './codemirror-lsp'

async function reveal({ path, line, character }: Definition) {
  try {
    const store = useEditorStore.getState()
    await store.openFile(path)
    showOpenedFile(path)
    store.setViewMode(path, 'code')
    store.updateCursorPosition(path, line + 1, character + 1)
    const detail = { filePath: path, lineNumber: line + 1, column: character + 1 }
    ;(window as PendingRevealLineWindow)[PENDING_REVEAL_LINE_GLOBAL] = detail
    window.dispatchEvent(new CustomEvent(EDITOR_REVEAL_LINE_EVENT, { detail }))
  } catch {
    void logFrontendError({ source: 'lsp', level: 'warn', message: 'Definition navigation failed' })
  }
}

/** The checkout holding `path`: the project itself or its innermost worktree. */
export function checkoutRoot(
  project: Pick<Project, 'path' | 'worktrees'> | undefined,
  path: string
): string | undefined {
  const file = path.replace(/\\/g, '/')
  return [project?.path, ...(project?.worktrees ?? []).map((worktree) => worktree.path)]
    .filter((root): root is string => {
      const prefix = root?.replace(/\\/g, '/').replace(/\/+$/, '')
      return Boolean(prefix) && file.startsWith(`${prefix}/`)
    })
    .sort((a, b) => b.length - a.length)[0]
}

type Binding = ReturnType<typeof bindServer>
export const boundEditors = new Map<string, { binding: Binding; root: string; language: string }>()

export function useEditorLsp(view: EditorView | null, path: string, readOnly: boolean) {
  const root = checkoutRoot(useActiveProject(), path)
  const enabled = useAppSettingsStore((state) => state.settings.languageServers)
  const [binding, setBinding] = useState<Binding>()
  useEffect(() => {
    const language = serverLanguage(path)
    if (!view || !enabled || !root || !language || readOnly) return
    let current: Binding | undefined
    let disposed = false
    void lspApi.status().then((servers) => {
      if (disposed || !servers?.some((s) => s.language === language && s.installed)) return
      current = bindServer(view, { root, path, language }, reveal)
      boundEditors.set(path, { binding: current, root, language })
      setBinding(current)
    })
    return () => {
      disposed = true
      current?.dispose()
      if (boundEditors.get(path)?.binding === current) boundEditors.delete(path)
      setBinding(undefined)
    }
  }, [view, enabled, path, root, readOnly])
  return binding?.goToDefinition
}
