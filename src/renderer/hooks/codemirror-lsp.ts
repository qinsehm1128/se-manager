import {
  autocompletion,
  type CompletionContext,
  type CompletionResult
} from '@codemirror/autocomplete'
import { type Diagnostic, lintGutter, setDiagnostics } from '@codemirror/lint'
import { Compartment, Prec, StateEffect, type Text } from '@codemirror/state'
import { EditorView, hoverTooltip, keymap } from '@codemirror/view'
import { type LspRequest, lspApi, type Position } from '@/lib/lsp-api'

export interface Definition extends Position {
  path: string
}
interface Marker {
  range: { start: Position; end: Position }
  message: string
  severity: number
}
interface Item {
  label: string
  detail?: string
  insertText?: string
  insertTextFormat?: number
  textEdit?: { newText: string }
}

const languages: Record<string, string> = {
  ts: 'typescript',
  tsx: 'typescript',
  mts: 'typescript',
  cts: 'typescript',
  js: 'javascript',
  jsx: 'javascript',
  mjs: 'javascript',
  cjs: 'javascript',
  py: 'python',
  rs: 'rust',
  go: 'go',
  css: 'css',
  json: 'json',
  html: 'html',
  htm: 'html'
}

export function serverLanguage(path: string): string | undefined {
  const ext = path.split('.').pop()?.toLowerCase() ?? ''
  return Object.hasOwn(languages, ext) ? languages[ext] : undefined
}

// CodeMirror Text indexes count JS code units, not UTF-8 bytes or code points.
export function position(doc: Text, offset: number): Position {
  const line = doc.lineAt(offset)
  return { line: line.number - 1, character: offset - line.from }
}

function offset(doc: Text, point: Position): number | null {
  if (
    !Number.isInteger(point?.line) ||
    point.line < 0 ||
    point.line >= doc.lines ||
    !Number.isInteger(point.character) ||
    point.character < 0
  )
    return null
  const line = doc.line(point.line + 1)
  return Math.min(line.to, line.from + point.character)
}

export function markers(doc: Text, raw: Marker[]): Diagnostic[] {
  return raw.flatMap((item): Diagnostic[] => {
    if (typeof item?.message !== 'string' || !item.range) return []
    const from = offset(doc, item.range.start)
    const to = offset(doc, item.range.end)
    if (from === null || to === null || to < from) return []
    return [
      {
        from,
        to,
        message: item.message,
        severity:
          item.severity === 1
            ? 'error'
            : item.severity === 2
              ? 'warning'
              : item.severity === 4
                ? 'hint'
                : 'info'
      }
    ]
  })
}

export function hoverDom(contents: unknown): HTMLElement | null {
  const parts = Array.isArray(contents) ? contents : [contents]
  const text = parts
    .map((part) =>
      typeof part === 'string' ? part : typeof part?.value === 'string' ? part.value : ''
    )
    .join('\n')
    .trim()
  if (!text) return null
  const dom = document.createElement('div')
  dom.className =
    'max-h-64 max-w-[min(32rem,85vw)] overflow-auto whitespace-pre-wrap break-words p-2 text-xs'
  // MarkupContent and legacy MarkedString are untrusted. No HTML or rich links.
  dom.textContent = text.slice(0, 16000)
  return dom
}

export function completionResult(
  context: CompletionContext,
  raw: Item[] | { items: Item[] } | null
): CompletionResult | null {
  const items = Array.isArray(raw) ? raw : raw?.items
  if (!Array.isArray(items)) return null
  const word = context.matchBefore(/[\p{L}\p{N}_$]+/u)
  const options = items.slice(0, 300).flatMap((item) => {
    if (typeof item?.label !== 'string') return []
    const replacement = item.textEdit?.newText ?? item.insertText
    return [
      {
        label: item.label,
        detail: typeof item.detail === 'string' ? item.detail : undefined,
        apply:
          item.insertTextFormat !== 2 && typeof replacement === 'string' ? replacement : item.label
      }
    ]
  })
  return options.length ? { from: word?.from ?? context.pos, options } : null
}

export type Query = 'completion' | 'hover' | 'definition'
export interface FileScope {
  root: string
  path: string
  language: string
}

