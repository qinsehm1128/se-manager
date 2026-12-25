import { getCM, Vim } from '@replit/codemirror-vim'
import { act, render, waitFor } from '@testing-library/react'
import { useRef } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { requestSaveEditorFile } from '@/lib/editor-save'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { useCodeMirror } from './use-codemirror'

vi.mock('@/lib/editor-save', () => ({ requestSaveEditorFile: vi.fn() }))

type Editor = ReturnType<typeof useCodeMirror>

function Harness({ onEditor }: { onEditor: (editor: Editor) => void }): React.JSX.Element {
  const ref = useRef<HTMLDivElement>(null)
  onEditor(
    useCodeMirror(ref, {
      filePath: '/repo/TODO.md',
      content: 'hello\n',
      language: '',
      onChange: vi.fn(),
      onCursorChange: vi.fn(),
      onScrollChange: vi.fn()
    })
  )
  return <div ref={ref} />
}

const setVimMode = (enabled: boolean): void => {
  act(() => useAppSettingsStore.getState().updateSetting('vimMode', enabled))
}

describe('useCodeMirror vim :w save', () => {
  afterEach(() => {
    setVimMode(false)
    vi.mocked(requestSaveEditorFile).mockReset()
  })

  it('saves with :w after Vim is turned on for an already-open editor', async () => {
    setVimMode(false)
    let editor!: Editor
    render(<Harness onEditor={(next) => (editor = next)} />)
    await waitFor(() => expect(editor.view).not.toBeNull())

    setVimMode(true)
    await waitFor(() => expect(getCM(editor.view!)).not.toBeNull())
    act(() => Vim.handleEx(getCM(editor.view!)!, 'w'))

    expect(requestSaveEditorFile).toHaveBeenCalledWith('/repo/TODO.md')

    // Turning Vim off and back on rebinds the handler to the new adapter.
    setVimMode(false)
    setVimMode(true)
    await waitFor(() => expect(getCM(editor.view!)).not.toBeNull())
    act(() => Vim.handleEx(getCM(editor.view!)!, 'w'))
    expect(requestSaveEditorFile).toHaveBeenCalledTimes(2)
  })

  it('saves with :w when the editor opens with Vim already on', async () => {
    setVimMode(true)
    let editor!: Editor
    render(<Harness onEditor={(next) => (editor = next)} />)
    await waitFor(() => expect(editor.view).not.toBeNull())
    await waitFor(() => expect(getCM(editor.view!)).not.toBeNull())

    act(() => Vim.handleEx(getCM(editor.view!)!, 'w'))

    expect(requestSaveEditorFile).toHaveBeenCalledWith('/repo/TODO.md')
  })
})
