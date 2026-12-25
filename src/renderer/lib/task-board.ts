import { filesystemApi } from '@/lib/api'
import { boardTemplate, toMarkdown } from '@/lib/board'
import { isFileOpenClaimed } from '@/lib/file-open-target'
import { navigateToPath } from '@/lib/router-navigate'
import { useEditorStore } from '@/stores/editor-store'
import { useWorkspaceStore } from '@/stores/workspace-store'

const TASK_FILE = 'TODO.md'

/** Show a Markdown file as a board tab. Rejects when the file cannot be read. */
export async function openBoardFile(filePath: string): Promise<void> {
  await useEditorStore.getState().openFile(filePath, { activate: false })
  // The store refuses files past its limit and tells the user itself.
  if (!useEditorStore.getState().openFiles.has(filePath)) return
  useWorkspaceStore.getState().addBoardTab(filePath)
  // Boards live in the workspace panes; a page that hides them would swallow the click.
  if (isFileOpenClaimed()) navigateToPath('/')
}

/** Open the folder's `TODO.md` as a board, creating it when there is none. */
export async function openTaskBoard(rootPath: string): Promise<void> {
  // Creating a file overwrites on desktop, so its absence must be certain first.
  const listing = await filesystemApi.readDirectory(rootPath)
  if (!listing.success) throw new Error(listing.error)
  const existing = listing.data.find(
    (entry) => entry.type === 'file' && entry.name.toLowerCase() === TASK_FILE.toLowerCase()
  )
  if (existing) return openBoardFile(existing.path)

  const filePath = `${rootPath.replace(/\\/g, '/').replace(/\/+$/, '')}/${TASK_FILE}`
  const created = await filesystemApi.createFile(filePath, toMarkdown(boardTemplate()))
  if (!created.success) throw new Error(created.error)
  await openBoardFile(filePath)
}
