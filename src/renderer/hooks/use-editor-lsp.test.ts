import { expect, it } from 'vitest'
import { checkoutRoot } from './use-editor-lsp'

const worktree = { id: 'w', name: 'feat', branch: 'feat', createdAt: '' }
const project = {
  path: '/repo',
  worktrees: [
    { ...worktree, path: '/repo/.se/worktrees/feat' },
    { ...worktree, path: '/elsewhere/feat' }
  ]
}

it('uses the innermost checkout that holds the file', () => {
  expect(checkoutRoot(project, '/repo/src/a.ts')).toBe('/repo')
  expect(checkoutRoot(project, '/repo/.se/worktrees/feat/src/a.ts')).toBe(
    '/repo/.se/worktrees/feat'
  )
  expect(checkoutRoot(project, '/elsewhere/feat/a.ts')).toBe('/elsewhere/feat')
})

it('finds nothing for files outside the project', () => {
  expect(checkoutRoot(project, '/repository/a.ts')).toBeUndefined()
  expect(checkoutRoot(undefined, '/repo/a.ts')).toBeUndefined()
})
