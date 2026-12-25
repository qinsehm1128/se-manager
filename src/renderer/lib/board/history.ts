/**
 * Undo and redo over whole-board snapshots. Port of tern `lib/board/src/history.rs`.
 */
import type { Board } from './board'

/** How many edits undo reaches back. */
const LIMIT = 200

/** Undo and redo stacks of board snapshots, the oldest dropped past the limit. */
export class History {
  private undo: Board[] = []
  private redo: Board[] = []

  /** Records the board as it was before an edit; redo is lost. */
  record(before: Board): void {
    this.redo = []
    this.pushUndo(before)
  }

  /** The board before the last edit, given the board now; `null` with nothing to undo. */
  undoLast(now: Board): Board | null {
    const before = this.undo.pop()
    if (before === undefined) return null
    this.redo.push(now)
    return before
  }

  /** The board the last undo left, given the board now; `null` with nothing to redo. */
  redoLast(now: Board): Board | null {
    const after = this.redo.pop()
    if (after === undefined) return null
    this.pushUndo(now)
    return after
  }

  /** Forgets every edit. */
  clear(): void {
    this.undo = []
    this.redo = []
  }

  /** Whether there is an edit to undo. */
  canUndo(): boolean {
    return this.undo.length > 0
  }

  /** Whether there is an undone edit to redo. */
  canRedo(): boolean {
    return this.redo.length > 0
  }

  /** Pushes an undo snapshot, dropping the oldest past the limit. */
  private pushUndo(board: Board): void {
    if (this.undo.length === LIMIT) this.undo.shift()
    this.undo.push(board)
  }
}

/** A deep copy of a board, for history snapshots. */
export function cloneBoard(board: Board): Board {
  return {
    lanes: board.lanes.map((lane) => ({
      ...lane,
      cards: lane.cards.map((card) => ({
        ...card,
        body: [...card.body],
        after: [...card.after]
      })),
      intro: [...lane.intro],
      outro: [...lane.outro]
    })),
    preamble: [...board.preamble],
    epilogue: [...board.epilogue],
    crlf: board.crlf,
    finalNewline: board.finalNewline,
    next: board.next
  }
}
