import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { ImperativePanelGroupHandle, PanelOnResize } from 'react-resizable-panels'
import { useShallow } from 'zustand/shallow'
import { ResizableHandle, ResizablePanel, ResizablePanelGroup } from '@/components/ui/resizable'
import { useCodeMirror, type VisibleLineRange } from '@/hooks/use-codemirror'
import { useEditorLsp } from '@/hooks/use-editor-lsp'
import { useMarkdownWikilinks } from '@/hooks/use-markdown-wikilinks'
import { useMobileWebShell } from '@/hooks/use-mobile-web-shell'
import {
  registerEditorContentFlusher,
  unregisterEditorContentFlusher
} from '@/lib/editor-content-flush'
import {
  EDITOR_REVEAL_LINE_EVENT,
  type EditorRevealLineDetail,
  PENDING_REVEAL_LINE_GLOBAL,
  type PendingRevealLineWindow
} from '@/lib/editor-events'
import { findActiveWikilinkQuery, type MarkdownFileEntry } from '@/lib/markdown-wikilink'
import { useTocSettingsStore } from '@/stores/toc-settings-store'
import { TOC_MAX_WIDTH, TOC_MIN_WIDTH } from '@/types/settings'
import { type CodeExcerpt, SelectionDraftMenu, selectedCode } from './SelectionDraftMenu'
import { TocPanel } from './TocPanel'
import { WikilinkCompletionMenu, WikilinkDisambiguationMenu } from './WikilinkPopover'

interface CodeEditorProps {
  filePath: string
  content: string
  language: string
  readOnly?: boolean
  isVisible: boolean
  initialCursorPosition?: { line: number; col: number }
  initialScrollTop?: number
  onChange: (content: string) => void
  onCursorChange: (line: number, col: number) => void
  onScrollChange: (scrollTop: number) => void
  gitDiff?: string
}

function getTocPercentBounds(panelWidth: number): { minPercent: number; maxPercent: number } {
  const minPercent = (TOC_MIN_WIDTH / panelWidth) * 100
  const maxPercent = (TOC_MAX_WIDTH / panelWidth) * 100

  return {
    minPercent,
    maxPercent: Math.max(minPercent, maxPercent)
  }
}

