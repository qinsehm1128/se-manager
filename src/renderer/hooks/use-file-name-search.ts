import { useEffect, useRef, useState } from 'react'
import { filesystemApi } from '@/lib/api'
import { logFrontendError } from '@/lib/log-api'

const DEBOUNCE_MS = 120
const MIN_CHARS = 2

interface RunningSearch {
  ids: Set<string>
  files: Set<string>
}

let lastSearch = 0

function reportFailure(stage: 'start' | 'search' | 'cancel', reason: string): void {
  void logFrontendError({
    source: 'useFileNameSearch',
    level: 'warn',
    message: `File name ${stage} failed (${reason})`
  })
}

/** Absolute paths below `roots` whose name contains `query`, as they are found. */
export function useFileNameSearch(
  query: string,
  roots: readonly string[]
): { files: string[]; loading: boolean } {
  const [files, setFiles] = useState<string[]>([])
  const [loading, setLoading] = useState(false)
  const running = useRef<RunningSearch | null>(null)
  const trimmed = query.trim()
  const rootKey = roots.join('\n')

  // Subscribed before any search starts, so no event can be missed.
  useEffect(() => {
    const stopBatch = filesystemApi.onSearchFileNamesBatch((event) => {
      const search = running.current
      if (!search?.ids.has(event.searchId)) return
      for (const file of event.files) search.files.add(file.path)
      setFiles([...search.files])
    })
    const stopDone = filesystemApi.onSearchFileNamesDone((event) => {
      const search = running.current
      if (!search?.ids.delete(event.searchId)) return
      if (event.code) reportFailure('search', event.code)
      if (search.ids.size === 0) setLoading(false)
    })
    return () => {
      stopBatch()
      stopDone()
    }
  }, [])

  useEffect(() => {
    setFiles([])
    if (trimmed.length < MIN_CHARS || rootKey === '') {
      setLoading(false)
      return
    }
    setLoading(true)
    lastSearch += 1
    const name = `quick-open-${lastSearch}`
    const search: RunningSearch = { ids: new Set(), files: new Set() }
    const timer = window.setTimeout(() => {
      running.current = search
      const starts = rootKey.split('\n').map((root, index) => ({ root, id: `${name}:${index}` }))
      for (const { id } of starts) search.ids.add(id)
      for (const { root, id } of starts) {
        const failed = (reason: string): void => {
          reportFailure('start', reason)
          // No event follows a search that did not start.
          if (search.ids.delete(id) && search.ids.size === 0 && running.current === search) {
            setLoading(false)
          }
        }
        filesystemApi
          .searchFileNamesStreamStart(id, root, root, trimmed, false)
          .then((result) => {
            if (!result.success) failed(result.code)
          })
          .catch((error) => failed(String(error)))
      }
    }, DEBOUNCE_MS)

    return () => {
      window.clearTimeout(timer)
      if (running.current === search) running.current = null
      for (const id of search.ids) {
        filesystemApi
          .searchFileNamesStreamCancel(id)
          .then((result) => {
            if (!result.success) reportFailure('cancel', result.code)
          })
          .catch((error) => reportFailure('cancel', String(error)))
      }
    }
  }, [trimmed, rootKey])

  return { files, loading }
}
