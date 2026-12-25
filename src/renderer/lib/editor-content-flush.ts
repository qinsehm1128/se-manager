export type EditorContentFlusher = () => void | Promise<void>

const flushersByPath = new Map<string, EditorContentFlusher>()
const revisionsByPath = new Map<string, number>()
const boardEdits = new Map<string, Promise<void>>()

/** Save, close and rename must not overtake a board edit waiting on rich text. */
export function trackBoardEdits(path: string, pending: Promise<void>): void {
  boardEdits.set(path, pending)
  void pending.then(() => {
    if (boardEdits.get(path) === pending) boardEdits.delete(path)
  })
}

export function hasEditorContentFlusher(path: string): boolean {
  return flushersByPath.has(path) || boardEdits.has(path)
}

export function registerEditorContentFlusher(path: string, flush: EditorContentFlusher): void {
  flushersByPath.set(path, flush)
}

export function unregisterEditorContentFlusher(path: string): void {
  flushersByPath.delete(path)
}

/**
 * Synchronous flushers commit the last keystrokes before a board edit applies;
 * returns a promise only when the registered flusher is asynchronous (rich text).
 */
export function flushEditorContentNow(path: string): Promise<void> | undefined {
  const flush = flushersByPath.get(path)
  if (!flush) return undefined
  const result = flush()
  return result && typeof result.then === 'function' ? result : undefined
}

/** Revision of buffer writes made outside a live editor; a debounced snapshot from before is stale. */
export function editorContentRevision(path: string): number {
  return revisionsByPath.get(path) ?? 0
}

export function bumpEditorContentRevision(path: string): void {
  revisionsByPath.set(path, editorContentRevision(path) + 1)
}

/** Sync live editor buffer into the store before read-only save paths run. */
export async function flushEditorContent(path: string): Promise<void> {
  while (boardEdits.has(path)) await boardEdits.get(path)
  const pending = flushEditorContentNow(path)
  if (pending) await pending
}
