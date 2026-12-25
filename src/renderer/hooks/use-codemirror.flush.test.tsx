import { act, render, waitFor } from '@testing-library/react'
import { useRef } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { bumpEditorContentRevision } from '@/lib/editor-content-flush'
import { useCodeMirror } from './use-codemirror'

type Editor = ReturnType<typeof useCodeMirror>

function Harness({
  onChange,
  onEditor
}: {
  onChange: (content: string) => void
  onEditor: (editor: Editor) => void
}): React.JSX.Element {
  const ref = useRef<HTMLDivElement>(null)
  onEditor(
    useCodeMirror(ref, {
      filePath: '/repo/TODO.md',
      content: 'a\r\nb\r\n',
      language: '',
      onChange,
      onCursorChange: vi.fn(),
      onScrollChange: vi.fn()
    })
  )
  return <div ref={ref} />
}

describe('useCodeMirror flush', () => {
  it('leaves an unedited CRLF document alone and emits a pending edit once', async () => {
    const onChange = vi.fn()
    let editor!: Editor
    render(<Harness onChange={onChange} onEditor={(next) => (editor = next)} />)

    // The view is created only after its language has loaded.
    await waitFor(() => expect(editor.view).not.toBeNull())

    act(() => editor.flushPendingContent())
    expect(onChange).not.toHaveBeenCalled()

    act(() => editor.view?.dispatch({ changes: { from: 0, insert: 'x' } }))
    act(() => editor.flushPendingContent())
    act(() => editor.flushPendingContent())
    expect(onChange).toHaveBeenCalledTimes(1)
    expect(onChange.mock.calls[0][0]).toMatch(/^xa/)
  })

  it('drops a delayed snapshot after the buffer was replaced externally', async () => {
    const onChange = vi.fn()
    let editor!: Editor
    render(<Harness onChange={onChange} onEditor={(next) => (editor = next)} />)
    await waitFor(() => expect(editor.view).not.toBeNull())
    vi.useFakeTimers()
    try {
      act(() => editor.view?.dispatch({ changes: { from: 0, insert: 'x' } }))
      act(() => editor.setContent('external\n'))
      act(() => vi.advanceTimersByTime(400))
      expect(onChange).not.toHaveBeenCalled()
    } finally {
      vi.useRealTimers()
    }
  })

  it('drops a delayed snapshot after a board write bumps the content revision', async () => {
    const onChange = vi.fn()
    let editor!: Editor
    render(<Harness onChange={onChange} onEditor={(next) => (editor = next)} />)
    await waitFor(() => expect(editor.view).not.toBeNull())
    vi.useFakeTimers()
    try {
      act(() => editor.view?.dispatch({ changes: { from: 0, insert: 'x' } }))
      act(() => bumpEditorContentRevision('/repo/TODO.md'))
      act(() => vi.advanceTimersByTime(400))
      expect(onChange).not.toHaveBeenCalled()
    } finally {
      vi.useRealTimers()
    }
  })

  it('does not re-emit an obsolete view on explicit flush or unmount', async () => {
    const onChange = vi.fn()
    let editor!: Editor
    const { unmount } = render(<Harness onChange={onChange} onEditor={(next) => (editor = next)} />)
    await waitFor(() => expect(editor.view).not.toBeNull())
    act(() => editor.view?.dispatch({ changes: { from: 0, insert: 'x' } }))
    bumpEditorContentRevision('/repo/TODO.md')
    act(() => editor.flushPendingContent())
    act(() => editor.view?.dispatch({ changes: { from: 0, insert: 'y' } }))
    bumpEditorContentRevision('/repo/TODO.md')
    unmount()
    expect(onChange).not.toHaveBeenCalled()
  })

  it('emits the latest document after the debounce when nothing superseded it', async () => {
    const onChange = vi.fn()
    let editor!: Editor
    render(<Harness onChange={onChange} onEditor={(next) => (editor = next)} />)
    await waitFor(() => expect(editor.view).not.toBeNull())
    vi.useFakeTimers()
    try {
      act(() => editor.view?.dispatch({ changes: { from: 0, insert: 'x' } }))
      act(() => vi.advanceTimersByTime(300))
      expect(onChange).toHaveBeenCalledTimes(1)
      expect(onChange.mock.calls[0][0]).toMatch(/^xa/)
    } finally {
      vi.useRealTimers()
    }
  })
})
