import { Download, Loader2 } from 'lucide-react'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { toast } from 'sonner'
import type { SessionId } from '@/lib/acp-api'
import { cn } from '@/lib/utils'
import { exportSessionToMarkdown, SessionExportError } from './export-session-markdown'

export interface ExportMarkdownButtonProps {
  sessionId: SessionId
  conversationId?: string
  title?: string
  className?: string
}

/**
 * Compact icon action button in the chat composer affordance strip that exports
 * the complete redacted conversation transcript as Markdown.
 */
export function ExportMarkdownButton({
  sessionId,
  conversationId,
  title,
  className
}: ExportMarkdownButtonProps): React.JSX.Element {
  const { t } = useTranslation('chat')
  const [exporting, setExporting] = useState(false)

  const handleExport = async (): Promise<void> => {
    if (exporting) return
    setExporting(true)
    try {
      const outcome = await exportSessionToMarkdown({ sessionId, conversationId, title })
      if (outcome.status === 'exported') {
        toast.success(t('export.success', { fileName: outcome.fileName }))
      }
    } catch (error) {
      if (error instanceof SessionExportError && error.code === 'HISTORY_LOAD_FAILED') {
        toast.error(t('export.historyFailed'))
      } else {
        toast.error(t('export.failed'))
      }
    } finally {
      setExporting(false)
    }
  }

  return (
    <button
      type="button"
      disabled={exporting}
      onClick={() => void handleExport()}
      title={t('export.markdown')}
      aria-label={t('export.markdown')}
      data-testid="export-markdown-button"
      className={cn(
        'inline-flex size-7 shrink-0 items-center justify-center rounded-md border border-border/70 bg-secondary/35 text-muted-foreground transition-colors hover:border-border hover:bg-secondary/60 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50',
        className
      )}
    >
      {exporting ? (
        <Loader2 size={13} className="animate-spin motion-reduce:animate-none" aria-hidden="true" />
      ) : (
        <Download size={13} aria-hidden="true" />
      )}
    </button>
  )
}
