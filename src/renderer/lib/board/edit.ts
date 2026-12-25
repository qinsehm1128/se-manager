/**
 * Board edits: each changes only the lines it is about, keeping the file's
 * spacing (blank lines around cards and between lanes) where it was.
 * Port of tern `lib/board/src/edit.rs` and `lib/board/src/ids.rs`.
 */
import type { Board, Card, CardId, Lane, LaneId } from './board'
import { cardColumn, doneLane, isDone, oneLine } from './board'
import { COMPLETE, commonIndent, isBlank, isComplete, tasks, trailingBlanks } from './line'

/** A fresh id on a board. */
function id(board: Board): number {
  return board.next++
}

/** Adds an open task (done in the done lane) at `at` in a lane, written like the cards around it; line breaks in `text` become spaces. A board without lanes gains an untitled one. Returns the card's new place and id. */
export function insertCard(
  board: Board,
  lane: number,
  at: number,
  text: string
): [number, number, CardId] {
  if (board.lanes.length === 0) {
    board.lanes.push({
      id: id(board),
      title: null,
      complete: false,
      cards: [],
      heading: null,
      intro: [],
      outro: [],
      loose: false
    })
  }
  const target = Math.min(lane, board.lanes.length - 1)
  const mark = doneLane(board) === target ? 'x' : ' '
  const card: Card = {
    id: id(board),
    text: oneLine(text),
    mark,
    prefix: bullet(board, target, at),
    body: [],
    after: []
  }
  const placed = place(board, target, at, card)
  return [placed[0], placed[1], card.id]
}

/** Sets a card's text (line breaks become spaces); `false` when there is no such card or the text is unchanged. */
export function setText(board: Board, id: CardId, text: string): boolean {
  const next = oneLine(text)
  const card = cardMut(board, id)
  if (!card || card.text === next) return false
  card.text = next
  return true
}

/** Sets a card's notes, indented to its content column (or the tab its notes were indented with); empty notes remove the body. `false` when there is no such card or the notes are unchanged. */
export function setNotes(board: Board, id: CardId, notes: string): boolean {
  const card = cardMut(board, id)
  if (!card) return false
  const lines = notes.split(/\r\n|\r|\n/)
  lines.length = lines.length - trailingBlanks(lines)
  const common = commonIndent(card.body)
  const indent = common?.startsWith('\t') ? common : ' '.repeat(cardColumn(card))
  const body = lines.map((line) => (isBlank(line) ? '' : `${indent}${line}`))
  if (sameLines(body, card.body)) return false
  card.body = body
  return true
}

function sameLines(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((line, i) => line === b[i])
}

/** Checks or unchecks the `n`th subtask of a card; `false` when there is no such subtask. */
export function toggleSubtask(board: Board, id: CardId, n: number): boolean {
  const card = cardMut(board, id)
  if (!card) return false
  const found = tasks(card.body)[n]
  if (!found) return false
  const [i, entry] = found
  const mark = isDone(entry.mark) ? ' ' : 'x'
  const line = card.body[i]
  const start = entry.prefix.length
  const markLen = entry.mark === null ? 0 : entry.mark.length
  const end = start + 1 + markLen
  card.body[i] = `${line.slice(0, start)}[${mark}${line.slice(end)}`
  return true
}

/** Marks a card done or open. With a done lane, a card marked done moves to its top and a card reopened there moves to the top of the first other lane. Returns the card's new place. */
export function setDone(board: Board, id: CardId, done: boolean): [number, number] | null {
  const at = find(board, id)
  if (!at) return null
  const [lane, i] = at
  const doneAt = doneLane(board)
  let target: number | null = null
  if (doneAt !== null) {
    if (done && lane !== doneAt) target = doneAt
    else if (!done && lane === doneAt) target = board.lanes.findIndex((_, l) => l !== doneAt)
    if (target === -1) target = null
  }
  if (target === null) {
    mark(board.lanes[lane].cards[i], done)
    return [lane, i]
  }
  const card = board.lanes[lane].cards.splice(i, 1)[0]
  mark(card, done)
  return place(board, target, 0, card)
}

/** Moves a card to `at` (counted without it) in a lane. Moving it into the done lane marks it done, out of it open. Returns its new place. */
export function moveCard(
  board: Board,
  id: CardId,
  lane: number,
  at: number
): [number, number] | null {
  const from = find(board, id)
  if (!from) return null
  const target = Math.min(lane, board.lanes.length - 1)
  const card = board.lanes[from[0]].cards.splice(from[1], 1)[0]
  if (target !== from[0]) {
    const done = doneLane(board)
    if (done === target) mark(card, true)
    else if (done === from[0]) mark(card, false)
  }
  return place(board, target, at, card)
}

