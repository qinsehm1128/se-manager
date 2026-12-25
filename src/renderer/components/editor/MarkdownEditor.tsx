import { BlockNoteViewRaw } from '@blocknote/react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import type { ImperativePanelGroupHandle, PanelOnResize } from 'react-resizable-panels'
import { useShallow } from 'zustand/shallow'
import { FrontmatterProperties } from '@/components/editor/FrontmatterProperties'
import { ResizableHandle, ResizablePanel, ResizablePanelGroup } from '@/components/ui/resizable'
import { useBlockNote } from '@/hooks/use-blocknote'
import { useMarkdownWikilinks } from '@/hooks/use-markdown-wikilinks'
import {
  registerEditorContentFlusher,
  unregisterEditorContentFlusher
} from '@/lib/editor-content-flush'
import {
  EDITOR_REVEAL_LINE_EVENT,
  PENDING_REVEAL_LINE_GLOBAL,
  type PendingRevealLineWindow
} from '@/lib/editor-events'
import {
  composeFullMarkdown,
  type FrontmatterMap,
  splitFrontmatter
} from '@/lib/markdown-frontmatter'
import {
  findActiveWikilinkQuery,
  type MarkdownFileEntry,
  normalizeHeadingForMatch,
  parseWikilinkInner
} from '@/lib/markdown-wikilink'
import { useTocSettingsStore } from '@/stores/toc-settings-store'
import { TOC_MAX_WIDTH, TOC_MIN_WIDTH } from '@/types/settings'
import { TocPanel } from './TocPanel'
import { WikilinkCompletionMenu, WikilinkDisambiguationMenu } from './WikilinkPopover'
import '@blocknote/react/style.css'

interface MarkdownEditorProps {
  filePath: string
  content: string
  isVisible: boolean
  onChange: (content: string) => void
}

function getTocPercentBounds(panelWidth: number): { minPercent: number; maxPercent: number } {
  const minPercent = (TOC_MIN_WIDTH / panelWidth) * 100
  const maxPercent = (TOC_MAX_WIDTH / panelWidth) * 100

  return {
    minPercent,
    maxPercent: Math.max(minPercent, maxPercent)
  }
}

function useIsDark(): boolean {
  const [isDark, setIsDark] = useState(document.documentElement.classList.contains('dark'))

  useEffect(() => {
    const observer = new MutationObserver(() => {
      setIsDark(document.documentElement.classList.contains('dark'))
    })

    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ['class']
    })

    return () => observer.disconnect()
  }, [])

  return isDark
}

