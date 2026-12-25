import type { DirectoryEntry } from '@shared/types/filesystem.types'
import { filesystemApi } from '@/lib/api'
import { cancelAutoSave, scheduleAutoSave } from '@/lib/editor-auto-save'
import { flushEditorContent } from '@/lib/editor-content-flush'
import { renamedEditorFile } from '@/lib/editor-file-kind'
import { boardTabId, editorTabId, fileTabIds } from '@/lib/workspace-file-tabs'
import { changingEditorPaths, useEditorStore } from '@/stores/editor-store'
import { useWorkspaceStore } from '@/stores/workspace-store'
import type { PaneNode } from '@/types/workspace.types'

function affectedPaths(entries: DirectoryEntry[]): string[] {
  return Array.from(useEditorStore.getState().openFiles.keys()).filter((path) => {
    const normalized = path.replace(/\\/g, '/')
    return entries.some((entry) => {
      const root = entry.path.replace(/\\/g, '/')
      return (
        normalized === root || (entry.type === 'directory' && normalized.startsWith(`${root}/`))
      )
    })
  })
}

/** null means the editor could not supply its input. Never proceed in that case. */
export async function flushFileTreeDrafts(entries: DirectoryEntry[]): Promise<boolean | null> {
  const paths = affectedPaths(entries)
  try {
    await Promise.all(paths.map(flushEditorContent))
  } catch {
    return null
  }
  return paths.some((path) => useEditorStore.getState().openFiles.get(path)?.isDirty)
}

function remapTabs(node: PaneNode, paths: Map<string, string>): PaneNode {
  if (node.type === 'split') {
    return { ...node, children: node.children.map((child) => remapTabs(child, paths)) }
  }
  let activeTabId = node.activeTabId
  const tabs = node.tabs.map((tab) => {
    if (tab.type !== 'editor' && tab.type !== 'board') return tab
    const filePath = paths.get(tab.filePath)
    if (!filePath) return tab
    const id = tab.type === 'editor' ? editorTabId(filePath) : boardTabId(filePath)
    if (tab.id === activeTabId) activeTabId = id
    return { ...tab, id, filePath }
  })
  return { ...node, tabs, activeTabId }
}

function moveBuffers(paths: Map<string, string>): void {
  if (!paths.size) return
  const editor = useEditorStore.getState()
  const openFiles = new Map(editor.openFiles)
  let activeFilePath = editor.activeFilePath
  for (const [from, to] of paths) {
    const file = openFiles.get(from)
    if (!file) continue
    cancelAutoSave(from)
    openFiles.delete(from)
    openFiles.set(to, renamedEditorFile(file, from, to))
    if (activeFilePath === from) activeFilePath = to
    if (file.isDirty && !file.autoSavePaused) scheduleAutoSave(to)
  }
  useEditorStore.setState({ openFiles, activeFilePath })
  useWorkspaceStore.setState(({ root }) => ({ root: remapTabs(root, paths) }))
}

type FileTreeChange = { renameTo: string } | { discard: boolean }
type ChangeResult =
  | { success: true }
  | { success: false; error?: string; needsConfirmation?: boolean }

export async function changeFileTreeEntry(
  entry: DirectoryEntry,
  change: FileTreeChange
): Promise<ChangeResult> {
  const dirty = await flushFileTreeDrafts([entry])
  if (dirty === null) return { success: false }
  if ('discard' in change && dirty && !change.discard)
    return { success: false, needsConfirmation: true }
  const paths = affectedPaths([entry])
  const moves = new Map<string, string>()
  const before = useEditorStore.getState().openFiles
  for (const path of paths) {
    const status = before.get(path)?.operationStatus
    if (changingEditorPaths.has(path) || status === 'saving' || status === 'reloading')
      return { success: false }
    if ('renameTo' in change) {
      const to = change.renameTo + path.slice(entry.path.length).replace(/\\/g, '/')
      if (to !== path && before.has(to)) return { success: false }
      moves.set(path, to)
    }
  }
  for (const path of paths) {
    changingEditorPaths.add(path)
    cancelAutoSave(path)
  }
  try {
    const result =
      'renameTo' in change
        ? await filesystemApi.renameFile(entry.path, change.renameTo)
        : await filesystemApi.deletePath(entry.path, { recursive: entry.type === 'directory' })
    if (!result.success) return result

    // An editor can receive more input while the filesystem call is pending.
    await Promise.all(paths.map(flushEditorContent))
    const current = useEditorStore.getState()
    if ('renameTo' in change) {
      for (const [from, to] of moves) {
        if (from !== to && current.openFiles.has(to)) return { success: false }
      }
      moveBuffers(moves)
    } else {
      for (const path of paths) {
        const file = current.openFiles.get(path)
        if (!file || (file.isDirty && file.content !== before.get(path)?.content)) continue
        current.closeFile(path)
        for (const id of fileTabIds(path)) useWorkspaceStore.getState().removeTab(id)
      }
    }
    return { success: true }
  } catch {
    return { success: false }
  } finally {
    for (const path of paths) {
      changingEditorPaths.delete(path)
      const file = useEditorStore.getState().openFiles.get(path)
      if (file?.isDirty && !file.autoSavePaused) scheduleAutoSave(path)
    }
  }
}
