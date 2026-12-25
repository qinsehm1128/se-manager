import type { Extension } from '@codemirror/state'
import {
  Decoration,
  type DecorationSet,
  EditorView,
  ViewPlugin,
  type ViewUpdate
} from '@codemirror/view'
import { findWikilinkAtOffset, findWikilinksInText, type ParsedWikilink } from './markdown-wikilink'

export interface WikilinkClickEvent {
  link: ParsedWikilink
  clientX: number
  clientY: number
}

function buildWikilinkDecorations(view: EditorView): DecorationSet {
  const text = view.state.doc.toString()
  const links = findWikilinksInText(text)
  if (links.length === 0) return Decoration.none

  return Decoration.set(
    links.map((link) =>
      Decoration.mark({
        class: 'cm-wikilink',
        attributes: {
          'data-wikilink': link.raw,
          title: link.target
        }
      }).range(link.from, link.to)
    ),
    true
  )
}

const wikilinkTheme = EditorView.baseTheme({
  '.cm-wikilink': {
    color: 'hsl(var(--primary))',
    textDecoration: 'underline',
    textDecorationStyle: 'dotted',
    textUnderlineOffset: '2px',
    cursor: 'pointer'
  },
  '.cm-wikilink:hover': {
    textDecorationStyle: 'solid'
  }
})

/**
 * Purely visual decoration + click navigation for `[[...]]` Markdown wikilinks
 * in CodeMirror. Never mutates document content.
 */
export function markdownWikilinksExtension(
  onOpenLink: (event: WikilinkClickEvent) => void
): Extension {
  const plugin = ViewPlugin.fromClass(
    class {
      decorations: DecorationSet

      constructor(view: EditorView) {
        this.decorations = buildWikilinkDecorations(view)
      }

      update(update: ViewUpdate): void {
        if (update.docChanged) {
          this.decorations = buildWikilinkDecorations(update.view)
        }
      }
    },
    {
      decorations: (value) => value.decorations
    }
  )

  const clickHandler = EditorView.domEventHandlers({
    click: (event, view) => {
      if (event.button !== 0) return false
      // If user dragged a text selection, let them edit/quote instead of navigating.
      if (!view.state.selection.main.empty) return false
      const targetEl =
        event.target instanceof HTMLElement ? event.target.closest('.cm-wikilink') : null
      const pos = view.posAtCoords({ x: event.clientX, y: event.clientY })
      if (pos === null && !targetEl) return false
      const link = pos !== null ? findWikilinkAtOffset(view.state.doc.toString(), pos) : null
      if (!link) return false
      event.preventDefault()
      onOpenLink({ link, clientX: event.clientX, clientY: event.clientY })
      return true
    }
  })

  return [wikilinkTheme, plugin, clickHandler]
}
