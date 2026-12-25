import { toast } from 'sonner'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { filesystemApi } from '@/lib/api'
import { editorConflictDiff, mergeEditorText } from '@/lib/editor-merge'
import { requestEditorConflict } from '@/lib/in-app-confirm'
import { useEditorStore } from './editor-store'

vi.mock('@/lib/api', () => ({ filesystemApi: { readFile: vi.fn(), writeFile: vi.fn() } }))
vi.mock('@/lib/log-api', () => ({ logFrontendError: vi.fn() }))
vi.mock('@/lib/in-app-confirm', () => ({ requestEditorConflict: vi.fn() }))
vi.mock('sonner', () => ({ toast: { warning: vi.fn(), success: vi.fn() } }))

describe('line merge', () => {
  it('combines multiple disjoint edits, deletions and insertions', () => {
    expect(mergeEditorText('a\nb\nc\nd', 'A\nb\nc\nD', 'a\nc\nd')).toBe('A\nc\nD')
    expect(mergeEditorText('a\nb', '0\na\nb', 'a\nb\nc')).toBe('0\na\nb\nc')
    expect(mergeEditorText('a\nb', 'A\nb', 'a\nb\n')).toBe('A\nb\n')
  })
  it('rejects concurrent insertions or replacements at the same line', () => {
    expect(mergeEditorText('a', 'm\na', 'd\na')).toBeNull()
    expect(mergeEditorText('a', 'm', 'd')).toBeNull()
    expect(mergeEditorText('a', 'm', 'm')).toBe('m')
    expect(editorConflictDiff('a\nm', 'a\nd')).toBe('@@ 2 @@\n- m\n+ d')
  })
  it('treats a shifted duplicate-line edit as a conflict when it may touch the other side', () => {
    // Deleting the first of two equal lines and editing that same line: the
    // deletion can slide onto the untouched line, so it must not auto-merge.
    expect(mergeEditorText('x\nx\nz', 'x\nz', 'y\nx\nz')).toBeNull()
    // The same deletion reported at its other equivalent position.
    expect(mergeEditorText('x\nx\nz', 'x\nz', 'x\ny\nz')).toBeNull()
    // Editing a line outside every equivalent position still merges.
    expect(mergeEditorText('x\nx\nz', 'x\nz', 'x\nx\nZ')).toBe('x\nZ')
    // A unique insertion between duplicates is unambiguous.
    expect(mergeEditorText('a\na\n', 'a\nn\na\n', 'A\na\n')).toBe('A\nn\na\n')
    // Duplicates at the end of the file slide only as far as the file goes.
    expect(mergeEditorText('z\nx\nx', 'z\nx', 'z\nx\ny')).toBeNull()
    expect(mergeEditorText('z\nx\nx', 'z\nx', 'Z\nx\nx')).toBe('Z\nx')
  })
  it('detects ambiguous repeated blocks and repeated insertions on either side', () => {
    expect(mergeEditorText('a\nb\na\nb\nz', 'a\nb\nz', 'A\nb\na\nb\nz')).toBeNull()
    expect(mergeEditorText('x\nx\nz', 'y\nx\nz', 'x\nx\nx\nz')).toBeNull()
    expect(mergeEditorText('x\nx\nz', 'x\nx\nx\nz', 'x\nx\nZ')).toBe('x\nx\nx\nZ')
  })
})

const path = '/repo/a.ts'
const state = useEditorStore.getState
const file = () => state().openFiles.get(path)
const write = vi.mocked(filesystemApi.writeFile)
const read = vi.mocked(filesystemApi.readFile)
const changed = { success: false, error: 'changed', code: 'FILE_CHANGED' } as const
const data = (content: string) =>
  ({
    success: true,
    data: { content, encoding: 'utf-8', size: content.length, modifiedAt: 0 }
  }) as const
