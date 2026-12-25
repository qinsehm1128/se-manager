import { CompletionContext } from '@codemirror/autocomplete'
import { diagnosticCount } from '@codemirror/lint'
import { search, searchKeymap } from '@codemirror/search'
import { EditorState } from '@codemirror/state'
import { EditorView, keymap, runScopeHandlers } from '@codemirror/view'
import { vim } from '@replit/codemirror-vim'
import { afterEach, expect, it, vi } from 'vitest'
import type { LspRequest, Revision } from '@/lib/lsp-api'
import {
  bindServer,
  completionResult,
  hoverDom,
  markers,
  position,
  serverLanguage
} from '../codemirror-lsp'

const request = vi.hoisted(() => vi.fn<(req: LspRequest) => Promise<unknown>>())
let notify: (revision: Revision) => void
vi.mock('@/lib/lsp-api', () => ({
  lspApi: {
    request,
    onDiagnostics: (fn: typeof notify) => {
      notify = fn
      return vi.fn()
    }
  }
}))
afterEach(() => {
  vi.resetAllMocks()
  vi.useRealTimers()
})
const scope = { path: '/src/app.tsx', root: '/src', language: 'typescript' }

it('uses UTF-16 positions in both directions and ignores broken markers', () => {
  const state = EditorState.create({ doc: 'start\n中😀ok' })
  expect(serverLanguage(scope.path)).toBe('typescript')
  expect(serverLanguage('x.txt')).toBeUndefined()
  const start = position(state.doc, 9)
  expect(start).toEqual({ line: 1, character: 3 })
  const item = { severity: 1, message: 'bad', range: { start, end: { line: 1, character: 5 } } }
  expect(
    markers(state.doc, [item, { ...item, range: { start, end: { line: 22, character: 2 } } }])
  ).toEqual([{ from: 9, to: 11, message: 'bad', severity: 'error' }])
  expect(
    completionResult(new CompletionContext(state, 11, true), { items: [{ label: 'okay' }] })
  ).toMatchObject({ from: 9, options: [{ label: 'okay' }] })
  expect(completionResult(new CompletionContext(state, 11, true), null)).toBeNull()
})

it('never renders untrusted MarkupContent as HTML', () => {
  const html = '<img src=x onerror=alert(1)>'
  const dom = hoverDom([{ kind: 'markdown', value: html }, 'safe'])
  expect(dom?.textContent).toBe(`${html}\nsafe`)
  expect(dom?.querySelector('img')).toBeNull()
  expect(hoverDom({})).toBeNull()
})

it('syncs unsaved changes, discards stale results, jumps alongside Vim and search, and closes', async () => {
  vi.useFakeTimers()
  let release: (result: string) => void = () => {}
  const target = { path: '/src/b.ts', line: 1, character: 3 }
  const start = { line: 0, character: 0 }
  request.mockImplementation(async (req) => {
    if (req.action === 'hover')
      return new Promise((resolve) => {
        release = resolve
      })
    if (req.action === 'definition') return target
    if (req.action === 'diagnostics')
      return [{ message: 'warning', severity: 2, range: { start, end: { line: 0, character: 1 } } }]
    return true
  })
  const view = new EditorView({
    parent: document.body,
    doc: '中😀',
    extensions: [vim(), search(), keymap.of(searchKeymap)]
  })
  const navigate = vi.fn()
  const binding = bindServer(view, scope, navigate)
  try {
    const editor = request.mock.calls[0][0].editor
    notify({ editor, version: 1 })
    await vi.advanceTimersByTimeAsync(0)
    expect(diagnosticCount(view.state)).toBe(1)
    const stale = binding.query('hover', start)
    view.dispatch({ changes: { from: 3, insert: 'a' } })
    view.dispatch({ changes: { from: 4, insert: 'b' } })
    release('late')
    expect(await stale).toBeNull()
    expect(request).toHaveBeenCalledWith(expect.objectContaining({ action: 'cancel' }))
    await vi.advanceTimersByTimeAsync(181)
    expect(request).toHaveBeenCalledWith(
      expect.objectContaining({ action: 'sync', version: 3, text: '中😀ab' })
    )
    const before = request.mock.calls.length
    notify({ editor, version: 1 })
    expect(request).toHaveBeenCalledTimes(before)
    expect(
      runScopeHandlers(view, new KeyboardEvent('keydown', { key: 'F12', altKey: true }), 'editor')
    ).toBe(true)
    await vi.advanceTimersByTimeAsync(0)
    expect(navigate).toHaveBeenCalledWith(target)
  } finally {
    binding.dispose()
    view.destroy()
  }
  expect(request).toHaveBeenCalledWith(expect.objectContaining({ action: 'close' }))
})
