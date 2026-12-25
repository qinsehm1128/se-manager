import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { Terminal } from '@xterm/xterm'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { CommandBar } from './CommandBar'
import { commandBlocks } from './command-blocks'

const { writeText, toast } = vi.hoisted(() => ({ writeText: vi.fn(), toast: vi.fn() }))
vi.mock('@/lib/api', () => ({ clipboardApi: { writeText } }))
vi.mock('@/hooks/use-toast', () => ({ toast }))
vi.mock('@/lib/log-api', () => ({ logFrontendError: vi.fn() }))
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }))

let term: Terminal
const prompt = '\x1b]133;A\x07$ \x1b]133;B\x1b\\'
const run = (command: string, output: string) =>
  `${command}\r\n\x1b]133;C\x07${output}\x1b]133;D;7\x1b\\${prompt}`
const write = (data: string) => new Promise<void>((done) => term.write(data, done))

beforeEach(() => {
  term = new Terminal({ allowProposedApi: true, cols: 18, rows: 4, scrollback: 16 })
  vi.clearAllMocks()
})
afterEach(() => term.dispose())

it('tracks split OSC, visible output only and both directions even when scrolling is clamped', async () => {
  const model = commandBlocks(term)!
  expect(commandBlocks(term)).toBe(model)
  const stream = prompt + run('ls', 'first\r\n') + run('test', 'second')
  await write(stream.slice(0, 4))
  await write(stream.slice(4))
  const last = model.view()!.previous!
  expect(last).toMatchObject({ command: 'test', code: 7, duration: expect.any(Number) })
  expect(model.copyText(last)).toBe('second')
  model.jump(last)
  const first = model.view()!.previous!
  model.jump(first)
  expect(model.view()!.current?.command).toBe('ls')
  expect(model.copyText(first)).toBe('first\n')
  model.jump(model.view()!.next!)
  expect(model.view()!.current).toBe(last)
  term.resize(9, 4)
  expect(model.copyText(last)).toBeNull()
})

it('joins wrapped rows after resize and hides markers in the alternate screen', async () => {
  const model = commandBlocks(term)!
  const text = '123456789abcdefghijklmnopqrstuvwxyz'
  await write(prompt + run('long', `${text}\r\n`))
  const block = model.view()!.previous!
  expect(model.copyText(block)).toBe(`${text}\n`)
  term.resize(11, 4)
  expect(model.copyText(block)).toBe(`${text}\n`)
  await write(`\x1b[?1049h${prompt}\x1b[2J`)
  expect(model.view()).toBeNull()
  expect(model.copyText(block)).toBeNull()
  await write('\x1b[?1049l')
  expect(model.copyText(block)).toBe(`${text}\n`)
  await write('\x1b[2J')
  expect(model.view()).toBeNull()
  expect(model.copyText(block)).toBeNull()
})

it('pins a scrolled command, then forgets it when scrollback clips the prompt', async () => {
  const model = commandBlocks(term)!
  await write(`${prompt}print\r\n\x1b]133;C\x07${'row\r\n'.repeat(7)}`)
  const block = model.view()!.sticky!
  expect(block.command).toBe('print')
  await write('row\r\n'.repeat(21))
  expect(model.view()).toBeNull()
  expect(model.copyText(block)).toBeNull()
})

it('provides usable copy and navigation controls and handles clipboard rejection', async () => {
  commandBlocks(term)
  await write(prompt + run('ls', 'files\r\n'))
  render(<CommandBar terminal={term} />)
  fireEvent.click(screen.getByLabelText('commands.previous'))
  await waitFor(() => expect(screen.getByLabelText('commands.next')).toBeEnabled())
  writeText.mockResolvedValueOnce({ success: true }).mockRejectedValueOnce(new Error('denied'))
  fireEvent.click(screen.getByLabelText('commands.copy'))
  expect(writeText).toHaveBeenCalledWith('files\n')
  fireEvent.click(screen.getByLabelText('commands.copy'))
  await waitFor(() => expect(toast).toHaveBeenCalledTimes(1))
})

it('renders no broken actions on a markerless native surface', () => {
  expect(render(<CommandBar terminal={{} as Terminal} />).container).toBeEmptyDOMElement()
})
