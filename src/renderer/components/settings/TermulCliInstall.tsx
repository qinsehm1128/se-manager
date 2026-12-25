import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Button } from '@/components/ui/button'
import { isTauriContext } from '@/lib/tauri-runtime'
import { type CliInstallResult, installTermulCli } from '@/lib/termul-cli-api'
import { SettingsRow } from './SettingsGroup'

export function TermulCliInstall(): React.JSX.Element | null {
  const { t } = useTranslation('settings')
  const [state, setState] = useState<CliInstallResult | { code: 'pending' } | null>(null)
  if (!isTauriContext() || state?.code === 'unsupported') return null

  const pending = state?.code === 'pending'
  const installed = state?.code === 'installed'
  const message = () => {
    switch (state?.code) {
      case 'installed':
        return state.onPath
          ? t('termulCli.installed', { path: state.path })
          : t('termulCli.addToPath', { directory: state.directory })
      case 'conflict':
        return t('termulCli.conflict', { path: state.path })
      case 'missingBundle':
        return t('termulCli.missingBundle')
      default:
        return t('termulCli.unavailable')
    }
  }

  return (
    <SettingsRow
      label={t('termulCli.label')}
      hint={
        state && !pending ? (
          <span role={installed ? 'status' : 'alert'} className="select-text break-all">
            {message()}
          </span>
        ) : null
      }
    >
      <Button
        type="button"
        variant="outline"
        size="sm"
        disabled={pending || installed}
        onClick={async () => {
          setState({ code: 'pending' })
          setState(await installTermulCli())
        }}
      >
        {pending ? t('termulCli.installing') : t('termulCli.install')}
      </Button>
    </SettingsRow>
  )
}
