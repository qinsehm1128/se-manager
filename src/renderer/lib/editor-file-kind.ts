import { getPreviewKind } from '@/lib/file-preview'
import type { EditorFileState, EditorViewMode } from '@/stores/editor-store'

function getExtname(filePath: string): string {
  const name = filePath.split(/[\\/]/).pop() || filePath
  const dotIndex = name.lastIndexOf('.')
  if (dotIndex <= 0) return ''
  return name.slice(dotIndex)
}

export function detectLanguage(filePath: string): string {
  const ext = getExtname(filePath).slice(1).toLowerCase()
  const map: Record<string, string> = {
    ts: 'typescript',
    tsx: 'typescript',
    js: 'javascript',
    jsx: 'javascript',
    json: 'json',
    css: 'css',
    scss: 'css',
    html: 'html',
    htm: 'html',
    md: 'markdown',
    yaml: 'yaml',
    yml: 'yaml',
    xml: 'xml',
    svg: 'xml',
    sh: 'shell',
    bash: 'shell',
    py: 'python',
    rs: 'rust',
    go: 'go',
    toml: 'toml'
  }
  return map[ext] || ''
}

export function getDefaultViewMode(filePath: string): EditorViewMode {
  const ext = getExtname(filePath).slice(1).toLowerCase()
  if (ext === 'md') return 'markdown'
  return getPreviewKind(filePath) ? 'preview' : 'code'
}

/** A renamed file keeps its buffer; what the extension decides follows the new name. */
export function renamedEditorFile(
  file: EditorFileState,
  from: string,
  to: string
): EditorFileState {
  const viewMode = getDefaultViewMode(to)
  const sameKind = viewMode === getDefaultViewMode(from)
  return {
    ...file,
    filePath: to,
    language: detectLanguage(to),
    viewMode: sameKind ? file.viewMode : viewMode
  }
}
