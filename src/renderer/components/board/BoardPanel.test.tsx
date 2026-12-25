import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import '@/i18n'

const { readFile } = vi.hoisted(() => ({ readFile: vi.fn() }))
vi.mock('@/lib/api', () => ({
  filesystemApi: { readFile, writeFile: vi.fn(async () => ({ success: true, data: undefined })) }
}))
vi.mock('@/lib/log-api', () => ({ logFrontendError: vi.fn(async () => {}) }))

import { useEditorStore } from '@/stores/editor-store'
import { getAllLeafPanes, useWorkspaceStore } from '@/stores/workspace-store'
import { BoardPanel } from './BoardPanel'

const path = '/repo/TODO.md'
const content = (): string | undefined => useEditorStore.getState().openFiles.get(path)?.content

async function open(text: string): Promise<HTMLElement> {
  readFile.mockResolvedValue({ success: true, data: { content: text, modifiedAt: 1 } })
  render(<BoardPanel filePath={path} isVisible />)
  return screen.findByRole('application', { name: 'Board' })
}

const lane = (name: string): HTMLElement => screen.getByRole('region', { name })
const field = (name: string): HTMLInputElement => screen.getByRole('textbox', { name })

beforeEach(() => {
  useEditorStore.getState().clearAllFiles()
  useWorkspaceStore.getState().resetLayout()
  readFile.mockReset()
})

