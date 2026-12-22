/**
 * The floating window sits above the workspace panes, so a close command must
 * reach it before the hidden tab underneath. The handler returns whether it
 * consumed the command.
 */
let activeHandler: (() => boolean) | null = null

export function claimFloatingClose(handler: () => boolean): () => void {
  activeHandler = handler
  return () => {
    if (activeHandler === handler) activeHandler = null
  }
}

export function closeFloatingItem(): boolean {
  return activeHandler?.() ?? false
}
