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
  // Auto save never recreates a file some other process removed.
  if (first.code === 'FILE_MISSING' && auto) return { saved: false, pause: true }
  if (first.code !== 'FILE_CHANGED' && first.code !== 'FILE_MISSING')
    return { saved: false, pause: first.code === 'READ_ERROR' }
  const read = await filesystemApi.readFile(path)
  if (!current()) return { saved: false, pause: true }
  let disk: string | null = null
  if (read.success) disk = read.data.content
  else if (first.code !== 'FILE_MISSING') return { saved: false, pause: true }
  if (disk === null) {
    // The path may have come back since the failed check. A read failure
    // alone is not proof of absence (it can also mean no permission), so ask
    // the checked write again: equal expected and replacement bytes only
    // verify on the host and never write.
    const probe = await filesystemApi.writeFile(path, base, base)
    if (!current()) return { saved: false, pause: true }
    if (probe.success) disk = base
    else if (probe.code === 'FILE_CHANGED') {
      const reread = await filesystemApi.readFile(path)
      if (!reread.success) return { saved: false, pause: true }
      disk = reread.data.content
    } else if (probe.code === 'FILE_MISSING') {
      const restored = await filesystemApi.writeFile(path, mine)
      if (!restored.success)
        void logFrontendError({ source: 'editor.save', level: 'warn', message: 'Restore failed' })
      return restored.success ? { saved: true, content: mine } : { saved: false, pause: true }
    } else return { saved: false, pause: true }
  }
  if (!current()) return { saved: false, pause: true }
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
