import type { EditorState } from '@codemirror/state'
import { useTranslation } from 'react-i18next'
import { SendToAgentMenu } from '@/components/workspace/SendToAgentMenu'
import { useProjectStore } from '@/stores/project-store'
import type { Project } from '@/types/project'

export interface CodeExcerpt {
  start: number
  end: number
  text: string
  side?: 'old' | 'new'
}

export function selectedCode(state: EditorState): CodeExcerpt[] {
  return state.selection.ranges
    .filter((range) => !range.empty)
    .map(({ from, to }) => ({
      start: state.doc.lineAt(from).number,
      end: state.doc.lineAt(to - 1).number,
      text: state.sliceDoc(from, to)
    }))
}

export function formatExcerpts(path: string, excerpts: CodeExcerpt[]): string {
  return excerpts
    .map(({ start, end, text, side }) => {
      let length = 3
      for (const match of text.matchAll(/`+/g)) length = Math.max(length, match[0].length + 1)
      const fence = '`'.repeat(length)
      return `${path}:${start}-${end}${side ? ` (${side})` : ''}\n${fence}\n${text}${text.endsWith('\n') ? '' : '\n'}${fence}`
    })
    .join('\n\n')
}

function normalize(path: string): string {
  return path.replace(/\\/g, '/').replace(/\/+$/, '')
}

export function projectExcerptPath(
  project: Project | undefined,
  filePath: string,
  cwd?: string
): string | null {
  if (!project) return null
  const roots = [project.path, ...(project.worktrees ?? []).map((tree) => tree.path)]
    .filter((path): path is string => Boolean(path))
    .map(normalize)
    .sort((a, b) => b.length - a.length)
  const path = normalize(filePath)
  const absolute = cwd && !/^(?:[A-Za-z]:)?\//.test(path) ? `${normalize(cwd)}/${path}` : path
  if (absolute.split('/').includes('..') || /[\r\n]/.test(absolute)) return null
  const root = roots.find((root) => absolute.startsWith(`${root}/`))
  return root === undefined ? null : absolute.slice(root.length + 1)
}

export function SelectionDraftMenu({
  filePath,
  cwd,
  excerpts,
  onOpenChange
}: {
  filePath: string
  cwd?: string
  excerpts: CodeExcerpt[]
  onOpenChange?: (open: boolean) => void
}): React.JSX.Element {
  const { t } = useTranslation('workspace')
  const project = useProjectStore((s) => s.projects.find((p) => p.id === s.activeProjectId))
  const path = projectExcerptPath(project, filePath, cwd)
  return (
    <SendToAgentMenu
      selectionDraft
      projectId={path ? project?.id : ''}
      label={t('sendToAgent.selectionDraft')}
      onOpenChange={onOpenChange}
      buildPayload={() => (path ? formatExcerpts(path, excerpts) : '')}
      variant="secondary"
      className="shadow-md"
    />
  )
}
