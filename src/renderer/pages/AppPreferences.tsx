import { LEGACY } from '@shared/brand'
import type { DetectedShells } from '@shared/types/ipc.types'
import {
  Activity,
  AlertCircle,
  Bot,
  CheckCircle2,
  Clipboard,
  Download,
  ExternalLink,
  FileText,
  FolderOpen,
  HardDriveDownload,
  Keyboard,
  Monitor,
  Palette,
  RotateCcw,
  Search,
  ShieldCheck,
  Sliders,
  Terminal,
  Webhook,
  X
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useLocation, useNavigate } from 'react-router-dom'
import { ConfirmDialog } from '@/components/ConfirmDialog'
import { KeybindingSchemePicker } from '@/components/KeybindingSchemePicker'
import {
  SHORTCUT_CATEGORIES,
  type ShortcutCategoryId,
  ShortcutRecorder,
  shortcutCategory
} from '@/components/ShortcutRecorder'
import { AcpAgentsSettings } from '@/components/settings/AcpAgentsSettings'
import { AgentChatDisplaySettings } from '@/components/settings/AgentChatDisplaySettings'
import { AgentHookSessionsPanel } from '@/components/settings/AgentHookSessionsPanel'
import { AgentHooksSettings } from '@/components/settings/AgentHooksSettings'
import { AttentionNotificationsSettings } from '@/components/settings/AttentionNotificationsSettings'
import { CliResumeDefaultsSettings } from '@/components/settings/CliResumeDefaultsSettings'
import { CoreRuntimeSettings } from '@/components/settings/CoreRuntimeSettings'
import { DataMigrationSettings } from '@/components/settings/DataMigrationSettings'
import { DesktopCapabilitiesSettings } from '@/components/settings/DesktopCapabilitiesSettings'
import { LanguageServers } from '@/components/settings/LanguageServers'
import { MacosPermissionsSettings } from '@/components/settings/MacosPermissionsSettings'
import { OpenInAndLinksSettings } from '@/components/settings/OpenInAndLinksSettings'
import { RemoteAccessCenter } from '@/components/settings/RemoteAccessCenter'
import { SettingsGroup, SettingsRow } from '@/components/settings/SettingsGroup'
import {
  type SettingsCategory,
  SettingsLayout,
  SettingsSection
} from '@/components/settings/SettingsLayout'
import { TerminalBackgroundSettings } from '@/components/settings/TerminalBackgroundSettings'
import { TermulCliInstall } from '@/components/settings/TermulCliInstall'
import { ThemeLibrary } from '@/components/settings/ThemeLibrary'
import { UpdateComponentDiff } from '@/components/settings/UpdateComponentDiff'
import { WorkspaceOpsSettings } from '@/components/settings/WorkspaceOpsSettings'
import { Switch } from '@/components/ui/switch'
import { useResetAppSettings, useUpdateAppSetting } from '@/hooks/use-app-settings'
import {
  useResetAllShortcuts,
  useResetShortcut,
  useUpdateShortcut
} from '@/hooks/use-keyboard-shortcuts'
import { formatDateTime, formatNumber } from '@/i18n/format'
import { acpApi, logApi, shellApi, terminalApi } from '@/lib/api'
import { availableColors, getColorClasses } from '@/lib/colors'
import { scheduleAllDirtyAutoSaves } from '@/lib/editor-auto-save'
import { requestConfirm } from '@/lib/in-app-confirm'
import { logFrontendError } from '@/lib/log-api'
import { isMac } from '@/lib/platform'
import { normalizeRemoteAccessSection } from '@/lib/remote-access-navigation'
import { isSettingsCategoryAvailable } from '@/lib/settings-categories'
import type { SettingsSearchEntry } from '@/lib/settings-search'
import { isTauriContext } from '@/lib/tauri-runtime'
import { hasActiveTerminalSessions } from '@/lib/tauri-safe-update'
import { isAurUpdateMode } from '@/lib/tauri-updater-api'
import {
  buildComponentDiff,
  fetchComponentRuntimeIdentities,
  forcedUpdateCasualties
} from '@/lib/update-component-diff'
import {
  buildUpdateInstallConfirmation,
  getUpdateImpactLines,
  presentPendingUpdate,
  translateUpdateCopy
} from '@/lib/updater-status'
import { cn } from '@/lib/utils'
import { type SystemHotkeyConflict, worktreeOpsApi } from '@/lib/worktree-ops-api'
import {
  useAcpFirstPromptWarmup,
  useAcpPreferLocalNpmInstall,
  useAcpPrewarm,
  useAcpSessionNewTimeout,
  useAcpSessionReopenTimeout,
  useAcpTurnIdleTimeout,
  useAcpTurnTimeout,
  useAppSettingsStore,
  useConfirmTerminalClose,
  useConfirmTerminalTerminate,
  useDefaultProjectColor,
  useDefaultShell,
  useEditorAutoSave,
  useEditorAutoSaveDelayMs,
  useExternalFileDefaultProjectId,
  useExternalFileOpenTarget,
  useFloatingBallGlow,
  useFloatingBallVisible,
  useLogRetentionDays,
  useMaxTerminalsPerProject,
  useOrphanDetectionEnabled,
  useOrphanDetectionTimeout,
  useResumeAgentSessionsOnRestore,
  useShellIntegration,
  useSidebarFontSize,
  useTabBarPosition,
  useTerminalBufferSize,
  useTerminalFileOpenTarget,
  useTerminalFontFamily,
  useTerminalFontSize,
  useTerminalImages,
  useTerminalRenderer,
  useTerminalScreenReaderMode,
  useTerminalSymbolFontFamily,
  useUiContrast,
  useUiLanguage,
  useUiZoomLevel,
  useVimMode
} from '@/stores/app-settings-store'
import {
  detectShortcutConflicts,
  formatKeyForDisplay,
  type PluginShortcutRegistration,
  type ShortcutConflict,
  useKeyboardShortcutsStore
} from '@/stores/keyboard-shortcuts-store'
import { useProjectStore } from '@/stores/project-store'
import { useUpdaterStore } from '@/stores/updater-store'
import type { ProjectColor } from '@/types/project'
import {
  ACP_FIRST_PROMPT_WARMUP_OPTIONS,
  ACP_SESSION_NEW_TIMEOUT_OPTIONS,
  ACP_SESSION_REOPEN_TIMEOUT_OPTIONS,
  ACP_TURN_IDLE_TIMEOUT_OPTIONS,
  ACP_TURN_TIMEOUT_OPTIONS,
  BUFFER_SIZE_OPTIONS,
  DEFAULT_APP_SETTINGS,
  type DocumentOpenTarget,
  EDITOR_AUTO_SAVE_DELAY_OPTIONS,
  FLOATING_BALL_GLOW_MAX,
  FLOATING_BALL_GLOW_MIN,
  FLOATING_BALL_GLOW_STEP,
  FONT_FAMILY_OPTIONS,
  type KeyboardShortcut,
  LOG_RETENTION_OPTIONS,
  MAX_TERMINALS_OPTIONS,
  ORPHAN_TIMEOUT_OPTIONS,
  SIDEBAR_FONT_SIZE_MAX,
  SIDEBAR_FONT_SIZE_MIN,
  SYMBOL_FONT_OPTIONS,
  type TabBarPosition,
  TERMINAL_RENDERER_OPTIONS,
  UI_CONTRAST_MAX,
  UI_CONTRAST_MIN,
  UI_ZOOM_MAX,
  UI_ZOOM_MIN,
  UI_ZOOM_STEP,
  type UiLanguagePreference
} from '@/types/settings'

const EMPTY_PLUGIN_SHORTCUTS: Readonly<Record<string, PluginShortcutRegistration>> = {}
const EMPTY_PLUGIN_CONFLICTS: Readonly<Record<string, ShortcutConflict[]>> = {}

const APP_PREF_CATEGORY_DEFS = [
  {
    id: 'appearance',
    groupKey: 'groups.general',
    labelKey: 'categories.appearance',
    icon: <Palette size={16} />
  },
  {
    id: 'shell',
    groupKey: 'groups.general',
    labelKey: 'categories.shell',
    icon: <Terminal size={16} />
  },
  {
    id: 'behavior',
    groupKey: 'groups.general',
    labelKey: 'categories.behavior',
    icon: <Sliders size={16} />
  },
  {
    id: 'open-in-links',
    groupKey: 'groups.general',
    labelKey: 'categories.openInLinks',
    defaultLabel: 'Open In & Links',
    icon: <ExternalLink size={16} />
  },
  {
    id: 'project-defaults',
    groupKey: 'groups.general',
    labelKey: 'categories.projectDefaults',
    icon: <Monitor size={16} />
  },
  {
    id: 'shortcuts',
    groupKey: 'groups.general',
    labelKey: 'categories.shortcuts',
    icon: <Keyboard size={16} />
  },
  {
    id: 'ai-agents',
    groupKey: 'groups.agents',
    labelKey: 'categories.aiAgents',
    icon: <Bot size={16} />
  },
  {
    id: 'agent-hooks',
    groupKey: 'groups.agents',
    labelKey: 'categories.hooks',
    icon: <Webhook size={16} />
  },
  {
    id: 'workspace-ops',
    groupKey: 'groups.agents',
    labelKey: 'categories.workspaceOps',
    defaultLabel: 'Usage & Ops',
    icon: <Activity size={16} />
  },
  {
    id: 'remote-access',
    groupKey: 'groups.connections',
    labelKey: 'categories.remoteAccess',
    icon: <Monitor size={16} />
  },
  {
    id: 'updates',
    groupKey: 'groups.system',
    labelKey: 'categories.updates',
    icon: <Download size={16} />
  },
  // Desktop-only; same filtering.
  {
    id: 'runtime',
    groupKey: 'groups.system',
    labelKey: 'categories.runtime',
    icon: <Activity size={16} />
  },
  // macOS-only; filtered out of the sidebar and the search index below.
  {
    id: 'privacy',
    groupKey: 'groups.system',
    labelKey: 'categories.privacy',
    icon: <ShieldCheck size={16} />
  },
  // Desktop-only; same filtering.
  {
    id: 'data-migration',
    groupKey: 'groups.system',
    labelKey: 'categories.dataMigration',
    icon: <HardDriveDownload size={16} />
  },
  {
    id: 'diagnostics',
    groupKey: 'groups.system',
    labelKey: 'categories.diagnostics',
    icon: <FileText size={16} />
  },
  {
    id: 'reset',
    groupKey: 'groups.system',
    labelKey: 'categories.reset',
    icon: <RotateCcw size={16} />
  }
] as const

