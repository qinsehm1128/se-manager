import { act, renderHook, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { useEditorStore } from '@/stores/editor-store'
import { useRecentFilesStore } from '@/stores/recent-files-store'
import { RECENT_FILES_KEY, useRecentFiles } from './use-recent-files'

const { read, write, logFrontendError } = vi.hoisted(() => ({
  read: vi.fn(),
  write: vi.fn(),
  logFrontendError: vi.fn(async () => {})
}))

vi.mock('@/lib/api', () => ({ persistenceApi: { read, write }, filesystemApi: {} }))
vi.mock('@/lib/log-api', () => ({ logFrontendError }))

const activate = (path: string): void =>
  act(() => useEditorStore.setState({ activeFilePath: path }))

describe('useRecentFiles', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    useEditorStore.setState({ activeFilePath: null })
    useRecentFilesStore.setState({ paths: [] })
    read.mockResolvedValue({ success: true, data: ['/p/old.ts', '/p/a.ts'] })
    write.mockResolvedValue({ success: true, data: undefined })
  })

  it('puts files opened while loading before the stored ones', async () => {
    renderHook(() => useRecentFiles())
    activate('/p/a.ts')
    expect(write).not.toHaveBeenCalled()
    await waitFor(() =>
      expect(write).toHaveBeenLastCalledWith(RECENT_FILES_KEY, ['/p/a.ts', '/p/old.ts'])
    )
    activate('/p/b.ts')
    expect(write).toHaveBeenLastCalledWith(RECENT_FILES_KEY, ['/p/b.ts', '/p/a.ts', '/p/old.ts'])
  })

  it('keeps recording when the stored list cannot be read', async () => {
    read.mockRejectedValue(new Error('offline'))
    renderHook(() => useRecentFiles())
    await waitFor(() => expect(logFrontendError).toHaveBeenCalled())
    activate('/p/b.ts')
    await waitFor(() => expect(write).toHaveBeenLastCalledWith(RECENT_FILES_KEY, ['/p/b.ts']))
  })

  it('stops recording after unmount', async () => {
    const { unmount } = renderHook(() => useRecentFiles())
    await waitFor(() => expect(write).toHaveBeenCalled())
    unmount()
    activate('/p/late.ts')
    expect(useRecentFilesStore.getState().paths).not.toContain('/p/late.ts')
  })
})
