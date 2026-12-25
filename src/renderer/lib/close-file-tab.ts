import { captureClosedTabForProject } from '@/lib/reopen-closed-tab'
import { isFileShown } from '@/lib/workspace-file-tabs'
import { useEditorStore } from '@/stores/editor-store'
import { findPaneContainingTab, getAllLeafPanes, useWorkspaceStore } from '@/stores/workspace-store'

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
  const isLastTab = !isFileShown(getAllLeafPanes(workspace.root), filePath, tabId)
  if (isLastTab && file?.isDirty) return 'dirty'
  removeFileTab(filePath, tabId, isLastTab)
  return 'closed'
}

/** Close the last tab of a file together with its buffer, edits included. */
export function discardFileTab(filePath: string, tabId: string): void {
  removeFileTab(filePath, tabId, true)
}

function removeFileTab(filePath: string, tabId: string, closeFile: boolean): void {
  const workspace = useWorkspaceStore.getState()
  const pane = findPaneContainingTab(workspace.root, tabId)
  const tab = pane?.tabs.find((candidate) => candidate.id === tabId)
  // Before the buffer goes: it holds the cursor and scroll position.
  if (tab) captureClosedTabForProject({ paneId: pane?.id, tab })
  if (closeFile) useEditorStore.getState().closeFileIfIdle(filePath)
  workspace.removeTab(tabId)
}