const APP_PREF_SEARCH_DEFS = [
  {
    categoryId: 'appearance',
    labelKey: 'appearance.theme',
    descriptionKey: 'appearance.themeHint',
    keywords: ['color', 'dark', 'light', 'import', 'ghostty', 'alacritty', '主题', '配色']
  },
  {
    categoryId: 'appearance',
    labelKey: 'appearance.fontFamily',
    descriptionKey: 'appearance.fontFamilyHint',
    keywords: ['typeface', 'monospace']
  },
  {
    categoryId: 'appearance',
    labelKey: 'appearance.symbolFont',
    descriptionKey: 'appearance.symbolFontHint',
    keywords: ['nerd font', 'glyph', 'icons', 'symbols']
  },
  {
    categoryId: 'appearance',
    labelKey: 'appearance.fontSizeLabel',
    descriptionKey: 'appearance.fontSizeHint',
    keywords: ['text size', 'zoom']
  },
  {
    categoryId: 'appearance',
    labelKey: 'appearance.uiZoom',
    descriptionKey: 'appearance.zoomHint',
    keywords: ['ui zoom', 'zoom', 'interface scale', 'window zoom', 'magnify']
  },
  {
    categoryId: 'appearance',
    labelKey: 'appearance.sidebarFontSize',
    descriptionKey: 'appearance.sidebarFontSizeHint',
    keywords: ['sidebar', 'file tree', 'project list', 'text size', 'font size']
  },
  {
    categoryId: 'appearance',
    labelKey: 'appearance.uiContrast',
    descriptionKey: 'appearance.uiContrastHint',
    keywords: ['contrast', 'readability', 'dim', 'brightness', 'accessibility']
  },
  {
    categoryId: 'appearance',
    labelKey: 'appearance.floatingBallVisible',
    descriptionKey: 'appearance.floatingBallVisibleHint',
    keywords: ['floating ball', 'orb', 'quick terminal', '悬浮球']
  },
  {
    categoryId: 'appearance',
    labelKey: 'appearance.floatingBallGlow',
    descriptionKey: 'appearance.floatingBallGlowHint',
    keywords: ['floating ball', 'glow', 'brightness', 'orb', '悬浮球', '发光', '亮度']
  },
  {
    categoryId: 'appearance',
    labelKey: 'appearance.tabBarPosition',
    descriptionKey: 'appearance.tabBarPositionHint',
    keywords: [
      'tab',
      'tabs',
      'tab bar',
      'side',
      'vertical',
      'left',
      'top',
      '标签',
      '标签栏',
      '侧边'
    ]
  },
  {
    categoryId: 'appearance',
    labelKey: 'appearance.bufferSize',
    descriptionKey: 'appearance.bufferHint',
    keywords: ['history', 'lines', 'memory']
  },
  {
    categoryId: 'appearance',
    labelKey: 'appearance.maxTerminals',
    descriptionKey: 'appearance.maxTerminalsHint',
    keywords: ['tabs', 'limit']
  },
  {
    categoryId: 'appearance',
    labelKey: 'appearance.background',
    descriptionKey: 'appearance.backgroundOpacity',
    anchorId: 'terminal-background',
    keywords: ['wallpaper', 'image', '背景图', '壁纸']
  },
  {
    categoryId: 'appearance',
    labelKey: 'appearance.backgroundOpacity',
    descriptionKey: 'appearance.background',
    anchorId: 'terminal-background-opacity',
    keywords: ['transparency', 'opacity', '透明度']
  },
  {
    categoryId: 'appearance',
    labelKey: 'appearance.renderer',
    descriptionKey: 'appearance.rendererHint',
    keywords: ['webgl', 'dom', 'gpu']
  },
  {
    categoryId: 'appearance',
    labelKey: 'appearance.screenReader',
    descriptionKey: 'appearance.screenReaderHint',
    keywords: ['accessibility', 'screen reader', 'voiceover', 'nvda']
  },
  {
    categoryId: 'shell',
    labelKey: 'categories.shell',
    descriptionKey: 'shell.description',
    keywords: ['bash', 'zsh', 'powershell', 'fish']
  },
  {
    categoryId: 'shell',
    anchorId: 'shell-integration-switch',
    labelKey: 'shell.shellIntegration',
    descriptionKey: 'shell.shellIntegrationHint',
    keywords: [
      'osc 133',
      'prompt mark',
      'command boundary',
      'integration',
      'rc',
      'zshrc',
      'bashrc',
      '集成'
    ]
  },
  {
    categoryId: 'shell',
    desktopOnly: true,
    labelKey: 'termulCli.label',
    descriptionKey: 'termulCli.install',
    keywords: ['termul', 'cli', 'path', 'command line', '命令行']
  },
  {
    categoryId: 'open-in-links',
    anchorId: 'terminal-link-behavior',
    labelKey: 'behavior.openLinks',
    descriptionKey: 'behavior.openLinksHint',
    keywords: ['url', 'links', 'browser']
  },
  {
    categoryId: 'behavior',
    labelKey: 'behavior.confirmMultilinePaste',
    descriptionKey: 'behavior.clipboard',
    anchorId: 'confirmMultilinePaste',
    keywords: ['multiline', 'paste', 'clipboard', '粘贴']
  },
  {
    categoryId: 'behavior',
    labelKey: 'behavior.copyOnSelect',
    descriptionKey: 'behavior.clipboard',
    anchorId: 'copyOnSelect',
    keywords: ['selection', 'copy', 'clipboard', '复制']
  },
  {
    categoryId: 'behavior',
    labelKey: 'behavior.allowOsc52',
    descriptionKey: 'behavior.clipboard',
    anchorId: 'allowOsc52',
    keywords: ['osc52', 'osc 52', 'clipboard', '剪贴板']
  },
  {
    categoryId: 'behavior',
    labelKey: 'behavior.resumeAgentSessions',
    descriptionKey: 'behavior.resumeAgentSessionsHint',
    keywords: ['resume', 'restore', 'claude', 'codex', 'pi', 'qin-code', 'agent']
  },
  {
    categoryId: 'behavior',
    labelKey: 'behavior.orphanDetection',
    descriptionKey: 'behavior.orphanDetectionHint',
    keywords: ['cleanup', 'inactive', 'timeout']
  },
  {
    categoryId: 'behavior',
    labelKey: 'behavior.cleanupTimeout',
    descriptionKey: 'behavior.cleanupTimeoutHint',
    keywords: ['orphan', 'inactive']
  },
  {
    categoryId: 'behavior',
    labelKey: 'behavior.autoSave',
    descriptionKey: 'behavior.autoSaveHint',
    keywords: ['editor', 'autosave', 'auto save', 'save']
  },
  {
    categoryId: 'behavior',
    labelKey: 'behavior.autoSaveDelay',
    descriptionKey: 'behavior.autoSaveDelayHint',
    keywords: ['editor', 'autosave', 'delay', 'timeout']
  },
  {
    categoryId: 'behavior',
    labelKey: 'behavior.languageServers',
    descriptionKey: 'behavior.goToDefinition',
    keywords: [
      'lsp',
      'editor',
      'completion',
      'hover',
      'diagnostics',
      '补全',
      '悬停',
      '诊断',
      'Alt+F12'
    ]
  },
  {
    categoryId: 'behavior',
    labelKey: 'behavior.vimMode',
    descriptionKey: 'behavior.vimModeHint',
    keywords: ['editor', 'vim', 'modal editing', 'vi', '编辑器', 'vim']
  },
  {
    categoryId: 'behavior',
    labelKey: 'behavior.documentOpen',
    descriptionKey: 'behavior.externalFileOpenTargetHint',
    keywords: ['external file', 'finder', 'open with', 'floating', 'preview', 'project']
  },
  {
    categoryId: 'behavior',
    labelKey: 'behavior.terminalFileOpenTarget',
    descriptionKey: 'behavior.terminalFileOpenTargetHint',
    keywords: ['terminal', 'chat', 'file link', 'floating', 'preview']
  },
  {
    categoryId: 'behavior',
    anchorId: 'attention-notifications',
    labelKey: 'behavior.attentionSoundEnabled',
    descriptionKey: 'behavior.notifications',
    keywords: ['sound', 'audio', 'notification', 'alert', '提示音', '声音', '通知']
  },
  {
    categoryId: 'behavior',
    anchorId: 'attention-notifications',
    labelKey: 'behavior.attentionSoundWhenViewing',
    descriptionKey: 'behavior.notifications',
    keywords: [
      'sound',
      'foreground',
      'active terminal',
      'viewing',
      'approval',
      '前台',
      '提示音',
      '审批'
    ]
  },
  {
    categoryId: 'behavior',
    desktopOnly: true,
    anchorId: 'attention-notifications',
    labelKey: 'behavior.dockBadge',
    descriptionKey: 'behavior.notifications',
    keywords: ['dock', 'badge', 'unread', 'count', '角标', '未读']
  },
  {
    categoryId: 'behavior',
    desktopOnly: true,
    labelKey: 'desktop.startAtLogin',
    descriptionKey: 'desktop.startAtLogin',
    keywords: ['login', 'startup', 'autostart', 'launch', '开机', '登录']
  },
  {
    categoryId: 'behavior',
    desktopOnly: true,
    labelKey: 'desktop.preventSleep',
    descriptionKey: 'desktop.preventSleep',
    keywords: ['sleep', 'idle', 'agent', '休眠', '防休眠']
  },
  {
    categoryId: 'behavior',
    desktopOnly: true,
    labelKey: 'desktop.quickTerminalHotkey',
    descriptionKey: 'desktop.quickTerminalHotkey',
    keywords: ['global', 'hotkey', 'quick terminal', '快捷终端', '全局热键']
  },
  {
    categoryId: 'project-defaults',
    labelKey: 'projectDefaults.color',
    descriptionKey: 'projectDefaults.colorHint',
    keywords: ['theme', 'appearance']
  },
  {
    categoryId: 'ai-agents',
    labelKey: 'categories.aiAgents',
    descriptionKey: 'aiAgents.description',
    keywords: ['acp', 'agent', 'coding assistant']
  },
  {
    categoryId: 'ai-agents',
    labelKey: 'aiAgents.preferLocalNpmInstall',
    descriptionKey: 'aiAgents.preferLocalNpmInstallHint',
    keywords: ['npx', 'npm', 'local install', 'codex', 'claude']
  },
  {
    categoryId: 'ai-agents',
    labelKey: 'aiAgents.prewarm',
    descriptionKey: 'aiAgents.prewarmHint',
    keywords: ['prewarm', 'warm', 'startup', 'process', 'memory', 'claude']
  },
  {
    categoryId: 'ai-agents',
    anchorId: 'agent-chat-display',
    labelKey: 'aiAgents.collapseWorkProcess',
    descriptionKey: 'aiAgents.chatDisplay',
    keywords: [
      'collapse',
      'work process',
      'tool calls',
      'thinking',
      'activity',
      '折叠',
      '工作过程',
      '工具调用'
    ]
  },
  {
    categoryId: 'ai-agents',
    labelKey: 'aiAgents.turnTimeout',
    descriptionKey: 'aiAgents.turnTimeoutHint',
    keywords: ['acp', 'timeout', 'turn', 'hard cap', 'unlimited', 'wedge']
  },
  {
    categoryId: 'agent-hooks',
    labelKey: 'agentHooks.title',
    descriptionKey: 'agentHooks.help',
    keywords: [
      'hook',
      'hooks',
      'agent hook',
      'adapter',
      'install',
      'uninstall',
      '集成',
      '安装',
      '卸载'
    ]
  },
  {
    categoryId: 'agent-hooks',
    labelKey: 'agentHooks.sessions.title',
    descriptionKey: 'agentHooks.sessions.help',
    keywords: ['hook', 'hooks', 'live', 'session', 'sessions', '实时', '会话']
  },
  {
    categoryId: 'remote-access',
    labelKey: 'categories.remoteAccess',
    descriptionKey: 'remoteAccess.description',
    keywords: ['tunnel', 'cloudflare', 'frp', 'remote', 'qr', 'ios']
  },
  {
    categoryId: 'open-in-links',
    labelKey: 'categories.openInLinks',
    defaultLabel: 'Open In & Links',
    descriptionKey: 'openInLinks.description',
    defaultDescription: 'External apps and terminal link click behavior',
    keywords: ['open in', 'finder', 'cursor', 'vscode', 'zed', 'ghostty', 'iterm', 'url', 'link']
  },
  {
    categoryId: 'workspace-ops',
    labelKey: 'categories.workspaceOps',
    defaultLabel: 'Usage & Ops',
    descriptionKey: 'workspaceOps.description',
    defaultDescription: 'Token usage, multi-account profiles, doctor, worktree cleanup, GitHub PR',
    keywords: [
      'usage',
      'tokens',
      'cost',
      'accounts',
      'doctor',
      'cleanup',
      'worktree',
      'github',
      'pr'
    ]
  },
  {
    categoryId: 'shortcuts',
    labelKey: 'categories.shortcuts',
    descriptionKey: 'shortcuts.description',
    keywords: [
      'hotkeys',
      'bindings',
      'keybindings',
      'terminal-first',
      'app-first',
      'mission control'
    ]
  },
  {
    categoryId: 'updates',
    labelKey: 'updates.check',
    descriptionKey: 'updates.description',
    keywords: ['version', 'upgrade']
  },
  {
    categoryId: 'updates',
    labelKey: 'updates.autoUpdate',
    descriptionKey: 'updates.autoUpdateHint',
    keywords: ['automatic', 'version']
  },
  {
    categoryId: 'updates',
    labelKey: 'updates.releaseChannel',
    descriptionKey: 'updates.releaseChannelHint',
    keywords: ['insider', 'nightly', 'stable', 'prerelease', 'beta', 'channel']
  },
  {
    categoryId: 'runtime',
    labelKey: 'categories.runtime',
    descriptionKey: 'runtime.description',
    keywords: ['core', 'process', 'pid', 'restart', 'terminal core', 'acp core', 'background']
  },
  {
    categoryId: 'privacy',
    labelKey: 'categories.privacy',
    descriptionKey: 'macosPrivacy.description',
    keywords: [
      'permission',
      'privacy',
      'tcc',
      'local network',
      'full disk access',
      'accessibility',
      'screen recording',
      'input monitoring',
      'macos'
    ]
  },
  {
    categoryId: 'data-migration',
    labelKey: 'categories.dataMigration',
    descriptionKey: 'dataMigration.description',
    keywords: [
      'migration',
      'migrate',
      'legacy',
      'previous version',
      'old data',
      'import',
      'merge',
      'keychain',
      'upgrade',
      // The pre-rename product name: a user looking for their old data will
      // search for what the app used to be called. Read from the brand module
      // rather than spelled out — this file is not one of the two allowed to
      // carry a legacy brand literal.
      LEGACY.displayName.toLowerCase()
    ]
  },
  {
    categoryId: 'diagnostics',
    labelKey: 'categories.diagnostics',
    descriptionKey: 'diagnostics.description',
    keywords: ['logs', 'export', 'troubleshoot', 'debug']
  },
  {
    categoryId: 'reset',
    labelKey: 'categories.reset',
    descriptionKey: 'reset.description',
    keywords: ['restore', 'defaults', 'clear']
  }
] as const

/**
 * Read once at module load; `isMac` is itself a module-level constant and
 * `isTauriContext()` answers from a global the shell installs before any
 * module here evaluates.
 */
const HOST = { isMac, isDesktop: isTauriContext() }

const TERMINAL_RENDERER_TRANSLATION_KEYS = {
  auto: 'options.renderer.auto',
  webgl: 'options.renderer.webgl',
  dom: 'options.renderer.dom'
} as const

/** Isolated reactive slice so download progress ticks never re-render unrelated settings. */
function UpdateDownloadControl(): React.JSX.Element {
  const { t: tShell } = useTranslation('shell')
  const isDownloading = useUpdaterStore((state) => state.isDownloading)
  const isPreparingDownload = useUpdaterStore((state) => state.isPreparingDownload)
  const downloadProgress = useUpdaterStore((state) => state.downloadProgress)
  const downloadUpdate = useUpdaterStore((state) => state.downloadUpdate)

  return (
    <div className="space-y-2">
      <button
        type="button"
        onClick={() => void downloadUpdate()}
        disabled={isDownloading}
        className="inline-flex h-8 items-center gap-2 rounded-md bg-primary px-3 text-sm text-primary-foreground transition-colors duration-150 hover:bg-primary/90 disabled:cursor-not-allowed disabled:bg-primary/50"
      >
        <HardDriveDownload size={16} />
        <span className="tabular-nums">
          {isPreparingDownload
            ? tShell('updates.preparingDownload')
            : isDownloading
              ? tShell('updates.complete', {
                  progress: String(Math.round(downloadProgress))
                })
              : tShell('updates.downloadUpdate')}
        </span>
      </button>
      {isDownloading && (
        <div
          className="h-1.5 w-full overflow-hidden rounded-full bg-secondary"
          role="progressbar"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={Math.round(downloadProgress)}
        >
          <div
            className="h-full bg-primary transition-[width] duration-150"
            style={{ width: `${downloadProgress}%` }}
          />
        </div>
      )}
    </div>
  )
}