/** Removes a card and its notes, leaving independent prose in the same gap. */
export function removeCard(board: Board, id: CardId): Card | null {
  const at = find(board, id)
  if (!at) return null
  const lane = board.lanes[at[0]]
  const [card] = lane.cards.splice(at[1], 1)
  if (card.after.length > 0) {
    const previous = lane.cards[at[1] - 1]
    const gap = previous?.after ?? lane.intro
    for (const line of card.after) gap.push(line)
    // The writer only inserts the loose separator between two cards.
    if (!previous && lane.loose && lane.cards.length > 0) gap.push('')
    card.after = []
  }
  return card
}

/** Adds an empty lane at `at` (after the untitled lane, which stays first). */
export function insertLane(board: Board, at: number, title: string): LaneId {
  let target = Math.min(at, board.lanes.length)
  if (target === 0 && board.lanes[0]?.title === null) target = 1
  const gap = laneGap(board)
  // A lane added last takes over the file's trailing blank lines.
  let outro = gap
  if (target === board.lanes.length) {
    const last = board.lanes[board.lanes.length - 1]
    if (last) {
      outro = trailingBlanks(last.outro)
      setTrailingBlanks(last.outro, gap)
    }
  }
  if (target === 0) spacePreamble(board)
  const newTitle = oneLine(title).trim()
  const laneId = id(board)
  const loose = board.lanes.some((lane) => lane.loose)
  board.lanes.splice(target, 0, {
    id: laneId,
    heading: headingOf(newTitle),
    title: newTitle,
    complete: false,
    cards: [],
    intro: [],
    outro: Array.from({ length: outro }, () => ''),
    loose
  })
  return laneId
}

/** Retitles a lane; the untitled lane gains a heading. `false` when there is no such lane or the title is unchanged. */
export function renameLane(board: Board, lane: number, title: string): boolean {
  const next = oneLine(title).trim()
  const l = board.lanes[lane]
  if (!l) return false
  if (l.heading !== null && l.title === next) return false
  if (l.heading === null) spacePreamble(board)
  l.heading = headingOf(next)
  l.title = next
  return true
}

/** Moves a lane from one place to another, the untitled lane staying first; `false` when nothing moves. */
export function moveLane(board: Board, from: number, to: number): boolean {
  const n = board.lanes.length
  const untitled = board.lanes[0]?.title === null
  if (from >= n || to >= n || from === to || (untitled && (from === 0 || to === 0))) {
    return false
  }
  const last = board.lanes[n - 1].id
  const lane = board.lanes.splice(from, 1)[0]
  board.lanes.splice(to, 0, lane)
  // The last lane's trailing blank lines end the file (or lead into the settings block): they stay at the end.
  const old = board.lanes.findIndex((entry) => entry.id === last)
  if (old !== -1 && old !== n - 1) {
    const tail = trailingBlanks(board.lanes[old].outro)
    const gap = trailingBlanks(board.lanes[n - 1].outro)
    setTrailingBlanks(board.lanes[old].outro, gap)
    setTrailingBlanks(board.lanes[n - 1].outro, tail)
  }
  return true
}

/** Removes a lane with its cards. */
export function removeLane(board: Board, lane: number): Lane | null {
  if (lane >= board.lanes.length) return null
  const removed = board.lanes.splice(lane, 1)[0]
  if (lane === board.lanes.length) {
    const last = board.lanes[board.lanes.length - 1]
    if (last) setTrailingBlanks(last.outro, trailingBlanks(removed.outro))
  }
  return removed
}

/** Marks a titled lane complete (the done lane) or not with its `**Complete**` line; `false` when nothing changes. */
export function setComplete(board: Board, lane: number, on: boolean): boolean {
  const l = board.lanes[lane]
  if (!l) return false
  if (l.heading === null || l.complete === on) return false
  if (on) {
    if (l.intro.length === 0) l.intro.push('')
    l.intro.push(COMPLETE)
  } else {
    l.intro = l.intro.filter((line) => !isComplete(line))
  }
  l.complete = on
  return true
}

/** A card by id, to edit. */
function cardMut(board: Board, id: CardId): Card | null {
  const at = find(board, id)
  return at ? board.lanes[at[0]].cards[at[1]] : null
}

function find(board: Board, id: CardId): [number, number] | null {
  for (let l = 0; l < board.lanes.length; l++) {
    const i = board.lanes[l].cards.findIndex((card) => card.id === id)
    if (i !== -1) return [l, i]
  }
  return null
}

