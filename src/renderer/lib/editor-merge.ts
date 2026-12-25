type Change = { start: number; end: number; lines: string[] }

// CodeMirror serializes logical lines with LF. Keep the original file's
// separator without ever trimming the final (possibly empty) logical line.
export function editorLineEndings(base: string, text: string): string {
  return base.includes('\r\n') && !/(^|[^\r])\n/.test(base) ? text.replace(/\r?\n/g, '\r\n') : text
}

// Half-open edits in base coordinates. Trim identical edges before computing
// LCS. Bound memory/time on large rewrites by treating the middle as one edit
// (an ambiguous overlap then needs explicit review, never a guessed merge).
function changes(base: string[], next: string[]): Change[] {
  let start = 0
  let end = base.length
  let to = next.length
  while (start < end && base[start] === next[start]) start++
  while (end > start && to > start && base[end - 1] === next[to - 1]) {
    end--
    to--
  }
  if (start === end && start === to) return []
  const width = to - start + 1
  const size = (end - start + 1) * width
  if (start === end || start === to || size > 4_000_000) {
    return [{ start, end, lines: next.slice(start, to) }]
  }
  const table = new Uint32Array(size)
  const index = (i: number, j: number) => (i - start) * width + j - start
  for (let i = end - 1; i >= start; i--) {
    for (let j = to - 1; j >= start; j--) {
      const k = index(i, j)
      table[k] =
        base[i] === next[j] ? table[k + width + 1] + 1 : Math.max(table[k + width], table[k + 1])
    }
  }
  const result: Change[] = []
  let i = start
  let j = start
  while (i < end || j < to) {
    if (i < end && j < to && base[i] === next[j]) {
      i++
      j++
      continue
    }
    const from = i
    const offset = j
    while ((i < end || j < to) && (i === end || j === to || base[i] !== next[j])) {
      const k = index(i, j)
      if (i < end && (j === to || table[k + width] >= table[k + 1])) i++
      else j++
    }
    result.push({ start: from, end: i, lines: next.slice(offset, j) })
  }
  return result
}

// Equal neighbours let a pure deletion or an insertion land elsewhere: the
// same edit may sit anywhere in this range. A change cutting through it
// cannot be placed on one side, so the merge is ambiguous.
function reach(base: string[], edit: Change): [number, number] {
  let low = edit.start
  let high = edit.end
  if (edit.lines.length === 0) {
    const width = high - low
    while (low > 0 && base[low - 1] === base[low - 1 + width]) {
      low--
      high--
    }
    const left = low
    while (high < base.length && base[high] === base[low]) {
      low++
      high++
    }
    return [left, high]
  }
  // Rotating the inserted block keeps every equivalent insertion in range.
  const lines = edit.lines
  let shift = 0
  const at = (i: number) => lines[(((i - shift) % lines.length) + lines.length) % lines.length]
  while (low > 0 && base[low - 1] === at(lines.length - 1)) {
    low--
    shift++
  }
  high = low
  while (high < base.length && base[high] === at(0)) {
    high++
    shift--
  }
  return [low, high]
}

export function mergeEditorText(base: string, mine: string, disk: string): string | null {
  if (mine === base || mine === disk) return disk
  if (disk === base) return mine
  const lines = base.split('\n')
  const mineEdits = changes(lines, mine.split('\n'))
  const diskEdits = changes(lines, disk.split('\n'))
  const same = (a: Change, b: Change) =>
    a.start === b.start && a.end === b.end && a.lines.join('\n') === b.lines.join('\n')
  const slides = (edits: Change[], others: Change[]) =>
    edits.some((edit) => {
      // Only a pure deletion or insertion moves between equal neighbours.
      if (edit.start !== edit.end && edit.lines.length > 0) return false
      const [low, high] = reach(lines, edit)
      return others.some((other) => !same(edit, other) && high > other.start && low < other.end)
    })
  if (slides(mineEdits, diskEdits) || slides(diskEdits, mineEdits)) return null
  const edits = [...mineEdits, ...diskEdits].sort((a, b) => a.start - b.start || a.end - b.end)
  const output: string[] = []
  let cursor = 0
  let previous: Change | undefined
  for (const edit of edits) {
    if (previous && edit.start === previous.start && edit.end === previous.end) {
      if (
        edit.lines.length !== previous.lines.length ||
        edit.lines.join('\n') !== previous.lines.join('\n')
      )
        return null
      continue
    }
    if (edit.start < cursor) return null
    for (; cursor < edit.start; cursor++) output.push(lines[cursor])
    for (const line of edit.lines) output.push(line)
    cursor = edit.end
    previous = edit
  }
  return output.concat(lines.slice(cursor)).join('\n')
}

export function editorConflictDiff(mine: string, disk: string): string {
  const lines = mine.split('\n')
  return changes(lines, disk.split('\n'))
    .map(({ start, end, lines: added }) =>
      [
        `@@ ${start + 1} @@`,
        ...lines.slice(start, end).map((line) => `- ${line}`),
        ...added.map((line) => `+ ${line}`)
      ].join('\n')
    )
    .join('\n')
}
