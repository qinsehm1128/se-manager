/**
 * Tabs that show a file. An editor tab and a board tab of the same file share
 * one editor-store buffer, so whoever closes or removes one must know about the
 * other. Kept free of store imports so any layer can use it.
 */
import type { WorkspaceTab } from '@/stores/workspace-store'

export function editorTabId(filePath: string): string {
  return `edit-${filePath}`
}

export function boardTabId(filePath: string): string {
  return `board-${filePath}`
}

/** Every tab id a file can be shown under. */
export function fileTabIds(filePath: string): string[] {
  return [editorTabId(filePath), boardTabId(filePath)]
}

/** The file a tab edits, or null for tabs without a file buffer. */
export function tabFilePath(tab: WorkspaceTab): string | null {
  return tab.type === 'editor' || tab.type === 'board' ? tab.filePath : null
}

/** Whether a tab other than `exceptTabId` still shows the file. */
export function isFileShown(
  leaves: ReadonlyArray<{ tabs: readonly WorkspaceTab[] }>,
  filePath: string,
  exceptTabId?: string
): boolean {
  return leaves.some((leaf) =>
    leaf.tabs.some((tab) => tab.id !== exceptTabId && tabFilePath(tab) === filePath)
  )
}