/** One binding per editor, independent of save/debounce and project persistence. */
export function bindServer(
  view: EditorView,
  file: FileScope,
  navigate: (target: Definition) => void
) {
  const compartment = new Compartment()
  const editor = crypto.getRandomValues(new Uint32Array(4)).join('-')
  const active = new Map<Query, number>()
  let version = 1
  let next = 0
  let disposed = false
  let timer: ReturnType<typeof setTimeout> | undefined
  let pull = 0
  const request = <T>(fields: Pick<LspRequest, 'action' | 'position' | 'text' | 'id'>) =>
    lspApi.request<T>({ ...file, editor, version, ...fields })

  function cancel(action: Query) {
    const id = active.get(action)
    if (id === undefined) return
    active.delete(action)
    void request({ action: 'cancel', id })
  }

  async function query<T>(
    action: Query,
    at: Position,
    context?: CompletionContext
  ): Promise<T | null> {
    if (disposed || view.state.doc.length > 524288) return null
    cancel(action)
    const id = ++next
    const revision = version
    active.set(action, id)
    context?.addEventListener(
      'abort',
      () => {
        if (active.get(action) === id) cancel(action)
      },
      { onDocChange: true }
    )
    const result = await request<T>({ action, id, position: at, text: view.state.doc.toString() })
    if (disposed || version !== revision || active.get(action) !== id) return null
    active.delete(action)
    return result
  }

  function goToDefinition() {
    const at = view.state.selection.main.from
    void query<Definition>('definition', position(view.state.doc, at)).then((target) => {
      if (!target || view.state.selection.main.from !== at) return
      if (target.path !== file.path) return navigate(target)
      const anchor = offset(view.state.doc, target)
      if (anchor !== null) view.dispatch({ selection: { anchor }, scrollIntoView: true })
    })
    return true
  }

  let diagnostics: Marker[] = []
  async function readDiagnostics() {
    const token = ++pull
    const revision = version
    const raw = await request<Marker[]>({ action: 'diagnostics' })
    if (disposed || revision !== version || token !== pull || !Array.isArray(raw)) return
    diagnostics = raw
    view.dispatch(setDiagnostics(view.state, markers(view.state.doc, raw)))
  }
  const off = lspApi.onDiagnostics((notice) => {
    if (notice.editor === editor && notice.version === version) void readDiagnostics()
  })
  function sync() {
    if (disposed || view.state.doc.length > 524288) return
    const revision = version
    void request({ action: 'sync', text: view.state.doc.toString() }).then((ok) => {
      // A very fast server may publish before asynchronous event subscription.
      if (ok && revision === version && !disposed && !diagnostics.length) void readDiagnostics()
    })
  }
  view.dispatch({
    effects: StateEffect.appendConfig.of(
      compartment.of([
        lintGutter(),
        EditorView.updateListener.of((update) => {
          if (!update.docChanged) return
          version++
          for (const action of active.keys()) cancel(action)
          diagnostics = []
          queueMicrotask(() => {
            if (!disposed) view.dispatch(setDiagnostics(view.state, []))
          })
          clearTimeout(timer)
          timer = setTimeout(sync, 180)
        }),
        hoverTooltip(async (editorView, pos) => {
          const reply = await query<{ contents: unknown }>(
            'hover',
            position(editorView.state.doc, pos)
          )
          const dom = hoverDom(reply?.contents)
          return dom ? { pos, create: () => ({ dom }) } : null
        }),
        autocompletion({
          override: [
            async (context) => {
              if (!context.explicit && !context.matchBefore(/[\p{L}\p{N}_$.]+/u)) return null
              const reply = await query<Item[] | { items: Item[] }>(
                'completion',
                position(context.state.doc, context.pos),
                context
              )
              return context.aborted ? null : completionResult(context, reply)
            }
          ]
        }),
        Prec.highest(keymap.of([{ key: 'Alt-F12', run: goToDefinition }]))
      ])
    )
  })
  sync()
  return {
    editor,
    goToDefinition,
    query,
    read: () => diagnostics,
    dispose() {
      disposed = true
      clearTimeout(timer)
      off()
      for (const action of active.keys()) cancel(action)
      void request({ action: 'close' })
      if (view.dom.isConnected) {
        view.dispatch(setDiagnostics(view.state, []))
        view.dispatch({ effects: compartment.reconfigure([]) })
      }
    }
  }
}
