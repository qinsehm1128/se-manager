/**
 * Line classification for the board format: the few Markdown block starts it
 * reads (list items, level-2 headings, fences, thematic breaks), scanned by
 * hand. Port of tern `lib/board/src/line.rs`.
 */

/** Columns per tab stop. */
const TAB_STOP = 4

/** The line that marks an Obsidian Kanban lane complete. */
export const COMPLETE = '**Complete**'

/** Whether `line` holds nothing but spaces and tabs. */
export function isBlank(line: string): boolean {
  for (let i = 0; i < line.length; i++) {
    const code = line.charCodeAt(i)
    if (code !== 32 && code !== 9) return false
  }
  return true
}

/** Whether `line` starts with a space or a tab. */
export function isIndented(line: string): boolean {
  const first = line.charCodeAt(0)
  return first === 32 || first === 9
}

/** Whether `line` is the `**Complete**` marker of a done lane. */
export function isComplete(line: string): boolean {
  return line.trim() === COMPLETE
}

/** How many lines at the end of `lines` are blank. */
export function trailingBlanks(lines: readonly string[]): number {
  let count = 0
  for (let i = lines.length - 1; i >= 0 && isBlank(lines[i]); i--) count++
  return count
}

/** The columns `s` spans from column 0, tabs advancing to the next stop. */
export function width(s: string): number {
  let col = 0
  for (const ch of s) col = ch === '\t' ? col + TAB_STOP - (col % TAB_STOP) : col + 1
  return col
}

/** `line` without its leading spaces and tabs. */
export function content(line: string): string {
  return line.replace(/^[ \t]+/, '')
}

/** `line` past at most three spaces of indentation: where a block may start. */
function blockStart(line: string): string | null {
  let spaces = 0
  while (spaces < line.length && line.charCodeAt(spaces) === 32) spaces++
  if (spaces > 3 || line[spaces] === '\t') return null
  return line.slice(spaces)
}

/** A list item's first line. */
export interface Item {
  /** The column of the bullet. */
  indent: number
  /** The indentation, the bullet and the spacing after it. */
  prefix: string
  /** The checkbox's mark, when the item is a task. */
  mark: string | null
  /** The text after the bullet and the checkbox. */
  text: string
}

/**
 * The content column of an item whose first line starts with `prefix`; a bare
 * bullet's content sits one column past it.
 */
export function contentColumn(prefix: string): number {
  const last = prefix.charCodeAt(prefix.length - 1)
  const bare = !(last === 32 || last === 9)
  return width(prefix) + (bare ? 1 : 0)
}

/** Reads `line` as a list item (`-`, `*`, `+`, `1.`, `1)`), with its checkbox when it has one. */
export function item(line: string): Item | null {
  const rest0 = content(line)
  const lead = line.length - rest0.length
  let i = lead
  const at = (index: number): string | undefined => line[index]
  const first = at(i)
  if (first === '-' || first === '*' || first === '+') {
    i += 1
  } else if (first !== undefined && first >= '0' && first <= '9') {
    let digits = 0
    while (at(i + digits) !== undefined && at(i + digits)! >= '0' && at(i + digits)! <= '9') {
      digits++
    }
    i += digits
    const after = at(i)
    if (digits > 9 || (after !== '.' && after !== ')')) return null
    i += 1
  } else {
    return null
  }
  const next = at(i)
  if ((next !== undefined && next !== ' ' && next !== '\t') || thematicBreak(line)) return null
  while (at(i) === ' ' || at(i) === '\t') i++
  const prefix = line.slice(0, i)
  const rest = line.slice(i)
  const box = checkbox(rest)
  return box
    ? { indent: width(line.slice(0, lead)), prefix, mark: box.mark, text: box.text }
    : { indent: width(line.slice(0, lead)), prefix, mark: null, text: rest }
}

/** Splits `[m] text` (or a bare `[m]`) into the mark and the text. */
function checkbox(rest: string): { mark: string; text: string } | null {
  if (rest[0] !== '[') return null
  const mark = rest[1]
  if (mark === undefined || mark === ']') return null
  if (rest[2] !== ']') return null
  const after = rest.slice(3)
  if (after === '') return { mark, text: '' }
  return after[0] === ' ' ? { mark, text: after.slice(1) } : null
}

