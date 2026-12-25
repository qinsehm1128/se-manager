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

export function mergeEditorText(base: string, mine: string, disk: string): string | null {
  if (mine === base || mine === disk) return disk
  if (disk === base) return mine
  const lines = base.split('\n')
  const edits = [...changes(lines, mine.split('\n')), ...changes(lines, disk.split('\n'))].sort(
    (a, b) => a.start - b.start || a.end - b.end
  )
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
