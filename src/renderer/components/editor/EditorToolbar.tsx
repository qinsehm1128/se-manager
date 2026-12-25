import { ArrowDown, ArrowUp, Code2, Eye, GitCommit, Kanban, List } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { Button } from '@/components/ui/button'
import { openBoardFile } from '@/lib/task-board'
import { cn } from '@/lib/utils'
import type { EditorViewMode } from '@/stores/editor-store'
import { useTocIsVisible, useTocSettingsStore } from '@/stores/toc-settings-store'
import { FileLocationButton } from './FileLocationButton'

interface EditorToolbarProps {
  viewMode: EditorViewMode
  onToggleViewMode?: () => void
  filePath: string
  /** Markdown gets the contents outline; other previewable files only the view toggle. */
  isMarkdown?: boolean
  onToggleBlame?: () => void
  blameVisible?: boolean
  onPreviousChange?: () => void
  onNextChange?: () => void
}

export function EditorToolbar({
  viewMode,
  onToggleViewMode,
  filePath,
  isMarkdown,
  onToggleBlame,
  blameVisible = false,
  onPreviousChange,
  onNextChange
}: EditorToolbarProps): React.JSX.Element {
  const { t } = useTranslation('workspace')
  const { t: settingsT } = useTranslation('settings')
  const fileName = filePath.split(/[\\/]/).pop() || filePath
  const isTocVisible = useTocIsVisible()
  const toggleTocVisibility = useTocSettingsStore((state) => state.toggleVisibility)

  return (
    <div className="flex h-8 shrink-0 items-center justify-between gap-2 border-b border-border/70 bg-background/95 px-2.5 shadow-[inset_0_1px_0_hsl(var(--foreground)/0.025)]">
      <span className="truncate text-xs text-muted-foreground">{fileName}</span>
      <div className="flex shrink-0 items-center gap-1">
        <FileLocationButton filePath={filePath} />
        {onPreviousChange && onNextChange && (
          <>
            <Button
              variant="ghost"
              size="sm"
              className="h-6 px-1.5"
              onClick={onPreviousChange}
              title={settingsT('editor.previousChange')}
              aria-label={settingsT('editor.previousChange')}
            >
              <ArrowUp size={14} />
            </Button>
            <Button
              variant="ghost"
              size="sm"
              className="h-6 px-1.5"
              onClick={onNextChange}
              title={settingsT('editor.nextChange')}
              aria-label={settingsT('editor.nextChange')}
            >
              <ArrowDown size={14} />
            </Button>
          </>
        )}
        {onToggleBlame && (
          <Button
            variant="ghost"
            size="sm"
            className="h-6 px-2 text-xs"
            onClick={onToggleBlame}
            aria-pressed={blameVisible}
            title={settingsT('editor.blame')}
          >
            <GitCommit size={14} />
          </Button>
        )}
        {isMarkdown && (
          <Button
            variant="ghost"
            size="sm"
            className="h-6 gap-1 px-2 text-xs text-muted-foreground transition-colors duration-150 hover:bg-secondary hover:text-foreground"
            onClick={() => void openBoardFile(filePath)}
            title={settingsT('editor.switchToBoard')}
            aria-label={settingsT('editor.switchToBoard')}
          >
            <Kanban size={14} />
            <span>{t('tabs.board')}</span>
          </Button>
        )}
        {isMarkdown && (
          <Button
            variant="ghost"
            size="sm"
            className={cn(
              'h-6 gap-1 px-2 text-xs text-muted-foreground transition-colors duration-150 hover:text-foreground',
              isTocVisible &&
                'bg-sidebar-accent text-foreground shadow-[inset_0_1px_0_hsl(var(--foreground)/0.035)] ring-1 ring-inset ring-primary/35'
            )}
            onClick={toggleTocVisibility}
            title={t('toc.toggle')}
            aria-pressed={isTocVisible}
          >
            <List size={14} />
            <span>{t('toc.contents')}</span>
          </Button>
        )}

        {onToggleViewMode && (
          <Button
            variant="ghost"
            size="sm"
            onClick={onToggleViewMode}
            className="h-6 gap-1 px-2 text-xs text-muted-foreground transition-colors duration-150 hover:bg-secondary hover:text-foreground"
            title={
              viewMode !== 'code'
                ? settingsT('editor.switchToSource')
                : isMarkdown
                  ? settingsT('editor.switchToWysiwyg')
                  : settingsT('editor.switchToPreview')
            }
          >
            {viewMode !== 'code' ? (
              <>
                <Code2 size={14} />
                <span>{settingsT('editor.source')}</span>
              </>
            ) : (
              <>
                <Eye size={14} />
                <span>{settingsT('appearance.preview')}</span>
              </>
            )}
          </Button>
        )}
      </div>
    </div>
  )
}