/** Puts a card at `at` (clamped) in a lane, spacing an empty lane's first card from the heading above it and the lane below. */
function place(board: Board, lane: number, at: number, card: Card): [number, number] {
  if (board.lanes[lane].cards.length === 0) {
    const l = board.lanes[lane]
    const last = l.intro[l.intro.length - 1]
    let afterText: boolean
    if (last !== undefined) {
      afterText = !isBlank(last) && !isComplete(last)
    } else if (l.heading !== null) {
      afterText = true
    } else {
      const preambleLast = board.preamble[board.preamble.length - 1]
      afterText = preambleLast !== undefined && !isBlank(preambleLast)
    }
    const below = lane + 1 < board.lanes.length || board.epilogue.length > 0
    if (afterText) {
      // Prefer a blank line the lane already has below over adding one, so an empty lane's spacing is shared.
      if (l.outro.length > 1 && isBlank(l.outro[0])) l.outro.shift()
      l.intro.push('')
    }
    if (below && l.outro.length === 0) l.outro.push('')
  }
  const cards = board.lanes[lane].cards
  const index = Math.min(at, cards.length)
  cards.splice(index, 0, card)
  return [lane, index]
}

/** The bullet a new card at `at` in a lane is written with: the card above's, else the lane's first, else the board's first, else `- `. */
function bullet(board: Board, lane: number, at: number): string {
  const cards = board.lanes[lane].cards
  const near = cards[Math.max(0, Math.min(at, cards.length) - 1)]
  const any = board.lanes.find((entry) => entry.cards.length > 0)?.cards[0]
  let prefix = near?.prefix ?? any?.prefix ?? '- '
  if (prefix.length === 0 || !endsWithSpace(prefix)) prefix += ' '
  return prefix
}

function endsWithSpace(prefix: string): boolean {
  const last = prefix.charCodeAt(prefix.length - 1)
  return last === 32 || last === 9
}

/** The blank lines between a lane and the next heading: the first non-last lane's, else one. */
function laneGap(board: Board): number {
  const first = board.lanes[0]
  if (board.lanes.length > 1 && first) return trailingBlanks(first.outro)
  return 1
}

/** Ends a preamble that is about to meet a heading with a blank line. */
function spacePreamble(board: Board): void {
  const last = board.preamble[board.preamble.length - 1]
  if (last !== undefined && !isBlank(last)) board.preamble.push('')
}

/** Marks a card done (`x`) or open (`' '`), keeping a mark that already says so. */
function mark(card: Card, done: boolean): void {
  if (isDone(card.mark) !== done) card.mark = done ? 'x' : ' '
}

/** A lane heading line. */
function headingOf(title: string): string {
  return title === '' ? '##' : `## ${title}`
}

/** Ends `lines` with exactly `n` blank lines. */
function setTrailingBlanks(lines: string[], n: number): void {
  lines.length = lines.length - trailingBlanks(lines)
  for (let i = 0; i < n; i++) lines.push('')
}

/**
 * Gives the cards and lanes of this board, a fresh read of the file, the ids
 * they had in `old`, an earlier read, wherever they are still here: a view
 * following the file keeps its mounted cards (and so its scroll position),
 * selection and folds on them.
 *
 * Cards pair up in file order by text, then the edited ones in the places
 * they held (a card retitled or ticked keeps its id); lanes pair up by title
 * the same way. The rest get ids neither board used.
 */
export function keepIds(board: Board, old: Board): void {
  // A first read already has unique ids from the parser. An emptied board
  // can still have retired ids, so only skip pairing before any were issued.
  if (old.next === 1) return
  const lanePairs = pair(
    old.lanes.map((lane) => lane.title),
    board.lanes.map((lane) => lane.title)
  )
  const cardPairs = pair(
    old.lanes.flatMap((lane) => lane.cards.map((card) => card.text)),
    board.lanes.flatMap((lane) => lane.cards.map((card) => card.text))
  )
  board.next = Math.max(board.next, old.next)
  const oldLanes: LaneId[] = old.lanes.map((lane) => lane.id)
  board.lanes.forEach((lane, i) => {
    const from = lanePairs[i]
    lane.id = from === null ? id(board) : oldLanes[from]
  })
  const oldCards: CardId[] = old.lanes.flatMap((lane) => lane.cards.map((card) => card.id))
  let i = 0
  for (const lane of board.lanes) {
    for (const card of lane.cards) {
      const from = cardPairs[i++]
      card.id = from === null ? id(board) : oldCards[from]
    }
  }
}

