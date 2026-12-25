import { act, render, waitFor } from '@testing-library/react'
import { useRef } from 'react'
import { describe, expect, it, vi } from 'vitest'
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
})
