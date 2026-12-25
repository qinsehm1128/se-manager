import { useEffect, useState } from 'react'
import type { TabBarPosition } from '@/types/settings'

/** Mirrors MOBILE_WEB_SHELL_MAX_PX (767px) without coupling to the mocked hook module. */
const PHONE_WIDTH_QUERY = '(max-width: 767px)'

/**
 * Resolve the effective workspace tab bar position.
 * Phone widths always fall back to the top/mobile layout regardless of the
 * user's desktop setting so narrow viewports never squeeze pane content.
 */
export function resolveEffectiveTabBarPosition(
  setting: TabBarPosition,
  isMobileWebShell: boolean,
  isPhoneWidth: boolean
): TabBarPosition {
  if (isMobileWebShell || isPhoneWidth) return 'top'
  return setting === 'left' ? 'left' : 'top'
}

/**
 * Tracks whether the viewport is currently at phone width (`<= 767px`), even
 * inside a narrow desktop Tauri window where `useMobileWebShell()` stays false.
 */
export function useIsPhoneWidth(): boolean {
  const [isPhoneWidth, setIsPhoneWidth] = useState(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return false
    return window.matchMedia(PHONE_WIDTH_QUERY).matches
  })

  useEffect(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return
    const mql = window.matchMedia(PHONE_WIDTH_QUERY)
    const apply = (event?: MediaQueryListEvent): void => {
      setIsPhoneWidth(event?.matches ?? mql.matches)
    }
    apply()

    if (typeof mql.addEventListener === 'function') {
      mql.addEventListener('change', apply)
      return () => mql.removeEventListener('change', apply)
    }
    if (typeof mql.addListener === 'function') {
      mql.addListener(apply)
      return () => mql.removeListener(apply)
    }
    return
  }, [])

  return isPhoneWidth
}
