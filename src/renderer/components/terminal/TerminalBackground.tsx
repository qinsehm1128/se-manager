import {
  type CSSProperties,
  createContext,
  type ReactNode,
  useContext,
  useEffect,
  useState
} from 'react'
import { useTranslation } from 'react-i18next'
import { toast } from '@/hooks/use-toast'
import { logFrontendError } from '@/lib/log-api'
import { useAppSettingsStore } from '@/stores/app-settings-store'
import './terminal-background.css'
import { clampOpacity, loadBackground } from './terminal-background'

const Background = createContext<CSSProperties | undefined>(undefined)
export const useTerminalBackground = () => useContext(Background)

export function TerminalBackground({ children }: { children: ReactNode }) {
  const { t } = useTranslation('settings')
  const revision = useAppSettingsStore((state) => state.settings.terminalBackground)
  const opacity = useAppSettingsStore((state) =>
    clampOpacity(state.settings.terminalBackgroundOpacity)
  )
  const [loaded, setLoaded] = useState<{ revision: string; image: string }>()
  useEffect(() => {
    if (!revision) {
      setLoaded(undefined)
      return
    }
    let stale = false
    void loadBackground(revision).then(
      (image) => {
        if (!stale) setLoaded({ revision, image })
      },
      () => {
        if (stale) return
        setLoaded(undefined)
        void logFrontendError({
          level: 'warn',
          source: 'terminal-background',
          message: 'Image unavailable; using solid color'
        })
        toast({ title: t('appearance.backgroundError'), variant: 'destructive' })
      }
    )
    return () => {
      stale = true
    }
  }, [revision, t])
  const style =
    loaded && loaded.revision === revision && opacity > 0
      ? ({
          '--terminal-wallpaper': `url("${loaded.image}")`,
          '--terminal-wallpaper-opacity': opacity / 100
        } as CSSProperties)
      : undefined
  return <Background.Provider value={style}>{children}</Background.Provider>
}
