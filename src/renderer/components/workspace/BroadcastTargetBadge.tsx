import { Radio, X } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { useBroadcastInputStore } from '@/stores/broadcast-input-store'

export function BroadcastTargetBadge(): React.JSX.Element {
  const { t } = useTranslation('workspace')
  const disable = useBroadcastInputStore((state) => state.disable)

  return (
    <div
      role="status"
      aria-live="polite"
      data-testid="broadcast-target-badge"
      className="pointer-events-auto absolute top-2 right-2 z-20 inline-flex items-center gap-1.5 rounded-md border border-warning/70 bg-warning/15 px-2 py-0.5 text-2xs font-medium text-warning shadow-sm backdrop-blur-sm"
    >
      <Radio size={12} className="shrink-0" aria-hidden="true" />
      <span>{t('broadcast.badge', { defaultValue: 'Broadcast' })}</span>
      <button
        type="button"
        onClick={(e) => {
          e.stopPropagation()
          disable()
        }}
        aria-label={t('broadcast.stop', { defaultValue: 'Stop broadcast input' })}
        title={t('broadcast.stop', { defaultValue: 'Stop broadcast input' })}
        className="ml-0.5 inline-flex h-4 w-4 items-center justify-center rounded-sm text-warning/80 transition-colors hover:bg-warning/20 hover:text-warning"
      >
        <X size={10} aria-hidden="true" />
      </button>
    </div>
  )
}
