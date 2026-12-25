import type { IpcResult } from '@shared/types/ipc.types'
import type { JsonValue } from '@shared/types/plugin-web.types'
import { lspApi, type Revision } from '@/lib/lsp-api'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { useProjectStore } from '@/stores/project-store'
import { saveSettings } from './save-settings'

export async function executeLsp(
  op: string,
  params: Record<string, unknown>,
  projectId?: string
): Promise<IpcResult<JsonValue>> {
  const invalid = {
    success: false as const,
    code: 'CAPABILITY_INVALID_PARAMS',
    error: 'Invalid language service request'
  }
  if (op === 'se.lsp.status')
    return { success: true, data: (await lspApi.status()) as unknown as JsonValue }
  if (op === 'se.lsp.configure') {
    if (typeof params.enabled !== 'boolean' || Object.keys(params).length !== 1) return invalid
    useAppSettingsStore.getState().updateSetting('languageServers', params.enabled)
    saveSettings()
    return { success: true, data: params.enabled }
  }
  const { path, language, action, line, character } = params
  if (
    typeof path !== 'string' ||
    typeof language !== 'string' ||
    Object.keys(params).some(
      (key) => !['path', 'language', 'action', 'line', 'character'].includes(key)
    )
  )
    return invalid
  const { boundEditors, checkoutRoot } = await import('@/hooks/use-editor-lsp')
  const editor = boundEditors.get(path)
  const state = useProjectStore.getState()
  const project = state.projects.find((p) => p.id === projectId)
  if (
    !editor ||
    editor.language !== language ||
    !project ||
    project.id !== state.activeProjectId ||
    project.isArchived ||
    checkoutRoot(project, path) !== editor.root ||
    !useAppSettingsStore.getState().settings.languageServers
  ) {
    return { success: false, code: 'CAPABILITY_FORBIDDEN', error: 'Not an active project editor' }
  }
  if (action === 'diagnostics')
    return { success: true, data: editor.binding.read() as unknown as JsonValue }
  if (
    (action !== 'hover' && action !== 'completion' && action !== 'definition') ||
    typeof line !== 'number' ||
    typeof character !== 'number' ||
    ![line, character].every((n) => Number.isSafeInteger(n) && n >= 0 && n < 0x80000000)
  )
    return invalid
  return { success: true, data: await editor.binding.query<JsonValue>(action, { line, character }) }
}

/** Names the file behind a diagnostics notice, only if a plugin could query it. */
export async function diagnosticsFile(
  notice: Revision
): Promise<{ path: string; language: string } | null> {
  const { boundEditors, checkoutRoot } = await import('@/hooks/use-editor-lsp')
  const { projects, activeProjectId } = useProjectStore.getState()
  const project = projects.find((p) => p.id === activeProjectId && !p.isArchived)
  for (const [path, { binding, language, root }] of boundEditors) {
    if (binding.editor === notice.editor)
      return project && checkoutRoot(project, path) === root ? { path, language } : null
  }
  return null
}
