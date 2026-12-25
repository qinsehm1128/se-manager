import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const { mockIsTauri } = vi.hoisted(() => ({
  mockIsTauri: vi.fn(() => false)
}))

vi.mock('@tauri-apps/plugin-dialog', () => ({
  save: vi.fn()
}))

vi.mock('@tauri-apps/plugin-fs', () => ({
  writeTextFile: vi.fn()
}))

vi.mock('./tauri-runtime', () => ({
  isTauriContext: () => mockIsTauri()
}))

import { saveMarkdownExport } from './markdown-export-io'

describe('saveMarkdownExport (browser)', () => {
  beforeEach(() => {
    mockIsTauri.mockReturnValue(false)
    vi.useFakeTimers()
  })

  afterEach(() => {
    vi.useRealTimers()
    vi.restoreAllMocks()
  })

  it('defers revoking the object URL so async browser downloads do not fail', async () => {
    const createObjectURL = vi.fn(() => 'blob:deferred-export')
    const revokeObjectURL = vi.fn()
    const origCreate = URL.createObjectURL
    const origRevoke = URL.revokeObjectURL
    URL.createObjectURL = createObjectURL
    URL.revokeObjectURL = revokeObjectURL

    const clickSpy = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {})
    try {
      const outcome = await saveMarkdownExport('notes.md', '# Notes\n')
      expect(outcome).toEqual({ status: 'exported' })
      expect(createObjectURL).toHaveBeenCalledTimes(1)
      expect(clickSpy).toHaveBeenCalledTimes(1)
      expect(revokeObjectURL).not.toHaveBeenCalled()

      vi.advanceTimersByTime(1000)
      expect(revokeObjectURL).toHaveBeenCalledWith('blob:deferred-export')
    } finally {
      URL.createObjectURL = origCreate
      URL.revokeObjectURL = origRevoke
    }
  })
})