/** For each item of `new`, the index of the item of `old` it continues: equal items in a longest common order, then within each changed stretch the removed and added items in order (an edited item keeps its place). */
function pair<T>(old: readonly T[], next: readonly T[]): Array<number | null> {
  const paired: Array<number | null> = new Array(next.length).fill(null)
  if (old.length === 0 || next.length === 0) return paired
  const runs = diffRuns(old, next)
  if (!runs) {
    // Large rewrites: pair only exact matches, taking duplicates in file order.
    // Leave uncertain identities fresh rather than redirect a pending edit.
    const positions = new Map<T, number[]>()
    for (let i = old.length - 1; i >= 0; i--) {
      const matches = positions.get(old[i])
      if (matches) matches.push(i)
      else positions.set(old[i], [i])
    }
    for (let i = 0; i < next.length; i++) paired[i] = positions.get(next[i])?.pop() ?? null
    return paired
  }
  let o = 0
  let n = 0
  let i = 0
  while (i < runs.length) {
    const run = runs[i]
    if (!run.added && !run.removed) {
      for (let k = 0; k < run.count; k++) paired[n + k] = o + k
      o += run.count
      n += run.count
      i += 1
      continue
    }
    let removed = 0
    let added = 0
    while (i < runs.length && (runs[i].added || runs[i].removed)) {
      if (runs[i].removed) removed += runs[i].count
      else added += runs[i].count
      i += 1
    }
    for (let k = 0; k < Math.min(removed, added); k++) paired[n + k] = o + k
    o += removed
    n += added
  }
  return paired
}

interface Run {
  added: boolean
  removed: boolean
  count: number
}

/** Myers diff over equality, reduced to runs like `stencil_diff::myers_diff`. */
function diffRuns<T>(old: readonly T[], next: readonly T[]): Run[] | null {
  const script = myers(old, next)
  if (!script) return null
  const runs: Run[] = []
  const push = (kind: 'same' | 'added' | 'removed'): void => {
    const lastRun = runs[runs.length - 1]
    const want =
      kind === 'same'
        ? { added: false, removed: false }
        : { added: kind === 'added', removed: kind === 'removed' }
    if (lastRun && lastRun.added === want.added && lastRun.removed === want.removed) lastRun.count++
    else runs.push({ ...want, count: 1 })
  }
  for (const step of script) {
    if (step === 'same') push('same')
    else if (step === 'added') push('added')
    else push('removed')
  }
  return runs
}

const MAX_TRACE_BYTES = 8 * 1024 * 1024

/** The edit script turning `old` into `next`, or null if the trace would exceed its budget. */
function myers<T>(
  old: readonly T[],
  next: readonly T[]
): Array<'same' | 'added' | 'removed'> | null {
  const n = old.length
  const m = next.length
  const max = n + m
  const rowSize = (2 * max + 1) * Int32Array.BYTES_PER_ELEMENT
  // Reserve one row for the live frontier and d+1 rows for backtracking.
  const maxDepth = Math.floor(MAX_TRACE_BYTES / rowSize) - 2
  if (Math.abs(n - m) > maxDepth) return null
  const offset = max
  // Classic Myers O((N+M)D) with a trace of the frontier `v` per step.
  const trace: Int32Array[] = []
  const v = new Int32Array(2 * max + 1)
  v[offset + 1] = 0
  let found = -1
  outer: for (let d = 0; d <= Math.min(max, maxDepth); d++) {
    trace.push(Int32Array.from(v))
    for (let k = -d; k <= d; k += 2) {
      let x: number
      if (k === -d || (k !== d && v[offset + k - 1] < v[offset + k + 1])) {
        x = v[offset + k + 1]
      } else {
        x = v[offset + k - 1] + 1
      }
      let y = x - k
      while (x < n && y < m && old[x] === next[y]) {
        x++
        y++
      }
      v[offset + k] = x
      if (x >= n && y >= m) {
        found = d
        break outer
      }
    }
  }
  if (found === -1) return null
  // Backtrack through the trace to recover the script.
  const script: Array<'same' | 'added' | 'removed'> = []
  let x = n
  let y = m
  for (let d = found; d >= 0; d--) {
    const vd = trace[d]
    const k = x - y
    let prevK: number
    if (k === -d || (k !== d && vd[offset + k - 1] < vd[offset + k + 1])) prevK = k + 1
    else prevK = k - 1
    const prevX = vd[offset + prevK]
    const prevY = prevX - prevK
    while (x > prevX && y > prevY) {
      script.push('same')
      x--
      y--
    }
    if (d > 0) {
      if (x === prevX) {
        script.push('added')
        y--
      } else {
        script.push('removed')
        x--
      }
    }
  }
  return script.reverse()
}