describe('checked editor save', () => {
  beforeEach(async () => {
    vi.clearAllMocks()
    read.mockResolvedValueOnce(data('a\r\nb\r\n')).mockResolvedValue(data('disk\r\nb\r\n'))
    write.mockResolvedValueOnce(changed).mockResolvedValue({ success: true, data: undefined })
    await state().openFile(path)
    state().updateContent(path, 'mine\nb\n')
  })
  afterEach(() => state().clearAllFiles())
  it('merges independent changes then checks the new disk version, retaining CRLF and EOF', async () => {
    read.mockResolvedValueOnce(data('a\r\ndisk\r\n'))
    expect(await state().saveFile(path)).toBe(true)
    const text = 'mine\r\ndisk\r\n'
    expect(write).toHaveBeenLastCalledWith(path, text, 'a\r\ndisk\r\n')
    expect(file()).toMatchObject({ isDirty: false, content: text, originalContent: text })
    expect(toast.success).toHaveBeenCalledOnce()
  })
  it.each(['mine', 'disk'] as const)('resolves explicitly: %s', async (choice) => {
    vi.mocked(requestEditorConflict).mockResolvedValueOnce(choice)
    expect(await state().saveFile(path)).toBe(true)
    expect(write).toHaveBeenLastCalledWith(path, `${choice}\r\nb\r\n`, 'disk\r\nb\r\n')
    expect(file()?.content).toBe(`${choice}\r\nb\r\n`)
  })
  it('does not overwrite a second disk edit after confirmation', async () => {
    vi.mocked(requestEditorConflict).mockResolvedValueOnce('mine')
    write.mockResolvedValueOnce(changed)
    expect(await state().saveFile(path)).toBe(false)
    expect(file()?.isDirty).toBe(true)
  })
  it('pauses auto save without a dialog, even across new edits', async () => {
    expect(await state().saveFile(path, true)).toBe(false)
    state().updateContent(path, 'more')
    expect(await state().saveFile(path, true)).toBe(false)
    expect(write).toHaveBeenCalledOnce()
    expect(toast.warning).toHaveBeenCalledOnce()
    expect(requestEditorConflict).not.toHaveBeenCalled()
  })
  it('retains the draft after unlink/read failure', async () => {
    read.mockResolvedValueOnce({ success: false, error: 'deleted', code: 'READ_ERROR' })
    expect(await state().saveFile(path)).toBe(false)
    expect(write).toHaveBeenCalledOnce()
    expect(file()).toMatchObject({ isDirty: true, content: 'mine\r\nb\r\n' })
  })
  it('puts a deleted file back on an explicit save, never on an auto save', async () => {
    const missing = { success: false, error: 'missing', code: 'FILE_MISSING' } as const
    write.mockReset().mockResolvedValueOnce(missing)
    expect(await state().saveFile(path, true)).toBe(false)
    expect(write).toHaveBeenCalledOnce()
    expect(file()).toMatchObject({ isDirty: true, autoSavePaused: true })

    // The path is still absent when the save rechecks the disk.
    read.mockResolvedValueOnce({ success: false, error: 'deleted', code: 'READ_ERROR' })
    write
      .mockResolvedValueOnce(missing)
      .mockResolvedValueOnce(missing)
      .mockResolvedValue({ success: true, data: undefined })
    expect(await state().saveFile(path)).toBe(true)
    expect(write).toHaveBeenLastCalledWith(path, 'mine\r\nb\r\n')
    expect(file()).toMatchObject({ isDirty: false, autoSavePaused: false })
  })
  it('never treats a read failure alone as permission to restore', async () => {
    const failure = { success: false, error: 'denied', code: 'READ_ERROR' } as const
    write
      .mockReset()
      .mockResolvedValueOnce({ success: false, error: 'missing', code: 'FILE_MISSING' })
      .mockResolvedValueOnce(failure)
    read.mockResolvedValueOnce(failure)
    expect(await state().saveFile(path)).toBe(false)
    expect(write).toHaveBeenLastCalledWith(path, 'a\r\nb\r\n', 'a\r\nb\r\n')
    expect(file()?.isDirty).toBe(true)
  })
  it('handles a recreation after the failed read but before the final check', async () => {
    write
      .mockReset()
      .mockResolvedValueOnce({ success: false, error: 'missing', code: 'FILE_MISSING' })
      .mockResolvedValueOnce(changed)
    read.mockResolvedValueOnce({ success: false, error: 'gone', code: 'READ_ERROR' })
    vi.mocked(requestEditorConflict).mockResolvedValueOnce(null)
    expect(await state().saveFile(path)).toBe(false)
    expect(requestEditorConflict).toHaveBeenCalledWith(path, 'mine\r\nb\r\n', 'disk\r\nb\r\n')
    expect(write.mock.calls.every((call) => call.length === 3)).toBe(true)
  })
  it('stops if the original buffer closed while checking for recreation', async () => {
    const missing = { success: false, error: 'missing', code: 'FILE_MISSING' } as const
    write
      .mockReset()
      .mockResolvedValueOnce(missing)
      .mockImplementationOnce(async () => {
        state().closeFile(path)
        return missing
      })
    read.mockResolvedValueOnce({ success: false, error: 'gone', code: 'READ_ERROR' })
    expect(await state().saveFile(path)).toBe(false)
    expect(write.mock.calls.every((call) => call.length === 3)).toBe(true)
  })
  it('keeps the draft and the recreated file when the conflict is dismissed', async () => {
    const missing = { success: false, error: 'missing', code: 'FILE_MISSING' } as const
    write
      .mockReset()
      .mockResolvedValueOnce(missing)
      .mockResolvedValue({ success: true, data: undefined })
    read.mockResolvedValueOnce(data('recreated\r\nb\r\n'))
    vi.mocked(requestEditorConflict).mockResolvedValueOnce(null)
    expect(await state().saveFile(path)).toBe(false)
    // The recreated file is never the target of an unchecked write.
    expect(write).toHaveBeenCalledOnce()
    expect(requestEditorConflict).toHaveBeenCalledWith(path, 'mine\r\nb\r\n', 'recreated\r\nb\r\n')
    expect(file()).toMatchObject({ isDirty: true, content: 'mine\r\nb\r\n' })
  })
  it('asks before replacing a recreated file, then checks the chosen disk version', async () => {
    const missing = { success: false, error: 'missing', code: 'FILE_MISSING' } as const
    write
      .mockReset()
      .mockResolvedValueOnce(missing)
      .mockResolvedValue({ success: true, data: undefined })
    read.mockResolvedValueOnce(data('recreated\r\nb\r\n'))
    vi.mocked(requestEditorConflict).mockResolvedValueOnce('mine')
    expect(await state().saveFile(path)).toBe(true)
    expect(write).toHaveBeenLastCalledWith(path, 'mine\r\nb\r\n', 'recreated\r\nb\r\n')
  })
  it('restores through a checked write when the recreated file equals the base', async () => {
    const missing = { success: false, error: 'missing', code: 'FILE_MISSING' } as const
    write
      .mockReset()
      .mockResolvedValueOnce(missing)
      .mockResolvedValue({ success: true, data: undefined })
    read.mockResolvedValueOnce(data('a\r\nb\r\n'))
    expect(await state().saveFile(path)).toBe(true)
    expect(write).toHaveBeenLastCalledWith(path, 'mine\r\nb\r\n', 'a\r\nb\r\n')
  })
  it('does not report an auto save as failed when typing continued', async () => {
    write.mockReset().mockImplementationOnce(async () => {
      state().updateContent(path, 'more\nb\n')
      return { success: true, data: undefined }
    })
    expect(await state().saveFile(path, true)).toBe(true)
    expect(file()).toMatchObject({ isDirty: true, content: 'more\r\nb\r\n' })
  })
  it('preserves typing during a merge and refuses save-and-close', async () => {
    read.mockResolvedValueOnce(data('a\r\nnew\r\n'))
    write.mockImplementationOnce(async () => {
      state().updateContent(path, 'more\nb\n')
      return { success: true, data: undefined }
    })
    expect(await state().saveFile(path)).toBe(false)
    expect(file()).toMatchObject({
      content: 'more\r\nnew\r\n',
      isDirty: true,
      originalContent: 'mine\r\nnew\r\n'
    })
  })
})
