import { fireEvent, render } from '@testing-library/react'
import type { HTMLAttributes } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { useBlockNote } from '@/hooks/use-blocknote'
import { useMarkdownWikilinks } from '@/hooks/use-markdown-wikilinks'
import { MarkdownEditor } from './MarkdownEditor'

vi.mock('@blocknote/react', () => ({
  BlockNoteViewRaw: () => <div data-testid="blocknote-view" />
}))

vi.mock('@/hooks/use-blocknote', () => ({
  useBlockNote: vi.fn()
}))

vi.mock('@/hooks/use-markdown-wikilinks', () => ({
  useMarkdownWikilinks: vi.fn()
}))

const tocState = vi.hoisted(() => ({
  getLayout: vi.fn(() => [80, 20]),
  setLayout: vi.fn()
}))

vi.mock('@/components/ui/resizable', async () => {
  const React = await import('react')
  return {
    ResizablePanelGroup: React.forwardRef(({ children }: { children: React.ReactNode }, ref) => {
      React.useImperativeHandle(ref, () => ({
        getLayout: tocState.getLayout,
        setLayout: tocState.setLayout
      }))
      return <div>{children}</div>
    }),
    ResizablePanel: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
    ResizableHandle: (props: HTMLAttributes<HTMLDivElement>) => (
      <div {...props} data-testid="toc-resize-handle" />
    )
  }
})

vi.mock('@/stores/toc-settings-store', () => ({
  useTocSettingsStore: (selector: (state: unknown) => unknown) =>
    selector({
      isLoaded: true,
      loadFailed: false,
      settings: { isVisible: false, maxHeadingLevel: 3, width: 280 },
      setWidth: vi.fn()
    })
}))

const completion = {
  query: 'gu',
  from: 0,
  to: 10,
  anchor: { left: 0, top: 0 }
}
const entry = {
  path: '/proj/docs/guide.md',
  relativePath: 'docs/guide.md',
  stem: 'guide',
  relativeNoExt: 'docs/guide',
  dir: 'docs'
}

describe('MarkdownEditor rich-text wikilink completion input method', () => {
  const closeCompletion = vi.fn()
  const setSelectedIndex = vi.fn()
  const insertText = vi.fn(() => ({}))
  const dispatch = vi.fn()
  const focus = vi.fn()
  let editor: Record<string, unknown>

  beforeEach(() => {
    vi.clearAllMocks()
    editor = {
      _tiptapEditor: {
        state: {
          doc: { textBetween: vi.fn(() => ''), content: { size: 20 } },
          tr: { insertText }
        },
        view: { dispatch, focus }
      }
    }
    vi.mocked(useBlockNote).mockReturnValue({
      editor: editor as never,
      replaceContent: vi.fn(),
      flushPendingContent: vi.fn(async () => {}),
      capturePendingContent: vi.fn(async () => null),
      getHeadings: () => [],
      scrollToBlock: vi.fn(),
      subscribeDocumentChange: () => () => {},
      getDocumentVersion: () => 0
    })
    vi.mocked(useMarkdownWikilinks).mockReturnValue({
      allFiles: [entry],
      completion,
      completionItems: [entry],
      selectedIndex: 0,
      disambiguation: null,
      setSelectedIndex,
      closeCompletion,
      openCompletion: vi.fn(),
      closeDisambiguation: vi.fn(),
      formatInsertTarget: () => 'docs/guide',
      handleOpenWikilink: vi.fn(async () => {}),
      pickDisambiguationCandidate: vi.fn(async () => {})
    } as never)
  })

  it.each([
    ['Enter', 'isComposing'],
    ['Tab', 'isComposing'],
    ['ArrowDown', 'isComposing'],
    ['Escape', 'isComposing'],
    ['Enter', 'keyCode']
  ] as const)('does not intercept %s while the input method owns (%s)', (key, mode) => {
    const { getByTestId } = render(
      <MarkdownEditor
        filePath="/proj/docs/index.md"
        content="[[gu]]"
        isVisible
        onChange={vi.fn()}
      />
    )
    const target = getByTestId('blocknote-view')
    const init = mode === 'isComposing' ? { key, isComposing: true } : { key, keyCode: 229 }
    const notCancelled = fireEvent.keyDown(target, init)

    expect(notCancelled).toBe(true)
    expect(dispatch).not.toHaveBeenCalled()
    expect(insertText).not.toHaveBeenCalled()
    expect(closeCompletion).not.toHaveBeenCalled()
    expect(setSelectedIndex).not.toHaveBeenCalled()
  })

  it('still accepts Enter outside input method composition', () => {
    const { getByTestId } = render(
      <MarkdownEditor
        filePath="/proj/docs/index.md"
        content="[[gu]]"
        isVisible
        onChange={vi.fn()}
      />
    )
    const target = getByTestId('blocknote-view')

    const notCancelled = fireEvent.keyDown(target, { key: 'Enter' })

    expect(notCancelled).toBe(false)
    expect(insertText).toHaveBeenCalled()
    expect(dispatch).toHaveBeenCalled()
    expect(closeCompletion).toHaveBeenCalled()
  })
})