/** Isolated updates section using narrow store selectors so updater state changes stay local. */
function UpdatesSettingsSection(): React.JSX.Element {
  const { t: tSettings } = useTranslation('settings')
  const { t: tShell } = useTranslation('shell')
  const { t: tCommon } = useTranslation('common')
  const isAurUpdater = isAurUpdateMode()

  const isChecking = useUpdaterStore((state) => state.isChecking)
  const updateAvailable = useUpdaterStore((state) => state.updateAvailable)
  const downloaded = useUpdaterStore((state) => state.downloaded)
  const version = useUpdaterStore((state) => state.version)
  const lastChecked = useUpdaterStore((state) => state.lastChecked)
  const autoUpdateEnabled = useUpdaterStore((state) => state.autoUpdateEnabled)
  const skippedVersion = useUpdaterStore((state) => state.skippedVersion)
  const updateError = useUpdaterStore((state) => state.error)
  const isManualUpdateMode = useUpdaterStore((state) => state.isManualUpdateMode)
  const updateChannel = useUpdaterStore((state) => state.updateChannel)
  const componentPolicy = useUpdaterStore((state) => state.componentPolicy)
  const pendingUpdatePlan = useUpdaterStore((state) => state.pendingUpdatePlan)
  const checkForUpdates = useUpdaterStore((state) => state.checkForUpdates)
  const installAndRestart = useUpdaterStore((state) => state.installAndRestart)
  const forceInstallAndRestart = useUpdaterStore((state) => state.forceInstallAndRestart)
  const setAutoUpdateEnabled = useUpdaterStore((state) => state.setAutoUpdateEnabled)
  const setUpdateChannel = useUpdaterStore((state) => state.setUpdateChannel)

  const [isInstallingUpdate, setIsInstallingUpdate] = useState(false)
  const pendingUpdate = presentPendingUpdate(pendingUpdatePlan, translateUpdateCopy)
  // The two ways to install are shown from the moment an update is found, not
  // only once it is downloaded: the choice is the point of the section. Both
  // stay disabled until the download finishes; nothing restarts on its own.
  const showInstallChoices = (updateAvailable || downloaded) && !isManualUpdateMode && !isAurUpdater

  const handleSafeInstallAndRestart = async (): Promise<void> => {
    if (!downloaded || isInstallingUpdate) return

    const activeTerminals = hasActiveTerminalSessions()
    // In-app dialog, never the native one: a native NSAlert sheet self-deadlocks
    // the macOS main thread while tao holds its event-loop mutex.
    const confirmed = await requestConfirm({
      title: tShell('updates.safeInstallTitle'),
      message: buildUpdateInstallConfirmation({
        policy: componentPolicy,
        hasActiveTerminalSessions: activeTerminals,
        version: version ?? '',
        translate: translateUpdateCopy
      }),
      confirmLabel: tShell('updates.safeInstallRestart'),
      cancelLabel: tShell('updates.notNow')
    })
    if (!confirmed) return

    setIsInstallingUpdate(true)
    try {
      await installAndRestart()
    } finally {
      setIsInstallingUpdate(false)
    }
  }

  const handleForceInstallAndRestart = async (): Promise<void> => {
    if (!downloaded || isInstallingUpdate || !componentPolicy) return

    // Read the Cores again: the counts the user confirms must be current. An
    // unreadable Core shows "?" rather than a reassuring zero.
    let terminals = '?'
    let agents = '?'
    try {
      const casualties = forcedUpdateCasualties(
        buildComponentDiff(componentPolicy, await fetchComponentRuntimeIdentities())
      )
      terminals = String(casualties.terminals)
      agents = String(casualties.agentSessions)
    } catch (error) {
      void logFrontendError({
        level: 'warn',
        source: 'AppPreferences.forceInstall',
        message: `code=RUNTIME_IDENTITIES_UNAVAILABLE ${error instanceof Error ? error.message : String(error)}`
      })
    }
    // Casualty counts are read before the dialog opens so the user confirms
    // current numbers. In-app danger dialog, never the native one.
    const confirmed = await requestConfirm({
      title: tShell('updates.forceInstallTitle'),
      message: tShell('updates.forceInstallConfirm', {
        version: version ?? '',
        terminals,
        agents
      }),
      confirmLabel: tShell('updates.forceInstall'),
      cancelLabel: tShell('updates.notNow'),
      variant: 'danger'
    })
    if (!confirmed) return

    setIsInstallingUpdate(true)
    try {
      await forceInstallAndRestart()
    } finally {
      setIsInstallingUpdate(false)
    }
  }

  const formatLastChecked = (date: Date | null): string => {
    if (!date) return tCommon('status.never')
    return formatDateTime(date)
  }

  return (
    <SettingsSection id="updates">
      <div className="space-y-4 border-b border-border/70 pb-6">
        <div className="flex items-center gap-2">
          <Download size={16} className="text-primary" />
          <h2 className="text-base font-medium text-foreground">
            {tSettings('categories.updates')}
          </h2>
        </div>

        <div className="max-w-[720px] space-y-4">
          <SettingsGroup>
            <SettingsRow label={tSettings('updates.currentVersion')}>
              <span className="font-mono tabular-nums text-xs text-foreground">
                v{import.meta.env.PACKAGE_VERSION || '0.1.0'}
              </span>
            </SettingsRow>
            <SettingsRow
              label={tSettings('updates.autoUpdateLabel')}
              hint={tSettings('updates.autoUpdateHint')}
              htmlFor="auto-update-switch"
            >
              <Switch
                id="auto-update-switch"
                checked={autoUpdateEnabled}
                onCheckedChange={(checked) => void setAutoUpdateEnabled(checked)}
              />
            </SettingsRow>
          </SettingsGroup>

          {/* Release Channel */}
          {!isAurUpdater && (
            <div className="space-y-2">
              <div className="block text-xs font-medium text-muted-foreground">
                {tSettings('updates.releaseChannel')}
              </div>
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                {(['stable', 'insider', 'nightly'] as const).map((channel) => {
                  const active = updateChannel === channel
                  return (
                    <button
                      key={channel}
                      type="button"
                      onClick={() => void setUpdateChannel(channel)}
                      aria-pressed={active}
                      disabled={isChecking}
                      className={cn(
                        'flex flex-col items-start gap-0.5 rounded-md px-3 py-2.5 text-left transition-colors duration-150 disabled:cursor-not-allowed disabled:opacity-50',
                        active
                          ? 'bg-secondary text-foreground shadow-[inset_0_1px_0_hsl(var(--foreground)/0.035)] ring-1 ring-inset ring-primary/35'
                          : 'bg-secondary/25 hover:bg-secondary/50'
                      )}
                    >
                      <span
                        className={cn(
                          'text-sm font-medium',
                          active ? 'text-primary' : 'text-foreground'
                        )}
                      >
                        {tSettings(`updates.channels.${channel}`)}
                      </span>
                      <span className="text-3xs font-normal text-muted-foreground">
                        {tSettings(`updates.channels.${channel}Description`)}
                      </span>
                    </button>
                  )
                })}
              </div>
              {updateChannel !== 'stable' && (
                <div className="flex items-start gap-2 rounded-md border border-warning/25 bg-warning/10 px-3 py-2.5">
                  <AlertCircle size={14} className="mt-0.5 flex-shrink-0 text-warning" />
                  <div className="text-xs text-foreground">
                    {updateChannel === 'nightly'
                      ? tSettings('updates.nightlyWarning')
                      : tSettings('updates.insiderWarning')}
                  </div>
                </div>
              )}
            </div>
          )}

          {/* Update Status */}
          {updateAvailable && version && (
            <div
              className={cn(
                'flex items-center gap-3 rounded-md border px-4 py-3',
                isManualUpdateMode
                  ? 'border-warning/25 bg-warning/10'
                  : 'border-success/25 bg-success/10'
              )}
            >
              <CheckCircle2
                size={18}
                className={cn(
                  'flex-shrink-0',
                  isManualUpdateMode ? 'text-warning' : 'text-success'
                )}
              />
              <div className="flex-1">
                <div className="text-sm font-medium text-foreground">
                  {tSettings('updates.versionAvailable', { version })}
                </div>
                <div className="mt-0.5 text-xs text-muted-foreground">
                  {isAurUpdater
                    ? tSettings('updates.aurHint')
                    : isManualUpdateMode
                      ? tSettings('updates.manualHint')
                      : tSettings('updates.downloadHint')}
                </div>
              </div>
            </div>
          )}

          {updateAvailable && version && !downloaded && !isManualUpdateMode && !isAurUpdater && (
            <UpdateDownloadControl />
          )}

          {(updateAvailable || downloaded) &&
            !isManualUpdateMode &&
            componentPolicy &&
            isTauriContext() && (
              <UpdateComponentDiff key={componentPolicy.targetVersion} policy={componentPolicy} />
            )}

          {updateAvailable && version && (
            <div className="space-y-1 rounded-md bg-secondary/25 px-3 py-2.5 text-xs text-muted-foreground">
              {getUpdateImpactLines(componentPolicy, translateUpdateCopy).map((line) => (
                <div key={line}>{line}</div>
              ))}
            </div>
          )}

          {pendingUpdate && (
            <div
              className={cn(
                'rounded-md border px-3 py-2.5 text-xs text-foreground',
                pendingUpdate.tone === 'danger'
                  ? 'border-destructive/25 bg-destructive/10'
                  : pendingUpdate.tone === 'success'
                    ? 'border-success/25 bg-success/10'
                    : pendingUpdate.tone === 'progress'
                      ? 'border-primary/25 bg-primary/5'
                      : 'border-warning/25 bg-warning/10'
              )}
              role="status"
              aria-label={pendingUpdate.label}
            >
              <p>{pendingUpdate.summary}</p>
              {pendingUpdate.lastError && (
                <p className="mt-1 break-words">{pendingUpdate.lastError}</p>
              )}
              {pendingUpdate.offerRetry && (
                <button
                  type="button"
                  onClick={() => void checkForUpdates()}
                  className="mt-2 underline underline-offset-2"
                >
                  {tShell('updates.retryCheck')}
                </button>
              )}
            </div>
          )}

          {/* Update Error */}
          {updateError && (
            <div className="flex items-center gap-3 rounded-md border border-destructive/25 bg-destructive/10 px-4 py-3">
              <AlertCircle size={18} className="flex-shrink-0 text-destructive" />
              <div className="flex-1 text-sm text-foreground">{updateError}</div>
            </div>
          )}

          {/* Check & Install Actions */}
          <div className="space-y-1.5">
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                onClick={() => void checkForUpdates()}
                disabled={isChecking}
                className="inline-flex h-8 items-center gap-2 rounded-md bg-primary px-3 text-sm text-primary-foreground transition-colors duration-150 hover:bg-primary/90 disabled:cursor-not-allowed disabled:bg-primary/50"
              >
                <Download size={16} />
                {isChecking ? tSettings('updates.checking') : tSettings('updates.check')}
              </button>
              {updateAvailable && isManualUpdateMode && (
                <button
                  type="button"
                  onClick={() => void installAndRestart()}
                  className="inline-flex h-8 items-center gap-2 rounded-md bg-warning px-3 text-sm text-warning-foreground transition-colors duration-150 hover:bg-warning/90"
                >
                  <ExternalLink size={16} />
                  {tSettings('updates.openDownloadPage')}
                </button>
              )}
              {showInstallChoices && (
                <button
                  type="button"
                  onClick={() => void handleSafeInstallAndRestart()}
                  disabled={isInstallingUpdate || !downloaded}
                  className="inline-flex h-8 items-center gap-2 rounded-md bg-primary px-3 text-sm text-primary-foreground transition-colors duration-150 hover:bg-primary/90 disabled:cursor-not-allowed disabled:bg-primary/50"
                >
                  <RotateCcw
                    size={16}
                    className={isInstallingUpdate ? 'animate-spin' : undefined}
                  />
                  {tShell('updates.safeInstallRestart')}
                </button>
              )}
              {showInstallChoices && componentPolicy && (
                <button
                  type="button"
                  onClick={() => void handleForceInstallAndRestart()}
                  disabled={isInstallingUpdate || !downloaded}
                  className="inline-flex h-8 items-center gap-2 rounded-md bg-destructive px-3 text-sm text-destructive-foreground transition-colors duration-150 hover:bg-destructive/90 disabled:cursor-not-allowed disabled:bg-destructive/50"
                >
                  <AlertCircle size={16} />
                  {tShell('updates.forceInstall')}
                </button>
              )}
            </div>
            {showInstallChoices && !downloaded && (
              <p className="text-xs text-muted-foreground">
                {tShell('updates.installAfterDownload')}
              </p>
            )}
            {showInstallChoices && (
              <p className="text-xs text-muted-foreground">{tShell('updates.safeRestartHint')}</p>
            )}
            {showInstallChoices && componentPolicy && (
              <p className="text-xs text-muted-foreground">{tShell('updates.forceInstallHint')}</p>
            )}
            {lastChecked && (
              <p className="text-xs text-muted-foreground">
                {tSettings('updates.lastChecked', {
                  date: formatLastChecked(lastChecked)
                })}
              </p>
            )}
          </div>

          {/* Skipped Version */}
          {skippedVersion && (
            <div className="rounded-md bg-secondary/25 px-3 py-2.5 shadow-[inset_0_1px_0_0_hsl(var(--foreground)/0.035)]">
              <div className="text-sm text-foreground">
                {tSettings('updates.skipping', { version: skippedVersion })}
              </div>
              <div className="mt-0.5 text-xs text-muted-foreground">
                {tSettings('updates.skippingHint')}
              </div>
            </div>
          )}
        </div>
      </div>
    </SettingsSection>
  )
}

