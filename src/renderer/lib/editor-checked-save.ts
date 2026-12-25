import { toast } from 'sonner'
import { runtimeT } from '@/i18n/runtime'
import { filesystemApi } from './api'
import { mergeEditorText } from './editor-merge'
import { requestEditorConflict } from './in-app-confirm'
import { logFrontendError } from './log-api'

type SaveResult = { saved: true; content: string } | { saved: false; pause: boolean }

export async function checkedEditorSave(
  path: string,
  base: string,
  mine: string,
  auto: boolean,
  current: () => boolean
): Promise<SaveResult> {
  const first = await filesystemApi.writeFile(path, mine, base)
  if (first.success) return { saved: true, content: mine }
  void logFrontendError({
    source: 'editor.save',
    level: 'warn',
    message: first.code === 'FILE_CHANGED' ? 'Disk version changed' : 'Checked write failed'
  })
  if (first.code === 'FILE_MISSING' && !auto) {
    // Nothing on disk to overwrite: an explicit save puts the file back.
    const restored = await filesystemApi.writeFile(path, mine)
    return restored.success ? { saved: true, content: mine } : { saved: false, pause: true }
  }
  if (first.code !== 'FILE_CHANGED')
    return { saved: false, pause: first.code === 'READ_ERROR' || first.code === 'FILE_MISSING' }
  const read = await filesystemApi.readFile(path)
  if (!read.success || !current()) return { saved: false, pause: true }
  const disk = read.data.content
  const merged = mergeEditorText(base, mine, disk)
  let content = merged
  if (content === null) {
    if (auto) return { saved: false, pause: true }
    const choice = await requestEditorConflict(path, mine, disk)
    if (!choice || !current()) return { saved: false, pause: true }
    content = choice === 'mine' ? mine : disk
  }
  // Revalidate even after the dialog. Equal expected/replacement bytes are
  // check-only on the host (taking disk must not rewrite the file).
  const retry = await filesystemApi.writeFile(path, content, disk)
  if (!retry.success) {
    void logFrontendError({
      source: 'editor.save',
      level: 'warn',
      message: 'Rechecked save failed'
    })
    return { saved: false, pause: true }
  }
  if (merged !== null)
    toast.success(runtimeT('workspace', 'tabs.merged', 'Merged external changes and saved'), {
      description: path.split(/[\\/]/).pop()
    })
  return { saved: true, content }
}
