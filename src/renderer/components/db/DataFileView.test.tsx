import type { DataPage, DataPageRequest } from '@shared/types/data-browser.types'
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import '@/i18n'

const { readDataPage } = vi.hoisted(() => ({ readDataPage: vi.fn() }))
vi.mock('@/lib/data-browser-api', () => ({ readDataPage }))
vi.mock('@/lib/log-api', () => ({ logFrontendError: vi.fn(async () => {}) }))

import { DataFileView } from './DataFileView'

const page = (patch: Partial<DataPage> = {}) => ({
  success: true,
  data: {
    format: 'csv',
    tables: [],
    table: null,
    columns: [
      { name: 'name', dataType: null },
      { name: 'age', dataType: 'INTEGER' }
    ],
    rows: [
      ['Ann', 30],
      ['Bob', null]
    ],
    total: 2,
    hasMore: false,
    partial: false,
    skippedLines: 0,
    ...patch
  } satisfies DataPage
})
const numbered = (from: number, count: number): DataPage['rows'] =>
  Array.from({ length: count }, (_, index) => [`row ${from + index}`, index])
const lastRequest = (): DataPageRequest => readDataPage.mock.lastCall?.[0]

beforeEach(() => {
  readDataPage.mockReset().mockResolvedValue(page())
  // jsdom has no layout, and the virtual list renders only what fits.
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(400)
  vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(800)
})
afterEach(() => {
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('DataFileView', () => {
  it('shows rows and the whole value of the selected cell', async () => {
    const long = 'x'.repeat(300)
    readDataPage.mockResolvedValue(page({ rows: [[long, null]], total: 1 }))
    render(<DataFileView filePath="/p/a.csv" version={1} />)
    expect(await screen.findByText('NULL')).toBeInTheDocument()
    expect(screen.queryByText(long)).toBeNull()
    const grid = screen.getByRole('grid')
    fireEvent.keyDown(grid, { key: 'ArrowDown' })
    expect(screen.getByText(long)).toBeInTheDocument()
    fireEvent.keyDown(grid, { key: 'Escape' })
    expect(screen.queryByText(long)).toBeNull()
  })

  it('sorts up, down and back to file order', async () => {
    render(<DataFileView filePath="/p/a.csv" version={1} />)
    const header = await screen.findByRole('button', { name: 'age' })
    const wanted: Array<[number | undefined, boolean | undefined]> = [
      [1, false],
      [1, true],
      [undefined, undefined]
    ]
    for (const [sort, descending] of wanted) {
      fireEvent.click(header)
      await waitFor(() => expect(lastRequest()).toMatchObject({ offset: 0, sort, descending }))
    }
  })

  it('loads the next page near the end and keeps the rows when that fails', async () => {
    readDataPage
      .mockResolvedValueOnce(page({ rows: numbered(0, 10), total: 20, hasMore: true }))
      .mockResolvedValueOnce({ success: false, error: 'disk gone', code: 'READ_ERROR' })
    render(<DataFileView filePath="/p/a.csv" version={1} />)
    expect(await screen.findByRole('alert')).toHaveTextContent('disk gone')
    expect(screen.getByText('row 0')).toBeInTheDocument()
    expect(lastRequest()).toMatchObject({ offset: 10 })

    readDataPage.mockResolvedValue(page({ rows: numbered(10, 10), total: null }))
    fireEvent.click(screen.getByRole('button', { name: 'Retry preview' }))
    expect(await screen.findByText('row 19')).toBeInTheDocument()
    expect(screen.getByText('Rows: 20')).toBeInTheDocument()
    expect(readDataPage).toHaveBeenCalledTimes(3)
  })

  it('ignores a slow answer for an older filter', async () => {
    render(<DataFileView filePath="/p/a.csv" version={1} />)
    await screen.findByText('Ann')
    let answerSlow: (value: unknown) => void = () => {}
    readDataPage.mockImplementation((request: DataPageRequest) =>
      request.filter === 'a'
        ? new Promise((resolve) => {
            answerSlow = resolve
          })
        : Promise.resolve(page({ rows: [['Newest', 1]], total: 1 }))
    )
    const filter = screen.getByRole('searchbox', { name: 'Filter rows' })
    fireEvent.change(filter, { target: { value: 'a' } })
    await waitFor(() => expect(lastRequest().filter).toBe('a'))
    fireEvent.change(filter, { target: { value: 'ab' } })
    expect(await screen.findByText('Newest')).toBeInTheDocument()
    await act(async () => answerSlow(page({ rows: [['Stale', 1]] })))
    expect(screen.queryByText('Stale')).toBeNull()
  })

  it('reads the file again after it changes, once writing pauses', async () => {
    vi.useFakeTimers()
    const view = render(<DataFileView filePath="/p/a.csv" version={1} />)
    await act(() => vi.advanceTimersByTimeAsync(0))
    for (const version of [2, 3, 4]) {
      view.rerender(<DataFileView filePath="/p/a.csv" version={version} />)
      await act(() => vi.advanceTimersByTimeAsync(500))
    }
    expect(readDataPage).toHaveBeenCalledTimes(1)
    await act(() => vi.advanceTimersByTimeAsync(1000))
    expect(readDataPage).toHaveBeenCalledTimes(2)
  })

  it('explains a file that is not a database, and says what is missing from a partial one', async () => {
    readDataPage.mockResolvedValueOnce({ success: false, error: 'raw', code: 'NOT_A_DATABASE' })
    render(<DataFileView filePath="/p/a.db" version={1} />)
    expect(await screen.findByRole('alert')).toHaveTextContent('not a SQLite database')
    readDataPage.mockResolvedValue(page({ partial: true, skippedLines: 3 }))
    fireEvent.click(screen.getByRole('button', { name: 'Retry preview' }))
    expect(await screen.findByText(/Only part of this file is shown.*JSON: 3/)).toBeInTheDocument()
  })

  it('offers the tables of a database', async () => {
    readDataPage.mockResolvedValue(
      page({ format: 'sqlite', tables: [{ name: 'people', view: false }], table: 'people' })
    )
    render(<DataFileView filePath="/p/a.db" version={1} />)
    expect(await screen.findByRole('combobox', { name: 'Table' })).toHaveTextContent('people')
  })

  it('exposes an accessible name and visible keyboard focus style on the data grid', async () => {
    render(<DataFileView filePath="/p/a.csv" version={1} />)
    const grid = await screen.findByRole('grid', { name: 'a.csv' })
    expect(grid).toHaveClass(
      'focus-visible:ring-1',
      'focus-visible:ring-inset',
      'focus-visible:ring-ring'
    )
  })
})
