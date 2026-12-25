import { useCallback, useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { DataFileView } from '@/components/db/DataFileView'
import { ErrorBoundary } from '@/components/ErrorBoundary'
import { useTocSettings } from '@/hooks/use-toc-settings'
import { EDITOR_REVEAL_LINE_EVENT } from '@/lib/editor-events'
import {
  getPreviewKind,
  htmlPreviewUrl,
  isDiskPreview,
  previewSourceUrl,
  svgDataUrl
} from '@/lib/file-preview'
import { parseUnifiedDiffInline } from '@/lib/parse-unified-diff'
import type { EditorFileState } from '@/stores/editor-store'
import { useEditorStore } from '@/stores/editor-store'
import { useGitStatusStore } from '@/stores/git-status-store'
import { useActiveProject } from '@/stores/project-store'
import { CodeEditor } from './CodeEditor'
import { EditorToolbar } from './EditorToolbar'
import { FilePreview, PreviewFailure } from './FilePreview'
import { HtmlPreview } from './HtmlPreview'
import { MarkdownEditor } from './MarkdownEditor'

const EMPTY_GIT_STATUS: never[] = []

interface EditorPanelProps {
  filePath: string
  isVisible: boolean
}

function DiskFilePreview({
  kind,
  filePath,
  version
}: {
  kind: NonNullable<ReturnType<typeof getPreviewKind>>
  filePath: string
  version: number
}): React.JSX.Element {
  if (kind === 'sqlite') return <DataFileView filePath={filePath} version={version} />
  return kind === 'image' || kind === 'pdf' || kind === 'archive' ? (
    <FilePreview kind={kind} filePath={filePath} version={version} />
  ) : (
    <FilePreview kind={kind} src={previewSourceUrl(filePath, version)} filePath={filePath} />
  )
}

export function EditorPanel({ filePath, isVisible }: EditorPanelProps): React.JSX.Element {
  const { t } = useTranslation('settings')
  // Intentionally invoked for side effects: loads and persists shared TOC settings.
  useTocSettings()
  const project = useActiveProject()
  const [showBlame, setShowBlame] = useState(false)
  const [blame, setBlame] = useState<
    Awaited<ReturnType<typeof import('@/lib/git-api').gitApi.getBlame>>
  >([])
  const statuses = useGitStatusStore(
    (state) => state.statuses[project?.path ?? ''] ?? EMPTY_GIT_STATUS
  )
  const diffs = useGitStatusStore((state) => state.diffs)
  const fetchDiff = useGitStatusStore((state) => state.fetchDiff)
  const gitRoot = project?.path ?? ''
  const relativePath = useMemo(() => {
    if (!gitRoot || !filePath.startsWith(gitRoot)) return null
    return filePath.slice(gitRoot.length).replace(/^[/\\]/, '')
  }, [filePath, gitRoot])
  const gitFile = relativePath ? statuses.find((status) => status.path === relativePath) : undefined
  const diff = relativePath
    ? (diffs[`${gitRoot}:${relativePath}:${gitFile?.staged === true}`] ?? '')
    : ''
  const changeLines = useMemo(
    () =>
      parseUnifiedDiffInline(diff)
        .filter((line) => line.kind === 'addition' || line.kind === 'deletion')
        .map((line) => Math.max(1, line.newLineNumber ?? line.oldLineNumber ?? 1))
        .filter((line, index, lines) => lines.indexOf(line) === index)
        .sort((a, b) => a - b),
    [diff]
  )

  useEffect(() => {
    if (!gitRoot || !relativePath || !gitFile) return
    void fetchDiff(gitRoot, relativePath, gitFile.staged)
  }, [fetchDiff, gitFile, gitRoot, relativePath])

  useEffect(() => {
    if (!showBlame || !gitRoot || !relativePath) return
    void import('@/lib/git-api').then(({ gitApi }) =>
      gitApi.getBlame(gitRoot, relativePath).then(setBlame)
    )
  }, [gitRoot, relativePath, showBlame])

  const fileState = useEditorStore((state) => state.openFiles.get(filePath)) as
    | EditorFileState
    | undefined

  const { updateContent, setViewMode, updateCursorPosition, updateScrollTop } =
    useEditorStore.getState()

  const handleChange = useCallback(
    (content: string) => {
      updateContent(filePath, content)
    },
    [filePath, updateContent]
  )

  const handleCursorChange = useCallback(
    (line: number, col: number) => {
      updateCursorPosition(filePath, line, col)
    },
    [filePath, updateCursorPosition]
  )

  const handleScrollChange = useCallback(
    (scrollTop: number) => {
      updateScrollTop(filePath, scrollTop)
    },
    [filePath, updateScrollTop]
  )

  const previewKind = getPreviewKind(filePath)

  const handleToggleViewMode = useCallback(() => {
    if (!fileState) return
    const renderedMode = fileState.language === 'markdown' ? 'markdown' : 'preview'
    setViewMode(filePath, fileState.viewMode === 'code' ? renderedMode : 'code')
  }, [filePath, fileState, setViewMode])

  const jumpToChange = useCallback(
    (direction: 'previous' | 'next') => {
      if (changeLines.length === 0) return
      const current = fileState?.cursorPosition.line ?? 1
      const target =
        direction === 'next'
          ? (changeLines.find((line) => line > current) ?? changeLines[0])
          : ([...changeLines].reverse().find((line) => line < current) ??
            changeLines[changeLines.length - 1])
      window.dispatchEvent(
        new CustomEvent(EDITOR_REVEAL_LINE_EVENT, {
          detail: { filePath, lineNumber: target }
        })
      )
    },
    [changeLines, filePath, fileState?.cursorPosition.line]
  )

  if (!fileState) {
    return (
      <div className="w-full h-full flex items-center justify-center text-muted-foreground">
        {t('editor.loading')}
      </div>
    )
  }

  if (isDiskPreview(previewKind) && previewKind) {
    return (
      <div className="flex h-full w-full flex-col">
        <EditorToolbar filePath={filePath} viewMode={fileState.viewMode} />
        <div className="min-h-0 flex-1">
          <ErrorBoundary
            // A database view follows changes itself and keeps its table and place.
            key={previewKind === 'sqlite' ? filePath : `${filePath}:${fileState.lastModified}`}
            context="editorPane"
            fallback={(_error, retry) => <PreviewFailure filePath={filePath} onRetry={retry} />}
          >
            <DiskFilePreview
              kind={previewKind}
              filePath={filePath}
              version={fileState.lastModified}
            />
          </ErrorBoundary>
        </div>
      </div>
    )
  }

  const isMarkdownFile = fileState.language === 'markdown'
  const isSvgFile = previewKind === 'svg'
  const isHtmlFile = previewKind === 'html'
  const isTableFile = previewKind === 'table'

  return (
    <div className="w-full h-full flex flex-col">
      <EditorToolbar
        viewMode={fileState.viewMode}
        onToggleViewMode={
          isMarkdownFile || isSvgFile || isHtmlFile || (isTableFile && !fileState.sourceUnavailable)
            ? handleToggleViewMode
            : undefined
        }
        filePath={filePath}
        isMarkdown={isMarkdownFile}
        onToggleBlame={
          isMarkdownFile || isSvgFile || isHtmlFile
            ? undefined
            : () => setShowBlame((visible) => !visible)
        }
        blameVisible={showBlame}
        onPreviousChange={() => jumpToChange('previous')}
        onNextChange={() => jumpToChange('next')}
      />
      <div className="flex-1 relative overflow-hidden">
        {isSvgFile && fileState.viewMode === 'preview' ? (
          <FilePreview kind="svg" src={svgDataUrl(fileState.content)} />
        ) : isHtmlFile && fileState.viewMode === 'preview' ? (
          <HtmlPreview
            src={htmlPreviewUrl(filePath, fileState.lastModified)}
            name={filePath.split(/[\\/]/).pop() || filePath}
            unsaved={fileState.isDirty}
          />
        ) : isTableFile && (fileState.viewMode === 'preview' || fileState.sourceUnavailable) ? (
          <DataFileView
            key={filePath}
            filePath={filePath}
            version={fileState.lastModified}
            unsaved={fileState.isDirty}
          />
        ) : isMarkdownFile && fileState.viewMode === 'markdown' ? (
          <MarkdownEditor
            filePath={filePath}
            content={fileState.content}
            isVisible={isVisible}
            onChange={handleChange}
          />
        ) : (
          <>
            {showBlame && blame.length > 0 && (
              <div className="max-h-24 overflow-auto border-b border-border/70 bg-muted/20 px-2 py-1 text-[10px] text-muted-foreground">
                {blame.map((line) => (
                  <div key={line.line}>
                    {line.line}: {line.author} · {line.commit.slice(0, 8)}
                  </div>
                ))}
              </div>
            )}
            <CodeEditor
              filePath={filePath}
              content={fileState.content}
              language={fileState.language}
              isVisible={isVisible}
              initialCursorPosition={fileState.cursorPosition}
              initialScrollTop={fileState.scrollTop}
              onChange={handleChange}
              onCursorChange={handleCursorChange}
              onScrollChange={handleScrollChange}
              gitDiff={diff}
            />
          </>
        )}
      </div>
    </div>
  )
}