export function MarkdownEditor({
  filePath,
  content,
  isVisible,
  onChange
}: MarkdownEditorProps): React.JSX.Element {
  // Count of local emits still awaiting acknowledgment from the content prop sync.
  const pendingLocalEmitsRef = useRef(0)
  const prevContentRef = useRef(content)
  const prevFilePathRef = useRef(filePath)
  // Bumped on external reload / file switch / unmount to cancel in-flight FM emits.
  const contentGenerationRef = useRef(0)

  const initialParsedRef = useRef(splitFrontmatter(content))
  const [hasFrontmatter, setHasFrontmatter] = useState(initialParsedRef.current.hasFrontmatter)
  const [frontmatter, setFrontmatter] = useState<FrontmatterMap>(initialParsedRef.current.data)
  const frontmatterRef = useRef(frontmatter)
  frontmatterRef.current = frontmatter
  const hasFrontmatterRef = useRef(hasFrontmatter)
  hasFrontmatterRef.current = hasFrontmatter
  const bodyRef = useRef(initialParsedRef.current.body)

  const emitFullContent = useCallback(
    (body: string) => {
      bodyRef.current = body
      const full = composeFullMarkdown(hasFrontmatterRef.current, frontmatterRef.current, body)
      // Serialize failure → keep last-good store content (muted).
      if (full === null) return

      pendingLocalEmitsRef.current += 1
      prevContentRef.current = full
      onChange(full)
    },
    [onChange]
  )

  const {
    editor,
    replaceContent,
    flushPendingContent,
    capturePendingContent,
    getHeadings,
    scrollToBlock,
    subscribeDocumentChange,
    getDocumentVersion
  } = useBlockNote({
    filePath,
    initialMarkdown: initialParsedRef.current.body,
    onChange: emitFullContent
  })

  const flushFullContent = useCallback(async (): Promise<void> => {
    // Flush BlockNote body through emitFullContent so the store receives rejoined FM+body.
    await flushPendingContent()
  }, [flushPendingContent])

  useEffect(() => {
    registerEditorContentFlusher(filePath, flushFullContent)
    return () => unregisterEditorContentFlusher(filePath)
  }, [filePath, flushFullContent])

  const applyExternalContent = useCallback(
    (nextContent: string) => {
      contentGenerationRef.current += 1
      pendingLocalEmitsRef.current = 0
      const parsed = splitFrontmatter(nextContent)
      setHasFrontmatter(parsed.hasFrontmatter)
      setFrontmatter(parsed.data)
      frontmatterRef.current = parsed.data
      hasFrontmatterRef.current = parsed.hasFrontmatter
      bodyRef.current = parsed.body
      void replaceContent(parsed.body)
    },
    [replaceContent]
  )

  const handleFrontmatterChange = useCallback(
    (next: FrontmatterMap) => {
      frontmatterRef.current = next
      hasFrontmatterRef.current = true
      setFrontmatter(next)
      setHasFrontmatter(true)

      const generation = contentGenerationRef.current
      void (async () => {
        // Capture latest body without emitting, then emit exactly once with new FM.
        const captured = await capturePendingContent().catch(() => null)
        if (generation !== contentGenerationRef.current) return
        if (captured !== null) {
          bodyRef.current = captured
        }
        emitFullContent(bodyRef.current)
      })()
    },
    [capturePendingContent, emitFullContent]
  )

  useEffect(() => {
    return () => {
      contentGenerationRef.current += 1
    }
  }, [])

  const isDark = useIsDark()
  const wikilinks = useMarkdownWikilinks(filePath)
  const layoutRef = useRef<HTMLDivElement>(null)
  const blockNoteScrollRootRef = useRef<HTMLDivElement>(null)
  const panelGroupRef = useRef<ImperativePanelGroupHandle>(null)
  const isApplyingTocLayoutRef = useRef(false)
  const isUserResizingTocRef = useRef(false)
  const [blockNoteContainer, setBlockNoteContainer] = useState<HTMLDivElement | null>(null)
  const [layoutWidth, setLayoutWidth] = useState(0)
  const { isTocHydrated, isTocVisible, tocWidth, setTocWidth } = useTocSettingsStore(
    useShallow((state) => ({
      isTocHydrated: state.isLoaded || state.loadFailed,
      isTocVisible: state.settings.isVisible,
      tocWidth: state.settings.width,
      setTocWidth: state.setWidth
    }))
  )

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
  const canRenderToc = isTocHydrated && isTocVisible

  const handleTocResize = useCallback<PanelOnResize>(
    (size, prevSize): void => {
      if (!isUserResizingTocRef.current || isApplyingTocLayoutRef.current || prevSize === undefined)
        return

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

  // Sync content only for external changes (e.g., file reload from disk)
  useEffect(() => {
    if (filePath !== prevFilePathRef.current) {
      pendingLocalEmitsRef.current = 0
      prevFilePathRef.current = filePath
      prevContentRef.current = content
      applyExternalContent(content)
      return
    }

    // Verbatim store echo of our emit: content already matches prevContentRef
    // (set in emitFullContent). Still clear pending so a later genuine external
    // update is not consumed as a leftover local emit.
    if (content === prevContentRef.current) {
      pendingLocalEmitsRef.current = 0
      return
    }

    // Distinct content → external. Never burn pending on a mismatch; that used
    // to drop real reloads after a same-content echo left the counter elevated.
    pendingLocalEmitsRef.current = 0
    applyExternalContent(content)
    prevContentRef.current = content
  }, [applyExternalContent, content, filePath])

  useEffect(() => {
    setBlockNoteContainer(blockNoteScrollRootRef.current)
  }, [])

  // Track `[[` wikilink completion in BlockNote rich-text mode.
  useEffect(() => {
    const tiptap = (
      editor as unknown as {
        _tiptapEditor?: {
          state?: {
            selection?: {
              empty: boolean
              $from: {
                pos: number
                parentOffset: number
                parent: {
                  type?: { name?: string }
                  textBetween: (from: number, to: number) => string
                }
                marks: () => Array<{ type?: { name?: string } }>
              }
            }
          }
          view?: { coordsAtPos: (pos: number) => { left: number; bottom: number } }
          on?: (event: string, fn: () => void) => void
          off?: (event: string, fn: () => void) => void
        }
      }
    )._tiptapEditor
    if (!tiptap?.on || !tiptap?.off) return

    const syncWikilinkCompletion = (): void => {
      const selection = tiptap.state?.selection
      if (!selection?.empty) {
        wikilinks.closeCompletion()
        return
      }
      const { $from } = selection
      if ($from.parent.type?.name === 'codeBlock') {
        wikilinks.closeCompletion()
        return
      }
      if ($from.marks().some((mark) => mark.type?.name === 'code')) {
        wikilinks.closeCompletion()
        return
      }
      const before = $from.parent.textBetween(0, $from.parentOffset)
      const match = findActiveWikilinkQuery(before)
      if (!match) {
        wikilinks.closeCompletion()
        return
      }
      const blockStart = $from.pos - $from.parentOffset
      let anchor = { left: 120, top: 120 }
      try {
        const coords = tiptap.view?.coordsAtPos($from.pos)
        if (coords) anchor = { left: coords.left, top: coords.bottom }
      } catch {
        // Fallback coordinates when view layout is unavailable (e.g. jsdom).
      }
      wikilinks.openCompletion({
        query: match.query,
        from: blockStart + match.startOffset,
        to: $from.pos,
        anchor
      })
    }

    tiptap.on('selectionUpdate', syncWikilinkCompletion)
    tiptap.on('update', syncWikilinkCompletion)
    return () => {
      tiptap.off?.('selectionUpdate', syncWikilinkCompletion)
      tiptap.off?.('update', syncWikilinkCompletion)
    }
  }, [editor, wikilinks.closeCompletion, wikilinks.openCompletion])

  const applyRichWikilinkCompletion = useCallback(
    (entry: MarkdownFileEntry) => {
      const active = wikilinks.completion
      const tiptap = (
        editor as unknown as {
          _tiptapEditor?: {
            state?: {
              doc: { textBetween: (from: number, to: number) => string; content: { size: number } }
              tr: { insertText: (text: string, from: number, to: number) => unknown }
            }
            view?: { dispatch: (tr: unknown) => void; focus: () => void }
          }
        }
      )._tiptapEditor
      if (!active || !tiptap?.state || !tiptap.view) return
      const docSize = tiptap.state.doc.content.size
      const from = Math.max(0, Math.min(active.from, docSize))
      const to = Math.max(from, Math.min(active.to, docSize))
      const trailing = tiptap.state.doc.textBetween(to, Math.min(docSize, to + 2))
      const replaceTo = trailing === ']]' ? to + 2 : to
      const insert = `[[${wikilinks.formatInsertTarget(entry)}]]`
      tiptap.view.dispatch(tiptap.state.tr.insertText(insert, from, replaceTo))
      wikilinks.closeCompletion()
      tiptap.view.focus()
    },
    [editor, wikilinks]
  )

  // Scroll to heading block when navigated via `[[name#heading]]`.
  useEffect(() => {
    const scrollToHeadingText = (headingText?: string): boolean => {
      if (!headingText) return false
      const targetNorm = normalizeHeadingForMatch(headingText)
      const matched = getHeadings().find((h) => normalizeHeadingForMatch(h.text) === targetNorm)
      if (!matched?.blockId) return false
      scrollToBlock(matched.blockId)
      return true
    }

    const pending = (window as unknown as PendingRevealLineWindow)[PENDING_REVEAL_LINE_GLOBAL]
    if (pending && pending.filePath === filePath && isVisible && pending.searchTerm) {
      if (scrollToHeadingText(pending.searchTerm)) {
        ;(window as unknown as PendingRevealLineWindow)[PENDING_REVEAL_LINE_GLOBAL] = undefined
      }
    }

    const handler = (event: Event): void => {
      const detail = (event as CustomEvent<{ filePath?: string; searchTerm?: string }>).detail
      if (!detail || detail.filePath !== filePath || !detail.searchTerm || !isVisible) return
      scrollToHeadingText(detail.searchTerm)
    }

    window.addEventListener(EDITOR_REVEAL_LINE_EVENT, handler)
    return () => window.removeEventListener(EDITOR_REVEAL_LINE_EVENT, handler)
  }, [filePath, getHeadings, isVisible, scrollToBlock])

  useEffect(() => {
    const root = blockNoteScrollRootRef.current
    if (!root) return
    const onClick = (event: MouseEvent): void => {
      if (event.button !== 0) return
      const selection = typeof window !== 'undefined' ? window.getSelection() : null
      if (selection && !selection.isCollapsed) return
      const el =
        event.target instanceof HTMLElement
          ? event.target.closest<HTMLElement>('.se-wikilink[data-wikilink]')
          : null
      if (!el) return
      const raw = el.getAttribute('data-wikilink')
      if (!raw?.startsWith('[[') || !raw.endsWith(']]')) return
      const parsed = parseWikilinkInner(raw.slice(2, -2))
      if (!parsed) return
      event.preventDefault()
      void wikilinks.handleOpenWikilink(
        { raw, from: 0, to: raw.length, ...parsed },
        { left: event.clientX, top: event.clientY }
      )
    }
    root.addEventListener('click', onClick)
    return () => root.removeEventListener('click', onClick)
  }, [wikilinks])

  const handleRichWikilinkKeyDownCapture = useCallback(
    (event: React.KeyboardEvent<HTMLDivElement>) => {
      if (event.nativeEvent.isComposing || event.keyCode === 229) return
      if (!wikilinks.completion) return
      const count = Math.min(wikilinks.completionItems.length, 30)
      if (event.key === 'Escape') {
        event.preventDefault()
        event.stopPropagation()
        wikilinks.closeCompletion()
        return
      }
      if (count === 0) return
      if (event.key === 'ArrowDown') {
        event.preventDefault()
        event.stopPropagation()
        wikilinks.setSelectedIndex((idx) => (idx + 1) % count)
        return
      }
      if (event.key === 'ArrowUp') {
        event.preventDefault()
        event.stopPropagation()
        wikilinks.setSelectedIndex((idx) => (idx - 1 + count) % count)
        return
      }
      if (event.key === 'Enter' || event.key === 'Tab') {
        const chosen =
          wikilinks.completionItems[wikilinks.selectedIndex] ?? wikilinks.completionItems[0]
        if (!chosen) return
        event.preventDefault()
        event.stopPropagation()
        applyRichWikilinkCompletion(chosen)
      }
    },
    [applyRichWikilinkCompletion, wikilinks]
  )

  useEffect(() => {
    const element = layoutRef.current
    if (!element) {
      return
    }

    const updateLayoutWidth = (): void => {
      setLayoutWidth(element.clientWidth)
      setBlockNoteContainer(blockNoteScrollRootRef.current)
    }

    updateLayoutWidth()

    const observer = new ResizeObserver(() => {
      updateLayoutWidth()
    })

    observer.observe(element)

    return () => observer.disconnect()
  }, [])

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

    // react-resizable-panels notifies onResize synchronously from setLayout.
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
          ? 'w-full h-full'
          : 'absolute inset-0 invisible pointer-events-none overflow-hidden'
      }
    >
      <div ref={layoutRef} className="h-full w-full">
        <ResizablePanelGroup ref={panelGroupRef} direction="horizontal">
          <ResizablePanel defaultSize={canRenderToc ? 100 - tocPanelDefaultSize : 100} minSize={60}>
            <div
              ref={blockNoteScrollRootRef}
              onKeyDownCapture={handleRichWikilinkKeyDownCapture}
              className="markdown-editor flex h-full flex-col overflow-auto"
            >
              <div className="markdown-editor-document flex min-h-full w-full flex-col">
                {hasFrontmatter && (
                  <FrontmatterProperties data={frontmatter} onChange={handleFrontmatterChange} />
                )}
                <div className="min-h-0 flex-1">
                  <BlockNoteViewRaw
                    editor={editor}
                    theme={isDark ? 'dark' : 'light'}
                    formattingToolbar={false}
                    linkToolbar={false}
                    slashMenu={false}
                    emojiPicker={false}
                    sideMenu={false}
                    filePanel={false}
                    tableHandles={false}
                  />
                </div>
              </div>
              {isVisible && wikilinks.completion && (
                <WikilinkCompletionMenu
                  items={wikilinks.completionItems}
                  allFiles={wikilinks.allFiles}
                  selectedIndex={wikilinks.selectedIndex}
                  anchor={wikilinks.completion.anchor}
                  onSelect={applyRichWikilinkCompletion}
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
                    editorMode="blocknote"
                    blocknote={{
                      getHeadings,
                      scrollToBlock,
                      subscribeDocumentChange,
                      getDocumentVersion
                    }}
                    container={blockNoteContainer}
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
