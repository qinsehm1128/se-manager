import React from 'react'
import { cn } from '@qb/core/utils'

/**
 * Strictly isolated sandboxed HTML preview iframe.
 * Security invariants:
 * - `sandbox="allow-scripts"` ONLY: strictly forbids `allow-same-origin` and
 *   `allow-top-navigation` so untrusted HTML can never access `window.parent.se`,
 *   cookies, storage, or navigate the host frame.
 * - `referrerPolicy="no-referrer"` prevents leaking plugin session URLs.
 */
export const HTML_PREVIEW_SANDBOX = 'allow-scripts'

export function HtmlPreviewFrame({
  html,
  title = 'HTML 预览',
  className,
  testId = 'html-preview-iframe'
}: {
  html: string
  title?: string
  className?: string
  testId?: string
}) {
  return (
    <iframe
      data-testid={testId}
      title={title}
      srcDoc={html}
      sandbox={HTML_PREVIEW_SANDBOX}
      referrerPolicy="no-referrer"
      className={cn('h-full w-full border-0 bg-white', className)}
    />
  )
}
