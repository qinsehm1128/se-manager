import { createContext, type ReactNode, useContext } from 'react'
import { i18n } from '@/i18n'
import { requestConfirm } from '@/lib/in-app-confirm'
import { useAppSettingsStore } from '@/stores/app-settings-store'

// Standalone xterm embeds own their paste UX. Both app roots have a confirmation host.
const PastePolicy = createContext<((text: string) => Promise<boolean>) | null>(null)
export const useTerminalPastePolicy = () => useContext(PastePolicy)
const AutoCopy = createContext(false)
export const useAutoCopy = () => useContext(AutoCopy)

export async function confirmTerminalPaste(text: string) {
  if (
    !/[\r\n]/.test(text) ||
    useAppSettingsStore.getState().settings.confirmMultilinePaste === false
  )
    return true
  return requestConfirm({
    title: i18n.t('paste.confirm', { ns: 'terminal' }),
    message: i18n.t('paste.warning', { ns: 'terminal' }),
    confirmLabel: i18n.t('contextMenu.paste', { ns: 'terminal' }),
    variant: 'danger'
  })
}

export function TerminalPastePolicy({ children }: { children: ReactNode }) {
  const copy = useAppSettingsStore((state) => state.settings.copyOnSelect === true)
  return (
    <PastePolicy.Provider value={confirmTerminalPaste}>
      <AutoCopy.Provider value={copy}>{children}</AutoCopy.Provider>
    </PastePolicy.Provider>
  )
}
