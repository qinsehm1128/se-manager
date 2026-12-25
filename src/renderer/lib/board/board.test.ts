import { describe, expect, it, vi } from 'vitest'
import {
  type Board,
  boardTemplate,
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
  moveCard,
  moveLane,
  notes,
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
} from './index'

const OBSIDIAN = [
  '---',
  '',
  'kanban-plugin: board',
  '',
  '---',
  '',
  '## Backlog',
  '',
  '- [ ] Ship the board block #tern @{2026-10-09}',
  '- [ ] Write the docs #docs',
  '\tMention the done lane.',
  '- [ ] Fix `#123` regression [issue](https://example.com/123)',
  '',
  '',
  '## Doing',
  '',
  '- [/] Parse the format #engine',
  '',
  '',
  '## Done',
  '',
  '**Complete**',
  '- [x] Pick a format',
  '- [-] Use YAML instead',
  '',
  '',
  '%% kanban:settings',
  '```',
  '{"kanban-plugin":"board","list-collapse":[false,false,false]}',
  '```',
  '%%',
  ''
].join('\n')

const TODO = [
  '# Project TODO',
  '',
  'Things to do before the release.',
  '',
  '- [ ] Untitled first task',
  '- [x] Untitled done task',
  'with a lazy note',
  '',
  '## Now',
  '',
  '* [ ] Refactor the parser',
  '  - [x] Split line classification',
  '  - [ ] Write the scanner',
  '    - [ ] Nested deeper',
  '',
  '  The scanner keeps every line it does not model.',
  '',
  '* [ ] Document the format',
  'some lazy continuation',
  '',
  '```markdown',
  '## Not a lane',
  '- [ ] Not a card',
  '```',
  '',
  '* Plain item card',
  '',
  '## Later',
  '1. [ ] Ordered card',
  '2) [ ] Another ordered card',
  '',
  'Trailing prose of the lane.',
  ''
].join('\n')

const LOOSE = [
  '## Todo',
  '',
  '- [ ] One',
  '',
  '- [ ] Two',
  '  with notes',
  '',
  '- [ ] Three',
  '',
  '## Done',
  '',
  '- [x] Four',
  '',
  '- [x] Five',
  ''
].join('\n')

/** The id of the card whose text starts with `text`. */
function id(board: Board, text: string): number {
  const card = board.lanes.flatMap((lane) => lane.cards).find((c) => c.text.startsWith(text))
  if (!card) throw new Error(`no card starting with ${text}`)
  return card.id
}

/** Each lane's title and card texts. */
function shape(board: Board): Array<[string | null, string[]]> {
  return board.lanes.map((lane) => [lane.title, lane.cards.map((card) => card.text)])
}

