import { isFileShown } from '@/lib/workspace-file-tabs'
import { useEditorStore } from '@/stores/editor-store'
import { getAllLeafPanes, useWorkspaceStore } from '@/stores/workspace-store'

/**
 * Close one tab of a file. While another tab still shows the file only the tab
 * goes, so its unsaved edits stay where the user can see them.
 *
 * Returns `dirty` when the user must choose between saving and discarding, and
 * `busy` while a save or reload is running; nothing is closed in either case.
 */
export function closeFileTab(filePath: string, tabId: string): 'closed' | 'dirty' | 'busy' {
  const editor = useEditorStore.getState()
  const workspace = useWorkspaceStore.getState()
  const file = editor.openFiles.get(filePath)
  if (file?.operationStatus === 'saving' || file?.operationStatus === 'reloading') return 'busy'
  if (!isFileShown(getAllLeafPanes(workspace.root), filePath, tabId)) {
    if (file?.isDirty) return 'dirty'
    editor.closeFileIfIdle(filePath)
  }
  workspace.removeTab(tabId)
  return 'closed'
}