/** Whether a checkbox mark means done: `x`, `X`, or `-` (cancelled). */
export function isDone(mark: string | null): boolean {
  return mark === 'x' || mark === 'X' || mark === '-'
}

/** The title of a level-2 heading (`## Title`, closing `#`s dropped). */
export function laneHeading(line: string): string | null {
  const rest0 = blockStart(line)
  if (rest0 === null || !rest0.startsWith('##')) return null
  const rest = rest0.slice(2)
  if (rest !== '' && rest[0] !== ' ' && rest[0] !== '\t') return null
  const title = rest.replace(/^[ \t]+|[ \t]+$/g, '')
  const open = title.replace(/#+$/, '')
  if (open === '') return open
  const trimmedOpen = open.replace(/[ \t]+$/, '')
  if (open.length < title.length && trimmedOpen.length < open.length) return trimmedOpen
  return title
}

/** Whether `line` is an ATX heading of any level. */
export function heading(line: string): boolean {
  const rest = blockStart(line)
  if (rest === null) return false
  let level = 0
  while (rest[level] === '#') level++
  const after = rest[level]
  return level >= 1 && level <= 6 && (after === undefined || after === ' ' || after === '\t')
}

/** Whether `line` is a thematic break (`***`, `---`, `___`, spaces allowed). */
export function thematicBreak(line: string): boolean {
  const rest = blockStart(line)
  if (rest === null) return false
  const c = rest[0]
  if (c !== '*' && c !== '-' && c !== '_') return false
  let count = 0
  for (const ch of rest) {
    if (ch === ' ' || ch === '\t') continue
    if (ch !== c) return false
    count++
  }
  return count >= 3
}

/** Whether `line` may continue the paragraph above it lazily: text that starts no block of its own. */
export function isLazy(line: string): boolean {
  return (
    !isBlank(line) &&
    !isIndented(line) &&
    item(line) === null &&
    !heading(line) &&
    Fence.open(line) === null &&
    !thematicBreak(line)
  )
}

/** An open code fence: everything up to its closing fence is opaque. */
export class Fence {
  private constructor(
    /** `` ` `` or `~`. */
    private readonly marker: string,
    /** How many markers opened it. */
    private readonly len: number
  ) {}

  /** The fence `line` opens (```` ``` ```` or `~~~`, up to three spaces in). */
  static open(line: string): Fence | null {
    const rest = blockStart(line)
    if (rest === null) return null
    const marker = rest[0]
    if (marker !== '`' && marker !== '~') return null
    let len = 0
    while (rest[len] === marker) len++
    const backtickInfo = marker === '`' && rest.slice(len).includes('`')
    return len >= 3 && !backtickInfo ? new Fence(marker, len) : null
  }

  /** Whether `line` closes this fence. */
  closes(line: string): boolean {
    const rest = blockStart(line)
    if (rest === null) return false
    let len = 0
    while (rest[len] === this.marker) len++
    return len >= this.len && isBlank(rest.slice(len))
  }
}

/** The task items of a card's body, by line index, skipping fenced code. */
export function tasks(body: readonly string[]): Array<[number, Item]> {
  const found: Array<[number, Item]> = []
  let fence: Fence | null = null
  for (let i = 0; i < body.length; i++) {
    const line = body[i]
    const inner = content(line)
    if (fence) {
      if (fence.closes(inner)) fence = null
      continue
    }
    fence = Fence.open(inner)
    if (fence) continue
    const parsed = item(line)
    if (parsed && parsed.mark !== null) found.push([i, parsed])
  }
  return found
}

/** The leading whitespace every non-blank line of `lines` shares, or `null` when all are blank. */
export function commonIndent(lines: readonly string[]): string | null {
  let common: string | null = null
  for (const line of lines) {
    if (isBlank(line)) continue
    const lead = line.slice(0, line.length - content(line).length)
    if (common === null) {
      common = lead
      continue
    }
    let shared = 0
    while (shared < common.length && shared < lead.length && common[shared] === lead[shared]) {
      shared++
    }
    common = common.slice(0, shared)
  }
  return common
}