describe('board round trips', () => {
  it('round trips an Obsidian Kanban file byte for byte', () => {
    const board = parseBoard(OBSIDIAN)
    expect(toMarkdown(board)).toBe(OBSIDIAN)
    expect(shape(board)).toEqual([
      [
        'Backlog',
        [
          'Ship the board block #tern @{2026-10-09}',
          'Write the docs #docs',
          'Fix `#123` regression [issue](https://example.com/123)'
        ]
      ],
      ['Doing', ['Parse the format #engine']],
      ['Done', ['Pick a format', 'Use YAML instead']]
    ])
    expect(board.lanes[2].complete).toBe(true)
    expect(doneLane(board)).toBe(2)
    // `/` (in progress) is open, `-` (cancelled) done.
    expect(counts(board)).toEqual([4, 2])
    expect(notes(board, id(board, 'Write the docs'))).toBe('Mention the done lane.')
  })

  it('round trips a TODO.md with an untitled lane, lazy notes and fenced code', () => {
    const board = parseBoard(TODO)
    expect(toMarkdown(board)).toBe(TODO)
    expect(shape(board)).toEqual([
      [null, ['Untitled first task', 'Untitled done task']],
      ['Now', ['Refactor the parser', 'Document the format', 'Plain item card']],
      ['Later', ['Ordered card', 'Another ordered card']]
    ])
    expect(notes(board, id(board, 'Untitled done task'))).toBe('with a lazy note')
    const refactor = cardById(board, id(board, 'Refactor'))
    expect(subtasks(refactor!)).toEqual([1, 3])
    expect(hasNotes(refactor!)).toBe(true)
    const document = cardById(board, id(board, 'Document'))
    // The fenced `- [ ]` is prose after the card, not a subtask.
    expect(subtasks(document!)).toBeNull()
    expect(board.lanes[1].cards[2].mark).toBeNull()
    expect(doneLane(board)).toBeNull()
  })

  it('round trips CRLF without a final newline and keeps both after an edit', () => {
    const text = '# Tasks\r\n\r\n## A\r\n- [ ] one\r\n  note\r\n- [x] two'
    const board = parseBoard(text)
    expect(board.crlf).toBe(true)
    expect(board.finalNewline).toBe(false)
    expect(toMarkdown(board)).toBe(text)
    expect(notes(board, id(board, 'one'))).toBe('note')
    insertCard(board, 0, 2, 'three')
    expect(toMarkdown(board)).toBe(`${text}\r\n- [ ] three`)
  })

  it('round trips CRLF with a final newline', () => {
    const text = '## A\r\n- [ ] a\r\n\r\n## B\r\n- [x] b\r\n'
    const board = parseBoard(text)
    expect(toMarkdown(board)).toBe(text)
  })

  it('round trips an empty file and a lone heading', () => {
    expect(toMarkdown(parseBoard(''))).toBe('')
    expect(toMarkdown(parseBoard('\n'))).toBe('\n')
    expect(toMarkdown(parseBoard('## A'))).toBe('## A')
    expect(parseBoard('').lanes).toEqual([])
  })

  it('keeps a loose list loose and a tight one tight', () => {
    const board = parseBoard(LOOSE)
    expect(toMarkdown(board)).toBe(LOOSE)
    insertCard(board, 0, 3, 'New')
    insertCard(board, 1, 0, 'Six')
    expect(toMarkdown(board)).toBe(
      '## Todo\n\n- [ ] One\n\n- [ ] Two\n  with notes\n\n- [ ] Three\n\n- [ ] New\n\n## Done\n\n- [x] Six\n\n- [x] Four\n\n- [x] Five\n'
    )
  })

  it('keeps the Obsidian settings block last whichever lane moves', () => {
    const text = '## A\n- [ ] a\n\n## B\n- [ ] b\n\n***\n\n%% kanban:settings\n```\n{}\n```\n%%\n'
    const board = parseBoard(text)
    expect(toMarkdown(board)).toBe(text)
    expect(moveLane(board, 1, 0)).toBe(true)
    expect(toMarkdown(board)).toBe(
      '## B\n- [ ] b\n\n## A\n- [ ] a\n\n***\n\n%% kanban:settings\n```\n{}\n```\n%%\n'
    )
    const full = parseBoard(OBSIDIAN)
    expect(moveLane(full, 2, 0)).toBe(true)
    const moved = toMarkdown(full)
    const settings = OBSIDIAN.indexOf('%% kanban:settings')
    expect(moved.endsWith(OBSIDIAN.slice(settings))).toBe(true)
    const again = parseBoard(moved)
    expect(again.lanes.map((lane) => lane.title)).toEqual(['Done', 'Backlog', 'Doing'])
    expect(toMarkdown(again)).toBe(moved)
  })

  it('keeps untouched content byte for byte when only one card is edited', () => {
    const board = parseBoard(TODO)
    setDone(board, id(board, 'Untitled first task'), true)
    const out = toMarkdown(board)
    expect(out).toBe(TODO.replace('- [ ] Untitled first task', '- [x] Untitled first task'))
  })
})

