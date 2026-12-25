/**
 * The task board engine: a Markdown task file (a repo's `TODO.md`, an
 * Obsidian Kanban board, any `.md` with `- [ ]` items) read as lanes of
 * cards, edited, and written back byte for byte. Port of tern's
 * `lib/board` (MIT, Stencil Labs).
 */
import {
  type Board,
  type Card,
  type CardId,
  cardById,
  cardColumn,
  cardMatches,
  counts,
  doneLane,
  findCard,
  hasNotes,
  isDone,
  isDoneTitle,
  type Lane,
  type LaneId,
  notes,
  notesOf,
  oneLine,
  subtaskList,
  subtasks,
  tagsOf
} from './board'
import {
  insertCard,
  insertLane,
  keepIds,
  moveCard,
  moveLane,
  removeCard,
  removeLane,
  renameLane,
  setComplete,
  setDone,
  setNotes,
  setText,
  toggleSubtask
} from './edit'
import { cloneBoard, History } from './history'
import { parseBoard } from './parse'
import { toMarkdown } from './write'

export {
  type Board,
  type Card,
  type CardId,
  cardById,
  cardColumn,
  cardMatches,
  cloneBoard,
  counts,
  doneLane,
  findCard,
  History,
  hasNotes,
  insertCard,
  insertLane,
  isDone,
  isDoneTitle,
  keepIds,
  type Lane,
  type LaneId,
  moveCard,
  moveLane,
  notes,
  notesOf,
  oneLine,
  parseBoard,
  removeCard,
  removeLane,
  renameLane,
  setComplete,
  setDone,
  setNotes,
  setText,
  subtaskList,
  subtasks,
  tagsOf,
  toggleSubtask,
  toMarkdown
}

/** A new board's file: lanes Todo, Doing and Done. */
export function boardTemplate(): Board {
  const board = parseBoard('## Todo\n\n## Doing\n\n## Done\n')
  if (doneLane(board) !== 2) setComplete(board, 2, true)
  return board
}
