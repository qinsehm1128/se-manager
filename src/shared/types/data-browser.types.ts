export type DataFormat = 'sqlite' | 'csv' | 'jsonl'

export interface DataPageRequest {
  path: string
  /** SQLite table or view; the first one when omitted. */
  table?: string
  offset?: number
  limit?: number
  /** Zero-based index into the returned columns. */
  sort?: number
  descending?: boolean
  filter?: string
}

/** `blob` is a size in bytes; `text` is the start of a value too long to send whole. */
export type DataCell = null | number | string | { blob: number } | { text: string }

export interface DataPage {
  format: DataFormat
  tables: Array<{ name: string; view: boolean }>
  table: string | null
  columns: Array<{ name: string; dataType: string | null }>
  rows: DataCell[][]
  /** Matching rows, on the first page only; null when counting took too long. */
  total: number | null
  hasMore: boolean
  /** Part of the file or of its columns is left out. */
  partial: boolean
  skippedLines: number
}