describe('lane edits', () => {
  it('keeps the file end when moving the last lane', () => {
    const board = parseBoard('## A\n- a\n\n## B\n- b\n')
    expect(moveLane(board, 1, 0)).toBe(true)
    expect(toMarkdown(board)).toBe('## B\n- b\n\n## A\n- a\n')
    expect(moveLane(board, 1, 1)).toBe(false)
    expect(moveLane(board, 0, 2)).toBe(false)
  })

  it('keeps the untitled lane first', () => {
    const board = parseBoard(TODO)
    expect(moveLane(board, 2, 0)).toBe(false)
    expect(moveLane(board, 0, 1)).toBe(false)
    insertLane(board, 0, 'Inbox')
    expect(board.lanes[0].title).toBeNull()
    expect(board.lanes[1].title).toBe('Inbox')
  })

  it('inserts and removes a lane at the end keeping spacing', () => {
    const board = parseBoard('## A\n- a\n')
    insertLane(board, 1, 'B')
    expect(toMarkdown(board)).toBe('## A\n- a\n\n## B\n')
    expect(removeLane(board, 1)?.title).toBe('B')
    expect(toMarkdown(board)).toBe('## A\n- a\n')
  })

  it('renames the untitled lane giving it a heading', () => {
    const board = parseBoard(TODO)
    expect(renameLane(board, 0, 'Inbox')).toBe(true)
    const text = toMarkdown(board)
    expect(text.includes('release.\n\n## Inbox\n- [ ] Untitled first task\n')).toBe(true)
    const again = parseBoard(text)
    expect(shape(again)[0]).toEqual(['Inbox', ['Untitled first task', 'Untitled done task']])
    expect(renameLane(board, 0, 'Inbox')).toBe(false)
  })

  it('marks the done lane with a Complete line', () => {
    const board = parseBoard('## Shipped!\n- [x] a\n\n## Archive\n- [ ] b\n')
    expect(doneLane(board)).toBe(0)
    expect(setComplete(board, 1, true)).toBe(true)
    expect(doneLane(board)).toBe(1)
    expect(toMarkdown(board)).toBe('## Shipped!\n- [x] a\n\n## Archive\n\n**Complete**\n- [ ] b\n')
    expect(parseBoard(toMarkdown(board)).lanes[1].complete).toBe(true)
    expect(setComplete(board, 1, false)).toBe(true)
    expect(doneLane(board)).toBe(0)
    expect(setComplete(board, 9, true)).toBe(false)
  })
})

