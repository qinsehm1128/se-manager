import type { IMarker, Terminal } from '@xterm/xterm'
import { logFrontendError } from '@/lib/log-api'

interface Position {
  row: IMarker
  column: number
}

export interface CommandBlock {
  prompt: IMarker
  input?: Position
  output?: Position
  command?: string
  started?: number
  end?: Position
  duration?: number
  code?: number
}

// Owned by the xterm instance, not by its current React mount. Detached cached
// terminals still parse output and will have the same markers on reattachment.
const indexes = new WeakMap<Terminal, CommandBlocks>()

export function commandBlocks(terminal: Terminal | null): CommandBlocks | null {
  if (!terminal) return null
  const existing = indexes.get(terminal)
  if (existing) return existing
  // A native Ghostty surface without the xterm parser/marker API cannot expose
  // line actions. Ghostty *observation* alongside xterm remains supported.
  try {
    if (!terminal.registerMarker || !terminal.parser?.registerOscHandler) return null
    const index = new CommandBlocks(terminal)
    indexes.set(terminal, index)
    return index
  } catch {
    void logFrontendError({
      level: 'warn',
      source: 'command-blocks',
      message: 'Markers unavailable'
    })
    return null
  }
}

function release(block: CommandBlock): void {
  block.input?.row.dispose()
  block.output?.row.dispose()
  block.end?.row.dispose()
  block.prompt.dispose()
}

export class CommandBlocks {
  private entries: CommandBlock[] = []
  private listeners = new Set<() => void>()
  private selected?: CommandBlock
  private destination?: number

  constructor(private readonly term: Terminal) {
    term.parser.registerOscHandler(133, (value) => {
      try {
        if (this.normal) this.boundary(value)
      } catch {
        // A parser extension must never break xterm's asynchronous write loop.
        void logFrontendError({
          level: 'warn',
          source: 'command-blocks',
          message: 'Invalid boundary'
        })
      }
      return true
    })
    term.parser.registerCsiHandler({ final: 'J' }, (params) => {
      if (this.normal && (params[0] === 2 || params[0] === 3)) this.clear()
      return false
    })
    term.parser.registerEscHandler({ final: 'c' }, () => {
      this.clear()
      return false
    })
    term.buffer.onBufferChange(() => this.changed())
    let width = term.cols
    term.onResize(({ cols }) => {
      if (width !== cols) {
        width = cols
        // IMarker follows rows, not columns. A mid-row boundary that reflows
        // across a prompt cannot safely be used to copy text from the new row.
        for (const entry of this.entries) {
          if (entry.end?.column || entry.output?.column) entry.prompt.dispose()
          if (entry.input?.column) entry.input.row.dispose()
        }
      }
      this.changed()
    })
    term.onScroll((top) => {
      if (top !== this.destination) this.selected = undefined
      this.changed()
    })
  }

  private get normal(): boolean {
    return this.term.buffer.active.type === 'normal'
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener)
    return () => this.listeners.delete(listener)
  }

  private changed(): void {
    for (const listener of this.listeners) listener()
  }

  clear(): void {
    const old = this.entries
    this.entries = []
    this.selected = undefined
    for (const block of old) release(block)
    this.changed()
  }

  private position(): Position | undefined {
    const row = this.term.registerMarker(0)
    return row ? { row, column: this.term.buffer.active.cursorX } : undefined
  }

  private boundary(value: string): void {
    const [kind, arg] = value.split(';', 2)
    const block = this.entries.at(-1)
    if (kind === 'A' && arg !== 'k=s') {
      const prompt = this.term.registerMarker(0)
      if (!prompt) return
      if (block && !block.output && block.prompt.line === prompt.line) {
        this.entries.pop()
        release(block)
      }
      this.entries.push({ prompt })
      prompt.onDispose(() => this.changed())
      if (this.entries.length > 500) {
        const first = this.entries.shift()
        if (first) release(first)
      }
    } else if (block && !block.prompt.isDisposed && !block.end) {
      if (kind === 'B' && !block.output) {
        block.input?.row.dispose()
        block.input = this.position()
      } else if (kind === 'C' && !block.output) {
        block.output = this.position()
        block.started = performance.now()
        if (block.input && block.output) {
          block.command = this.range(block.input, block.output, 512)?.trim()
          block.input.row.dispose()
          block.input = undefined
        }
      } else if (kind === 'D' && block.output && block.started !== undefined) {
        block.end = this.position()
        block.duration = Math.round(performance.now() - block.started)
        if (/^\d{0,10}$/.test(arg ?? '')) block.code = Number(arg || 0)
      }
    }
    this.changed()
  }

  // Read at copy time, never cache the output. Wrapped visual rows are joined
  // without line breaks. The exclusive end column keeps a following prompt out.
  private range(start: Position, end: Position, max = Infinity): string | null {
    if (!this.normal || start.row.isDisposed || end.row.isDisposed || start.row.line > end.row.line)
      return null
    const buffer = this.term.buffer.active
    let text = ''
    for (let i = start.row.line; i <= end.row.line && text.length < max; i++) {
      const line = buffer.getLine(i)
      if (!line) return null
      if (i > start.row.line && !line.isWrapped) text += '\n'
      if (i === end.row.line && end.column === 0) break
      const wrapped = i !== end.row.line && buffer.getLine(i + 1)?.isWrapped
      text += line.translateToString(
        !wrapped,
        i === start.row.line ? start.column : 0,
        i === end.row.line ? end.column : undefined
      )
    }
    return text.slice(0, max)
  }

  copyText(block: CommandBlock): string | null {
    if (block.prompt.isDisposed || !block.output || !block.end) return null
    return this.range(block.output, block.end)
  }

  view() {
    if (!this.normal) return null
    // xterm invalidates markers on trim, erase and some reflow joins. Never
    // use stale numeric line offsets or let the next command inherit a range.
    this.entries = this.entries.filter((entry) => {
      if (!entry.prompt.isDisposed && !entry.output?.row.isDisposed && !entry.end?.row.isDisposed)
        return true
      release(entry)
      return false
    })
    const { viewportY, baseY } = this.term.buffer.active
    let top: CommandBlock | undefined
    for (const entry of this.entries) {
      if (entry.prompt.line > viewportY) break
      top = entry
    }
    const active =
      this.selected && this.entries.includes(this.selected)
        ? this.selected
        : viewportY === baseY
          ? this.entries.at(-1)
          : (top ?? this.entries[0])
    if (!active) return null
    const index = this.entries.indexOf(active)
    const last = this.entries[index - 1]
    const sticky =
      top?.command && top.prompt.line < viewportY && (!top.end || top.end.row.line >= viewportY)
        ? top
        : undefined
    const current = this.selected === active ? active : (sticky ?? (active.output ? active : last))
    const header = this.selected === active ? active : sticky
    return { active, current, sticky: header, previous: last, next: this.entries[index + 1] }
  }

  jump(block: CommandBlock): void {
    if (!this.normal || block.prompt.isDisposed) return
    this.selected = block
    this.destination = Math.min(block.prompt.line, this.term.buffer.active.baseY)
    this.term.scrollToLine(block.prompt.line)
    this.changed()
  }
}
