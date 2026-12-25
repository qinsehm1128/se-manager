/**
 * The board document: the bridge between a Markdown task file's buffer in the
 * editor store and the board engine (`src/renderer/lib/board`).
 *
 * The buffer is the only source of truth. The board re-reads it whenever its
 * text is not the text the board last read or wrote (an editor tab typing, an
 * agent rewriting the file), and always before applying an edit, so a card
 * change can never write back a stale copy over someone else's work. Saving is
 * the editor store's job.
 */
import {
  type Board,
  type CardId,
  cloneBoard,
  History,
  insertCard,
  insertLane,
  isDone,
  keepIds,
  moveCard,
  parseBoard,
  removeCard,
  removeLane,
  renameLane,
  setDone,
  setNotes,
  setText,
  toggleSubtask,
  toMarkdown
} from '@/lib/board'
import {
  bumpEditorContentRevision,
  flushEditorContentNow,
  trackBoardEdits
} from '@/lib/editor-content-flush'
import { logFrontendError } from '@/lib/log-api'
import { type EditorFileState, useEditorStore } from '@/stores/editor-store'

export type BoardPhase = 'loading' | 'ready' | 'failed'

export interface BoardDocumentState {
  board: Board
  phase: BoardPhase
  error: string | null
  canUndo: boolean
  canRedo: boolean
}

/** A board bound to one file. */
export class BoardDocument {
  private stateValue: BoardDocumentState = {
    board: parseBoard(''),
    phase: 'loading',
    error: null,
    canUndo: false,
    canRedo: false
  }
  private readonly listeners = new Set<() => void>()
  private readonly history = new History()
  /** The buffer text `board` stands for. Not `toMarkdown(board)`: that differs for mixed line endings. */
  private syncedText: string | null = null
  private loadToken = 0
  private editQueue: Promise<void> = Promise.resolve()
  private queuedEdits = 0

  constructor(readonly filePath: string) {
    this.syncFromBuffer()
  }

  get state(): BoardDocumentState {
    return this.stateValue
  }