describe('card edits', () => {
  it('moves cards into and out of the done lane on set_done', () => {
    const board = parseBoard('## Todo\n- [ ] a\n- [ ] b\n\n## Done ✅\n- [x] c\n')
    const a = id(board, 'a')
    const c = id(board, 'c')
    expect(setDone(board, a, true)).toEqual([1, 0])
    expect(toMarkdown(board)).toBe('## Todo\n- [ ] b\n\n## Done ✅\n- [x] a\n- [x] c\n')
    expect(setDone(board, c, false)).toEqual([0, 0])
    expect(toMarkdown(board)).toBe('## Todo\n- [ ] c\n- [ ] b\n\n## Done ✅\n- [x] a\n')
    expect(setDone(board, id(board, 'b'), false)).toEqual([0, 1])
    expect(setDone(board, a, true)).toEqual([1, 0])
    expect(setDone(board, 999, true)).toBeNull()
  })

  it('only marks without a done lane', () => {
    const board = parseBoard('## Ideas\n- [/] a\n- [-] b\n')
    expect(setDone(board, id(board, 'a'), true)).toEqual([0, 0])
    expect(setDone(board, id(board, 'b'), false)).toEqual([0, 1])
    expect(toMarkdown(board)).toBe('## Ideas\n- [x] a\n- [ ] b\n')
  })

  it('marks by the done lane on move_card', () => {
    const board = parseBoard('## Todo\n- [ ] a\n- [ ] b\n- [ ] c\n\n## Done\n- [x] d\n')
    const a = id(board, 'a')
    const d = id(board, 'd')
    // `at` counts the lane without the moved card.
    expect(moveCard(board, a, 0, 2)).toEqual([0, 2])
    expect(moveCard(board, a, 1, 9)).toEqual([1, 1])
    expect(isDone(cardById(board, a)!.mark)).toBe(true)
    expect(moveCard(board, d, 0, 0)).toEqual([0, 0])
    expect(isDone(cardById(board, d)!.mark)).toBe(false)
    expect(toMarkdown(board)).toBe('## Todo\n- [ ] d\n- [ ] b\n- [ ] c\n\n## Done\n- [x] a\n')
  })

  it('keeps marks on move_card without a done lane', () => {
    const board = parseBoard('## A\n- [x] a\n\n## B\n- [ ] b\n')
    moveCard(board, id(board, 'a'), 1, 1)
    expect(toMarkdown(board)).toBe('## A\n\n## B\n- [ ] b\n- [x] a\n')
  })

  it('inserts cards in the lane style', () => {
    const board = parseBoard('## A\n* [ ] a\n\n## B\n1. [ ] b\n\n## C\n-\n')
    insertCard(board, 0, 1, 'x\ny')
    insertCard(board, 1, 1, 'z')
    insertCard(board, 2, 1, 'w')
    expect(toMarkdown(board)).toBe(
      '## A\n* [ ] a\n* [ ] x y\n\n## B\n1. [ ] b\n1. [ ] z\n\n## C\n-\n- [ ] w\n'
    )
  })

  it('spaces an empty lane when its first card arrives', () => {
    const board = boardTemplate()
    expect(toMarkdown(board)).toBe('## Todo\n\n## Doing\n\n## Done\n')
    const [, , first] = insertCard(board, 0, 0, 'a')
    const [, , second] = insertCard(board, 2, 0, 'b')
    expect(toMarkdown(board)).toBe('## Todo\n\n- [ ] a\n\n## Doing\n\n## Done\n\n- [x] b\n')
    expect(first).not.toBe(second)
  })

  it('inserts into a board without lanes', () => {
    const board = parseBoard('# Notes\n\nNothing yet.\n')
    insertCard(board, 0, 0, 'first')
    expect(toMarkdown(board)).toBe('# Notes\n\nNothing yet.\n\n- [ ] first\n')
    expect(parseBoard(toMarkdown(board)).lanes[0].cards.length).toBe(1)
  })

  it('writes notes at the content column and reads them back', () => {
    const board = parseBoard('## A\n- [ ] a\n10. [ ] b\n- [ ] c\n')
    const a = id(board, 'a')
    const b = id(board, 'b')
    const text = 'First line\n\n  indented\n- [ ] sub'
    expect(setNotes(board, a, `${text}\n\n`)).toBe(true)
    expect(setNotes(board, b, 'Wide')).toBe(true)
    const out = toMarkdown(board)
    expect(out).toBe(
      '## A\n- [ ] a\n  First line\n\n    indented\n  - [ ] sub\n10. [ ] b\n    Wide\n- [ ] c\n'
    )
    const again = parseBoard(out)
    expect(notes(again, a)).toBe(text)
    expect(subtasks(cardById(again, a)!)).toEqual([0, 1])
    expect(again.lanes[0].cards.length).toBe(3)
    expect(setNotes(board, a, text)).toBe(false)
    expect(setNotes(board, a, '')).toBe(true)
    expect(notes(board, a)).toBe('')
    expect(hasNotes(cardById(board, a)!)).toBe(false)
  })

  it('keeps a tab indent in notes', () => {
    const board = parseBoard('## A\n- [ ] a\n\told\n')
    const a = id(board, 'a')
    expect(notes(board, a)).toBe('old')
    setNotes(board, a, 'new\n\tdeeper')
    expect(toMarkdown(board)).toBe('## A\n- [ ] a\n\tnew\n\t\tdeeper\n')
  })

  it('toggles exactly one subtask', () => {
    const board = parseBoard(TODO)
    const card = id(board, 'Refactor')
    const before = subtaskList(cardById(board, card)!)
    expect(before).toEqual([
      [true, 'Split line classification'],
      [false, 'Write the scanner'],
      [false, 'Nested deeper']
    ])
    for (let n = 0; n < before.length; n++) {
      const copy = parseBoard(TODO)
      expect(toggleSubtask(copy, card, n)).toBe(true)
      const after = subtaskList(cardById(copy, card)!)
      for (let i = 0; i < before.length; i++) {
        expect(before[i][0] !== after[i][0]).toBe(i === n)
        expect(before[i][1]).toBe(after[i][1])
      }
    }
    expect(toggleSubtask(board, card, 2)).toBe(true)
    expect(toMarkdown(board).includes('    - [x] Nested deeper\n')).toBe(true)
    expect(toggleSubtask(board, card, 3)).toBe(false)
    expect(toggleSubtask(board, 999, 0)).toBe(false)
  })

  it('keeps independent prose and code when deleting consecutive cards with notes', () => {
    const text =
      '## Todo\n- [ ] A\n  note\n\n说明\n\n- [ ] B\n\n```md\n- [ ] example\n```\n\n- [ ] C'
    const board = parseBoard(text)
    removeCard(board, id(board, 'B'))
    expect(toMarkdown(board)).toBe(text.replace('\n- [ ] B\n', ''))
    removeCard(board, id(board, 'A'))
    expect(toMarkdown(board)).toBe('## Todo\n\n说明\n\n```md\n- [ ] example\n```\n\n- [ ] C')
  })

  it('sets text and removes cards', () => {
    const board = parseBoard('## A\n- [ ] a\n- [ ] b\n')
    const a = id(board, 'a')
    expect(setText(board, a, 'renamed\nline')).toBe(true)
    expect(cardById(board, a)!.text).toBe('renamed line')
    expect(setText(board, a, 'renamed line')).toBe(false)
    expect(setText(board, 42, 'x')).toBe(false)
    expect(removeCard(board, a)?.text).toBe('renamed line')
    expect(removeCard(board, a)).toBeNull()
    expect(toMarkdown(board)).toBe('## A\n- [ ] b\n')
    expect(findCard(board, a)).toBeNull()
  })
})

