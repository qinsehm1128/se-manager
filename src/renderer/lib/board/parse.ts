/**
 * Reading a board: one pass over the lines, sorting each into the preamble,
 * a lane's heading, intro or outro, a card's first line, body, or the prose
 * after it. Port of tern `lib/board/src/parse.rs`.
 */
import type { Board, Card, Lane, LaneId } from './board'
import {
  content,
  contentColumn,
  Fence,
  type Item,
  isBlank,
  isComplete,
  isIndented,
  isLazy,
  item,
  laneHeading,
  thematicBreak,
  trailingBlanks
} from './line'

/** The column a lane's first card must start left of: at most three spaces in. */
const FIRST_CARD = 4

/** Reads `text` as a board. */
export function parseBoard(text: string): Board {
  const breaks = countOf(text, '\n')
  const crlf = countOf(text, '\r\n') * 2 > breaks
  let lines: string[] = []
  if (text !== '') {
    const body = text.endsWith('\n') ? text.slice(0, -1) : text
    lines = body.split('\n').map((line) => (line.endsWith('\r') ? line.slice(0, -1) : line))
  }
  const start = frontmatter(lines) + 1
  const end = epilogue(lines, start)
  const scan = new Scan(lines.slice(0, start))
  for (let i = start; i < end; i++) scan.line(lines[i])
  scan.finishLane()
  // A lane with fewer than two cards shows no spacing: it follows the board's.
  const loose = scan.lanes.some(([lane, spaced]) => spaced && lane.loose)
  const lanes = scan.lanes.map(([lane, spaced]) => (spaced ? lane : { ...lane, loose }))
  return {
    lanes,
    preamble: scan.preamble,
    epilogue: lines.slice(end),
    crlf,
    finalNewline: text === '' || text.endsWith('\n'),
    next: scan.next
  }
}

function countOf(text: string, needle: string): number {
  let count = 0
  let at = text.indexOf(needle)
  while (at !== -1) {
    count++
    at = text.indexOf(needle, at + needle.length)
  }
  return count
}

/** The index of the line after a leading YAML frontmatter, or 0 without one. */
function frontmatter(lines: string[]): number {
  if (lines.length === 0 || lines[0].trimEnd() !== '---') return -1
  for (let i = 1; i < lines.length; i++) {
    const trimmed = lines[i].trimEnd()
    if (trimmed === '---' || trimmed === '...') return i
  }
  return -1
}

/**
 * Where a trailing Obsidian Kanban settings block (with the `***` above it)
 * starts; `lines.length` without one.
 */
function epilogue(lines: string[], start: number): number {
  const end = lines.length - trailingBlanks(lines)
  if (end <= start + 1 || lines[end - 1].trim() !== '%%') return lines.length
  // Obsidian writes the settings as a fenced JSON block.
  let settings = -1
  for (let i = end - 2; i >= start; i--) {
    if (lines[i].trim() === '%% kanban:settings' && Fence.open(lines[i + 1]) !== null) {
      settings = i
      break
    }
  }
  if (settings === -1) return lines.length
  const above = settings - trailingBlanks(lines.slice(start, settings))
  return above > start && thematicBreak(lines[above - 1]) ? above - 1 : settings
}

/** What the scan is reading. */
type Mode =
  /** Lines before the first card or lane heading. */
  | { kind: 'preamble' }
  /** Lines between a lane heading and its first card. */
  | { kind: 'intro' }
  /** A card's body; blank lines wait in `pending` until an indented line claims them for the body. */
  | { kind: 'body'; pending: string[]; fence: Fence | null }
  /** Lines after a card's body, up to the next card or heading. */
  | { kind: 'gap' }

/** A lane being read. */
interface Building {
  id: LaneId
  /** The heading line, `null` for the untitled lane. */
  heading: string | null
  title: string | null
  /** Lines before the first card. */
  intro: string[]
  /** Its cards, each with the lines after its body. */
  cards: Array<{ card: Card; gap: string[] }>
}

/** The scan's state. */
class Scan {
  /** Lines before the first lane. */
  preamble: string[]
  /** The finished lanes, each with whether it had spacing to read. */
  lanes: Array<[Lane, boolean]> = []
  /** The lane being read. */
  lane: Building | null = null
  /** What the current line continues. */
  mode: Mode = { kind: 'preamble' }
  /** A fence opened outside any card body. */
  fence: Fence | null = null
  /** The next id. */
  next = 1

  constructor(preamble: string[]) {
    this.preamble = preamble
  }

