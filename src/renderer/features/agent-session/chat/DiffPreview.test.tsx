import { act, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { DiffPreview } from './DiffPreview'
import {
  buildChatDiffModel,
  CHAT_DIFF_SPLIT_MIN_WIDTH_PX,
  resolveEffectiveDiffViewMode
} from './diff-preview-model'

type ResizeCallback = (entries: Array<{ contentRect: { width: number } }>) => void

class MockResizeObserver {
  static instances: MockResizeObserver[] = []
  callback: ResizeCallback
  observed: Element[] = []

  constructor(callback: ResizeCallback) {
    this.callback = callback
    MockResizeObserver.instances.push(this)
  }

  observe(el: Element): void {
    this.observed.push(el)
  }

  unobserve(): void {}
  disconnect(): void {}

  triggerWidth(width: number): void {
    this.callback([{ contentRect: { width } }])
  }
}

const originalResizeObserver = globalThis.ResizeObserver

describe('diff-preview-model', () => {
  it('builds paired split rows via parseUnifiedDiffSplit', () => {
    const model = buildChatDiffModel({
      oldText: 'const a = 1\nconst b = 2\nconst c = 3\n',
      newText: 'const a = 1\nconst b = 20\nconst c = 3\nconst d = 4\n'
    })

    expect(model.added).toBe(2)
    expect(model.removed).toBe(1)

    const pairedModification = model.splitRows.find(
      (row) => row.left?.kind === 'deletion' && row.right?.kind === 'addition'
    )
    expect(pairedModification?.left?.text).toBe('const b = 2')
    expect(pairedModification?.left?.oldLineNumber).toBe(2)
    expect(pairedModification?.right?.text).toBe('const b = 20')
    expect(pairedModification?.right?.newLineNumber).toBe(2)

    const pureAddition = model.splitRows.find(
      (row) => row.left === null && row.right?.text === 'const d = 4'
    )
    expect(pureAddition?.right?.newLineNumber).toBe(4)
  })

  it('falls back to inline mode when container width is below threshold', () => {
    expect(resolveEffectiveDiffViewMode('split', CHAT_DIFF_SPLIT_MIN_WIDTH_PX - 1)).toBe('inline')
    expect(resolveEffectiveDiffViewMode('split', CHAT_DIFF_SPLIT_MIN_WIDTH_PX)).toBe('split')
    expect(resolveEffectiveDiffViewMode('inline', 900)).toBe('inline')
    expect(resolveEffectiveDiffViewMode('split', null)).toBe('split')
  })
})

describe('DiffPreview', () => {
  beforeEach(() => {
    localStorage.clear()
    MockResizeObserver.instances = []
    globalThis.ResizeObserver = MockResizeObserver as unknown as typeof ResizeObserver
  })

  afterEach(() => {
    globalThis.ResizeObserver = originalResizeObserver
  })

  it('switches between inline and side-by-side split views', () => {
    const { container } = render(
      <DiffPreview
        diff={{
          path: 'src/app.ts',
          oldText: 'alpha\nbeta\n',
          newText: 'alpha\ngamma\n'
        }}
        initialMode="inline"
      />
    )

    const root = container.firstElementChild as HTMLElement
    expect(root).toHaveAttribute('data-diff-mode', 'inline')
    expect(screen.getAllByTestId('diff-inline-row').length).toBeGreaterThan(0)

    const splitBtn = screen.getByRole('button', { name: 'Side-by-side diff' })
    fireEvent.click(splitBtn)

    expect(root).toHaveAttribute('data-diff-mode', 'split')
    expect(screen.getAllByTestId('diff-split-row').length).toBeGreaterThan(0)
    expect(splitBtn).toHaveAttribute('aria-pressed', 'true')
  })

  it('automatically falls back to inline on narrow widths and restores split when widened', () => {
    const { container } = render(
      <DiffPreview
        diff={{
          path: 'src/app.ts',
          oldText: 'old line\n',
          newText: 'new line\n'
        }}
        initialMode="split"
      />
    )

    const root = container.firstElementChild as HTMLElement
    const observer = MockResizeObserver.instances[0]
    expect(observer).toBeDefined()

    act(() => {
      observer.triggerWidth(420)
    })

    expect(root).toHaveAttribute('data-diff-mode', 'inline')
    expect(screen.getByRole('button', { name: 'Side-by-side diff' })).toBeDisabled()
    expect(screen.getAllByTestId('diff-inline-row').length).toBeGreaterThan(0)

    act(() => {
      observer.triggerWidth(720)
    })

    expect(root).toHaveAttribute('data-diff-mode', 'split')
    expect(screen.getByRole('button', { name: 'Side-by-side diff' })).not.toBeDisabled()
    expect(screen.getAllByTestId('diff-split-row').length).toBeGreaterThan(0)
  })

  it('handles empty/unchanged diffs gracefully without crashing', () => {
    render(
      <DiffPreview
        diff={{
          path: 'src/same.ts',
          oldText: 'same\n',
          newText: 'same\n'
        }}
        initialMode="split"
      />
    )

    expect(screen.getByText('No line changes')).toBeInTheDocument()
  })
})
