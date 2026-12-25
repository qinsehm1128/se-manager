import { EditorState } from '@codemirror/state'
import { describe, expect, it } from 'vitest'
import type { Project } from '@/types/project'
import { formatExcerpts, projectExcerptPath, selectedCode } from './SelectionDraftMenu'

describe('agent code excerpts', () => {
  it('handles backwards selections, exclusive line ends and nested fences', () => {
    const state = EditorState.create({ doc: 'a\nb\n````\nd', selection: { anchor: 9, head: 2 } })
    const selected = selectedCode(state)
    expect(selected).toEqual([{ start: 2, end: 3, text: 'b\n````\n' }])
    expect(formatExcerpts('src/a.md', selected)).toBe('src/a.md:2-3\n`````\nb\n````\n`````')
    expect(selectedCode(EditorState.create({ doc: 'nothing selected' }))).toEqual([])
  })
  it('selects the deepest project root and never includes an unrelated absolute path', () => {
    const project = { path: 'C:\\repo', worktrees: [{ path: 'C:\\repo\\trees\\one' }] } as Project
    expect(projectExcerptPath(project, 'C:\\repo\\trees\\one\\code.ts')).toBe('code.ts')
    expect(projectExcerptPath(project, 'src/code.ts', 'C:/repo')).toBe('src/code.ts')
    expect(projectExcerptPath(project, 'C:/repo-other/a')).toBeNull()
    expect(projectExcerptPath(project, '../b', 'C:/repo')).toBeNull()
    expect(projectExcerptPath(undefined, 'file')).toBeNull()
  })
})