describe('card metadata', () => {
  it('reads tags and ignores issue references and code spans', () => {
    expect(tagsOf('Fix #bug in **parser** #123 `#code` #ui/dark #bug')).toEqual([
      'bug',
      'ui/dark',
      'bug'
    ])
    expect(tagsOf('``a ` b``')).toEqual([])
    expect(tagsOf('x#y `open')).toEqual([])
  })

  it('matches every word, a #tag word against tags', () => {
    const board = parseBoard(TODO)
    const refactor = cardById(board, id(board, 'Refactor'))!
    expect(cardMatches(refactor, 'REFACTOR scanner')).toBe(true)
    expect(cardMatches(refactor, 'refactor docs')).toBe(false)
    expect(cardMatches(refactor, '')).toBe(true)
    const obsidian = parseBoard(OBSIDIAN)
    const ship = cardById(obsidian, id(obsidian, 'Ship'))!
    expect(cardMatches(ship, '#TE board')).toBe(true)
    expect(cardMatches(ship, '#ern')).toBe(false)
    const fix = cardById(obsidian, id(obsidian, 'Fix'))!
    expect(tagsOf(fix.text)).toEqual([])
    expect(cardMatches(fix, '#123')).toBe(true)
  })

  it('names the done lane by title in any case and ignores punctuation', () => {
    for (const title of ['Done', 'done!', '✅ Done', 'Completed', 'Shipped.']) {
      expect(isDoneTitle(title)).toBe(true)
    }
    for (const title of ['Doing', 'Doneness', '']) expect(isDoneTitle(title)).toBe(false)
  })

  it('measures the content column past the bullet (tern writes notes there)', () => {
    const board = parseBoard('- [ ] a\n10. [ ] b\n')
    expect(cardColumn(cardById(board, id(board, 'a'))!)).toBe(2)
    expect(cardColumn(cardById(board, id(board, 'b'))!)).toBe(4)
  })
})

