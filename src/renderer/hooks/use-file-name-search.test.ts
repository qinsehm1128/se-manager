import { act, renderHook } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { useFileNameSearch } from './use-file-name-search'

const { api, events } = vi.hoisted(() => {
  const events: { batch?: (event: unknown) => void; done?: (event: unknown) => void } = {}
  return {
    events,
    api: {
      searchFileNamesStreamStart: vi.fn(),
      searchFileNamesStreamCancel: vi.fn(),
      onSearchFileNamesBatch: (listener: (event: unknown) => void) => {
        events.batch = listener
        return () => {}
      },
      onSearchFileNamesDone: (listener: (event: unknown) => void) => {
        events.done = listener
        return () => {}
      }
    }
  }
})

vi.mock('@/lib/api', () => ({ filesystemApi: api }))
vi.mock('@/lib/log-api', () => ({ logFrontendError: vi.fn(async () => {}) }))

const wait = (): Promise<void> => act(async () => void (await vi.advanceTimersByTimeAsync(200)))
const startedIds = (): string[] => api.searchFileNamesStreamStart.mock.calls.map(([id]) => id)

describe('useFileNameSearch', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    vi.clearAllMocks()
    api.searchFileNamesStreamStart.mockResolvedValue({ success: true, data: undefined })
    api.searchFileNamesStreamCancel.mockResolvedValue({ success: true, data: undefined })
  })
  afterEach(() => vi.useRealTimers())

  it('collects the files of every root until all are done', async () => {
    const roots = ['/a', '/b']
    const { result } = renderHook(() => useFileNameSearch('main', roots))
    expect(result.current.loading).toBe(true)
    await wait()
    const [first, second] = startedIds()
    act(() => {
      events.batch?.({ searchId: first, files: [{ path: '/a/main.ts' }] })
      events.batch?.({ searchId: 'someone-else', files: [{ path: '/x/main.ts' }] })
      events.batch?.({ searchId: second, files: [{ path: '/b/main.rs' }] })
      events.done?.({ searchId: first })
    })
    expect(result.current).toEqual({ files: ['/a/main.ts', '/b/main.rs'], loading: true })
    act(() => events.done?.({ searchId: second }))
    expect(result.current.loading).toBe(false)
  })

  it('cancels a search the text has moved past and ignores its events', async () => {
    const roots = ['/a']
    const { result, rerender } = renderHook(({ query }) => useFileNameSearch(query, roots), {
      initialProps: { query: 'main' }
    })
    await wait()
    const [old] = startedIds()
    rerender({ query: 'mainly' })
    expect(api.searchFileNamesStreamCancel).toHaveBeenCalledWith(old)
    act(() => events.batch?.({ searchId: old, files: [{ path: '/a/main.ts' }] }))
    expect(result.current.files).toEqual([])
  })

  it('does not search for a single character', async () => {
    const roots = ['/a']
    const { result } = renderHook(() => useFileNameSearch('m', roots))
    await wait()
    expect(api.searchFileNamesStreamStart).not.toHaveBeenCalled()
    expect(result.current.loading).toBe(false)
  })

  it('stops loading when a search cannot start', async () => {
    api.searchFileNamesStreamStart.mockResolvedValue({ success: false, code: 'X', error: 'x' })
    const roots = ['/a']
    const { result } = renderHook(() => useFileNameSearch('main', roots))
    await wait()
    expect(result.current.loading).toBe(false)
  })
})
