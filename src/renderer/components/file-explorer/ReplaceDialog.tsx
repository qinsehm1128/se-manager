import type {
  FileReplacePreview,
  FileReplacePreviewFile,
  FileSearchOptions
} from '@shared/types/filesystem.types'
import { LoaderCircle } from 'lucide-react'
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Checkbox } from '@/components/ui/checkbox'
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { filesystemApi } from '@/lib/api'
import { flushEditorContent } from '@/lib/editor-content-flush'
import { logFrontendError } from '@/lib/log-api'
import { scheduleGitStatusRefreshForPath } from '@/lib/schedule-git-status-refresh'
import { useEditorStore } from '@/stores/editor-store'

const PREVIEW_DELAY_MS = 200

const FAILURE_TEXT = {
  CHANGED: 'fileExplorer.replaceChanged',
  FORBIDDEN: 'fileExplorer.replaceForbidden',
  READ_ONLY: 'fileExplorer.replaceReadOnly',
  UNSAVED: 'fileExplorer.replaceUnsaved'
} as const

interface ReplaceRoot {
  name: string
  path: string
}

interface ReplaceDialogProps {
  roots: ReplaceRoot[]
  query: string
  options: FileSearchOptions
  onReplaced: () => void
  onClose: () => void
}

interface Found {
  /** What the preview was made with; only this may be written. */
  replacement: string
  roots: Array<{ root: ReplaceRoot; preview: FileReplacePreview }>
}

interface Failure {
  path: string
  code?: string
  message?: string
}

/** The editor may hold a file under the project path or the resolved one. */
function openEditorPaths(root: ReplaceRoot, preview: FileReplacePreview, path: string): string[] {
  const { openFiles } = useEditorStore.getState()
  const paths = [root.path, preview.root].map(
    (base) => `${base.replace(/\\/g, '/').replace(/\/$/, '')}/${path}`
  )
  return [...new Set(paths)].filter((candidate) => openFiles.has(candidate))
}

function hasUnsavedChanges(paths: string[]): boolean {
  const { openFiles } = useEditorStore.getState()
  return paths.some((path) => openFiles.get(path)?.isDirty)
}