export function CodeEditor({
  filePath,
  content,
  language,
  readOnly = false,
  isVisible,
  initialCursorPosition,
  initialScrollTop = 0,
  onChange,
  onCursorChange,
  onScrollChange,
  gitDiff
}: CodeEditorProps): React.JSX.Element {
  const { t } = useTranslation('settings')
  const containerRef = useRef<HTMLDivElement>(null)
  const lastAppliedLineRef = useRef<number | null>(null)
  const pendingRevealLineRef = useRef<number | null>(null)
  const pendingRevealTermRef = useRef<string | undefined>(undefined)
  const hasRestoredViewStateRef = useRef(false)
  const layoutRef = useRef<HTMLDivElement>(null)
  const panelGroupRef = useRef<ImperativePanelGroupHandle>(null)
  const isApplyingTocLayoutRef = useRef(false)
  const isUserResizingTocRef = useRef(false)
  const [visibleRange, setVisibleRange] = useState<VisibleLineRange | undefined>()
  const [layoutWidth, setLayoutWidth] = useState(0)
  const [selection, setSelection] = useState<CodeExcerpt[] | null>(null)
  const wikilinks = useMarkdownWikilinks(filePath)
  const viewRefForWikilinks = useRef<ReturnType<typeof useCodeMirror>['view']>(null)

  const applyWikilinkCompletion = useCallback(
    (entry: MarkdownFileEntry) => {
      const currentView = viewRefForWikilinks.current
      const active = wikilinks.completion
      if (!currentView || !active) return
      const target = wikilinks.formatInsertTarget(entry)
      const docLen = currentView.state.doc.length
      const from = Math.max(0, Math.min(active.from, docLen))
      const to = Math.max(from, Math.min(active.to, docLen))
      const trailing = currentView.state.sliceDoc(to, Math.min(docLen, to + 2))
      const replaceTo = trailing === ']]' ? to + 2 : to
      const insert = `[[${target}]]`
      currentView.dispatch({
        changes: { from, to: replaceTo, insert },
        selection: { anchor: from + insert.length }
      })
      wikilinks.closeCompletion()
      currentView.focus()
    },
    [wikilinks]
  )

  const handleWikilinkKeyDown = useCallback(
    (event: KeyboardEvent): boolean => {
      if (!wikilinks.completion) return false
      const count = Math.min(wikilinks.completionItems.length, 30)
      if (event.key === 'Escape') {
        event.preventDefault()
        wikilinks.closeCompletion()
        return true
      }
      if (count === 0) return false
      if (event.key === 'ArrowDown') {
        event.preventDefault()
        wikilinks.setSelectedIndex((idx) => (idx + 1) % count)
        return true
      }
      if (event.key === 'ArrowUp') {
        event.preventDefault()
        wikilinks.setSelectedIndex((idx) => (idx - 1 + count) % count)
        return true
      }
      if (event.key === 'Enter' || event.key === 'Tab') {
        const chosen =
          wikilinks.completionItems[wikilinks.selectedIndex] ?? wikilinks.completionItems[0]
        if (!chosen) return false
        event.preventDefault()
        applyWikilinkCompletion(chosen)
        return true
      }
      return false
    },
    [applyWikilinkCompletion, wikilinks]
  )

  const { isTocHydrated, isTocVisible, tocWidth, setTocWidth } = useTocSettingsStore(
    useShallow((state) => ({
      isTocHydrated: state.isLoaded || state.loadFailed,
      isTocVisible: state.settings.isVisible,
      tocWidth: state.settings.width,
      setTocWidth: state.setWidth
    }))
  )

  const { view, isReady, setContent, flushPendingContent, scrollToLine, restoreViewState } =
    useCodeMirror(containerRef, {
      filePath,
      content,
      language,
      readOnly,
      onChange,
      onCursorChange,
      onScrollChange,
      onVisibleRangeChange: setVisibleRange,
      onSelectionChange: (state) => {
        const excerpts = selectedCode(state)
        setSelection(excerpts.length ? excerpts : null)
        if (language === 'markdown' && !readOnly && state.selection.main.empty) {
          const head = state.selection.main.head
          const line = state.doc.lineAt(head)
          const before = line.text.slice(0, head - line.from)
          const match = findActiveWikilinkQuery(before)
          if (match) {
            const coords = viewRefForWikilinks.current?.coordsAtPos(head)
            wikilinks.openCompletion({
              query: match.query,
              from: line.from + match.startOffset,
              to: head,
              anchor: {
                left: coords?.left ?? 120,
                top: coords?.bottom ?? 120
              }
            })
            return
          }
        }
        wikilinks.closeCompletion()
      },
      onWikilinkClick: (event) => {
        void wikilinks.handleOpenWikilink(event.link, {
          left: event.clientX,
          top: event.clientY
        })
      },
      onWikilinkKeyDown: handleWikilinkKeyDown,
      gitDiff
    })
  viewRefForWikilinks.current = view

  const goToDefinition = useEditorLsp(view, filePath, readOnly)
  const getPanelWidth = useCallback((): number => {
    return layoutWidth || layoutRef.current?.clientWidth || 1000
  }, [layoutWidth])

  const getTocPanelSizePercent = useCallback((): number => {
    const panelWidth = getPanelWidth()
    const { minPercent, maxPercent } = getTocPercentBounds(panelWidth)
    const widthRatio = panelWidth > 0 ? tocWidth / panelWidth : 0

    return Math.min(maxPercent, Math.max(minPercent, widthRatio * 100))
  }, [getPanelWidth, tocWidth])

  const tocPanelBounds = useMemo(() => getTocPercentBounds(getPanelWidth()), [getPanelWidth])
  const tocPanelDefaultSize = useMemo(() => getTocPanelSizePercent(), [getTocPanelSizePercent])
  // On a narrow (≤767px) mobile viewport the side-by-side TOC panel squeezes the
  // editor (TOC_MIN_WIDTH=150 leaves ~225px on a 375px phone). Hide it on mobile
  // so the editor gets the full width; desktop keeps the TOC unchanged.
  const isMobileWebShell = useMobileWebShell()
  const canRenderToc = !isMobileWebShell && isTocHydrated && isTocVisible && language === 'markdown'

  const handleTocResize = useCallback<PanelOnResize>(
    (size, prevSize): void => {
      if (
        !isUserResizingTocRef.current ||
        isApplyingTocLayoutRef.current ||
        prevSize === undefined
      ) {
        return
      }

      const panelWidth = getPanelWidth()
      const { minPercent, maxPercent } = getTocPercentBounds(panelWidth)
      const clampedSize = Math.min(maxPercent, Math.max(minPercent, size))
      const nextPixels = Math.round((clampedSize / 100) * panelWidth)

      if (prevSize !== size && nextPixels !== tocWidth) {
        setTocWidth(nextPixels)
      }
    },
    [getPanelWidth, setTocWidth, tocWidth]
  )

  useEffect(() => {
    registerEditorContentFlusher(filePath, flushPendingContent)
    return () => unregisterEditorContentFlusher(filePath)
  }, [filePath, flushPendingContent])

  // Update content when it changes from external source (file reload)
  const prevContentRef = useRef(content)
  useEffect(() => {
    if (content !== prevContentRef.current) {
      setContent(content)
      prevContentRef.current = content
    }
  }, [content, setContent])

  // biome-ignore lint/correctness/useExhaustiveDependencies: filePath intentionally retriggers the effect
  useEffect(() => {
    lastAppliedLineRef.current = null
    pendingRevealLineRef.current = null
    pendingRevealTermRef.current = undefined
    hasRestoredViewStateRef.current = false
  }, [filePath])

  useEffect(() => {
    const element = layoutRef.current
    if (!element) {
      return
    }

    const updateLayoutWidth = (): void => {
      setLayoutWidth(element.clientWidth)
    }

    updateLayoutWidth()

    const observer = new ResizeObserver(() => {
      updateLayoutWidth()
    })

    observer.observe(element)

    return () => observer.disconnect()
  }, [])

  // Focus when becoming visible
  useEffect(() => {
    if (isVisible && view) {
      view.focus()
    }
  }, [isVisible, view])

  useEffect(() => {
    if (hasRestoredViewStateRef.current) {
      return
    }

    const initialLine = initialCursorPosition?.line
    const initialCol = initialCursorPosition?.col ?? 1

    if (!initialLine) {
      return
    }

    // Intentionally wait until the editor is visible before restoring view state.
    // Hidden mounts don't have stable layout metrics yet; restoring too early can
    // misplace cursor/scroll. Keep `isVisible` in dependencies to retry when shown.
    if (!view || !isVisible) {
      return
    }

    restoreViewState(initialLine, initialCol, initialScrollTop)
    hasRestoredViewStateRef.current = true
    lastAppliedLineRef.current = initialLine
  }, [initialCursorPosition, initialScrollTop, isVisible, restoreViewState, view])

  useEffect(() => {
    const reveal = ({ lineNumber, searchTerm, character }: EditorRevealLineDetail) => {
      if (character === undefined) scrollToLine(lineNumber, searchTerm)
      else scrollToLine(lineNumber, undefined, character)
    }
    const pending = (window as unknown as PendingRevealLineWindow)[PENDING_REVEAL_LINE_GLOBAL]

    if (pending && pending.filePath === filePath && isVisible && view) {
      reveal(pending)
      lastAppliedLineRef.current = pending.lineNumber
      pendingRevealLineRef.current = null
      pendingRevealTermRef.current = undefined
      ;(window as unknown as PendingRevealLineWindow)[PENDING_REVEAL_LINE_GLOBAL] = undefined
    }

    const handler = (event: Event): void => {
      const customEvent = event as CustomEvent<EditorRevealLineDetail>
      if (!customEvent.detail) return
      if (customEvent.detail.filePath !== filePath) return

      if (!isVisible || !view) {
        pendingRevealLineRef.current = customEvent.detail.lineNumber
        pendingRevealTermRef.current = customEvent.detail.searchTerm
        return
      }

      reveal(customEvent.detail)
      if (customEvent.detail === pending || customEvent.detail.character !== undefined) {
        ;(window as PendingRevealLineWindow)[PENDING_REVEAL_LINE_GLOBAL] = undefined
      }
      lastAppliedLineRef.current = customEvent.detail.lineNumber
      pendingRevealLineRef.current = null
      pendingRevealTermRef.current = undefined
    }

    window.addEventListener(EDITOR_REVEAL_LINE_EVENT, handler)
    return () => window.removeEventListener(EDITOR_REVEAL_LINE_EVENT, handler)
  }, [filePath, isVisible, scrollToLine, view])

  useEffect(() => {
    if (!isVisible || !view || pendingRevealLineRef.current == null) {
      return
    }

    scrollToLine(pendingRevealLineRef.current, pendingRevealTermRef.current)
    lastAppliedLineRef.current = pendingRevealLineRef.current
    pendingRevealLineRef.current = null
    pendingRevealTermRef.current = undefined
  }, [isVisible, scrollToLine, view])

  useEffect(() => {
    if (!canRenderToc) {
      return
    }

    const group = panelGroupRef.current
    if (!group) {
      return
    }

    const tocSize = getTocPanelSizePercent()
    const currentTocSize = group.getLayout()[1]

    if (currentTocSize !== undefined && Math.abs(currentTocSize - tocSize) < 0.5) {
      return
    }

    // setLayout synchronously fires onResize; applying saved widths is not a user resize.
    isApplyingTocLayoutRef.current = true
    try {
      group.setLayout([100 - tocSize, tocSize])
    } finally {
      isApplyingTocLayoutRef.current = false
    }
  }, [canRenderToc, getTocPanelSizePercent])

  return (
    <div
      className={
        isVisible
          ? 'h-full w-full'
          : 'absolute inset-0 invisible pointer-events-none overflow-hidden'
      }
    >
      <div ref={layoutRef} className="h-full w-full">
        <ResizablePanelGroup ref={panelGroupRef} direction="horizontal">
          <ResizablePanel defaultSize={canRenderToc ? 100 - tocPanelDefaultSize : 100} minSize={60}>
            <div className="relative h-full w-full">
              <div ref={containerRef} className="w-full h-full overflow-hidden" />
              {isVisible && selection && (
                <div className="absolute bottom-3 right-4 z-10 flex items-center gap-1">
                  {goToDefinition && (
                    <button
                      type="button"
                      onClick={goToDefinition}
                      title="Alt+F12"
                      className="rounded border bg-popover px-2 py-1 text-xs text-popover-foreground"
                    >
                      {t('behavior.goToDefinition')}
                    </button>
                  )}
                  <SelectionDraftMenu filePath={filePath} excerpts={selection} />
                </div>
              )}
              {isVisible && wikilinks.completion && (
                <WikilinkCompletionMenu
                  items={wikilinks.completionItems}
                  allFiles={wikilinks.allFiles}
                  selectedIndex={wikilinks.selectedIndex}
                  anchor={wikilinks.completion.anchor}
                  onSelect={applyWikilinkCompletion}
                  onHover={wikilinks.setSelectedIndex}
                  onClose={wikilinks.closeCompletion}
                />
              )}
              {isVisible && wikilinks.disambiguation && (
                <WikilinkDisambiguationMenu
                  query={wikilinks.disambiguation.query}
                  candidates={wikilinks.disambiguation.candidates}
                  anchor={wikilinks.disambiguation.anchor}
                  onPick={(entry) => void wikilinks.pickDisambiguationCandidate(entry)}
                  onClose={wikilinks.closeDisambiguation}
                />
              )}
              {!isReady && (
                <div
                  role="status"
                  aria-live="polite"
                  className="pointer-events-none absolute inset-0 flex items-center justify-center"
                >
                  <span className="text-sm text-muted-foreground animate-pulse motion-reduce:animate-none">
                    {t('editor.loading')}
                  </span>
                </div>
              )}
            </div>
          </ResizablePanel>

          {canRenderToc && (
            <>
              <ResizableHandle
                onDragging={(dragging) => {
                  isUserResizingTocRef.current = dragging
                }}
                onKeyDownCapture={(event) => {
                  if (['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) {
                    isUserResizingTocRef.current = true
                  }
                }}
                onKeyUpCapture={() => {
                  isUserResizingTocRef.current = false
                }}
                onBlurCapture={() => {
                  isUserResizingTocRef.current = false
                }}
              />
              <ResizablePanel
                defaultSize={tocPanelDefaultSize}
                minSize={tocPanelBounds.minPercent}
                maxSize={tocPanelBounds.maxPercent}
                onResize={handleTocResize}
              >
                <div
                  className="h-full"
                  style={{ minWidth: TOC_MIN_WIDTH, maxWidth: TOC_MAX_WIDTH, width: '100%' }}
                >
                  <TocPanel
                    editorMode="codemirror"
                    codemirror={{
                      content,
                      scrollToLine,
                      visibleRange
                    }}
                  />
                </div>
              </ResizablePanel>
            </>
          )}
        </ResizablePanelGroup>
      </div>
    </div>
  )
}
