import { defaultKeymap, history, historyKeymap, indentWithTab } from '@codemirror/commands'
import { bracketMatching, foldGutter, indentOnInput } from '@codemirror/language'
import { highlightSelectionMatches, search, searchKeymap } from '@codemirror/search'
import type { Extension } from '@codemirror/state'
import { Compartment, EditorState, Prec } from '@codemirror/state'
import {
  EditorView,
  highlightActiveLine,
  highlightActiveLineGutter,
  keymap,
  lineNumbers
} from '@codemirror/view'
import { getCM, Vim, vim } from '@replit/codemirror-vim'
import { useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { createSeTheme } from '@/components/editor/codemirror-theme'
import { markdownWikilinksExtension, type WikilinkClickEvent } from '@/lib/codemirror-wikilinks'
import { bumpEditorContentRevision, editorContentRevision } from '@/lib/editor-content-flush'
import { requestSaveEditorFile } from '@/lib/editor-save'
import { registerEditorSelectionAdapter } from '@/lib/editor-selection-bridge'
import { buildGitChangeMarkers, gitChangeMarkers, setGitChanges } from '@/lib/git-change-markers'
import {
  COLOR_THEME_CHANGED_EVENT,
  type ColorThemeChangedDetail,
  getColorThemeDefinition,
  getLastAppliedColorThemeId,
  resolveSyntaxColors
} from '@/lib/themes'
import { useAppSettingsStore } from '@/stores/app-settings-store'

// Cache loaded language extensions
const languageCache = new Map<string, Extension>()
const vimSaveHandlers = new WeakMap<object, () => void>()

Vim.defineEx('write', 'w', (cm) => {
  vimSaveHandlers.get(cm as object)?.()
})

async function loadLanguage(lang: string): Promise<Extension | null> {
  if (languageCache.has(lang)) {
    return languageCache.get(lang)!
  }

  let extension: Extension | null = null

  try {
    switch (lang) {
      case 'javascript':
      case 'typescript': {
        const { javascript } = await import('@codemirror/lang-javascript')
        extension = javascript({ typescript: lang === 'typescript', jsx: true })
        break
      }
      case 'json': {
        const { json } = await import('@codemirror/lang-json')
        extension = json()
        break
      }
      case 'css': {
        const { css } = await import('@codemirror/lang-css')
        extension = css()
        break
      }
      case 'html': {
        const { html } = await import('@codemirror/lang-html')
        extension = html()
        break
      }
      case 'markdown': {
        const { markdown } = await import('@codemirror/lang-markdown')
        extension = markdown()
        break
      }
      case 'python': {
        const { python } = await import('@codemirror/lang-python')
        extension = python()
        break
      }
      case 'rust': {
        const { rust } = await import('@codemirror/lang-rust')
        extension = rust()
        break
      }
      case 'yaml': {
        const { yaml } = await import('@codemirror/lang-yaml')
        extension = yaml()
        break
      }
      case 'toml':
        // No built-in CodeMirror TOML support; fall through to plain text
        return null
      default:
        return null
    }
  } catch {
    return null
  }

  if (extension) {
    languageCache.set(lang, extension)
  }
  return extension
}

// Languages worth preloading at app boot to mask first-open dynamic-import
// latency. JavaScript/TypeScript/JSON cover the overwhelming majority of
// files in typical projects; the rest stay lazy. Fire-and-forget — failures
// silently fall back to the lazy path on first use (issue #378).
const PRELOAD_LANGUAGES = ['javascript', 'typescript', 'json'] as const

let preloaded = false

/**
 * Eagerly load the most common CodeMirror language extensions into the shared
 * `languageCache` so the first open of a js/ts/json file doesn't pay the
 * dynamic-import cost. Idempotent; safe to call multiple times.
 */
export function preloadCommonLanguages(): void {
  if (preloaded) return
  preloaded = true
  for (const lang of PRELOAD_LANGUAGES) {
    void loadLanguage(lang)
  }
}

export interface VisibleLineRange {
  startLine: number
  endLine: number
}

interface UseCodeMirrorOptions {
  filePath: string
  content: string
  language: string
  readOnly?: boolean
  onChange: (content: string) => void
  onCursorChange: (line: number, col: number) => void
  onScrollChange: (scrollTop: number) => void
  onVisibleRangeChange?: (range: VisibleLineRange) => void
  onSelectionChange?: (state: EditorState) => void
  onWikilinkClick?: (event: WikilinkClickEvent) => void
  onWikilinkKeyDown?: (event: KeyboardEvent) => boolean
  gitDiff?: string
}

interface UseCodeMirrorResult {
  view: EditorView | null
  /** True once the EditorView has been created and is safe to dispatch to. */
  isReady: boolean
  setContent: (content: string) => void
  flushPendingContent: () => void
  scrollToLine: (lineNumber: number, highlightTerm?: string, column?: number) => void
  restoreViewState: (lineNumber: number, column: number, scrollTop: number) => void
  getVisibleLineRange: () => VisibleLineRange | null
}

/**
 * Teach the app-wide copy / cut / select-all actions to read CodeMirror's own
 * selection instead of the DOM.
 *
 * Registered at module scope so it is installed as soon as this lazily-loaded
 * chunk arrives — before any editor is mounted, and without every hook instance
 * re-registering. `findFromDOM` returns null for anything outside a CodeMirror
 * view, which is what makes the caller fall back to the DOM path for ordinary
 * inputs and page text.
 */
registerEditorSelectionAdapter({
  selectedText: (element) => {
    const view = EditorView.findFromDOM(element)
    if (!view) return null
    const { from, to } = view.state.selection.main
    return from === to ? '' : view.state.sliceDoc(from, to)
  },
  selectAll: (element) => {
    const view = EditorView.findFromDOM(element)
    if (!view) return false
    view.dispatch({ selection: { anchor: 0, head: view.state.doc.length } })
    return true
  },
  deleteSelection: (element) => {
    const view = EditorView.findFromDOM(element)
    if (!view) return false
    const { from, to } = view.state.selection.main
    if (from === to) return false
    view.dispatch({ changes: { from, to, insert: '' }, selection: { anchor: from } })
    return true
  }
})

function getVisibleLineRangeForView(view: EditorView): VisibleLineRange {
  const { from, to } = view.viewport

  return {
    startLine: view.state.doc.lineAt(from).number,
    endLine: view.state.doc.lineAt(to).number
  }
}

export function useCodeMirror(
  containerRef: React.RefObject<HTMLDivElement | null>,
  options: UseCodeMirrorOptions
): UseCodeMirrorResult {
  const viewRef = useRef<EditorView | null>(null)
  const vimMode = useAppSettingsStore((state) => state.settings.vimMode)
  const { t, i18n } = useTranslation('settings')
  const language = i18n.language
  const [viewReady, setViewReady] = useState(false)
  const onChangeRef = useRef(options.onChange)
  const onCursorChangeRef = useRef(options.onCursorChange)
  const onScrollChangeRef = useRef(options.onScrollChange)
  const onVisibleRangeChangeRef = useRef(options.onVisibleRangeChange)
  const selectionRef = useRef(options.onSelectionChange)
  const onWikilinkClickRef = useRef(options.onWikilinkClick)
  const onWikilinkKeyDownRef = useRef(options.onWikilinkKeyDown)
  const contentRef = useRef(options.content)
  const isExternalUpdate = useRef(false)
  const debounceTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const pendingRevisionRef = useRef(0)
  const scrollDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const visibleRangeDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const themeCompartment = useRef(new Compartment())
  const vimCompartment = useRef(new Compartment())
  const phrasesCompartment = useRef(new Compartment())
  const syntaxColorsRef = useRef<ColorThemeChangedDetail['syntax'] | null>(
    resolveSyntaxColors(getColorThemeDefinition(getLastAppliedColorThemeId()))
  )
  const pendingRestoreTokenRef = useRef<symbol | null>(null)
  const filePathRef = useRef(options.filePath)
  const gitDiff = options.gitDiff ?? ''
  const gitDiffRef = useRef(gitDiff)
  const vimModeRef = useRef(vimMode)
  const phrasesRef = useRef<Record<string, string>>({})

  // Keep refs up to date
  filePathRef.current = options.filePath
  onChangeRef.current = options.onChange
  onCursorChangeRef.current = options.onCursorChange
  onScrollChangeRef.current = options.onScrollChange
  onVisibleRangeChangeRef.current = options.onVisibleRangeChange
  selectionRef.current = options.onSelectionChange
  onWikilinkClickRef.current = options.onWikilinkClick
  onWikilinkKeyDownRef.current = options.onWikilinkKeyDown
  contentRef.current = options.content
  gitDiffRef.current = gitDiff
  vimModeRef.current = vimMode
  phrasesRef.current = {
    Find: t('editor.find'),
    Replace: t('editor.replace'),
    next: t('editor.next'),
    previous: t('editor.previous'),
    all: t('editor.selectAllMatches'),
    'match case': t('editor.matchCase'),
    regexp: t('editor.regexp'),
    'by word': t('editor.byWord'),
    replace: t('editor.replace'),
    'replace all': t('editor.replaceAll'),
    close: t('editor.close'),
    'Go to line': t('editor.goToLine'),
    go: t('editor.go'),
    'current match': t('editor.currentMatch'),
    'on line': t('editor.onLine'),
    'replaced match on line $': t('editor.replacedMatchOnLine'),
    'replaced $ matches': t('editor.replacedMatches')
  }

  // Create editor
  useEffect(() => {
    if (!containerRef.current) return

    const isDark = document.documentElement.classList.contains('dark')

    const updateListener = EditorView.updateListener.of((update) => {
      if (update.docChanged && !isExternalUpdate.current) {
        if (debounceTimerRef.current) {
          clearTimeout(debounceTimerRef.current)
        }
        const revision = editorContentRevision(filePathRef.current)
        pendingRevisionRef.current = revision
        debounceTimerRef.current = setTimeout(() => {
          debounceTimerRef.current = null
          // Reject a snapshot the buffer has moved past (a board edit or external reload).
          if (editorContentRevision(filePathRef.current) !== revision) return
          const view = viewRef.current
          if (!view) return
          onChangeRef.current(view.state.doc.toString())
        }, 300)
      }

      if (update.selectionSet || update.docChanged) selectionRef.current?.(update.state)
      if (update.selectionSet) {
        const pos = update.state.selection.main.head
        const line = update.state.doc.lineAt(pos)
        onCursorChangeRef.current(line.number, pos - line.from + 1)
      }
    })

    const scrollListener = EditorView.domEventHandlers({
      scroll: (_event, view) => {
        if (scrollDebounceRef.current) {
          clearTimeout(scrollDebounceRef.current)
        }
        scrollDebounceRef.current = setTimeout(() => {
          onScrollChangeRef.current(view.scrollDOM.scrollTop)
        }, 300)

        if (visibleRangeDebounceRef.current) {
          clearTimeout(visibleRangeDebounceRef.current)
        }
        visibleRangeDebounceRef.current = setTimeout(() => {
          onVisibleRangeChangeRef.current?.(getVisibleLineRangeForView(view))
        }, 100)
        return false
      }
    })

    const extensions: Extension[] = [
      lineNumbers(),
      gitChangeMarkers(),
      highlightActiveLine(),
      highlightActiveLineGutter(),
      bracketMatching(),
      foldGutter(),
      indentOnInput(),
      history(),
      search({ top: true }),
      highlightSelectionMatches(),
      vimCompartment.current.of(vimModeRef.current ? vim() : []),
      phrasesCompartment.current.of(EditorState.phrases.of(phrasesRef.current)),
      Prec.highest(
        keymap.of([
          {
            key: 'Mod-s',
            run: () => {
              void requestSaveEditorFile(filePathRef.current)
              return true
            },
            preventDefault: true
          }
        ])
      ),
      keymap.of([...searchKeymap, ...defaultKeymap, ...historyKeymap, indentWithTab]),
      themeCompartment.current.of(createSeTheme(isDark, syntaxColorsRef.current)),
      updateListener,
      scrollListener,
      EditorView.lineWrapping
    ]

    if (options.language === 'markdown') {
      extensions.push(
        markdownWikilinksExtension((event) => {
          onWikilinkClickRef.current?.(event)
        }),
        Prec.highest(
          EditorView.domEventHandlers({
            keydown: (event) => onWikilinkKeyDownRef.current?.(event) ?? false
          })
        )
      )
    }

    if (options.readOnly) {
      extensions.push(EditorState.readOnly.of(true))
    }

    // Cancellation flag to prevent stale async completions from leaking EditorViews
    let cancelled = false

    // Load language asynchronously
    const initEditor = async (): Promise<void> => {
      const langExtension = await loadLanguage(options.language)
      if (cancelled) return

      if (langExtension) {
        extensions.push(langExtension)
      }

      if (!containerRef.current) return

      const state = EditorState.create({
        doc: contentRef.current,
        extensions
      })

      if (cancelled) return

      const view = new EditorView({
        state,
        parent: containerRef.current
      })

      if (cancelled) {
        view.destroy()
        return
      }

      viewRef.current = view
      if (vimModeRef.current) {
        const cm = getCM(view)
        if (cm)
          vimSaveHandlers.set(cm as object, () => {
            void requestSaveEditorFile(filePathRef.current)
          })
      }
      onVisibleRangeChangeRef.current?.(getVisibleLineRangeForView(view))
      setViewReady(true)
    }

    initEditor()

    return () => {
      cancelled = true
      if (debounceTimerRef.current) {
        clearTimeout(debounceTimerRef.current)
        debounceTimerRef.current = null
        // Flush the pending change so the last edit isn't lost
        if (
          viewRef.current &&
          pendingRevisionRef.current === editorContentRevision(filePathRef.current)
        ) {
          onChangeRef.current(viewRef.current.state.doc.toString())
        }
      }
      if (scrollDebounceRef.current) {
        clearTimeout(scrollDebounceRef.current)
      }
      if (visibleRangeDebounceRef.current) {
        clearTimeout(visibleRangeDebounceRef.current)
      }
      pendingRestoreTokenRef.current = null
      if (viewRef.current) {
        const cm = getCM(viewRef.current)
        if (cm) vimSaveHandlers.delete(cm as object)
        viewRef.current.destroy()
        viewRef.current = null
      }
      setViewReady(false)
    }
  }, [containerRef, options.language, options.readOnly])

  // The translation object is kept in a ref so changing language only
  // reconfigures the panel, without recreating the editor view.
  useEffect(() => {
    void gitDiff
    const view = viewRef.current
    if (!view) return
    view.dispatch({ effects: setGitChanges.of(buildGitChangeMarkers(gitDiffRef.current)) })
  }, [gitDiff])

  useEffect(() => {
    const view = viewRef.current
    if (!view) return
    const previous = getCM(view)
    if (previous) vimSaveHandlers.delete(previous as object)
    // Enabling Vim installs a new CodeMirror adapter synchronously; bind after the dispatch.
    view.dispatch({ effects: vimCompartment.current.reconfigure(vimMode ? vim() : []) })
    if (!vimMode) return
    const cm = getCM(view)
    if (cm)
      vimSaveHandlers.set(cm as object, () => {
        void requestSaveEditorFile(filePathRef.current)
      })
  }, [vimMode])

  useEffect(() => {
    void language
    const view = viewRef.current
    if (!view) return
    view.dispatch({
      effects: phrasesCompartment.current.reconfigure(EditorState.phrases.of(phrasesRef.current))
    })
  }, [language])

  // Watch for dark/light class changes and color theme updates
  useEffect(() => {
    const reconfigureTheme = (syntax?: ColorThemeChangedDetail['syntax'] | null): void => {
      if (syntax !== undefined) {
        syntaxColorsRef.current = syntax
      }

      const view = viewRef.current
      if (!view) return

      const isDarkNow = document.documentElement.classList.contains('dark')
      view.dispatch({
        effects: themeCompartment.current.reconfigure(
          createSeTheme(isDarkNow, syntaxColorsRef.current)
        )
      })
    }

    const observer = new MutationObserver(() => {
      reconfigureTheme()
    })

    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ['class']
    })

    const handleColorThemeChanged = (event: Event): void => {
      const detail = (event as CustomEvent<ColorThemeChangedDetail>).detail
      reconfigureTheme(detail.syntax)
    }

    window.addEventListener(COLOR_THEME_CHANGED_EVENT, handleColorThemeChanged)

    return () => {
      observer.disconnect()
      window.removeEventListener(COLOR_THEME_CHANGED_EVENT, handleColorThemeChanged)
    }
  }, [])

  const flushPendingContent = useCallback((): void => {
    // CodeMirror joins lines with \n: emitting an unedited document would rewrite a CRLF file.
    if (!debounceTimerRef.current) return
    clearTimeout(debounceTimerRef.current)
    debounceTimerRef.current = null
    if (pendingRevisionRef.current !== editorContentRevision(filePathRef.current)) return
    const view = viewRef.current
    if (view) {
      onChangeRef.current(view.state.doc.toString())
    }
  }, [])

  const setContent = useCallback((content: string) => {
    const view = viewRef.current
    if (!view) return

    const currentContent = view.state.doc.toString()
    if (currentContent === content.replace(/\r\n/g, '\n')) return

    // The buffer was replaced from outside this view, so a debounced snapshot here is stale.
    if (debounceTimerRef.current) {
      clearTimeout(debounceTimerRef.current)
      debounceTimerRef.current = null
    }
    bumpEditorContentRevision(filePathRef.current)
    isExternalUpdate.current = true
    view.dispatch({
      changes: { from: 0, to: view.state.doc.length, insert: content }
    })
    isExternalUpdate.current = false
  }, [])

  const scrollToLine = useCallback((lineNumber: number, highlightTerm?: string, column = 1) => {
    const view = viewRef.current
    if (!view) return

    const safeLineNumber = Math.min(Math.max(1, lineNumber), view.state.doc.lines)
    const line = view.state.doc.line(safeLineNumber)

    const lineText = line.text
    const normalizedHighlight = highlightTerm?.trim().toLowerCase()
    const matchIndex = normalizedHighlight
      ? lineText.toLowerCase().indexOf(normalizedHighlight)
      : -1

    const selection =
      matchIndex >= 0 && normalizedHighlight
        ? {
            anchor: line.from + matchIndex,
            head: line.from + matchIndex + normalizedHighlight.length
          }
        : { anchor: Math.min(line.to, line.from + Math.max(0, column - 1)) }

    view.dispatch({
      selection,
      effects: EditorView.scrollIntoView(selection.anchor, {
        y: 'center',
        yMargin: 48
      })
    })

    // Ensure final position after layout/paint in hidden->visible tab transitions.
    requestAnimationFrame(() => {
      const currentView = viewRef.current
      if (!currentView) return
      const lineBlock = currentView.lineBlockAt(line.from)
      const scrollDOM = currentView.scrollDOM
      const viewportHeight = scrollDOM.clientHeight
      const maxScrollTop = Math.max(0, scrollDOM.scrollHeight - viewportHeight)
      const desiredScrollTop = Math.max(
        0,
        Math.min(maxScrollTop, lineBlock.top - viewportHeight / 2)
      )
      onScrollChangeRef.current(desiredScrollTop)
      onVisibleRangeChangeRef.current?.(getVisibleLineRangeForView(currentView))
      currentView.focus()
    })
  }, [])

  const restoreViewState = useCallback((lineNumber: number, column: number, scrollTop: number) => {
    const view = viewRef.current
    if (!view) return
    if (!Number.isFinite(lineNumber) || !Number.isFinite(column)) return

    const safeLineNumber = Math.min(Math.max(1, Math.trunc(lineNumber)), view.state.doc.lines)
    const line = view.state.doc.line(safeLineNumber)
    const safeColumn = Math.max(1, Math.trunc(column))
    const anchor = Math.min(line.to, line.from + safeColumn - 1)
    const restoreToken = Symbol('restore-view-state')
    pendingRestoreTokenRef.current = restoreToken

    view.dispatch({
      selection: { anchor, head: anchor }
    })

    requestAnimationFrame(() => {
      const currentView = viewRef.current
      if (!currentView || pendingRestoreTokenRef.current !== restoreToken) return
      const nextScrollTop = Number.isFinite(scrollTop) ? Math.max(0, scrollTop) : 0
      currentView.scrollDOM.scrollTop = nextScrollTop
      onScrollChangeRef.current(nextScrollTop)
      onVisibleRangeChangeRef.current?.(getVisibleLineRangeForView(currentView))
      currentView.focus()
      pendingRestoreTokenRef.current = null
    })
  }, [])

  const getVisibleLineRange = useCallback((): VisibleLineRange | null => {
    const view = viewRef.current
    if (!view) {
      return null
    }

    return getVisibleLineRangeForView(view)
  }, [])

  return {
    view: viewReady ? viewRef.current : null,
    isReady: viewReady,
    setContent,
    flushPendingContent,
    scrollToLine,
    restoreViewState,
    getVisibleLineRange
  }
}
