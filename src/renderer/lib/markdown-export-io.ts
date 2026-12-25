import { save } from '@tauri-apps/plugin-dialog'
import { writeTextFile } from '@tauri-apps/plugin-fs'
import { isTauriContext } from './tauri-runtime'

export type SaveMarkdownOutcome = { status: 'exported'; path?: string } | { status: 'cancelled' }

function triggerBrowserMarkdownDownload(fileName: string, content: string): void {
  const blob = new Blob([content], { type: 'text/markdown;charset=utf-8' })
  const url = URL.createObjectURL(blob)
  try {
    const anchor = document.createElement('a')
    anchor.href = url
    anchor.download = fileName
    anchor.style.display = 'none'
    document.body.appendChild(anchor)
    anchor.click()
    document.body.removeChild(anchor)
  } finally {
    URL.revokeObjectURL(url)
  }
}

/**
 * Save a Markdown export via native Tauri save dialog on desktop, or trigger a
 * browser file download on web/remote/se-server surfaces.
 */
export async function saveMarkdownExport(
  fileName: string,
  markdown: string
): Promise<SaveMarkdownOutcome> {
  if (isTauriContext()) {
    const selectedPath = await save({
      defaultPath: fileName,
      filters: [{ name: 'Markdown', extensions: ['md'] }]
    })
    if (!selectedPath) {
      return { status: 'cancelled' }
    }
    await writeTextFile(selectedPath, markdown)
    return { status: 'exported', path: selectedPath }
  }

  triggerBrowserMarkdownDownload(fileName, markdown)
  return { status: 'exported' }
}
