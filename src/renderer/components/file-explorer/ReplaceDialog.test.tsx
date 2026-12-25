import type { FileReplacePreview } from '@shared/types/filesystem.types'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import '@/i18n'
import { useEditorStore } from '@/stores/editor-store'
import { ReplaceDialog } from './ReplaceDialog'

const { replacePreview, replaceApply } = vi.hoisted(() => ({
  replacePreview: vi.fn(),
  replaceApply: vi.fn()
}))

vi.mock('@/lib/api', () => ({ filesystemApi: { replacePreview, replaceApply } }))
vi.mock('@/lib/log-api', () => ({ logFrontendError: vi.fn() }))
vi.mock('@/lib/schedule-git-status-refresh', () => ({ scheduleGitStatusRefreshForPath: vi.fn() }))

function preview(): FileReplacePreview {
  const file = (path: string, count: number): FileReplacePreview['files'][number] => ({
    path,
    digest: `digest-${path}`,
    count,
    lines: [{ lineNumber: 7, parts: [{ text: 'old', replacement: 'new' }, { text: ' tail' }] }],
    hiddenLines: 0
  })
  return { root: '/root', files: [file('a.ts', 2), file('b.ts', 1)], truncated: false, skipped: 0 }
}

function setup(): { onReplaced: ReturnType<typeof vi.fn>; onClose: ReturnType<typeof vi.fn> } {
  const handlers = { onReplaced: vi.fn(), onClose: vi.fn() }
  render(
    <ReplaceDialog
      roots={[{ name: 'app', path: '/root' }]}
      query="old"
      options={{ wholeWord: true }}
      {...handlers}
    />
  )
  return handlers
}

const typeReplacement = (value: string): void => {
  fireEvent.change(screen.getByRole('textbox', { name: 'Replace with' }), { target: { value } })
}

describe('ReplaceDialog', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    useEditorStore.setState({ openFiles: new Map() })
    replacePreview.mockImplementation(async () => ({ success: true, data: preview() }))
  })

  it('writes only the chosen files with the previewed replacement', async () => {
    replaceApply.mockResolvedValue({
      success: true,
      data: { replaced: [{ path: 'a.ts', count: 2 }], failed: [] }
    })
    const { onReplaced, onClose } = setup()
    typeReplacement('new')
    await screen.findByText('b.ts')
    expect(replacePreview).toHaveBeenLastCalledWith(
      expect.objectContaining({ query: 'old', replacement: 'new', options: { wholeWord: true } })
    )
    expect(replaceApply).not.toHaveBeenCalled()

    fireEvent.click(screen.getByRole('checkbox', { name: /b\.ts/ }))
    fireEvent.click(screen.getByRole('button', { name: 'Replace 2 matches' }))
    await waitFor(() => expect(onClose).toHaveBeenCalled())
    expect(replaceApply).toHaveBeenCalledWith(
      expect.objectContaining({
        replacement: 'new',
        files: [{ path: 'a.ts', digest: 'digest-a.ts' }]
      })
    )
    expect(onReplaced).toHaveBeenCalledTimes(1)
  })

  it('cannot write while the preview is behind the typed text', async () => {
    setup()
    const button = await screen.findByRole('button', { name: 'Replace 3 matches' })
    await waitFor(() => expect(button).toBeEnabled())
    typeReplacement('newer')
    expect(button).toBeDisabled()
    await waitFor(() => expect(button).toBeEnabled())
  })

  it('leaves out files with unsaved changes', async () => {
    useEditorStore.setState({
      openFiles: new Map([['/root/a.ts', { isDirty: true }]]) as never
    })
    setup()
    expect(await screen.findByRole('checkbox', { name: /a\.ts/ })).toBeDisabled()
    expect(screen.getByText('Unsaved changes')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Replace 1 match' })).toBeEnabled()
  })

  it('stays open and previews again when a file could not be written', async () => {
    replaceApply.mockResolvedValue({
      success: true,
      data: { replaced: [], failed: [{ path: 'a.ts', code: 'CHANGED', message: 'raw' }] }
    })
    const { onReplaced, onClose } = setup()
    fireEvent.click(await screen.findByRole('button', { name: 'Replace 3 matches' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('a.ts Changed after the preview')
    await waitFor(() => expect(replacePreview).toHaveBeenCalledTimes(2))
    expect(onClose).not.toHaveBeenCalled()
    expect(onReplaced).not.toHaveBeenCalled()
  })

  it('shows why there is no preview', async () => {
    replacePreview.mockResolvedValue({
      success: false,
      code: 'INVALID_REGEX',
      error: 'bad pattern'
    })
    setup()
    expect(await screen.findByRole('alert')).toHaveTextContent('bad pattern')
    expect(screen.getByRole('button', { name: 'Replace 0 matches' })).toBeDisabled()
  })
})