export default function AppPreferences(): React.JSX.Element {
  const navigate = useNavigate()
  const location = useLocation()
  const query = new URLSearchParams(location.search)
  const initialSectionId = query.get('section') ?? undefined
  const rawHash = location.hash.slice(1)
  const initialAnchorId = rawHash
    ? (() => {
        try {
          return decodeURIComponent(rawHash)
        } catch {
          return rawHash
        }
      })()
    : undefined
  const remoteSection = normalizeRemoteAccessSection(query.get('remoteSection'))
  const isRemoteTabSwitch =
    typeof location.state === 'object' &&
    location.state !== null &&
    'remoteTabSwitch' in location.state &&
    Boolean((location.state as { remoteTabSwitch?: unknown }).remoteTabSwitch)
  const scrollSectionId = isRemoteTabSwitch ? undefined : initialSectionId
  const scrollAnchorId = isRemoteTabSwitch ? undefined : initialAnchorId
  const sectionRequestKey = isRemoteTabSwitch ? undefined : location.key
  const { t: tSettings } = useTranslation('settings')
  const { t: tShell } = useTranslation('shell')
  const { t: tCommon } = useTranslation('common')
  // The privacy section reports macOS TCC grants and has no counterpart on
  // Windows or Linux. Filtered out of the sidebar *and* the search index so it
  // cannot be reached by a search that scrolls to a section that isn't rendered.
  const categories = useMemo<SettingsCategory[]>(
    () =>
      APP_PREF_CATEGORY_DEFS.filter((category) =>
        isSettingsCategoryAvailable(category.id, HOST)
      ).map((category) => ({
        id: category.id,
        icon: category.icon,
        group: tSettings(category.groupKey),
        label:
          'defaultLabel' in category
            ? tSettings(category.labelKey, { defaultValue: category.defaultLabel })
            : tSettings(category.labelKey)
      })),
    [tSettings]
  )
  const searchIndex = useMemo<SettingsSearchEntry[]>(
    () =>
      APP_PREF_SEARCH_DEFS.filter(
        (entry) =>
          (!('desktopOnly' in entry) || HOST.isDesktop) &&
          isSettingsCategoryAvailable(entry.categoryId, HOST)
      ).map((entry) => ({
        categoryId: entry.categoryId,
        ...('anchorId' in entry ? { anchorId: entry.anchorId } : {}),
        keywords: [...entry.keywords],
        label:
          'defaultLabel' in entry
            ? tSettings(entry.labelKey, { defaultValue: entry.defaultLabel })
            : tSettings(entry.labelKey),
        description:
          'defaultDescription' in entry
            ? tSettings(entry.descriptionKey, { defaultValue: entry.defaultDescription })
            : tSettings(entry.descriptionKey)
      })),
    [tSettings]
  )

  const formatDurationOption = (seconds: number): string => {
    if (seconds >= 31536000 && seconds % 31536000 === 0) {
      return tSettings('options.years', { count: seconds / 31536000 })
    }
    if (seconds >= 3600 && seconds % 3600 === 0) {
      return tSettings('options.hours', { count: seconds / 3600 })
    }
    if (seconds >= 60 && seconds % 60 === 0) {
      return tSettings('options.minutes', { count: seconds / 60 })
    }
    return tSettings('options.seconds', { count: seconds })
  }

  const formatEditorDelayOption = (milliseconds: number): string =>
    milliseconds === 500
      ? tSettings('options.halfSecond')
      : tSettings('options.seconds', { count: milliseconds / 1000 })
  const fontFamily = useTerminalFontFamily()
  const symbolFontFamily = useTerminalSymbolFontFamily()
  const fontSize = useTerminalFontSize()
  const uiZoomLevel = useUiZoomLevel()
  const sidebarFontSize = useSidebarFontSize()
  const uiContrast = useUiContrast()
  const floatingBallVisible = useFloatingBallVisible()
  const floatingBallGlow = useFloatingBallGlow()
  const tabBarPosition = useTabBarPosition()
  const languagePreference = useUiLanguage()
  const bufferSize = useTerminalBufferSize()
  const terminalRenderer = useTerminalRenderer()
  const terminalScreenReaderMode = useTerminalScreenReaderMode()
  const terminalImages = useTerminalImages()
  const shellIntegration = useShellIntegration()
  const preferences = useAppSettingsStore((state) => state.settings)
  const defaultShell = useDefaultShell()
  const defaultProjectColor = useDefaultProjectColor() as ProjectColor
  const maxTerminals = useMaxTerminalsPerProject()
  const orphanDetectionEnabled = useOrphanDetectionEnabled()
  const orphanDetectionTimeout = useOrphanDetectionTimeout()
  const logRetentionDays = useLogRetentionDays()
  const confirmTerminalClose = useConfirmTerminalClose()
  const resumeAgentSessionsOnRestore = useResumeAgentSessionsOnRestore()
  const confirmTerminalTerminate = useConfirmTerminalTerminate()
  const acpTurnTimeoutSecs = useAcpTurnTimeout()
  const editorAutoSave = useEditorAutoSave()
  const editorAutoSaveDelayMs = useEditorAutoSaveDelayMs()
  const vimMode = useVimMode()
  const acpTurnIdleTimeoutSecs = useAcpTurnIdleTimeout()
  const acpSessionNewTimeoutSecs = useAcpSessionNewTimeout()
  const acpSessionReopenTimeoutSecs = useAcpSessionReopenTimeout()
  const acpFirstPromptWarmupSecs = useAcpFirstPromptWarmup()
  const acpPreferLocalNpmInstall = useAcpPreferLocalNpmInstall()
  const acpPrewarm = useAcpPrewarm()
  const externalFileDefaultProjectId = useExternalFileDefaultProjectId()
  const externalFileOpenTarget = useExternalFileOpenTarget()
  const terminalFileOpenTarget = useTerminalFileOpenTarget()
  const projects = useProjectStore((state) => state.projects)
  const updateSetting = useUpdateAppSetting()
  const resetSettings = useResetAppSettings()

  const [availableShells, setAvailableShells] = useState<DetectedShells | null>(null)
  const [isResetDialogOpen, setIsResetDialogOpen] = useState(false)
  const [isResetShortcutsDialogOpen, setIsResetShortcutsDialogOpen] = useState(false)
  const [shortcutQuery, setShortcutQuery] = useState('')

  // Keyboard shortcuts
  const shortcuts = useKeyboardShortcutsStore((state) => state.shortcuts)
  const terminalShortcutPolicy = useKeyboardShortcutsStore((state) => state.terminalShortcutPolicy)
  const setTerminalShortcutPolicy = useKeyboardShortcutsStore(
    (state) => state.setTerminalShortcutPolicy
  )
  const pluginShortcuts =
    useKeyboardShortcutsStore((state) => state.pluginShortcuts) ?? EMPTY_PLUGIN_SHORTCUTS
  const pluginConflicts =
    useKeyboardShortcutsStore((state) => state.pluginConflicts) ?? EMPTY_PLUGIN_CONFLICTS
  const [systemHotkeyConflicts, setSystemHotkeyConflicts] = useState<SystemHotkeyConflict[]>([])

  useEffect(() => {
    let active = true
    void worktreeOpsApi
      .scanSystemHotkeys()
      .then((result) => {
        if (!active || !result.success || !Array.isArray(result.data)) return
        setSystemHotkeyConflicts(result.data.filter((conflict) => conflict.enabled))
      })
      .catch(() => {
        // Non-macOS or unavailable backend; leave conflict list empty.
      })
    return () => {
      active = false
    }
  }, [])

  const shortcutConflicts = useMemo(
    () => ({ ...detectShortcutConflicts(shortcuts), ...pluginConflicts }),
    [shortcuts, pluginConflicts]
  )
  const shortcutGroups = useMemo(() => {
    const query = shortcutQuery.trim().toLowerCase()
    const groups = new Map<ShortcutCategoryId, KeyboardShortcut[]>()
    for (const category of SHORTCUT_CATEGORIES) groups.set(category, [])
    for (const stored of Object.values(shortcuts)) {
      const plugin = pluginShortcuts[stored.id]
      const shortcut: KeyboardShortcut = plugin
        ? {
            ...stored,
            label: `${stored.label} — ${plugin.pluginName}`,
            description: `${plugin.pluginId} · ${plugin.bindingId}`
          }
        : stored
      if (query) {
        const label = tShell(`shortcuts.items.${shortcut.id}.label`, {
          defaultValue: shortcut.label
        })
        const description = tShell(`shortcuts.items.${shortcut.id}.description`, {
          defaultValue: shortcut.description
        })
        const activeKey = shortcut.customKey ?? shortcut.defaultKey
        const haystack = [
          label,
          description,
          shortcut.id,
          activeKey,
          shortcut.defaultKey,
          formatKeyForDisplay(activeKey)
        ]
          .join(' ')
          .toLowerCase()
        if (!haystack.includes(query)) continue
      }
      groups.get(shortcutCategory(shortcut))?.push(shortcut)
    }
    return SHORTCUT_CATEGORIES.map((category) => ({
      category,
      items: groups.get(category) ?? []
    })).filter((group) => group.items.length > 0)
  }, [pluginShortcuts, shortcutQuery, shortcuts, tShell])
  const updateShortcut = useUpdateShortcut()
  const resetShortcut = useResetShortcut()
  const resetAllShortcuts = useResetAllShortcuts()

  // Load available shells
  useEffect(() => {
    async function loadShells(): Promise<void> {
      try {
        const result = await shellApi.getAvailableShells()
        if (result.success && result.data) {
          setAvailableShells(result.data)
        }
      } catch {
        // Silently fail - user will see empty dropdown with System Default option
      }
    }
    void loadShells()
  }, [])

  const handleFontFamilyChange = (value: string) => {
    updateSetting('terminalFontFamily', value)
  }

  const handleSymbolFontChange = (value: string) => {
    updateSetting('terminalSymbolFontFamily', value)
  }

  const handleFontSizeChange = (value: number) => {
    updateSetting('terminalFontSize', value)
  }

  const handleUiZoomChange = (value: number) => {
    updateSetting('uiZoomLevel', value)
  }

  const handleSidebarFontSizeChange = (value: number) => {
    updateSetting('sidebarFontSize', value)
  }

  const handleUiContrastChange = (value: number) => {
    updateSetting('uiContrast', value)
  }

  const handleFloatingBallVisibleChange = (checked: boolean) => {
    updateSetting('floatingBallVisible', checked)
  }

  const handleFloatingBallGlowChange = (value: number) => {
    updateSetting('floatingBallGlow', value)
  }

  const handleTabBarPositionChange = (value: string) => {
    if (value === 'top' || value === 'left') {
      updateSetting('tabBarPosition', value as TabBarPosition)
    }
  }

  const handleLanguageChange = (value: string) => {
    if (value === 'system' || value === 'en' || value === 'zh-CN') {
      updateSetting('uiLanguage', value as UiLanguagePreference)
    }
  }

  const handleBufferSizeChange = (value: number) => {
    updateSetting('terminalBufferSize', value)
  }

  const handleRendererChange = (value: string) => {
    if (value === 'auto' || value === 'webgl' || value === 'dom') {
      updateSetting('terminalRenderer', value)
    }
  }

  const handleScreenReaderModeToggle = (enabled: boolean) => {
    updateSetting('terminalScreenReaderMode', enabled)
  }

  const handleTerminalImagesToggle = (enabled: boolean) => {
    updateSetting('terminalImages', enabled)
  }

  const handleShellIntegrationToggle = (enabled: boolean) => {
    updateSetting('shellIntegration', enabled)
  }

  const handleDefaultShellChange = (value: string) => {
    updateSetting('defaultShell', value)
  }

  const handleDefaultProjectColorChange = (value: ProjectColor) => {
    updateSetting('defaultProjectColor', value)
  }

  const handleMaxTerminalsChange = (value: number) => {
    updateSetting('maxTerminalsPerProject', value)
  }

  const handleConfirmTerminalCloseToggle = async (enabled: boolean) => {
    await updateSetting('confirmTerminalClose', enabled)
  }

  const handleConfirmTerminalTerminateToggle = async (enabled: boolean) => {
    await updateSetting('confirmTerminalTerminate', enabled)
  }

  const handleResumeAgentSessionsToggle = async (enabled: boolean) => {
    await updateSetting('resumeAgentSessionsOnRestore', enabled)
  }

  const handleOrphanDetectionToggle = async (enabled: boolean) => {
    await updateSetting('orphanDetectionEnabled', enabled)
    // Apply to PtyManager immediately
    try {
      await terminalApi.updateOrphanDetection(enabled, orphanDetectionTimeout)
    } catch (error) {
      console.error('Failed to update orphan detection:', error)
    }
  }

  const handleLogRetentionChange = async (days: number) => {
    await updateSetting('logRetentionDays', days)
    try {
      await logApi.setLogRetentionDays(days)
    } catch (error) {
      console.error('Failed to update log retention:', error)
    }
  }

  const handleOrphanTimeoutChange = async (value: number | null) => {
    await updateSetting('orphanDetectionTimeout', value)
    // Apply to PtyManager immediately
    try {
      await terminalApi.updateOrphanDetection(orphanDetectionEnabled, value)
    } catch (error) {
      console.error('Failed to update orphan detection timeout:', error)
    }
  }

  const handleAcpTurnTimeoutChange = async (value: number | null) => {
    await updateSetting('acpTurnTimeoutSecs', value)
    // Push to the Rust core so the next turn picks up the new hard cap.
    try {
      await acpApi.setTurnTimeout(value)
    } catch (error) {
      console.error('Failed to apply ACP turn timeout:', error)
    }
  }

  const handleEditorAutoSaveToggle = async (enabled: boolean) => {
    await updateSetting('editorAutoSave', enabled)
    // Cover buffers that were already dirty when the setting was turned on.
    if (enabled) {
      scheduleAllDirtyAutoSaves()
    }
  }

  const handleEditorAutoSaveDelayChange = async (value: number) => {
    await updateSetting('editorAutoSaveDelayMs', value)
  }

  const handleExternalFileOpenTargetChange = (value: string) => {
    if (value !== 'floating' && value !== 'editor-tab') return
    void updateSetting('externalFileOpenTarget', value as DocumentOpenTarget)
  }

  const handleTerminalFileOpenTargetChange = (value: string) => {
    if (value !== 'floating' && value !== 'editor-tab') return
    void updateSetting('terminalFileOpenTarget', value as DocumentOpenTarget)
  }

  const handleExternalFileDefaultProjectChange = (value: string) => {
    void updateSetting('externalFileDefaultProjectId', value === '' ? null : value)
  }

  const handleAcpTurnIdleTimeoutChange = async (value: number | null) => {
    await updateSetting('acpTurnIdleTimeoutSecs', value)
    // Push to the Rust core so the next turn picks up the new idle window.
    try {
      await acpApi.setTurnIdleTimeout(value)
    } catch (error) {
      console.error('Failed to apply ACP turn idle timeout:', error)
    }
  }

  const handleAcpSessionNewTimeoutChange = async (value: number | null) => {
    await updateSetting('acpSessionNewTimeoutSecs', value)
    // Push to the Rust core so the next session/new picks up the new budget.
    try {
      await acpApi.setSessionNewTimeout(value)
    } catch (error) {
      console.error('Failed to apply ACP session/new timeout:', error)
    }
  }

  const handleAcpSessionReopenTimeoutChange = async (value: number | null) => {
    await updateSetting('acpSessionReopenTimeoutSecs', value)
    // Push to the Rust core so the next session/load|resume uses the new budget.
    try {
      await acpApi.setSessionReopenTimeout(value)
    } catch (error) {
      console.error('Failed to apply ACP session reopen timeout:', error)
    }
  }

  const handleAcpPreferLocalNpmInstallToggle = async (enabled: boolean) => {
    await updateSetting('acpPreferLocalNpmInstall', enabled)
    try {
      await acpApi.setPreferLocalNpmInstall(enabled)
    } catch (error) {
      console.error('Failed to apply ACP local npm install preference:', error)
    }
  }

  const handleAcpPrewarmToggle = async (enabled: boolean) => {
    await updateSetting('acpPrewarm', enabled)
  }

  const handleAcpFirstPromptWarmupChange = async (value: number | null) => {
    await updateSetting('acpFirstPromptWarmupSecs', value)
    // Push to the Rust core so the next session creation uses the new warmup
    // budget (0 disables the warmup entirely).
    try {
      await acpApi.setFirstPromptWarmupTimeout(value)
    } catch (error) {
      console.error('Failed to apply ACP first-prompt warmup timeout:', error)
    }
  }

  /** Row reset: defined only while `value` differs from its default. */
  const resetTo = <T,>(
    value: T,
    fallback: T,
    apply: (fallback: T) => unknown
  ): (() => void) | undefined => (value === fallback ? undefined : () => void apply(fallback))

  const handleResetConfirm = async () => {
    await resetSettings()
    await resetAllShortcuts()
    setIsResetDialogOpen(false)
  }

  const handleResetShortcutsConfirm = async () => {
    await resetAllShortcuts()
    setIsResetShortcutsDialogOpen(false)
  }

  return (
    <>
      <main className="flex-1 flex flex-col min-w-0 h-full relative">
        {/* Header */}
        <div className="flex h-9 shrink-0 items-center justify-between border-b border-border/70 bg-sidebar px-3 shadow-[inset_0_1px_0_hsl(var(--foreground)/0.025)]">
          <h1 className="truncate text-sm font-medium text-foreground">
            {tSettings('page.title')}
          </h1>
          <button
            type="button"
            onClick={() => {
              navigate('/')
            }}
            className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors duration-150 hover:bg-secondary hover:text-foreground focus:outline-none focus-visible:ring-1 focus-visible:ring-ring"
            title={tCommon('actions.close')}
            aria-label={tCommon('actions.close')}
          >
            <X size={16} />
          </button>
        </div>

        {/* Content */}
        <SettingsLayout
          categories={categories}
          searchIndex={searchIndex}
          initialSectionId={scrollSectionId}
          initialAnchorId={scrollAnchorId}
          sectionRequestKey={sectionRequestKey}
        >
          {/* Terminal Appearance Section */}
          <SettingsSection id="appearance">
            <div className="space-y-4 border-b border-border/70 pb-6">
              <div className="flex items-center gap-2">
                <Palette size={16} className="text-primary" />
                <h2 className="text-base font-medium text-foreground">
                  {tSettings('categories.appearance')}
                </h2>
              </div>

              <ThemeLibrary />

              <SettingsGroup>
                <SettingsRow
                  label={tSettings('language.title')}
                  onReset={resetTo(
                    languagePreference,
                    DEFAULT_APP_SETTINGS.uiLanguage,
                    handleLanguageChange
                  )}
                  htmlFor="ui-language"
                >
                  <select
                    id="ui-language"
                    value={languagePreference}
                    onChange={(event) => handleLanguageChange(event.target.value)}
                    className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35"
                  >
                    <option value="system">{tSettings('language.system')}</option>
                    <option value="en">{tSettings('language.english')}</option>
                    <option value="zh-CN">{tSettings('language.simplifiedChinese')}</option>
                  </select>
                </SettingsRow>

                <SettingsRow
                  label={tSettings('appearance.uiZoom')}
                  onReset={resetTo(
                    uiZoomLevel,
                    DEFAULT_APP_SETTINGS.uiZoomLevel,
                    handleUiZoomChange
                  )}
                >
                  <div className="flex items-center gap-3">
                    <input
                      type="range"
                      min={UI_ZOOM_MIN}
                      max={UI_ZOOM_MAX}
                      step={UI_ZOOM_STEP}
                      value={uiZoomLevel}
                      onChange={(e) => handleUiZoomChange(parseFloat(e.target.value))}
                      className="h-2 w-32 cursor-pointer appearance-none rounded-lg bg-muted-foreground/30 accent-primary"
                    />
                    <span className="w-12 text-right font-mono tabular-nums text-xs text-muted-foreground">
                      {Math.round(uiZoomLevel * 100)}%
                    </span>
                  </div>
                </SettingsRow>

                <SettingsRow
                  label={tSettings('appearance.sidebarFontSize')}
                  onReset={resetTo(
                    sidebarFontSize,
                    DEFAULT_APP_SETTINGS.sidebarFontSize,
                    handleSidebarFontSizeChange
                  )}
                  htmlFor="sidebar-font-size"
                >
                  <div className="flex items-center gap-3">
                    <input
                      id="sidebar-font-size"
                      type="range"
                      min={SIDEBAR_FONT_SIZE_MIN}
                      max={SIDEBAR_FONT_SIZE_MAX}
                      step={1}
                      value={sidebarFontSize}
                      onChange={(e) => handleSidebarFontSizeChange(Number(e.target.value))}
                      className="h-2 w-32 cursor-pointer appearance-none rounded-lg bg-muted-foreground/30 accent-primary"
                    />
                    <span className="w-12 text-right font-mono tabular-nums text-xs text-muted-foreground">
                      {sidebarFontSize}px
                    </span>
                  </div>
                </SettingsRow>

                <SettingsRow
                  label={tSettings('appearance.uiContrast')}
                  onReset={resetTo(
                    uiContrast,
                    DEFAULT_APP_SETTINGS.uiContrast,
                    handleUiContrastChange
                  )}
                  htmlFor="ui-contrast"
                >
                  <div className="flex items-center gap-3">
                    <input
                      id="ui-contrast"
                      type="range"
                      min={UI_CONTRAST_MIN}
                      max={UI_CONTRAST_MAX}
                      step={1}
                      value={uiContrast}
                      onChange={(e) => handleUiContrastChange(Number(e.target.value))}
                      className="h-2 w-32 cursor-pointer appearance-none rounded-lg bg-muted-foreground/30 accent-primary"
                    />
                    <span className="w-12 text-right font-mono tabular-nums text-xs text-muted-foreground">
                      {uiContrast}%
                    </span>
                  </div>
                </SettingsRow>

                <SettingsRow
                  label={tSettings('appearance.floatingBallVisible')}
                  onReset={resetTo(
                    floatingBallVisible,
                    DEFAULT_APP_SETTINGS.floatingBallVisible,
                    handleFloatingBallVisibleChange
                  )}
                  htmlFor="floating-ball-visible"
                >
                  <Switch
                    id="floating-ball-visible"
                    checked={floatingBallVisible}
                    aria-label={tSettings('appearance.floatingBallVisible')}
                    onCheckedChange={(checked) => handleFloatingBallVisibleChange(checked)}
                  />
                </SettingsRow>

                <SettingsRow
                  label={tSettings('appearance.floatingBallGlow')}
                  onReset={
                    floatingBallVisible
                      ? resetTo(
                          floatingBallGlow,
                          DEFAULT_APP_SETTINGS.floatingBallGlow,
                          handleFloatingBallGlowChange
                        )
                      : undefined
                  }
                  htmlFor="floating-ball-glow"
                >
                  <div className="flex items-center gap-3">
                    <input
                      id="floating-ball-glow"
                      type="range"
                      min={FLOATING_BALL_GLOW_MIN}
                      max={FLOATING_BALL_GLOW_MAX}
                      step={FLOATING_BALL_GLOW_STEP}
                      value={floatingBallGlow}
                      disabled={!floatingBallVisible}
                      onChange={(e) => handleFloatingBallGlowChange(Number(e.target.value))}
                      className="h-2 w-32 cursor-pointer appearance-none rounded-lg bg-muted-foreground/30 accent-primary disabled:cursor-not-allowed disabled:opacity-45"
                    />
                    <span className="w-12 text-right font-mono tabular-nums text-xs text-muted-foreground">
                      {floatingBallGlow}%
                    </span>
                  </div>
                </SettingsRow>

                <SettingsRow
                  label={tSettings('appearance.tabBarPosition')}
                  onReset={resetTo(
                    tabBarPosition,
                    DEFAULT_APP_SETTINGS.tabBarPosition,
                    handleTabBarPositionChange
                  )}
                  htmlFor="tab-bar-position"
                >
                  <select
                    id="tab-bar-position"
                    aria-label={tSettings('appearance.tabBarPosition')}
                    value={tabBarPosition}
                    onChange={(e) => handleTabBarPositionChange(e.target.value)}
                    className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35"
                  >
                    <option value="top">{tSettings('options.tabBarPosition.top')}</option>
                    <option value="left">{tSettings('options.tabBarPosition.left')}</option>
                  </select>
                </SettingsRow>

                <SettingsRow
                  label={tSettings('appearance.fontFamily')}
                  onReset={resetTo(
                    fontFamily,
                    DEFAULT_APP_SETTINGS.terminalFontFamily,
                    handleFontFamilyChange
                  )}
                >
                  <select
                    value={fontFamily}
                    onChange={(e) => handleFontFamilyChange(e.target.value)}
                    className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35"
                  >
                    {FONT_FAMILY_OPTIONS.map((option) => (
                      <option key={option.value} value={option.value}>
                        {option.label}
                      </option>
                    ))}
                  </select>
                </SettingsRow>

                <SettingsRow
                  label={tSettings('appearance.symbolFont')}
                  onReset={resetTo(
                    symbolFontFamily,
                    DEFAULT_APP_SETTINGS.terminalSymbolFontFamily,
                    handleSymbolFontChange
                  )}
                  hint={tSettings('appearance.symbolFontHint')}
                >
                  <select
                    value={symbolFontFamily}
                    onChange={(e) => handleSymbolFontChange(e.target.value)}
                    className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35"
                  >
                    {SYMBOL_FONT_OPTIONS.map((option) => (
                      <option key={option.label} value={option.value}>
                        {option.value === ''
                          ? tSettings('options.symbolFont.auto')
                          : option.value === 'none'
                            ? tSettings('options.symbolFont.none')
                            : option.label}
                      </option>
                    ))}
                  </select>
                </SettingsRow>

                <SettingsRow
                  label={tSettings('appearance.fontSizeLabel')}
                  onReset={resetTo(
                    fontSize,
                    DEFAULT_APP_SETTINGS.terminalFontSize,
                    handleFontSizeChange
                  )}
                >
                  <div className="flex items-center gap-3">
                    <input
                      type="range"
                      min={10}
                      max={24}
                      value={fontSize}
                      onChange={(e) => handleFontSizeChange(parseInt(e.target.value, 10))}
                      className="h-2 w-32 cursor-pointer appearance-none rounded-lg bg-muted-foreground/30 accent-primary"
                    />
                    <span className="w-12 text-right font-mono tabular-nums text-xs text-muted-foreground">
                      {fontSize}px
                    </span>
                  </div>
                </SettingsRow>

                <SettingsRow
                  label={tSettings('appearance.bufferSize')}
                  onReset={resetTo(
                    bufferSize,
                    DEFAULT_APP_SETTINGS.terminalBufferSize,
                    handleBufferSizeChange
                  )}
                  hint={tSettings('appearance.bufferHint')}
                >
                  <select
                    value={bufferSize}
                    onChange={(e) => handleBufferSizeChange(parseInt(e.target.value, 10))}
                    className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 font-mono tabular-nums text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35"
                  >
                    {BUFFER_SIZE_OPTIONS.map((option) => (
                      <option key={option.value} value={option.value}>
                        {tSettings('options.lineCount', {
                          count: option.value,
                          formattedCount: formatNumber(option.value)
                        })}
                      </option>
                    ))}
                  </select>
                </SettingsRow>

                <SettingsRow
                  label={tSettings('appearance.maxTerminals')}
                  onReset={resetTo(
                    maxTerminals,
                    DEFAULT_APP_SETTINGS.maxTerminalsPerProject,
                    handleMaxTerminalsChange
                  )}
                >
                  <select
                    value={maxTerminals}
                    onChange={(e) => handleMaxTerminalsChange(parseInt(e.target.value, 10))}
                    className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 font-mono tabular-nums text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35"
                  >
                    {MAX_TERMINALS_OPTIONS.map((option) => (
                      <option key={option.value} value={option.value}>
                        {tSettings('options.terminalCount', { count: option.value })}
                      </option>
                    ))}
                  </select>
                </SettingsRow>

                <SettingsRow
                  label={tSettings('appearance.renderer')}
                  onReset={resetTo(
                    terminalRenderer,
                    DEFAULT_APP_SETTINGS.terminalRenderer,
                    handleRendererChange
                  )}
                  hint={tSettings('appearance.rendererHint')}
                >
                  <select
                    value={terminalRenderer}
                    onChange={(e) => handleRendererChange(e.target.value)}
                    className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35"
                  >
                    {TERMINAL_RENDERER_OPTIONS.map((option) => (
                      <option key={option.value} value={option.value}>
                        {tSettings(TERMINAL_RENDERER_TRANSLATION_KEYS[option.value])}
                      </option>
                    ))}
                  </select>
                </SettingsRow>

                <TerminalBackgroundSettings />
                <SettingsRow
                  label={tSettings('appearance.screenReader')}
                  onReset={resetTo(
                    terminalScreenReaderMode,
                    DEFAULT_APP_SETTINGS.terminalScreenReaderMode,
                    handleScreenReaderModeToggle
                  )}
                  hint={tSettings('appearance.screenReaderHint')}
                  htmlFor="terminal-screen-reader-switch"
                >
                  <Switch
                    id="terminal-screen-reader-switch"
                    checked={terminalScreenReaderMode}
                    aria-label={tSettings('appearance.screenReader')}
                    onCheckedChange={(checked) => handleScreenReaderModeToggle(checked)}
                  />
                </SettingsRow>

                <SettingsRow
                  label={tSettings('appearance.images')}
                  onReset={resetTo(
                    terminalImages,
                    DEFAULT_APP_SETTINGS.terminalImages,
                    handleTerminalImagesToggle
                  )}
                  hint={tSettings('appearance.imagesHint')}
                  htmlFor="terminal-images-switch"
                >
                  <Switch
                    id="terminal-images-switch"
                    checked={terminalImages}
                    aria-label={tSettings('appearance.images')}
                    onCheckedChange={(checked) => handleTerminalImagesToggle(checked)}
                  />
                </SettingsRow>
              </SettingsGroup>

              {/* Terminal Preview */}
              <div className="max-w-[720px]">
                <div
                  className="rounded-lg border border-border/70 bg-terminal-bg p-4 text-terminal-fg"
                  style={{
                    fontFamily: fontFamily,
                    fontSize: `${fontSize}px`,
                    lineHeight: 1.25
                  }}
                >
                  <div>$ echo "Hello, World!"</div>
                  <div>Hello, World!</div>
                  <div>$ ls -la</div>
                  <div>drwxr-xr-x 5 user staff 160 Jan 11 10:00 .</div>
                </div>
              </div>
            </div>
          </SettingsSection>

          {/* Default Shell Section */}
          <SettingsSection id="shell">
            <div className="space-y-4 border-b border-border/70 pb-6">
              <div className="flex items-center gap-2">
                <Terminal size={16} className="text-primary" />
                <h2 className="text-base font-medium text-foreground">
                  {tSettings('categories.shell')}
                </h2>
              </div>
              <SettingsGroup>
                <SettingsRow
                  label={tSettings('shell.label')}
                  onReset={resetTo(
                    defaultShell,
                    DEFAULT_APP_SETTINGS.defaultShell,
                    handleDefaultShellChange
                  )}
                  hint={tSettings('shell.overrideHint')}
                >
                  <select
                    value={(() => {
                      // Normalize the stored defaultShell for display
                      // If it's a path, use it directly; if it's a name, find matching shell's path
                      if (!defaultShell) return ''
                      if (defaultShell.includes('\\') || defaultShell.includes('/')) {
                        return defaultShell
                      }
                      // Find shell by name or by basename of path
                      const match = availableShells?.available.find((s) => {
                        if (s.name === defaultShell) return true
                        const pathBasename = s.path.split(/[\\/]/).pop()
                        return pathBasename === defaultShell
                      })
                      return match?.path ?? defaultShell
                    })()}
                    onChange={(e) => handleDefaultShellChange(e.target.value)}
                    className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35"
                  >
                    <option value="">{tSettings('shell.systemDefault')}</option>
                    {availableShells?.available?.map((shell) => (
                      <option key={shell.path} value={shell.path}>
                        {shell.displayName}
                      </option>
                    ))}
                  </select>
                </SettingsRow>

                <SettingsRow
                  label={tSettings('shell.shellIntegration')}
                  onReset={resetTo(
                    shellIntegration,
                    DEFAULT_APP_SETTINGS.shellIntegration,
                    handleShellIntegrationToggle
                  )}
                  htmlFor="shell-integration-switch"
                >
                  <Switch
                    id="shell-integration-switch"
                    checked={shellIntegration}
                    aria-label={tSettings('shell.shellIntegration')}
                    onCheckedChange={(checked) => handleShellIntegrationToggle(checked)}
                  />
                </SettingsRow>

                <TermulCliInstall />
              </SettingsGroup>
            </div>
          </SettingsSection>

          {/* Terminal Behavior Section */}
          <SettingsSection id="behavior">
            <div className="space-y-4 border-b border-border/70 pb-6">
              <div className="flex items-center gap-2">
                <Sliders size={16} className="text-primary" />
                <h2 className="text-base font-medium text-foreground">
                  {tSettings('categories.behavior')}
                </h2>
              </div>

              <SettingsGroup title={tSettings('behavior.clipboard')}>
                {(['confirmMultilinePaste', 'copyOnSelect', 'allowOsc52'] as const).map((key) => {
                  const label = tSettings(`behavior.${key}`)
                  const update = (value: boolean) => updateSetting(key, value)
                  return (
                    <SettingsRow
                      key={key}
                      label={label}
                      htmlFor={key}
                      onReset={resetTo(preferences[key], DEFAULT_APP_SETTINGS[key], update)}
                    >
                      <Switch
                        id={key}
                        checked={preferences[key]}
                        aria-label={label}
                        onCheckedChange={update}
                      />
                    </SettingsRow>
                  )
                })}
              </SettingsGroup>
              <SettingsGroup title={tSettings('behavior.terminalClose')}>
                <SettingsRow
                  label={tSettings('behavior.confirmTerminalTerminate')}
                  onReset={resetTo(
                    confirmTerminalTerminate,
                    DEFAULT_APP_SETTINGS.confirmTerminalTerminate,
                    handleConfirmTerminalTerminateToggle
                  )}
                  hint={tSettings('behavior.confirmTerminalTerminateHint')}
                  htmlFor="confirm-terminal-terminate"
                >
                  <Switch
                    id="confirm-terminal-terminate"
                    checked={confirmTerminalTerminate}
                    aria-label={tSettings('behavior.confirmTerminalTerminate')}
                    onCheckedChange={(checked) =>
                      void handleConfirmTerminalTerminateToggle(checked)
                    }
                  />
                </SettingsRow>

                <SettingsRow
                  label={tSettings('behavior.confirmTerminalClose')}
                  onReset={resetTo(
                    confirmTerminalClose,
                    DEFAULT_APP_SETTINGS.confirmTerminalClose,
                    handleConfirmTerminalCloseToggle
                  )}
                  hint={tSettings('behavior.confirmTerminalCloseHint')}
                  htmlFor="confirm-terminal-close"
                >
                  <Switch
                    id="confirm-terminal-close"
                    checked={confirmTerminalClose}
                    aria-label={tSettings('behavior.confirmTerminalClose')}
                    onCheckedChange={(checked) => void handleConfirmTerminalCloseToggle(checked)}
                  />
                </SettingsRow>

                <SettingsRow
                  label={tSettings('behavior.resumeAgentSessions')}
                  onReset={resetTo(
                    resumeAgentSessionsOnRestore,
                    DEFAULT_APP_SETTINGS.resumeAgentSessionsOnRestore,
                    handleResumeAgentSessionsToggle
                  )}
                  hint={tSettings('behavior.resumeAgentSessionsHint')}
                  htmlFor="resume-agent-sessions"
                >
                  <Switch
                    id="resume-agent-sessions"
                    checked={resumeAgentSessionsOnRestore}
                    aria-label={tSettings('behavior.resumeAgentSessions')}
                    onCheckedChange={(checked) => void handleResumeAgentSessionsToggle(checked)}
                  />
                </SettingsRow>

                <SettingsRow
                  label={tSettings('behavior.enableOrphanDetection')}
                  onReset={resetTo(
                    orphanDetectionEnabled,
                    DEFAULT_APP_SETTINGS.orphanDetectionEnabled,
                    handleOrphanDetectionToggle
                  )}
                  hint={tSettings('behavior.orphanDetectionHint')}
                  htmlFor="orphan-detection-toggle"
                >
                  <Switch
                    id="orphan-detection-toggle"
                    checked={orphanDetectionEnabled}
                    aria-label={tSettings('behavior.enableOrphanDetection')}
                    onCheckedChange={(checked) => void handleOrphanDetectionToggle(checked)}
                  />
                </SettingsRow>

                <SettingsRow
                  label={tSettings('behavior.cleanupTimeout')}
                  onReset={
                    orphanDetectionEnabled
                      ? resetTo(
                          orphanDetectionTimeout,
                          DEFAULT_APP_SETTINGS.orphanDetectionTimeout,
                          handleOrphanTimeoutChange
                        )
                      : undefined
                  }
                >
                  <select
                    value={orphanDetectionTimeout ?? 600000}
                    onChange={(e) =>
                      void handleOrphanTimeoutChange(
                        e.target.value ? parseInt(e.target.value, 10) : null
                      )
                    }
                    disabled={!orphanDetectionEnabled}
                    className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 font-mono tabular-nums text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35 disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    {ORPHAN_TIMEOUT_OPTIONS.map((option) => (
                      <option key={option.value} value={option.value}>
                        {formatDurationOption(option.value / 1000)}
                      </option>
                    ))}
                  </select>
                </SettingsRow>
              </SettingsGroup>

              <DesktopCapabilitiesSettings />

              <SettingsGroup title={tSettings('behavior.autoSave')}>
                <SettingsRow
                  label={tSettings('behavior.enableAutoSave')}
                  onReset={resetTo(
                    editorAutoSave,
                    DEFAULT_APP_SETTINGS.editorAutoSave,
                    handleEditorAutoSaveToggle
                  )}
                  hint={tSettings('behavior.autoSaveHint')}
                  htmlFor="editor-auto-save-switch"
                >
                  <Switch
                    id="editor-auto-save-switch"
                    checked={editorAutoSave}
                    aria-label={tSettings('behavior.enableAutoSave')}
                    onCheckedChange={(checked) => void handleEditorAutoSaveToggle(checked)}
                  />
                </SettingsRow>

                <SettingsRow
                  label={tSettings('behavior.autoSaveDelay')}
                  onReset={
                    editorAutoSave
                      ? resetTo(
                          editorAutoSaveDelayMs,
                          DEFAULT_APP_SETTINGS.editorAutoSaveDelayMs,
                          handleEditorAutoSaveDelayChange
                        )
                      : undefined
                  }
                >
                  <select
                    value={
                      EDITOR_AUTO_SAVE_DELAY_OPTIONS.some(
                        (option) => option.value === editorAutoSaveDelayMs
                      )
                        ? editorAutoSaveDelayMs
                        : DEFAULT_APP_SETTINGS.editorAutoSaveDelayMs
                    }
                    onChange={(e) =>
                      void handleEditorAutoSaveDelayChange(parseInt(e.target.value, 10))
                    }
                    disabled={!editorAutoSave}
                    aria-label={tSettings('behavior.autoSaveDelayAria')}
                    className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 font-mono tabular-nums text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35 disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    {EDITOR_AUTO_SAVE_DELAY_OPTIONS.map((option) => (
                      <option key={option.value} value={option.value}>
                        {formatEditorDelayOption(option.value)}
                      </option>
                    ))}
                  </select>
                </SettingsRow>
              </SettingsGroup>

              <SettingsGroup title={tSettings('behavior.editor')}>
                <SettingsRow
                  label={tSettings('behavior.vimMode')}
                  hint={tSettings('behavior.vimModeHint')}
                  onReset={resetTo(vimMode, DEFAULT_APP_SETTINGS.vimMode, (value) =>
                    updateSetting('vimMode', value)
                  )}
                  htmlFor="editor-vim-mode-switch"
                >
                  <Switch
                    id="editor-vim-mode-switch"
                    checked={vimMode}
                    aria-label={tSettings('behavior.vimMode')}
                    onCheckedChange={(checked) => void updateSetting('vimMode', checked)}
                  />
                </SettingsRow>
              </SettingsGroup>

              <LanguageServers
                onChange={(enabled) => void updateSetting('languageServers', enabled)}
              />

              <SettingsGroup title={tSettings('behavior.documentOpen')}>
                <SettingsRow
                  label={tSettings('behavior.externalFileDefaultProject')}
                  onReset={resetTo(
                    externalFileDefaultProjectId,
                    DEFAULT_APP_SETTINGS.externalFileDefaultProjectId,
                    (value) => updateSetting('externalFileDefaultProjectId', value)
                  )}
                  htmlFor="external-file-default-project"
                >
                  <select
                    id="external-file-default-project"
                    value={externalFileDefaultProjectId ?? ''}
                    onChange={(e) => handleExternalFileDefaultProjectChange(e.target.value)}
                    className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35"
                  >
                    <option value="">{tSettings('behavior.externalFileDefaultProjectAuto')}</option>
                    {projects
                      .filter((project) => !project.isArchived)
                      .map((project) => (
                        <option key={project.id} value={project.id}>
                          {project.name}
                        </option>
                      ))}
                  </select>
                </SettingsRow>

                <SettingsRow
                  label={tSettings('behavior.externalFileOpenTarget')}
                  onReset={resetTo(
                    externalFileOpenTarget,
                    DEFAULT_APP_SETTINGS.externalFileOpenTarget,
                    handleExternalFileOpenTargetChange
                  )}
                  htmlFor="external-file-open-target"
                >
                  <select
                    id="external-file-open-target"
                    value={externalFileOpenTarget}
                    onChange={(e) => handleExternalFileOpenTargetChange(e.target.value)}
                    className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35"
                  >
                    <option value="floating">{tSettings('behavior.documentOpenFloating')}</option>
                    <option value="editor-tab">
                      {tSettings('behavior.documentOpenEditorTab')}
                    </option>
                  </select>
                </SettingsRow>

                <SettingsRow
                  label={tSettings('behavior.terminalFileOpenTarget')}
                  onReset={resetTo(
                    terminalFileOpenTarget,
                    DEFAULT_APP_SETTINGS.terminalFileOpenTarget,
                    handleTerminalFileOpenTargetChange
                  )}
                  htmlFor="terminal-file-open-target"
                >
                  <select
                    id="terminal-file-open-target"
                    value={terminalFileOpenTarget}
                    onChange={(e) => handleTerminalFileOpenTargetChange(e.target.value)}
                    className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35"
                  >
                    <option value="floating">{tSettings('behavior.documentOpenFloating')}</option>
                    <option value="editor-tab">
                      {tSettings('behavior.documentOpenEditorTab')}
                    </option>
                  </select>
                </SettingsRow>
              </SettingsGroup>

              <AttentionNotificationsSettings />
            </div>
          </SettingsSection>

          {/* New Project Defaults Section */}
          <SettingsSection id="project-defaults">
            <div className="space-y-4 border-b border-border/70 pb-6">
              <div className="flex items-center gap-2">
                <Monitor size={16} className="text-primary" />
                <h2 className="text-base font-medium text-foreground">
                  {tSettings('categories.projectDefaults')}
                </h2>
              </div>
              <SettingsGroup>
                <SettingsRow
                  label={tSettings('projectDefaults.color')}
                  onReset={resetTo(
                    defaultProjectColor,
                    DEFAULT_APP_SETTINGS.defaultProjectColor,
                    (value) => updateSetting('defaultProjectColor', value)
                  )}
                >
                  <div className="flex flex-wrap gap-2">
                    {availableColors.map((color) => {
                      const colors = getColorClasses(color)
                      return (
                        <button
                          key={color}
                          type="button"
                          onClick={() => handleDefaultProjectColorChange(color)}
                          className={cn(
                            'size-6 rounded-full transition-[opacity,box-shadow]',
                            colors.bg,
                            defaultProjectColor === color
                              ? 'ring-2 ring-current ring-offset-2 ring-offset-background'
                              : 'hover:opacity-80'
                          )}
                          title={tSettings(`projectDefaults.colors.${color}`, {
                            defaultValue: color
                          })}
                        />
                      )
                    })}
                  </div>
                </SettingsRow>
              </SettingsGroup>
            </div>
          </SettingsSection>

          {/* AI Agents Section */}
          <SettingsSection id="ai-agents">
            <div className="space-y-4 border-b border-border/70 pb-6">
              <div className="flex items-center gap-2">
                <Bot size={16} className="text-primary" />
                <h2 className="text-base font-medium text-foreground">
                  {tSettings('categories.aiAgents')}
                </h2>
              </div>
              <div className="max-w-[720px] space-y-4">
                <AcpAgentsSettings />
                <AgentChatDisplaySettings />
                <CliResumeDefaultsSettings />
                <SettingsGroup>
                  <SettingsRow
                    label={tSettings('aiAgents.preferLocalNpmInstall')}
                    onReset={
                      isTauriContext()
                        ? resetTo(
                            acpPreferLocalNpmInstall,
                            DEFAULT_APP_SETTINGS.acpPreferLocalNpmInstall,
                            handleAcpPreferLocalNpmInstallToggle
                          )
                        : undefined
                    }
                    hint={tSettings('aiAgents.preferLocalNpmInstallHint')}
                    htmlFor="acp-prefer-local-npm-switch"
                  >
                    <Switch
                      id="acp-prefer-local-npm-switch"
                      checked={acpPreferLocalNpmInstall}
                      aria-label={tSettings('aiAgents.preferLocalNpmInstall')}
                      disabled={!isTauriContext()}
                      onCheckedChange={(checked) =>
                        void handleAcpPreferLocalNpmInstallToggle(checked)
                      }
                    />
                  </SettingsRow>
                  <SettingsRow
                    label={tSettings('aiAgents.prewarm')}
                    onReset={resetTo(
                      acpPrewarm,
                      DEFAULT_APP_SETTINGS.acpPrewarm,
                      handleAcpPrewarmToggle
                    )}
                    hint={tSettings('aiAgents.prewarmHint')}
                    htmlFor="acp-prewarm-switch"
                  >
                    <Switch
                      id="acp-prewarm-switch"
                      checked={acpPrewarm}
                      aria-label={tSettings('aiAgents.prewarm')}
                      onCheckedChange={(checked) => void handleAcpPrewarmToggle(checked)}
                    />
                  </SettingsRow>
                  <SettingsRow
                    label={tSettings('aiAgents.turnTimeout')}
                    onReset={
                      isTauriContext()
                        ? resetTo(
                            acpTurnTimeoutSecs,
                            DEFAULT_APP_SETTINGS.acpTurnTimeoutSecs,
                            handleAcpTurnTimeoutChange
                          )
                        : undefined
                    }
                  >
                    <select
                      value={acpTurnTimeoutSecs === null ? 'null' : String(acpTurnTimeoutSecs)}
                      onChange={(e) =>
                        void handleAcpTurnTimeoutChange(
                          e.target.value === 'null' ? null : parseInt(e.target.value, 10)
                        )
                      }
                      disabled={!isTauriContext()}
                      className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 font-mono tabular-nums text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35 disabled:cursor-not-allowed disabled:opacity-50"
                    >
                      {ACP_TURN_TIMEOUT_OPTIONS.map((option) => (
                        <option
                          key={option.value === null ? 'null' : String(option.value)}
                          value={option.value === null ? 'null' : String(option.value)}
                        >
                          {option.value === null
                            ? tSettings('options.environmentUnlimited')
                            : formatDurationOption(option.value)}
                        </option>
                      ))}
                    </select>
                  </SettingsRow>
                  <SettingsRow
                    label={tSettings('aiAgents.turnIdleTimeout')}
                    onReset={
                      isTauriContext()
                        ? resetTo(
                            acpTurnIdleTimeoutSecs,
                            DEFAULT_APP_SETTINGS.acpTurnIdleTimeoutSecs,
                            handleAcpTurnIdleTimeoutChange
                          )
                        : undefined
                    }
                    htmlFor="acp-turn-idle-timeout"
                  >
                    <select
                      id="acp-turn-idle-timeout"
                      value={
                        acpTurnIdleTimeoutSecs === null ? 'null' : String(acpTurnIdleTimeoutSecs)
                      }
                      onChange={(e) =>
                        void handleAcpTurnIdleTimeoutChange(
                          e.target.value === 'null' ? null : parseInt(e.target.value, 10)
                        )
                      }
                      disabled={!isTauriContext()}
                      className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 font-mono tabular-nums text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35 disabled:cursor-not-allowed disabled:opacity-50"
                    >
                      {ACP_TURN_IDLE_TIMEOUT_OPTIONS.map((option) => (
                        <option
                          key={option.value === null ? 'null' : String(option.value)}
                          value={option.value === null ? 'null' : String(option.value)}
                        >
                          {option.value === null
                            ? tSettings('options.environmentUnlimited')
                            : formatDurationOption(option.value)}
                        </option>
                      ))}
                    </select>
                  </SettingsRow>
                  <SettingsRow
                    label={tSettings('aiAgents.sessionNewTimeout')}
                    onReset={
                      isTauriContext()
                        ? resetTo(
                            acpSessionNewTimeoutSecs,
                            DEFAULT_APP_SETTINGS.acpSessionNewTimeoutSecs,
                            handleAcpSessionNewTimeoutChange
                          )
                        : undefined
                    }
                    htmlFor="acp-session-new-timeout"
                  >
                    <select
                      id="acp-session-new-timeout"
                      value={
                        acpSessionNewTimeoutSecs === null
                          ? 'null'
                          : String(acpSessionNewTimeoutSecs)
                      }
                      onChange={(e) =>
                        void handleAcpSessionNewTimeoutChange(
                          e.target.value === 'null' ? null : parseInt(e.target.value, 10)
                        )
                      }
                      disabled={!isTauriContext()}
                      className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 font-mono tabular-nums text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35 disabled:cursor-not-allowed disabled:opacity-50"
                    >
                      {ACP_SESSION_NEW_TIMEOUT_OPTIONS.map((option) => (
                        <option
                          key={option.value === null ? 'null' : String(option.value)}
                          value={option.value === null ? 'null' : String(option.value)}
                        >
                          {option.value === null
                            ? tSettings('options.environment60Seconds')
                            : formatDurationOption(option.value)}
                        </option>
                      ))}
                    </select>
                  </SettingsRow>
                  <SettingsRow
                    label={tSettings('aiAgents.sessionReopenTimeout')}
                    onReset={
                      isTauriContext()
                        ? resetTo(
                            acpSessionReopenTimeoutSecs,
                            DEFAULT_APP_SETTINGS.acpSessionReopenTimeoutSecs,
                            handleAcpSessionReopenTimeoutChange
                          )
                        : undefined
                    }
                    htmlFor="acp-session-reopen-timeout"
                  >
                    <select
                      id="acp-session-reopen-timeout"
                      value={
                        acpSessionReopenTimeoutSecs === null
                          ? 'null'
                          : String(acpSessionReopenTimeoutSecs)
                      }
                      onChange={(e) =>
                        void handleAcpSessionReopenTimeoutChange(
                          e.target.value === 'null' ? null : parseInt(e.target.value, 10)
                        )
                      }
                      disabled={!isTauriContext()}
                      className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 font-mono tabular-nums text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35 disabled:cursor-not-allowed disabled:opacity-50"
                    >
                      {ACP_SESSION_REOPEN_TIMEOUT_OPTIONS.map((option) => (
                        <option
                          key={option.value === null ? 'null' : String(option.value)}
                          value={option.value === null ? 'null' : String(option.value)}
                        >
                          {option.value === null
                            ? tSettings('options.environment60Seconds')
                            : formatDurationOption(option.value)}
                        </option>
                      ))}
                    </select>
                  </SettingsRow>
                  <SettingsRow
                    label={tSettings('aiAgents.firstPromptWarmup')}
                    onReset={
                      isTauriContext()
                        ? resetTo(
                            acpFirstPromptWarmupSecs,
                            DEFAULT_APP_SETTINGS.acpFirstPromptWarmupSecs,
                            handleAcpFirstPromptWarmupChange
                          )
                        : undefined
                    }
                    htmlFor="acp-first-prompt-warmup"
                  >
                    <select
                      id="acp-first-prompt-warmup"
                      value={
                        acpFirstPromptWarmupSecs === null
                          ? 'null'
                          : String(acpFirstPromptWarmupSecs)
                      }
                      onChange={(e) =>
                        void handleAcpFirstPromptWarmupChange(
                          e.target.value === 'null' ? null : parseInt(e.target.value, 10)
                        )
                      }
                      disabled={!isTauriContext()}
                      className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 font-mono tabular-nums text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35 disabled:cursor-not-allowed disabled:opacity-50"
                    >
                      {ACP_FIRST_PROMPT_WARMUP_OPTIONS.map((option) => (
                        <option
                          key={option.value === null ? 'null' : String(option.value)}
                          value={option.value === null ? 'null' : String(option.value)}
                        >
                          {option.value === null
                            ? tSettings('options.environment45Seconds')
                            : option.value === 0
                              ? tSettings('options.disabled')
                              : formatDurationOption(option.value)}
                        </option>
                      ))}
                    </select>
                  </SettingsRow>
                </SettingsGroup>
              </div>
            </div>
          </SettingsSection>

          {/* Agent Hooks Section */}
          <SettingsSection id="agent-hooks">
            <div className="space-y-4 border-b border-border/70 pb-6">
              <div className="flex items-center gap-2">
                <Webhook size={16} className="text-primary" />
                <h2 className="text-base font-medium text-foreground">
                  {tSettings('categories.hooks')}
                </h2>
              </div>
              <div className="max-w-[720px] space-y-6">
                <AgentHooksSettings />
                <AgentHookSessionsPanel />
              </div>
            </div>
          </SettingsSection>

          {/* Open In & Links Section */}
          <SettingsSection id="open-in-links">
            <div className="space-y-4 border-b border-border/70 pb-6">
              <div className="flex items-center gap-2">
                <ExternalLink size={16} className="text-primary" />
                <h2 className="text-base font-medium text-foreground">
                  {tSettings('categories.openInLinks')}
                </h2>
              </div>
              <OpenInAndLinksSettings />
            </div>
          </SettingsSection>

          {/* Workspace Operations Section (Usage, Multi-Account, Doctor, Cleanup, GitHub) */}
          <SettingsSection id="workspace-ops">
            <div className="space-y-4 border-b border-border/70 pb-6">
              <div className="flex items-center gap-2">
                <Activity size={16} className="text-primary" />
                <h2 className="text-base font-medium text-foreground">
                  {tSettings('categories.workspaceOps')}
                </h2>
              </div>
              <div className="max-w-[720px]">
                <WorkspaceOpsSettings />
              </div>
            </div>
          </SettingsSection>

          <SettingsSection id="remote-access">
            <div className="space-y-4 border-b border-border/70 pb-6">
              <div className="flex items-center gap-2">
                <Monitor size={16} className="text-primary" />
                <h2 className="text-base font-medium text-foreground">
                  {tSettings('categories.remoteAccess')}
                </h2>
              </div>
              <div className="max-w-[720px]">
                <RemoteAccessCenter
                  section={remoteSection}
                  requestKey={
                    !isRemoteTabSwitch && initialSectionId === 'remote-access'
                      ? location.key
                      : undefined
                  }
                />
              </div>
            </div>
          </SettingsSection>

          <SettingsSection id="shortcuts">
            <div className="space-y-4 border-b border-border/70 pb-6">
              <div className="flex max-w-[720px] items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <Keyboard size={16} className="text-primary" />
                  <h2 className="text-base font-medium text-foreground">
                    {tSettings('categories.shortcuts')}
                  </h2>
                </div>
                <button
                  type="button"
                  onClick={() => setIsResetShortcutsDialogOpen(true)}
                  className="inline-flex items-center gap-1.5 text-xs text-muted-foreground transition-colors hover:text-foreground"
                >
                  <RotateCcw size={12} />
                  {tSettings('shortcuts.resetAll')}
                </button>
              </div>
              <div className="max-w-[720px] space-y-4">
                {/* Terminal Shortcut Policy (P0-8) */}
                <SettingsGroup
                  title={tSettings('shortcuts.terminalPolicyTitle')}
                  id="terminal-shortcut-policy"
                >
                  <SettingsRow
                    label={tSettings('shortcuts.conflictPriority')}
                    hint={
                      terminalShortcutPolicy === 'app-first'
                        ? tSettings('shortcuts.appFirstHint')
                        : tSettings('shortcuts.terminalFirstHint')
                    }
                  >
                    <fieldset
                      aria-label={tSettings('shortcuts.terminalPolicyTitle')}
                      className="inline-flex rounded-md border border-border/70 bg-secondary/35 p-0.5"
                    >
                      {(
                        [
                          { value: 'app-first', label: tSettings('shortcuts.appFirst') },
                          { value: 'terminal-first', label: tSettings('shortcuts.terminalFirst') }
                        ] as const
                      ).map((option) => {
                        const active = terminalShortcutPolicy === option.value
                        return (
                          <button
                            key={option.value}
                            type="button"
                            aria-pressed={active}
                            onClick={() => setTerminalShortcutPolicy(option.value)}
                            className={cn(
                              'rounded px-2.5 py-1 text-xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring',
                              active
                                ? 'bg-background text-foreground shadow-sm'
                                : 'text-muted-foreground hover:text-foreground'
                            )}
                          >
                            {option.label}
                          </button>
                        )
                      })}
                    </fieldset>
                  </SettingsRow>
                </SettingsGroup>

                {/* macOS AppleSymbolicHotKeys (118–126) Conflict Warning (P2-5) */}
                {systemHotkeyConflicts.length > 0 ? (
                  <div
                    role="status"
                    data-testid="system-hotkey-conflicts"
                    className="space-y-2 rounded-lg border border-warning/40 bg-warning/10 px-3.5 py-3"
                  >
                    <div className="flex items-start gap-2">
                      <AlertCircle
                        size={15}
                        className="mt-0.5 shrink-0 text-warning"
                        aria-hidden="true"
                      />
                      <div className="min-w-0 flex-1 space-y-1">
                        <div className="text-xs font-medium text-foreground">
                          {tSettings('shortcuts.systemHotkeyConflictsTitle', {
                            count: systemHotkeyConflicts.length
                          })}
                        </div>
                        <p className="text-2xs text-muted-foreground">
                          {tSettings('shortcuts.systemHotkeyConflictsHint')}
                        </p>
                      </div>
                    </div>
                    <div className="flex flex-wrap gap-1.5 pl-6">
                      {systemHotkeyConflicts.map((conflict) => (
                        <span
                          key={conflict.id}
                          className="inline-flex items-center gap-1.5 rounded-full border border-warning/40 bg-background/80 px-2 py-0.5 text-2xs text-foreground"
                          title={`${conflict.source} #${conflict.id}: ${conflict.action}`}
                        >
                          <kbd className="font-mono font-medium text-warning">{conflict.chord}</kbd>
                          <span className="text-muted-foreground">{conflict.action}</span>
                        </span>
                      ))}
                    </div>
                  </div>
                ) : null}

                <KeybindingSchemePicker />
                <div className="relative">
                  <Search
                    size={14}
                    className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-muted-foreground"
                  />
                  <input
                    type="search"
                    value={shortcutQuery}
                    onChange={(event) => setShortcutQuery(event.target.value)}
                    placeholder={tShell('shortcuts.searchPlaceholder')}
                    aria-label={tShell('shortcuts.searchPlaceholder')}
                    className="w-full rounded-md border border-border bg-secondary/30 py-1.5 pl-8 pr-3 text-sm text-foreground placeholder:text-muted-foreground focus:border-primary focus:outline-none"
                  />
                </div>
                {shortcutGroups.length === 0 ? (
                  <div className="rounded-md border border-dashed border-border px-3 py-6 text-center text-sm text-muted-foreground">
                    {tShell('shortcuts.noMatches')}
                  </div>
                ) : (
                  <div className="space-y-6">
                    {shortcutGroups.map(({ category, items }) => (
                      <SettingsGroup
                        key={category}
                        title={tShell(`shortcuts.categories.${category}`)}
                      >
                        {items.map((shortcut) => (
                          <ShortcutRecorder
                            key={shortcut.id}
                            shortcut={shortcut}
                            allShortcuts={shortcuts}
                            onUpdate={updateShortcut}
                            onReset={resetShortcut}
                            conflicts={shortcutConflicts[shortcut.id]}
                          />
                        ))}
                      </SettingsGroup>
                    ))}
                  </div>
                )}
              </div>
            </div>
          </SettingsSection>

          {/* Updates Section (isolated selectors so progress ticks stay local) */}
          <UpdatesSettingsSection />

          {/* The background Cores and what they hold. Desktop-only: a browser
              client has no local processes to inspect. */}
          {isSettingsCategoryAvailable('runtime', HOST) && (
            <SettingsSection id="runtime">
              <div className="space-y-4 border-b border-border/70 pb-6">
                <div className="flex items-center gap-2">
                  <Activity size={16} className="text-primary" />
                  <h2 className="text-base font-medium text-foreground">
                    {tSettings('categories.runtime')}
                  </h2>
                </div>
                <CoreRuntimeSettings />
              </div>
            </SettingsSection>
          )}

          {/* macOS privacy (TCC) grants */}
          {isSettingsCategoryAvailable('privacy', HOST) && (
            <SettingsSection id="privacy">
              <div className="space-y-4 border-b border-border/70 pb-6">
                <div className="flex items-center gap-2">
                  <ShieldCheck size={16} className="text-primary" />
                  <h2 className="text-base font-medium text-foreground">
                    {tSettings('categories.privacy')}
                  </h2>
                </div>
                <MacosPermissionsSettings />
              </div>
            </SettingsSection>
          )}

          {/* Merge of data left by the pre-rename install. Desktop-only: there
              is no legacy install reachable from a browser client. */}
          {isSettingsCategoryAvailable('data-migration', HOST) && (
            <SettingsSection id="data-migration">
              <div className="space-y-4 border-b border-border/70 pb-6">
                <div className="flex items-center gap-2">
                  <HardDriveDownload size={16} className="text-primary" />
                  <h2 className="text-base font-medium text-foreground">
                    {tSettings('categories.dataMigration')}
                  </h2>
                </div>
                <DataMigrationSettings />
              </div>
            </SettingsSection>
          )}

          <SettingsSection id="diagnostics">
            <div className="space-y-4 border-b border-border/70 pb-6">
              <div className="flex items-center gap-2">
                <FileText size={16} className="text-primary" />
                <h2 className="text-base font-medium text-foreground">
                  {tSettings('categories.diagnostics')}
                </h2>
              </div>
              <div className="max-w-[720px] space-y-4">
                <div className="grid grid-cols-2 gap-3">
                  <button
                    type="button"
                    onClick={() => void logApi.revealLogDir()}
                    className="flex items-center justify-start gap-2.5 rounded-md bg-secondary/25 px-3 py-2.5 text-sm font-medium text-foreground shadow-[inset_0_1px_0_0_hsl(var(--foreground)/0.035)] transition-colors duration-150 hover:bg-secondary/50"
                  >
                    <FolderOpen size={16} className="text-muted-foreground" />
                    <div className="text-left">
                      <div>{tSettings('diagnostics.revealFolder')}</div>
                      <div className="text-3xs font-normal text-muted-foreground">
                        {tSettings('diagnostics.revealFolderHint')}
                      </div>
                    </div>
                  </button>

                  <button
                    type="button"
                    onClick={() => void logApi.exportLogFile()}
                    className="flex items-center justify-start gap-2.5 rounded-md bg-secondary/25 px-3 py-2.5 text-sm font-medium text-foreground shadow-[inset_0_1px_0_0_hsl(var(--foreground)/0.035)] transition-colors duration-150 hover:bg-secondary/50"
                  >
                    <FileText size={16} className="text-muted-foreground" />
                    <div className="text-left">
                      <div>{tSettings('diagnostics.exportFile')}</div>
                      <div className="text-3xs font-normal text-muted-foreground">
                        {tSettings('diagnostics.exportFileHint')}
                      </div>
                    </div>
                  </button>

                  <button
                    type="button"
                    onClick={() => void logApi.copyLogContents()}
                    className="flex items-center justify-start gap-2.5 rounded-md bg-secondary/25 px-3 py-2.5 text-sm font-medium text-foreground shadow-[inset_0_1px_0_0_hsl(var(--foreground)/0.035)] transition-colors duration-150 hover:bg-secondary/50"
                  >
                    <Clipboard size={16} className="text-muted-foreground" />
                    <div className="text-left">
                      <div>{tSettings('diagnostics.copyContents')}</div>
                      <div className="text-3xs font-normal text-muted-foreground">
                        {tSettings('diagnostics.copyContentsHint')}
                      </div>
                    </div>
                  </button>

                  <button
                    type="button"
                    onClick={() => void logApi.exportLogToDefault()}
                    className="flex items-center justify-start gap-2.5 rounded-md bg-secondary/25 px-3 py-2.5 text-sm font-medium text-foreground shadow-[inset_0_1px_0_0_hsl(var(--foreground)/0.035)] transition-colors duration-150 hover:bg-secondary/50"
                  >
                    <Download size={16} className="text-muted-foreground" />
                    <div className="text-left">
                      <div>{tSettings('diagnostics.exportDefault')}</div>
                      <div className="text-3xs font-normal text-muted-foreground">
                        {tSettings('diagnostics.exportDefaultHint')}
                      </div>
                    </div>
                  </button>
                </div>

                {isTauriContext() && (
                  <SettingsGroup>
                    <SettingsRow
                      label={tSettings('diagnostics.retention')}
                      onReset={resetTo(
                        logRetentionDays,
                        DEFAULT_APP_SETTINGS.logRetentionDays,
                        handleLogRetentionChange
                      )}
                      hint={tSettings('diagnostics.retentionHint')}
                      htmlFor="log-retention-days"
                    >
                      <select
                        id="log-retention-days"
                        value={logRetentionDays}
                        onChange={(e) =>
                          void handleLogRetentionChange(parseInt(e.target.value, 10))
                        }
                        className="h-8 rounded-md border border-input/80 bg-secondary/35 px-2.5 font-mono tabular-nums text-xs text-foreground outline-none transition-[border-color,background-color] duration-150 focus-visible:border-ring/70 focus-visible:bg-secondary/50 focus-visible:ring-1 focus-visible:ring-ring/35"
                      >
                        {LOG_RETENTION_OPTIONS.map((days) => (
                          <option key={days} value={days}>
                            {tSettings('diagnostics.retentionDays', { count: days })}
                          </option>
                        ))}
                      </select>
                    </SettingsRow>
                  </SettingsGroup>
                )}
              </div>
            </div>
          </SettingsSection>

          {/* Reset Section */}
          <SettingsSection id="reset">
            <div className="space-y-4 pb-6">
              <div className="flex items-center gap-2">
                <RotateCcw size={16} className="text-primary" />
                <h2 className="text-base font-medium text-foreground">
                  {tSettings('categories.reset')}
                </h2>
              </div>
              <SettingsGroup>
                <SettingsRow
                  label={tSettings('reset.button')}
                  hint={tSettings('reset.description')}
                >
                  <button
                    type="button"
                    onClick={() => setIsResetDialogOpen(true)}
                    className="inline-flex h-8 items-center gap-2 rounded-md bg-secondary/50 px-3 text-xs font-medium text-foreground transition-colors duration-150 hover:bg-secondary"
                  >
                    <RotateCcw size={14} />
                    {tSettings('reset.button')}
                  </button>
                </SettingsRow>
              </SettingsGroup>
            </div>
          </SettingsSection>
        </SettingsLayout>
      </main>

      {/* Reset Confirmation Dialog */}
      <ConfirmDialog
        isOpen={isResetDialogOpen}
        title={tSettings('reset.title')}
        message={tSettings('reset.message')}
        confirmLabel={tCommon('actions.reset')}
        cancelLabel={tCommon('actions.cancel')}
        variant="danger"
        onConfirm={handleResetConfirm}
        onCancel={() => setIsResetDialogOpen(false)}
      />

      {/* Reset Shortcuts Confirmation Dialog */}
      <ConfirmDialog
        isOpen={isResetShortcutsDialogOpen}
        title={tSettings('shortcuts.resetTitle')}
        message={tSettings('shortcuts.resetMessage')}
        confirmLabel={tCommon('actions.reset')}
        cancelLabel={tCommon('actions.cancel')}
        variant="danger"
        onConfirm={handleResetShortcutsConfirm}
        onCancel={() => setIsResetShortcutsDialogOpen(false)}
      />
    </>
  )
}
