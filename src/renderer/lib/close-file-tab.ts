import { flushEditorContent, hasEditorContentFlusher } from '@/lib/editor-content-flush'
import { captureClosedTabForProject } from '@/lib/reopen-closed-tab'
import { isFileShown, tabFilePath } from '@/lib/workspace-file-tabs'
import { changingEditorPaths, useEditorStore } from '@/stores/editor-store'
import { useProjectStore } from '@/stores/project-store'
import { findPaneContainingTab, getAllLeafPanes, useWorkspaceStore } from '@/stores/workspace-store'

type CloseResult = 'closed' | 'dirty' | 'busy' | 'failed'

function currentTab(tabId: string) {
  const pane = findPaneContainingTab(useWorkspaceStore.getState().root, tabId)
  return pane?.tabs.find((tab) => tab.id === tabId)
}

/**
 * Close one tab of a file. While another tab still shows the file only the tab
 * goes, so its unsaved edits stay where the user can see them.
 *
 * Returns `dirty` when the user must choose between saving and discarding, and
 * `busy` while a save or reload is running; nothing is closed in either case.
 */
export function closeFileTab(
  filePath: string,
  tabId: string,
  discard = false
): CloseResult | Promise<CloseResult> {
  const tab = currentTab(tabId)
  if (!tab || tabFilePath(tab) !== filePath) return 'busy'
  if (!hasEditorContentFlusher(filePath)) return finishClose(filePath, tabId, discard)
  const projectId = useProjectStore.getState().activeProjectId
  return flushEditorContent(filePath).then(
    () => {
      if (projectId !== useProjectStore.getState().activeProjectId || currentTab(tabId) !== tab)
        return 'busy'
      return finishClose(filePath, tabId, discard)
    },
    () => 'failed' as const
  )
}

function finishClose(filePath: string, tabId: string, discard: boolean): CloseResult {
  if (changingEditorPaths.has(filePath)) return 'busy'
  const editor = useEditorStore.getState()
  const workspace = useWorkspaceStore.getState()
  const file = editor.openFiles.get(filePath)
  if (file?.operationStatus === 'saving' || file?.operationStatus === 'reloading') return 'busy'
  const isLastTab = !isFileShown(getAllLeafPanes(workspace.root), filePath, tabId)
  if (isLastTab && file?.isDirty && !discard) return 'dirty'
  removeFileTab(filePath, tabId, isLastTab)
  return 'closed'
}

/** Close the last tab of a file together with its buffer, edits included. */
export function discardFileTab(
  filePath: string,
  tabId: string
): CloseResult | Promise<CloseResult> {
  return closeFileTab(filePath, tabId, true)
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
