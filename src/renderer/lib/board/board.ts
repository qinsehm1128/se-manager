/**
 * The task board model: a Markdown task file (a repo's `TODO.md`, an
 * Obsidian Kanban board, any `.md` with `- [ ]` items) read as lanes of
 * cards, edited, and written back. Port of tern `lib/board/src/lib.rs`.
 *
 * The file is the board: `parseBoard` never fails (anything it does not
 * recognize is prose it keeps), and `toMarkdown` writes back what it read
 * byte for byte, with every edit touching only the lines it changes.
 *
 * Format:
 *
 * - A level-2 heading (`## Title`, up to three spaces in, closing `#`s
 *   allowed) starts a lane.
 * - Under a lane heading, every list item (`-`, `*`, `+`, `1.`, `1)`) is a
 *   card when it starts left of the previous card's content column (the
 *   first card: at most three spaces in). Its first line is `- [ ] text`
 *   (open), `- [x] text` (done; `X` and the cancelled `-` count as done
 *   too, any other mark is open and kept) or a plain `- text`.
 * - Before the first lane heading only task items (with a checkbox) start
 *   cards, in an untitled lane; every other line there is the board's
 *   preamble (a title, a description, a YAML frontmatter).
 * - A card's body, its notes, is what follows its first line: indented
 *   lines, blank lines followed by more indented lines, and lazy continuation
 *   lines right after it. Task items in the body are the card's subtasks.
 * - Fenced code (```` ``` ````, `~~~`) and a leading frontmatter (`---` …
 *   `---`) are opaque: nothing inside them is a lane or a card.
 * - A lane whose cards are separated by blank lines is loose and keeps one
 *   blank line between its cards; one without is tight. Prose between two
 *   cards stays with the card above it; the lines between a heading and the
 *   first card and after the last card stay with the lane.
 * - A `**Complete**` line under a lane heading marks the lane complete, and
 *   an Obsidian Kanban settings block (`%% kanban:settings` … `%%`) stays at
 *   the end of the file whichever lanes move.
 * - Line endings (LF or CRLF) and the final newline are kept.
 *
 * The done lane is the first lane marked complete, else the first whose
 * title is *Done*, *Complete*, *Completed*, *Finished*, *Closed* or
 * *Shipped* (any case, trailing punctuation and emoji ignored). With one,
 * marking a card done moves it there and moving a card there marks it done;
 * moving a card out of it, or reopening it, marks it open.
 */
import { commonIndent, contentColumn, isBlank, isDone, tasks, trailingBlanks } from './line'

export { isDone }

/** A card's identity on its board; clones (and so undo) keep it. */
export type CardId = number

/** A lane's identity on its board; clones (and so undo) keep it. */
export type LaneId = number

/** A task: a list item with its notes. */
export interface Card {
  /** Its identity on the board. */
  id: CardId
  /** The first line's text after the bullet and checkbox. */
  text: string
  /** The checkbox mark (`' '` open, `'x'` done), `null` without a checkbox. */
  mark: string | null
  /** The indentation, bullet and spacing before the checkbox. */
  prefix: string
  /** The notes and subtasks under the first line, as written. */
  body: string[]
  /** Prose between this card and the next, which moves with it. */
  after: string[]
}

/** A column of cards: a level-2 heading and the list items under it. */
export interface Lane {
  /** Its identity on the board. */
  id: LaneId
  /** The heading's text; `null` for the tasks before the first heading. */
  title: string | null
  /** Whether a `**Complete**` line marks it as the done lane. */
  complete: boolean
  /** The cards in file order. */
  cards: Card[]
  /** The heading line as written. */
  heading: string | null
  /** Lines between the heading and the first card. */
  intro: string[]
  /** Lines after the last card. */
  outro: string[]
  /** Whether a blank line separates its cards. */
  loose: boolean
}

/** A task file read as lanes of cards, with every line it does not model kept for writing it back. */
export interface Board {
  /** The lanes in file order; an untitled lane, when there is one, is first. */
  lanes: Lane[]
  /** Lines before the first lane. */
  preamble: string[]
  /** Lines after the last lane: an Obsidian Kanban settings block. */
  epilogue: string[]
  /** Whether lines end in CRLF. */
  crlf: boolean
  /** Whether the last line ends in a line break. */
  finalNewline: boolean
  /** The next card or lane id. */
  next: number
}

