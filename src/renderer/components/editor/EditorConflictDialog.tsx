import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogTitle
} from '@/components/ui/dialog'
import { editorConflictDiff } from '@/lib/editor-merge'

export function EditorConflictDialog({
  path,
  mine,
  disk,
  onChoice
}: {
  path: string
  mine: string
  disk: string
  onChoice: (choice: 'mine' | 'disk' | null) => void
}): React.JSX.Element {
  const { t } = useTranslation('workspace')
  const [diff, setDiff] = useState<string | null>(null)
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) onChoice(null)
      }}
    >
      <DialogContent className="max-h-[90dvh] max-w-2xl overflow-auto">
        <DialogTitle>{t('tabs.conflict')}</DialogTitle>
        <DialogDescription className="break-all">{path}</DialogDescription>
        <Button
          variant="outline"
          aria-expanded={diff !== null}
          onClick={() => setDiff(diff === null ? editorConflictDiff(mine, disk) : null)}
        >
          {t('tabs.reviewChanges')}
        </Button>
        {diff !== null && (
          <pre className="max-h-[45dvh] min-w-0 overflow-auto rounded bg-muted p-2 text-xs">
            {diff}
          </pre>
        )}
        <DialogFooter className="gap-2">
          <Button variant="outline" onClick={() => onChoice('disk')}>
            {t('tabs.takeDisk')}
          </Button>
          <Button variant="destructive" onClick={() => onChoice('mine')}>
            {t('tabs.keepMine')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