describe('BoardPanel', () => {
  it('ticks a card into the done lane and undoes it from the keyboard', async () => {
    const text = '## Todo\n- [ ] A\n- [ ] B\n\n## Done\n'
    const board = await open(text)
    fireEvent.click(within(lane('Todo')).getAllByRole('checkbox', { name: 'Mark done' })[0])
    expect(within(lane('Done')).getByText('A')).toBeInTheDocument()
    fireEvent.keyDown(board, { key: 'z', metaKey: true })
    expect(content()).toBe(text)
  })

  it('adds cards one after another and ignores Enter while composing', async () => {
    await open('## Todo\n- [ ] A\n')
    fireEvent.click(within(lane('Todo')).getByRole('button', { name: 'New card' }))
    fireEvent.change(field('New card'), { target: { value: '买' } })
    fireEvent.keyDown(field('New card'), { key: 'Enter', isComposing: true })
    expect(content()).toBe('## Todo\n- [ ] A\n')
    fireEvent.keyDown(field('New card'), { key: 'Enter' })
    fireEvent.change(field('New card'), { target: { value: 'C' } })
    fireEvent.keyDown(field('New card'), { key: 'Enter' })
    fireEvent.keyDown(field('New card'), { key: 'Escape' })
    expect(content()).toBe('## Todo\n- [ ] A\n- [ ] 买\n- [ ] C\n')
    expect(screen.queryByRole('textbox', { name: 'New card' })).toBeNull()
  })

  it('selects, moves, edits and deletes from the keyboard', async () => {
    const board = await open('## Todo\n- [ ] A\n- [ ] B\n\n## Doing\n- [ ] C\n')
    fireEvent.keyDown(board, { key: 'ArrowDown' })
    fireEvent.keyDown(board, { key: 'ArrowRight', altKey: true })
    expect(content()).toBe('## Todo\n- [ ] B\n\n## Doing\n- [ ] A\n- [ ] C\n')
    fireEvent.keyDown(board, { key: 'Enter' })
    fireEvent.change(field('Card title'), { target: { value: 'A1' } })
    fireEvent.keyDown(field('Card title'), { key: 'Enter' })
    expect(content()).toContain('- [ ] A1')
    fireEvent.keyDown(board, { key: 'Backspace' })
    expect(content()).toBe('## Todo\n- [ ] B\n\n## Doing\n- [ ] C\n')
  })

  it('does not delete a card while the filter has the keyboard', async () => {
    const text = '## Todo\n- [ ] A\n- [ ] B\n'
    const board = await open(text)
    fireEvent.keyDown(board, { key: 'ArrowDown' })
    const filter = screen.getByRole('searchbox', { name: 'Filter cards' })
    fireEvent.change(filter, { target: { value: 'b' } })
    fireEvent.keyDown(filter, { key: 'Backspace' })
    expect(content()).toBe(text)
    expect(screen.queryByText('A')).toBeNull()
    expect(screen.getByText('B')).toBeInTheDocument()
  })

  it.each([
    'Delete',
    'Backspace',
    ' ',
    'ArrowRight',
    'ArrowDown'
  ])('ignores %j for a filtered-out selection when focus returns to the board', async (key) => {
    const text = '## Todo\n- [ ] A\n- [ ] B\n\n## Doing\n'
    const board = await open(text)
    fireEvent.click(screen.getByText('A'))
    fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'B' } })
    board.focus()
    fireEvent.keyDown(board, { key, altKey: key.startsWith('Arrow') })
    expect(content()).toBe(text)
    fireEvent.change(screen.getByRole('searchbox'), { target: { value: '' } })
    expect(screen.getByText('A').closest('li')).not.toHaveAttribute('aria-current')
  })

  it('ignores a drop after the dragged card is filtered out', async () => {
    const text = '## Todo\n- [ ] A\n- [ ] B\n\n## Doing\n'
    await open(text)
    fireEvent.dragStart(screen.getByText('A'), { dataTransfer: { setData: vi.fn() } })
    fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'B' } })
    fireEvent.drop(lane('Doing'))
    expect(content()).toBe(text)
  })

  it('disables lane deletion when the lane contains filtered-out cards', async () => {
    await open('## Todo\n- [ ] A\n- [ ] B\n')
    fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'B' } })
    fireEvent.keyDown(screen.getByRole('button', { name: 'Lane actions' }), { key: 'Enter' })
    expect(await screen.findByRole('menuitem', { name: /Delete lane/ })).toHaveAttribute(
      'aria-disabled',
      'true'
    )
  })

  it('edits notes and ticks subtasks without touching the rest', async () => {
    await open('## Todo\n- [ ] A\n  - [ ] sub\n- [ ] B\n')
    fireEvent.click(screen.getByRole('checkbox', { name: 'sub' }))
    expect(content()).toBe('## Todo\n- [ ] A\n  - [x] sub\n- [ ] B\n')
    fireEvent.doubleClick(screen.getByText('B'))
    fireEvent.change(field('Notes'), { target: { value: 'why' } })
    fireEvent.keyDown(field('Notes'), { key: 'Enter', metaKey: true })
    expect(content()).toBe('## Todo\n- [ ] A\n  - [x] sub\n- [ ] B\n  why\n')
  })

  it('offers move and delete in the card menu, for touch screens', async () => {
    await open('## Todo\n- [ ] A\n\n## Doing\n')
    fireEvent.keyDown(screen.getByRole('button', { name: 'Card actions' }), { key: 'Enter' })
    expect(await screen.findByRole('menuitem', { name: 'Move to' })).toBeInTheDocument()
    fireEvent.click(screen.getByRole('menuitem', { name: 'Delete' }))
    expect(content()).not.toContain('- [ ] A')
  })

  it('follows text written elsewhere', async () => {
    await open('## Todo\n- [ ] A\n')
    act(() => useEditorStore.getState().updateContent(path, '## Todo\n- [ ] From agent\n'))
    expect(await screen.findByText('From agent')).toBeInTheDocument()
  })

  it('switches to the Markdown editor', async () => {
    await open('## Todo\n')
    fireEvent.click(screen.getByRole('button', { name: 'Open as Markdown' }))
    const tabs = getAllLeafPanes(useWorkspaceStore.getState().root).flatMap((leaf) => leaf.tabs)
    expect(tabs).toEqual([expect.objectContaining({ type: 'editor', filePath: path })])
  })

  it('shows a read failure and retries', async () => {
    readFile.mockResolvedValueOnce({ success: false, error: 'denied' })
    render(<BoardPanel filePath={path} isVisible />)
    expect(await screen.findByRole('alert')).toHaveTextContent('denied')
    readFile.mockResolvedValue({ success: true, data: { content: '## Todo\n', modifiedAt: 1 } })
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }))
    await waitFor(() => expect(lane('Todo')).toBeInTheDocument())
  })
})
