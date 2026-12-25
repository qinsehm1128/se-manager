/**
 * Writing a board back to Markdown. Port of tern `lib/board/src/write.rs`.
 */
import type { Board, Card, Lane } from './board'

/** The board's file text. */
export function toMarkdown(board: Board): string {
  const out = new Out(board.crlf ? '\r\n' : '\n')
  out.all(board.preamble)
  for (const lane of board.lanes) laneLines(out, lane)
  out.all(board.epilogue)
  if (board.finalNewline && out.lines > 0) out.text += out.eol
  return out.text
}

/** A lane's lines: heading, intro, cards and outro. */
function laneLines(out: Out, lane: Lane): void {
  if (lane.heading !== null) out.line(lane.heading)
  out.all(lane.intro)
  for (let i = 0; i < lane.cards.length; i++) {
    if (i > 0 && lane.loose) out.line('')
    cardLines(out, lane.cards[i])
  }
  out.all(lane.outro)
}

/** A card's first line, body and the prose after it. */
function cardLines(out: Out, card: Card): void {
  out.start()
  out.text += card.prefix
  if (card.mark !== null) {
    out.text += '['
    out.text += card.mark
    out.text += ']'
    if (card.text !== '') out.text += ' '
  }
  out.text += card.text
  out.all(card.body)
  out.all(card.after)
}

/** Text being written, line by line. */
class Out {
  /** The text so far. */
  text = ''
  /** Lines started so far. */
  lines = 0

  constructor(
    /** The line ending. */
    readonly eol: string
  ) {}

  /** Starts a line, ending the previous one. */
  start(): void {
    if (this.lines > 0) this.text += this.eol
    this.lines += 1
  }

  /** Writes a whole line. */
  line(line: string): void {
    this.start()
    this.text += line
  }

  /** Writes whole lines. */
  all(lines: readonly string[]): void {
    for (const line of lines) this.line(line)
  }
}
