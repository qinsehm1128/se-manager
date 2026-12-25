import type { Extension } from '@codemirror/state'
import { RangeSet, RangeSetBuilder, StateEffect, StateField } from '@codemirror/state'
import { GutterMarker, lineNumberMarkers } from '@codemirror/view'
import { parseUnifiedDiffInline } from '@/lib/parse-unified-diff'

export type GitChangeKind = 'addition' | 'deletion' | 'modification'

class GitChangeMarker extends GutterMarker {
  elementClass: string

  constructor(private readonly kind: GitChangeKind) {
    super()
    this.elementClass = `cm-git-change-${kind}`
  }

  eq(other: GitChangeMarker): boolean {
    return other.kind === this.kind
  }

  toDOM(): HTMLElement {
    const marker = document.createElement('span')
    marker.className = this.elementClass
    marker.setAttribute('aria-hidden', 'true')
    return marker
  }
}

export interface GitChange {
  line: number
  kind: GitChangeKind
}

export const setGitChanges = StateEffect.define<readonly GitChange[]>()

const gitChangeField = StateField.define<RangeSet<GitChangeMarker>>({
  create: () => RangeSet.empty,
  update: (value, transaction) => {
    const effect = transaction.effects.find((candidate) => candidate.is(setGitChanges))
    if (!effect) return value
    const markers = new RangeSetBuilder<GitChangeMarker>()
    for (const change of effect.value) {
      if (change.line < 1 || change.line > transaction.state.doc.lines) continue
      const position = transaction.state.doc.line(change.line).from
      markers.add(position, position, new GitChangeMarker(change.kind))
    }
    return markers.finish()
  },
  provide: (field) => lineNumberMarkers.from(field)
})

export function buildGitChangeMarkers(diff: string): GitChange[] {
  return parseUnifiedDiffInline(diff)
    .filter((line) => line.kind === 'addition' || line.kind === 'deletion')
    .map((line) => ({
      line: Math.max(1, line.newLineNumber ?? line.oldLineNumber ?? 1),
      kind: line.kind === 'addition' ? 'addition' : 'deletion'
    }))
}

export function gitChangeMarkers(): Extension {
  return gitChangeField
}