/** Whether a lane title names the done lane. */
export function isDoneTitle(title: string): boolean {
  const name = title.replace(/^[\s\p{P}\p{S}]+|[\s\p{P}\p{S}]+$/gu, '').toLowerCase()
  return DONE_TITLES.has(name)
}

const DONE_TITLES = new Set(['done', 'complete', 'completed', 'finished', 'closed', 'shipped'])

/** The lane done cards belong in: the first lane marked complete, else the first titled like Done. */
export function doneLane(board: Board): number | null {
  const marked = board.lanes.findIndex((lane) => lane.complete)
  if (marked !== -1) return marked
  const titled = board.lanes.findIndex((lane) => lane.title !== null && isDoneTitle(lane.title))
  return titled === -1 ? null : titled
}

/** The lane and index of a card. */
export function findCard(board: Board, id: CardId): [number, number] | null {
  for (let l = 0; l < board.lanes.length; l++) {
    const i = board.lanes[l].cards.findIndex((card) => card.id === id)
    if (i !== -1) return [l, i]
  }
  return null
}

/** A card by id. */
export function cardById(board: Board, id: CardId): Card | null {
  const at = findCard(board, id)
  return at ? board.lanes[at[0]].cards[at[1]] : null
}

/** How many cards are open and how many done. */
export function counts(board: Board): [number, number] {
  let open = 0
  let done = 0
  for (const lane of board.lanes) {
    for (const card of lane.cards) {
      if (isDone(card.mark)) done++
      else open++
    }
  }
  return [open, done]
}

/** A card's notes: its body without the indentation its lines share, trailing blank lines dropped. */
export function notesOf(card: Card): string {
  const body = card.body.slice(0, card.body.length - trailingBlanks(card.body))
  const indent = commonIndent(body)?.length ?? 0
  return body.map((line) => (isBlank(line) ? '' : line.slice(indent))).join('\n')
}

/** A card's notes by id; empty for an unknown card. */
export function notes(board: Board, id: CardId): string {
  const card = cardById(board, id)
  return card ? notesOf(card) : ''
}

/** How many of a card's subtasks are done, of how many; `null` without any. */
export function subtasks(card: Card): [number, number] | null {
  let done = 0
  let total = 0
  for (const [, entry] of tasks(card.body)) {
    if (isDone(entry.mark)) done++
    total++
  }
  return total > 0 ? [done, total] : null
}

/** Its subtasks in order (as `toggleSubtask` counts them): whether each is done and its text. */
export function subtaskList(card: Card): Array<[boolean, string]> {
  return tasks(card.body).map(([, entry]) => [isDone(entry.mark), entry.text.trim()])
}

/** Whether its body holds notes besides subtasks and blank lines. */
export function hasNotes(card: Card): boolean {
  let lines = 0
  for (const line of card.body) if (!isBlank(line)) lines++
  return lines > tasks(card.body).length
}

/** The content column a card's body is indented to. */
export function cardColumn(card: Card): number {
  return contentColumn(card.prefix)
}

/** `text` on one line: line breaks become spaces. */
export function oneLine(text: string): string {
  return text
    .split(/\r\n|\r|\n/)
    .join(' ')
    .trim()
}

/** Whether a card matches a filter: every word does, a `#tag` word as the prefix of one of its tags, any other (an issue reference like `#123` too) as part of its text or notes (case ignored). */
export function cardMatches(card: Card, query: string): boolean {
  const words = query.split(/\s+/).filter((word) => word !== '')
  if (words.length === 0) return true
  const haystack = `${card.text}\n${card.body.join('\n')}`.toLowerCase()
  const tags = tagsOf(card.text)
  return words.every((word) => {
    const tag = word.startsWith('#') ? word.slice(1) : ''
    if (tag !== '' && !/^\d+$/.test(tag)) {
      return tags.some((candidate) => candidate.startsWith(tag.toLowerCase()))
    }
    return haystack.includes(word.toLowerCase())
  })
}

/** The `#tag` words of a card title, skipping `#123` issue references and code spans. */
export function tagsOf(text: string): string[] {
  const tags: string[] = []
  const re = /`[^`]*`|(?:^|\s)#([^\s#`]+)/g
  const found = text.matchAll(re)
  for (const match of found) {
    if (match[1] !== undefined && !/^\d+$/.test(match[1])) tags.push(match[1])
  }
  return tags
}
