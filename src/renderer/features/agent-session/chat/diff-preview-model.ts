import type { DiffContent } from '@/lib/acp-api'
import {
  type GitDiffViewMode,
  type ParsedDiffLine,
  parseUnifiedDiffInline,
  parseUnifiedDiffSplit,
  type SplitDiffRow
} from '@/lib/parse-unified-diff'
import { type DiffLine, diffLineCounts, diffLines } from './tool-call-format'

/** Minimum container width (px) required to render side-by-side diff columns. */
export const CHAT_DIFF_SPLIT_MIN_WIDTH_PX = 560

export interface ChatDiffModel {
  unifiedDiff: string
  inlineLines: ParsedDiffLine[]
  splitRows: SplitDiffRow[]
  added: number
  removed: number
}

function isGapSeparator(line: DiffLine): boolean {
  return (
    line.type === 'context' && line.text === '···' && line.oldLine == null && line.newLine == null
  )
}

/**
 * Convert computed DiffLines into a standard unified diff string (with @@ hunk
 * headers) so chat diffs can reuse `parseUnifiedDiffSplit` / `parseUnifiedDiffInline`
 * directly without duplicating side-by-side pairing logic.
 */
export function buildUnifiedDiffFromDiffLines(lines: DiffLine[]): string {
  if (lines.length === 0) return ''

  const hunks: DiffLine[][] = []
  let current: DiffLine[] = []
  for (const line of lines) {
    if (isGapSeparator(line)) {
      if (current.length > 0) {
        hunks.push(current)
        current = []
      }
      continue
    }
    current.push(line)
  }
  if (current.length > 0) {
    hunks.push(current)
  }

  const out: string[] = []
  for (const hunk of hunks) {
    let oldCount = 0
    let newCount = 0
    let oldStart: number | undefined
    let newStart: number | undefined

    for (const line of hunk) {
      if (line.type === 'context' || line.type === 'removed') {
        oldCount += 1
        if (oldStart === undefined && line.oldLine !== undefined) {
          oldStart = line.oldLine
        }
      }
      if (line.type === 'context' || line.type === 'added') {
        newCount += 1
        if (newStart === undefined && line.newLine !== undefined) {
          newStart = line.newLine
        }
      }
    }

    const resolvedOldStart = oldCount === 0 ? 0 : (oldStart ?? 1)
    const resolvedNewStart = newCount === 0 ? 0 : (newStart ?? 1)
    out.push(`@@ -${resolvedOldStart},${oldCount} +${resolvedNewStart},${newCount} @@`)

    for (const line of hunk) {
      if (line.type === 'removed') {
        out.push(`-${line.text}`)
      } else if (line.type === 'added') {
        out.push(`+${line.text}`)
      } else {
        out.push(` ${line.text}`)
      }
    }
  }

  return out.join('\n')
}

export function buildChatDiffModel(diff: Pick<DiffContent, 'oldText' | 'newText'>): ChatDiffModel {
  const lines = diffLines(diff)
  const { added, removed } = diffLineCounts(diff)
  const unifiedDiff = buildUnifiedDiffFromDiffLines(lines)
  return {
    unifiedDiff,
    inlineLines: parseUnifiedDiffInline(unifiedDiff),
    splitRows: parseUnifiedDiffSplit(unifiedDiff),
    added,
    removed
  }
}

/**
 * Automatically fall back to inline (stacked) diff when the container is too
 * narrow to comfortably display two side-by-side columns.
 */
export function resolveEffectiveDiffViewMode(
  preferred: GitDiffViewMode,
  containerWidth: number | null
): GitDiffViewMode {
  if (preferred === 'inline') return 'inline'
  if (
    containerWidth !== null &&
    containerWidth > 0 &&
    containerWidth < CHAT_DIFF_SPLIT_MIN_WIDTH_PX
  ) {
    return 'inline'
  }
  return 'split'
}