describe('ids and history', () => {
  it('undoes and redoes with the same ids', () => {
    const history = new History()
    let board = parseBoard(LOOSE)
    const one = id(board, 'One')
    history.record(cloneBoard(board))
    removeCard(board, one)
    board = history.undoLast(board)!
    expect(cardById(board, one)?.text).toBe('One')
    expect(history.canRedo()).toBe(true)
    board = history.redoLast(board)!
    expect(cardById(board, one)).toBeNull()
    board = history.undoLast(board)!
    history.record(cloneBoard(board))
    expect(history.canRedo()).toBe(false)
    expect(history.undoLast(cloneBoard(board))).not.toBeNull()
    expect(history.undoLast(board)).toBeNull()
  })

  it('keeps the last 200 edits', () => {
    const history = new History()
    for (let n = 0; n < 205; n++) history.record(parseBoard(`- [ ] ${n}`))
    let board = boardTemplate()
    for (let i = 0; i < 200; i++) board = history.undoLast(board)!
    expect(board.lanes[0].cards[0].text).toBe('5')
    expect(history.canUndo()).toBe(false)
  })

  it('uses the parsed ids on first load without allocating a diff trace', () => {
    const board = parseBoard('- [ ] task\n'.repeat(20_000))
    const next = board.next
    const copy = vi.spyOn(Int32Array, 'from').mockImplementation(() => {
      throw new Error('unexpected diff trace on first load')
    })
    try {
      keepIds(board, parseBoard(''))
      expect(board.next).toBe(next)
      expect(new Set(board.lanes[0].cards.map((card) => card.id)).size).toBe(20_000)
    } finally {
      copy.mockRestore()
    }
  })

  it('bounds the diff trace and pairs duplicate titles in order on a large rewrite', () => {
    const old = parseBoard(`- [ ] same\n${'- [ ] old\n'.repeat(1000)}- [ ] same\n`)
    const next = parseBoard(`${'- [ ] new\n'.repeat(1000)}- [ ] same\n- [ ] same\n`)
    const copy = vi.spyOn(Int32Array, 'from')
    try {
      keepIds(next, old)
      let bytes = 0
      for (const result of copy.mock.results) {
        if (result.type === 'return') bytes += result.value.byteLength
      }
      expect(bytes).toBeLessThanOrEqual(8 * 1024 * 1024)
    } finally {
      copy.mockRestore()
    }
    const ids = next.lanes[0].cards.map((card) => card.id)
    expect(ids.slice(-2)).toEqual([old.lanes[0].cards[0].id, old.lanes[0].cards[1001].id])
    expect(new Set(ids).size).toBe(ids.length)
  })

  it('keeps the ids of cards still there and of edited ones in place on a reread', () => {
    const old = parseBoard('## Todo\n- [ ] A\n- [ ] B\n- [ ] C\n\n## Done\n- [x] D\n')
    const next = parseBoard(
      '## Todo\n- [ ] A\n- [ ] New 1\n- [ ] New 2\n- [ ] B\n- [x] C\n\n## Done\n- [x] D, renamed\n'
    )
    keepIds(next, old)
    for (const text of ['A', 'B', 'C']) {
      expect(id(next, text)).toBe(id(old, text))
    }
    expect(id(next, 'D, renamed')).toBe(id(old, 'D'))
    const one = id(next, 'New 1')
    const two = id(next, 'New 2')
    const kept = old.lanes.flatMap((lane) => lane.cards.map((card) => card.id))
    expect(one).not.toBe(two)
    expect(kept).not.toContain(one)
    expect(kept).not.toContain(two)
    expect(next.lanes[0].id).toBe(old.lanes[0].id)
    expect(next.lanes[1].id).toBe(old.lanes[1].id)
    insertCard(next, 0, 0, 'New 3')
    const all = next.lanes.flatMap((lane) => lane.cards.map((card) => card.id))
    expect(new Set(all).size).toBe(all.length)
  })

  it('drops the ids of cards and lanes that went on a reread', () => {
    const old = parseBoard('## Todo\n- [ ] A\n- [ ] B\n\n## Doing\n- [ ] C\n\n## Done\n')
    const next = parseBoard('## Todo\n- [ ] B\n\n## Done\n- [x] C\n')
    keepIds(next, old)
    expect(id(next, 'B')).toBe(id(old, 'B'))
    expect(id(next, 'C')).toBe(id(old, 'C'))
    expect(cardById(next, id(old, 'A'))).toBeNull()
    expect(next.lanes[0].id).toBe(old.lanes[0].id)
    expect(next.lanes[1].id).toBe(old.lanes[2].id)
  })
})