  /** Reads one line. */
  line(line: string): void {
    if (this.fence) {
      if (this.fence.closes(line)) this.fence = null
      this.sink(line)
      return
    }
    const card = this.cardStart(line)
    if (this.mode.kind === 'body') {
      const last = this.lane?.cards[this.lane.cards.length - 1]
      if (!last) return
      if (this.mode.fence) {
        last.card.body.push(...this.mode.pending)
        this.mode.pending = []
        last.card.body.push(line)
        if (this.mode.fence.closes(content(line))) this.mode.fence = null
        return
      }
      if (card === null && isBlank(line)) {
        this.mode.pending.push(line)
        return
      }
      const lazy = this.mode.pending.length === 0 && isLazy(line)
      if (card === null && (isIndented(line) || lazy)) {
        last.card.body.push(...this.mode.pending)
        this.mode.pending = []
        last.card.body.push(line)
        this.mode.fence = Fence.open(content(line))
        return
      }
      last.gap.push(...this.mode.pending)
      this.mode.pending = []
      this.mode = { kind: 'gap' }
    }
    const title = laneHeading(line)
    if (title !== null) {
      this.finishLane()
      this.lane = { id: this.id(), heading: line, title, intro: [], cards: [] }
      this.mode = { kind: 'intro' }
    } else if (card) {
      this.startCard(card)
    } else {
      this.fence = Fence.open(line)
      this.sink(line)
    }
  }

  /** The card `line` starts, if any: a list item left of the previous card's content column (a task, before the first heading). */
  cardStart(line: string): Item | null {
    const parsed = item(line)
    if (!parsed) return null
    let limit = FIRST_CARD
    if ((this.mode.kind === 'body' || this.mode.kind === 'gap') && this.lane) {
      const last = this.lane.cards[this.lane.cards.length - 1]?.card
      if (last) limit = contentColumn(last.prefix)
    }
    const untitled = this.lane === null || this.lane.heading === null
    return parsed.indent < limit && (parsed.mark !== null || !untitled) ? parsed : null
  }

  /** Opens a card, in a new untitled lane before the first heading. */
  startCard(entry: Item): void {
    if (this.lane === null) {
      this.lane = { id: this.id(), heading: null, title: null, intro: [], cards: [] }
    }
    const card: Card = {
      id: this.id(),
      text: entry.text,
      mark: entry.mark,
      prefix: entry.prefix,
      body: [],
      after: []
    }
    this.lane.cards.push({ card, gap: [] })
    this.mode = { kind: 'body', pending: [], fence: null }
  }

  /** Adds a line outside any card body where the scan is. */
  sink(line: string): void {
    if (this.mode.kind === 'preamble' || this.lane === null) {
      this.preamble.push(line)
      return
    }
    if (this.mode.kind === 'intro') {
      this.lane.intro.push(line)
      return
    }
    const last = this.lane.cards[this.lane.cards.length - 1]
    if (last) last.gap.push(line)
    else this.lane.intro.push(line)
  }

  /** Ends the lane being read: the lines after each card become the prose that moves with it (spacing aside), the last card's the lane's outro. */
  finishLane(): void {
    const building = this.lane
    if (!building) return
    this.lane = null
    if (this.mode.kind === 'body') {
      const last = building.cards[building.cards.length - 1]
      if (last) last.gap.push(...this.mode.pending)
    }
    this.mode = { kind: 'gap' }
    this.lanes.push(build(building))
  }

  /** A fresh id. */
  id(): number {
    return this.next++
  }
}

/** A finished lane, with whether it had spacing between cards to read. */
function build(building: Building): [Lane, boolean] {
  const intro = [...building.intro]
  // A lane without cards: its trailing blank lines separate it from the next lane, like a last card's.
  let outro: string[] = []
  if (building.cards.length === 0) {
    outro = intro.splice(intro.length - trailingBlanks(intro))
  }
  const spaced = building.cards.length > 1
  const last = Math.max(0, building.cards.length - 1)
  let loose = false
  const cards: Card[] = []
  for (let i = 0; i < building.cards.length; i++) {
    const card = building.cards[i].card
    const gap = building.cards[i].gap
    if (i === last) {
      outro = gap
    } else {
      const kept = gap.length - trailingBlanks(gap)
      loose = loose || kept < gap.length
      card.after = gap.slice(0, kept)
    }
    cards.push(card)
  }
  const complete = building.heading !== null && intro.some((line) => isComplete(line))
  return [
    {
      id: building.id,
      title: building.title,
      complete,
      cards,
      heading: building.heading,
      intro,
      outro,
      loose
    },
    spaced
  ]
}
