import { type RefObject, useEffect, useRef, useState } from 'react'
import { type CodeExcerpt, SelectionDraftMenu } from '@/components/editor/SelectionDraftMenu'

/** Read complete code cells, excluding review notes, gutters and hunk headers.
 * In split view DOM order alternates old/new even within a one-column drag. */
export function selectedDiffLines(root: HTMLElement, selection: Selection | null): CodeExcerpt[] {
  if (
    !selection?.rangeCount ||
    selection.isCollapsed ||
    !root.contains(selection.anchorNode) ||
    !root.contains(selection.focusNode)
  )
    return []
  const range = selection.getRangeAt(0)
  const column = (node: Node) =>
    (node instanceof Element ? node : node.parentElement)?.closest<HTMLElement>('[data-column]')
      ?.dataset.column
  const first = column(range.startContainer)
  const singleColumn = first === column(range.endContainer) ? first : undefined
  const result: CodeExcerpt[] = []
  for (const cell of root.querySelectorAll<HTMLElement>('[data-code-line]')) {
    if (singleColumn && cell.dataset.column !== singleColumn) continue
    if (!range.intersectsNode(cell)) continue
    if (
      cell.contains(range.endContainer) &&
      range.endOffset === 0 &&
      range.endContainer === cell.firstChild
    )
      continue
    const line = Number(cell.dataset.codeLine)
    const text = cell.dataset.blank ? '' : (cell.textContent ?? '')
    const side = cell.dataset.side === 'old' ? 'old' : 'new'
    const last = result.at(-1)
    if (last && last.side === side && last.end + 1 === line) {
      last.end = line
      last.text += `\n${text}`
    } else result.push({ start: line, end: line, text, side })
  }
  return result
}

export function DiffSelectionDraft({
  root,
  filePath,
  cwd
}: {
  root: RefObject<HTMLElement>
  filePath: string
  cwd: string
}): React.JSX.Element | null {
  const [excerpts, setExcerpts] = useState<CodeExcerpt[] | null>(null)
  const open = useRef(false)
  useEffect(() => {
    function update() {
      if (open.current || !root.current) return
      const selected = selectedDiffLines(root.current, window.getSelection())
      setExcerpts(selected.length ? selected : null)
    }
    document.addEventListener('selectionchange', update)
    return () => document.removeEventListener('selectionchange', update)
  }, [root])
  if (!excerpts) return null
  return (
    <div className="sticky top-2 z-10 flex h-0 justify-end pr-3">
      <SelectionDraftMenu
        filePath={filePath}
        cwd={cwd}
        excerpts={excerpts}
        onOpenChange={(next) => {
          open.current = next
          if (!next) setExcerpts(null)
        }}
      />
    </div>
  )
}
