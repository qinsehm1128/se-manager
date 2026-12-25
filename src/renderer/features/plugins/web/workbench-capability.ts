import type { IpcResult } from '@shared/types/ipc.types'
import type { JsonValue } from '@shared/types/plugin-web.types'
import { logFrontendError } from '@/lib/log-api'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import { useEditorStore } from '@/stores/editor-store'
import { useProjectStore } from '@/stores/project-store'
import { saveSettings } from './save-settings'

const CLIPBOARD_KEYS = ['confirmMultilinePaste', 'copyOnSelect', 'allowOsc52'] as const

export const WORKBENCH_OPS: ReadonlySet<string> = new Set([
  'se.editor.quoteSelection',
  'se.settings.terminalClipboard',
  'se.settings.terminalBackground'
])

const fail = (code: string, error: string): IpcResult<never> => ({ success: false, code, error })
const invalid = (): IpcResult<never> => fail('CAPABILITY_INVALID_PARAMS', 'Invalid parameters')

export async function executeWorkbench(
  op: string,
  params: Record<string, unknown>,
  projectId?: string
): Promise<IpcResult<JsonValue>> {
  try {
    if (op === 'se.settings.terminalClipboard') return terminalClipboard(params)
    if (op === 'se.settings.terminalBackground') return await terminalBackground(params)
    return await quoteSelection(params, projectId)
  } catch (error) {
    void logFrontendError({
      level: 'warn',
      source: 'plugin-capability',
      message: `${op} failed`
    })
    return fail('CAPABILITY_EXECUTION_FAILED', error instanceof Error ? error.message : op)
  }
}

function terminalClipboard(params: Record<string, unknown>): IpcResult<JsonValue> {
  const entries = Object.entries(params)
  if (
    entries.some(
      ([key, value]) =>
        !(CLIPBOARD_KEYS as readonly string[]).includes(key) || typeof value !== 'boolean'
    )
  )
    return invalid()
  if (entries.length) {
    useAppSettingsStore.getState().updateSettings(params)
    saveSettings()
  }
  const { settings } = useAppSettingsStore.getState()
  return {
    success: true,
    data: Object.fromEntries(CLIPBOARD_KEYS.map((key) => [key, settings[key]]))
  }
}

/** The image itself never leaves the host: a plugin sees whether one is set. */
async function terminalBackground(params: Record<string, unknown>): Promise<IpcResult<JsonValue>> {
  const { MAX_OPACITY, removeBackground } = await import(
    '@/components/terminal/terminal-background'
  )
  const { opacity, clear } = params
  if (
    Object.keys(params).some((key) => key !== 'opacity' && key !== 'clear') ||
    (clear !== undefined && clear !== true) ||
    (opacity !== undefined &&
      !(typeof opacity === 'number' && opacity >= 0 && opacity <= MAX_OPACITY))
  )
    return invalid()
  if (clear) {
    await removeBackground()
    useAppSettingsStore.getState().updateSetting('terminalBackground', null)
  }
  if (typeof opacity === 'number')
    useAppSettingsStore.getState().updateSetting('terminalBackgroundOpacity', opacity)
  if (clear || opacity !== undefined) saveSettings()
  const { settings } = useAppSettingsStore.getState()
  return {
    success: true,
    data: {
      configured: settings.terminalBackground !== null,
      opacity: settings.terminalBackgroundOpacity
    }
  }
}

/** Quotes lines of an open file into an agent's draft. Nothing is submitted. */
async function quoteSelection(
  params: Record<string, unknown>,
  projectId?: string
): Promise<IpcResult<JsonValue>> {
  const { targetId, path, start, end } = params
  if (
    typeof targetId !== 'string' ||
    typeof path !== 'string' ||
    typeof start !== 'number' ||
    typeof end !== 'number' ||
    !Number.isSafeInteger(start) ||
    !Number.isSafeInteger(end) ||
    start < 1 ||
    end < start
  )
    return invalid()
  const [
    { collectAgentTargets, deliverToAgentTarget },
    { formatExcerpts, projectExcerptPath },
    { useAcpStore },
    { useAgentHookStateStore },
    { useTerminalStore }
  ] = await Promise.all([
    import('@/components/workspace/SendToAgentMenu'),
    import('@/components/editor/SelectionDraftMenu'),
    import('@/features/agent-session/stores/acp-store'),
    import('@/stores/agent-hook-state-store'),
    import('@/stores/terminal-store')
  ])
  const { projects, activeProjectId } = useProjectStore.getState()
  const project = projects.find((p) => p.id === projectId && !p.isArchived)
  const file = useEditorStore.getState().openFiles.get(path)
  const relative = projectExcerptPath(project, path)
  if (!project || project.id !== activeProjectId || !file || !relative)
    return fail('CAPABILITY_FORBIDDEN', 'Not an open file of the active project')
  const lines = file.content.split(/\r?\n/)
  if (end > lines.length) return invalid()
  const acp = useAcpStore.getState()
  const targets = collectAgentTargets({
    sessions: acp.sessions,
    pendingPermissions: acp.pendingPermissions,
    pendingQuestions: acp.pendingQuestions,
    terminals: useTerminalStore.getState().terminals,
    hookStates: useAgentHookStateStore.getState().states,
    projectId: project.id
  })
  const target = [...targets.chats, ...targets.terminals].find(
    (item) => item.id === targetId && item.projectId === project.id
  )
  if (!target) return fail('CAPABILITY_FORBIDDEN', 'No such agent in the active project')
  const text = lines.slice(start - 1, end).join('\n')
  await deliverToAgentTarget(
    target,
    formatExcerpts(relative, [{ start, end, text }]),
    'draft',
    true
  )
  return { success: true, data: { targetId, path: relative, start, end } }
}