export function ReplaceDialog({
  roots,
  query,
  options,
  onReplaced,
  onClose
}: ReplaceDialogProps): React.JSX.Element {
  const { t } = useTranslation('workspace')
  // Fixed while open: the search behind the dialog may refresh meanwhile.
  const [scope] = useState({ roots, query, options })
  const [replacement, setReplacement] = useState('')
  const [found, setFound] = useState<Found | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [excluded, setExcluded] = useState<ReadonlySet<string>>(new Set())
  const [failures, setFailures] = useState<Failure[]>([])
  const [applying, setApplying] = useState(false)
  const [revision, setRevision] = useState(0)
  // Rendered again when a file is edited or saved.
  useEditorStore((state) => state.openFiles)

  useEffect(() => {
    // A new revision previews again after a write.
    void revision
    let current = true
    const timer = window.setTimeout(async () => {
      const results = await Promise.all(
        scope.roots.map(async (root) => ({
          root,
          result: await filesystemApi.replacePreview({
            scopeRoot: root.path,
            rootPath: root.path,
            query: scope.query,
            replacement,
            options: scope.options
          })
        }))
      )
      if (!current) return
      const previews: Found['roots'] = []
      for (const { root, result } of results) {
        if (!result.success) {
          void logFrontendError({
            source: 'ReplaceDialog.preview',
            level: 'warn',
            message: `Replace preview failed (${result.code})`
          })
          setFound(null)
          setError(result.error)
          return
        }
        previews.push({ root, preview: result.data })
      }
      setError(null)
      setFound({ replacement, roots: previews })
    }, PREVIEW_DELAY_MS)
    return () => {
      current = false
      window.clearTimeout(timer)
    }
  }, [scope, replacement, revision])

  const rows = (found?.roots ?? []).flatMap(({ root, preview }) =>
    preview.files.map((file) => {
      const id = `${root.path}\n${file.path}`
      const unsaved = hasUnsavedChanges(openEditorPaths(root, preview, file.path))
      return {
        id,
        file,
        unsaved,
        selected: !unsaved && !excluded.has(id),
        label: scope.roots.length > 1 ? `${root.name}/${file.path}` : file.path
      }
    })
  )
  const selected = new Set(rows.filter((row) => row.selected).map((row) => row.id))
  const count = rows.reduce((sum, row) => sum + (row.selected ? row.file.count : 0), 0)
  const skipped = (found?.roots ?? []).reduce((sum, { preview }) => sum + preview.skipped, 0)
  const pending = !error && found?.replacement !== replacement

  const toggle = (id: string): void =>
    setExcluded((current) => {
      const next = new Set(current)
      if (!next.delete(id)) next.add(id)
      return next
    })

  const apply = async (): Promise<void> => {
    if (!found) return
    setApplying(true)
    const failed: Failure[] = []
    let replaced = 0
    for (const { root, preview } of found.roots) {
      const ready: FileReplacePreviewFile[] = []
      for (const file of preview.files) {
        if (!selected.has(`${root.path}\n${file.path}`)) continue
        const open = openEditorPaths(root, preview, file.path)
        await Promise.all(open.map(flushEditorContent))
        if (hasUnsavedChanges(open)) failed.push({ path: file.path, code: 'UNSAVED' })
        else ready.push(file)
      }
      if (ready.length === 0) continue
      const result = await filesystemApi.replaceApply({
        scopeRoot: root.path,
        rootPath: root.path,
        query: scope.query,
        replacement: found.replacement,
        options: scope.options,
        files: ready.map(({ path, digest }) => ({ path, digest }))
      })
      if (!result.success) {
        void logFrontendError({
          source: 'ReplaceDialog.apply',
          level: 'warn',
          message: `Replace apply failed (${result.code})`
        })
        failed.push(
          ...ready.map(({ path }) => ({ path, code: result.code, message: result.error }))
        )
        continue
      }
      failed.push(...result.data.failed)
      for (const file of result.data.replaced) {
        replaced += file.count
        scheduleGitStatusRefreshForPath(`${root.path}/${file.path}`)
        for (const path of openEditorPaths(root, preview, file.path)) {
          void useEditorStore.getState().reloadFile(path)
        }
      }
    }
    setApplying(false)
    if (replaced > 0) {
      toast.success(t('fileExplorer.replaceDone', { count: replaced }))
      onReplaced()
    }
    if (failed.length === 0) {
      onClose()
      return
    }
    setFailures(failed)
    setFound(null)
    setRevision((current) => current + 1)
  }

  return (
    <Dialog open onOpenChange={(open) => !open && !applying && onClose()}>
      <DialogContent
        aria-describedby={undefined}
        className="max-h-[85dvh] max-w-3xl grid-rows-[auto_auto_minmax(0,1fr)_auto]"
      >
        <DialogHeader>
          <DialogTitle className="truncate pr-8">
            {t('fileExplorer.replaceTitle', { query: scope.query })}
          </DialogTitle>
        </DialogHeader>
        <Input
          autoFocus
          value={replacement}
          disabled={applying}
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
          aria-label={t('fileExplorer.replaceWith')}
          placeholder={t('fileExplorer.replaceWith')}
          onChange={(event) => {
            setReplacement(event.target.value)
            setFailures([])
          }}
        />
        <div className="min-h-32 overflow-y-auto text-xs" aria-busy={pending}>
          {(error || failures.length > 0) && (
            <div role="alert" className="mb-2 space-y-1 rounded bg-destructive/10 p-2">
              {error && <p>{error}</p>}
              {failures.map(({ path, code, message }) => (
                <p key={path} className="break-words">
                  <span className="font-medium">{path}</span>{' '}
                  {code && code in FAILURE_TEXT
                    ? t(FAILURE_TEXT[code as keyof typeof FAILURE_TEXT])
                    : message}
                </p>
              ))}
            </div>
          )}
          {!found && pending && (
            <LoaderCircle size={16} className="mx-auto mt-10 animate-spin text-muted-foreground" />
          )}
          {found && rows.length === 0 && (
            <p className="py-10 text-center text-muted-foreground">
              {t('fileExplorer.replaceNone')}
            </p>
          )}
          {rows.map(({ id, file, unsaved, selected: checked, label }) => (
            <section key={id} className="pb-2">
              {/* biome-ignore lint/a11y/noLabelWithoutControl: Checkbox renders a labelable button. */}
              <label className="sticky top-0 flex min-h-7 items-center gap-2 bg-card py-1">
                <Checkbox
                  checked={checked}
                  disabled={unsaved || applying}
                  onCheckedChange={() => toggle(id)}
                />
                <span className="min-w-0 truncate font-medium" title={label}>
                  {label}
                </span>
                <span className="ml-auto shrink-0 pr-1 text-muted-foreground">
                  {unsaved ? t('fileExplorer.replaceUnsaved') : file.count}
                </span>
              </label>
              {file.lines.map((line) => (
                <div key={line.lineNumber} className="flex gap-3 pl-6 font-mono leading-5">
                  <span className="w-8 shrink-0 select-none text-right text-muted-foreground">
                    {line.lineNumber}
                  </span>
                  <span className="min-w-0 whitespace-pre-wrap break-all">
                    {line.parts.map((part, index) =>
                      part.replacement === undefined ? (
                        <span key={index}>{part.text}</span>
                      ) : (
                        <span key={index}>
                          <del className="bg-destructive/20">{part.text}</del>
                          <ins className="bg-primary/20 no-underline">{part.replacement}</ins>
                        </span>
                      )
                    )}
                  </span>
                </div>
              ))}
              {file.hiddenLines > 0 && (
                <p className="pl-[4.25rem] text-muted-foreground">
                  {t('fileExplorer.replaceHiddenLines', { count: file.hiddenLines })}
                </p>
              )}
            </section>
          ))}
          {(found?.roots.some(({ preview }) => preview.truncated) || skipped > 0) && (
            <p className="py-1 text-muted-foreground">
              {[
                found?.roots.some(({ preview }) => preview.truncated) &&
                  t('fileExplorer.replaceTruncated'),
                skipped > 0 && t('fileExplorer.filesSkipped', { count: skipped })
              ]
                .filter(Boolean)
                .join(' ')}
            </p>
          )}
        </div>
        <DialogFooter>
          <Button disabled={pending || applying || count === 0} onClick={() => void apply()}>
            {applying && <LoaderCircle className="animate-spin" />}
            {t('fileExplorer.replaceAction', { count })}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
