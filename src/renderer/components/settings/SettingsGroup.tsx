import { RotateCcw } from 'lucide-react'
import { type ReactNode, useId } from 'react'
import { useTranslation } from 'react-i18next'
import { cn } from '@/lib/utils'

export interface SettingsGroupProps {
  /** External section title rendered above the card (no redundant subtitle prose). */
  title?: ReactNode
  /** Optional compact action slot aligned to the right of the external title. */
  action?: ReactNode
  /** Card rows — typically `<SettingsRow />` elements separated by hairline dividers. */
  children: ReactNode
  className?: string
  contentClassName?: string
  id?: string
}

/**
 * Unified minimal settings card primitive (P2-3):
 *  - 720px max content width
 *  - External muted label above the surface
 *  - Hairline dividers between rows
 *  - Zero redundant helper prose
 */
export function SettingsGroup({
  title,
  action,
  children,
  className,
  contentClassName,
  id
}: SettingsGroupProps): React.JSX.Element {
  return (
    <div id={id} className={cn('w-full max-w-[720px] space-y-2', className)}>
      {title || action ? (
        <div className="flex items-center justify-between gap-2 px-1">
          {title ? (
            <h3 className="text-xs font-medium tracking-wide text-muted-foreground">{title}</h3>
          ) : (
            <span />
          )}
          {action ? <div className="flex shrink-0 items-center gap-2">{action}</div> : null}
        </div>
      ) : null}
      <div
        className={cn(
          'overflow-hidden rounded-lg border border-border/70 bg-card divide-y divide-border/60',
          contentClassName
        )}
      >
        {children}
      </div>
    </div>
  )
}

export interface SettingsRowProps {
  /** Concise setting label. */
  label: ReactNode
  /** Optional single-line secondary value/hint (omit redundant prose). */
  hint?: ReactNode
  /** Right-aligned control (Switch, Select, Input, Button, etc.). */
  children: ReactNode
  /** Optional HTML `for` attribute linking the label to a control. */
  htmlFor?: string
  /**
   * Restores the default. Pass it only while the value differs from the
   * default: the row then carries a dot and a reset button.
   */
  onReset?: () => void
  className?: string
}

/** Single 44px minimum-height row inside `<SettingsGroup />`. */
export function SettingsRow({
  label,
  hint,
  children,
  htmlFor,
  onReset,
  className
}: SettingsRowProps): React.JSX.Element {
  const { t } = useTranslation('common')
  const labelId = useId()
  const resetId = useId()
  return (
    <div
      data-settings-row="true"
      className={cn(
        'relative flex min-h-11 flex-wrap items-center justify-between gap-x-4 gap-y-2 px-4 py-2.5 text-sm sm:flex-nowrap',
        className
      )}
    >
      {onReset ? (
        <span
          aria-hidden="true"
          data-setting-modified="true"
          className="absolute left-1.5 top-1/2 size-1.5 -translate-y-1/2 rounded-full bg-primary"
        />
      ) : null}
      <div className="min-w-0 flex-1 basis-40">
        {htmlFor ? (
          <label
            id={labelId}
            htmlFor={htmlFor}
            className="block cursor-pointer font-medium text-foreground"
          >
            {label}
          </label>
        ) : (
          <div id={labelId} className="font-medium text-foreground">
            {label}
          </div>
        )}
        {hint ? <div className="text-pretty text-xs text-muted-foreground">{hint}</div> : null}
      </div>
      <div className="flex shrink-0 items-center gap-2">
        {onReset ? (
          <button
            id={resetId}
            type="button"
            onClick={onReset}
            title={t('actions.reset')}
            aria-label={t('actions.reset')}
            aria-labelledby={`${resetId} ${labelId}`}
            className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground focus:outline-none focus-visible:ring-1 focus-visible:ring-ring"
          >
            <RotateCcw size={12} aria-hidden="true" />
          </button>
        ) : null}
        {children}
      </div>
    </div>
  )
}