  /** Bound for `useSyncExternalStore`. The document stays shared while anything listens. */
  readonly subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    documents.set(this.filePath, this)
    return () => {
      this.listeners.delete(listener)
      if (this.listeners.size === 0 && documents.get(this.filePath) === this) {
        documents.delete(this.filePath)
      }
    }
  }

  readonly getState = (): BoardDocumentState => this.stateValue

  private buffer(): EditorFileState | undefined {
    return useEditorStore.getState().openFiles.get(this.filePath)
  }

  private update(patch: Partial<BoardDocumentState>): void {
    this.stateValue = {
      ...this.stateValue,
      ...patch,
      canUndo: this.history.canUndo(),
      canRedo: this.history.canRedo()
    }
    for (const listener of this.listeners) listener()
  }

  /** Opens the file's buffer when it is not open yet (never activating an editor tab). */
  async load(): Promise<void> {
    if (this.syncFromBuffer()) return
    const token = ++this.loadToken
    this.update({ phase: 'loading', error: null })
    let error: string | null = null
    try {
      await useEditorStore.getState().openFile(this.filePath, { activate: false })
    } catch (cause) {
      error = cause instanceof Error ? cause.message : String(cause)
    }
    if (token !== this.loadToken || this.syncFromBuffer()) return
    // Without an error the store refused the file (tab limit) and said so itself.
    this.update({ phase: 'failed', error })
    void logFrontendError({
      level: 'warn',
      source: 'board-document.load',
      message: 'Board buffer could not be opened'
    })
  }

  /** Reads the buffer when it holds text this board has not seen. False when the file is not open. */
  syncFromBuffer(): boolean {
    const file = this.buffer()
    if (!file) return false
    if (this.stateValue.phase === 'ready' && file.content === this.syncedText) return true
    const board = parseBoard(file.content)
    keepIds(board, this.stateValue.board)
    this.syncedText = file.content
    // Undo snapshots are whole boards: applying one now would drop the outside change.
    this.history.clear()
    this.update({ board, phase: 'ready', error: null })
    return true
  }

  private write(board: Board): void {
    const text = toMarkdown(board)
    this.syncedText = text
    bumpEditorContentRevision(this.filePath)
    useEditorStore.getState().updateContent(this.filePath, text)
    this.update({ board })
  }

  private logFlushFailure(): void {
    void logFrontendError({
      level: 'warn',
      source: 'board-document.edit',
      message: 'Could not commit pending editor input'
    })
  }

  /** Runs a board mutation only after pending editor input is committed to the buffer. */
  private afterFlush(action: () => boolean): boolean {
    let pending: Promise<void> | undefined
    if (this.queuedEdits === 0) {
      try {
        pending = flushEditorContentNow(this.filePath)
      } catch {
        this.logFlushFailure()
        return false
      }
    }
    if (this.queuedEdits > 0 || pending) {
      this.queuedEdits += 1
      this.editQueue = this.editQueue.then(async () => {
        try {
          if (pending) await pending
          else {
            const next = flushEditorContentNow(this.filePath)
            if (next) await next
          }
          // Never resurrect a file closed or renamed while waiting for rich text.
          if (this.buffer()) action()
        } catch {
          this.logFlushFailure()
        } finally {
          this.queuedEdits -= 1
        }
      })
      trackBoardEdits(this.filePath, this.editQueue)
      return false
    }
    return action()
  }

  /** Applies one undoable edit; false when the file is not open or nothing changed. */
  private edit(run: (board: Board) => void): boolean {
    return this.afterFlush(() => this.applyEdit(run))
  }

  private applyEdit(run: (board: Board) => void): boolean {
    if (!this.syncFromBuffer()) {
      // The store drops idle files past its limit: reopen, then apply the edit.
      void this.load().then(() => {
        if (this.buffer()) this.edit(run)
      })
      return false
    }
    const before = this.stateValue.board
    const board = cloneBoard(before)
    run(board)
    if (toMarkdown(board) === toMarkdown(before)) return false
    this.history.record(before)
    this.write(board)
    return true
  }

  private applyHistory(step: (board: Board) => Board | null): boolean {
    if (!this.syncFromBuffer()) return false
    const board = step(this.stateValue.board)
    if (!board) return false
    this.write(board)
    return true
  }

  /** Marks done or open; with a done lane the card moves there. */
  toggle(card: CardId): boolean {
    return this.edit((board) => {
      const current = board.lanes.flatMap((lane) => lane.cards).find((c) => c.id === card)
      if (current) setDone(board, card, !isDone(current.mark))
    })
  }

  /** Sets a card's title and/or notes as one step; what is left out stays byte for byte. An empty title is ignored. */
  editCard(card: CardId, change: { text?: string; notes?: string }): boolean {
    return this.edit((board) => {
      if (change.text?.trim()) setText(board, card, change.text)
      if (change.notes !== undefined) setNotes(board, card, change.notes)
    })
  }

  toggleSubtask(card: CardId, n: number): boolean {
    return this.edit((board) => {
      toggleSubtask(board, card, n)
    })
  }

  /** Adds a card; returns its id, or null when the text is empty or the file is not open. */
  addCard(lane: number, at: number, text: string): CardId | null {
    if (text.trim() === '') return null
    let created: CardId | null = null
    const added = this.edit((board) => {
      created = insertCard(board, lane, at, text.trim())[2]
    })
    return added ? created : null
  }

  remove(card: CardId): boolean {
    return this.edit((board) => {
      removeCard(board, card)
    })
  }

  /** Moves a card; `at` counts the target lane without it. */
  move(card: CardId, lane: number, at: number): boolean {
    return this.edit((board) => {
      moveCard(board, card, lane, at)
    })
  }

  renameLane(lane: number, title: string): boolean {
    if (title.trim() === '') return false
    return this.edit((board) => {
      renameLane(board, lane, title)
    })
  }

  addLane(title: string): boolean {
    if (title.trim() === '') return false
    return this.edit((board) => {
      insertLane(board, board.lanes.length, title.trim())
    })
  }

  removeLane(lane: number): boolean {
    return this.edit((board) => {
      removeLane(board, lane)
    })
  }

  undo(): boolean {
    return this.afterFlush(() => this.applyHistory((board) => this.history.undoLast(board)))
  }

  redo(): boolean {
    return this.afterFlush(() => this.applyHistory((board) => this.history.redoLast(board)))
  }
}

/** Documents on screen, one per file, so undo survives a tab moving between panes. */
const documents = new Map<string, BoardDocument>()

export function getBoardDocument(filePath: string): BoardDocument {
  return documents.get(filePath) ?? new BoardDocument(filePath)
}
