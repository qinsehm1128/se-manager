import type { DirectoryEntry } from '@shared/types/filesystem.types'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { useEditorStore } from '@/stores/editor-store'
import { changeFileTreeEntry } from './editor-file-operations'

const { renameFile } = vi.hoisted(() => ({ renameFile: vi.fn() }))
vi.mock('@/lib/api', () => ({
  filesystemApi: {
    renameFile,
    readFile: async () => ({ success: true, data: { content: 'base', modifiedAt: 1 } })
  }
}))

const editor = useEditorStore.getState
const entry = (path: string): DirectoryEntry => ({
  name: path.slice(path.lastIndexOf('/') + 1),
  path,
  type: 'file',
  size: 0,
  modifiedAt: 0,
  extension: null
})

beforeEach(() => {
  renameFile.mockResolvedValue({ success: true })
})
afterEach(() => editor().clearAllFiles())

it('follows a new extension and keeps the draft', async () => {
  await editor().openFile('/repo/a.md')
  editor().updateContent('/repo/a.md', 'draft')
  await changeFileTreeEntry(entry('/repo/a.md'), { renameTo: '/repo/a.ts' })
  expect(editor().openFiles.get('/repo/a.ts')).toMatchObject({
    content: 'draft',
    isDirty: true,
    language: 'typescript',
    viewMode: 'code'
  })
})

it('keeps the chosen view when the kind of file stays the same', async () => {
  await editor().openFile('/repo/a.md')
  editor().setViewMode('/repo/a.md', 'code')
  await changeFileTreeEntry(entry('/repo/a.md'), { renameTo: '/repo/b.md' })
  expect(editor().openFiles.get('/repo/b.md')).toMatchObject({
    language: 'markdown',
    viewMode: 'code'
  })
})

it('leaves the buffer at its path when the rename fails', async () => {
  renameFile.mockResolvedValue({ success: false, error: 'exists' })
  await editor().openFile('/repo/a.md')
  await changeFileTreeEntry(entry('/repo/a.md'), { renameTo: '/repo/a.ts' })
  expect([...editor().openFiles.keys()]).toEqual(['/repo/a.md'])
})
