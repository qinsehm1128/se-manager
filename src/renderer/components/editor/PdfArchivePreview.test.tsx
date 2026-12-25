import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const mocks = vi.hoisted(() => ({
  loadPdfPreviewBytes: vi.fn(),
  listArchiveEntries: vi.fn(),
  readArchiveEntry: vi.fn(),
  getDocument: vi.fn(),
  logError: vi.fn().mockResolvedValue(undefined),
  desktop: true
}))

vi.mock('@/lib/document-preview-api', () => ({
  loadPdfPreviewBytes: mocks.loadPdfPreviewBytes,
  listArchiveEntries: mocks.listArchiveEntries,
  readArchiveEntry: mocks.readArchiveEntry
}))
vi.mock('@/lib/log-api', () => ({
  logFrontendError: mocks.logError
}))
vi.mock('@/lib/tauri-runtime', () => ({
  isTauriContext: () => mocks.desktop
}))
vi.mock('@/lib/tauri-opener-api', () => ({
  openerApi: {
    revealInFileManager: vi.fn().mockResolvedValue({ success: true }),
    openWithExternalApp: vi.fn(),
    openUrlWithSystemBrowser: vi.fn()
  }
}))
vi.mock('pdfjs-dist', () => ({
  GlobalWorkerOptions: { workerSrc: '' },
  getDocument: mocks.getDocument
}))
vi.mock('pdfjs-dist/build/pdf.worker.min.mjs?url', () => ({
  default: '/assets/pdf.worker.min.mjs'
}))

import { ArchivePreview } from './ArchivePreview'
import { PdfPreview } from './PdfPreview'

describe('PdfPreview', () => {
  beforeEach(() => {
    mocks.loadPdfPreviewBytes.mockReset()
    mocks.getDocument.mockReset()
    mocks.logError.mockClear()
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(
      {} as CanvasRenderingContext2D
    )
  })

  afterEach(() => {
    cleanup()
    vi.restoreAllMocks()
  })

  it('renders a multi-page PDF and supports page turning and zoom controls', async () => {
    const getPage = vi.fn(async (pageNum: number) => ({
      getViewport: ({ scale }: { scale: number }) => ({
        width: 600 * scale,
        height: 800 * scale,
        pageNum
      }),
      render: vi.fn(() => ({
        promise: Promise.resolve(),
        cancel: vi.fn()
      }))
    }))
    const destroy = vi.fn().mockResolvedValue(undefined)
    mocks.loadPdfPreviewBytes.mockResolvedValue({
      success: true,
      data: new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d])
    })
    mocks.getDocument.mockReturnValue({
      promise: Promise.resolve({ numPages: 3, getPage, destroy }),
      destroy
    })

    render(<PdfPreview filePath="/p/manual.pdf" />)

    await waitFor(() => expect(screen.getByTestId('pdf-canvas')).toBeInTheDocument())
    expect(screen.getByText('/ 3')).toBeInTheDocument()
    expect(screen.getByTestId('pdf-zoom-level')).toHaveTextContent('100%')

    fireEvent.click(screen.getByLabelText('Next page'))
    await waitFor(() => expect(getPage).toHaveBeenCalledWith(2))

    fireEvent.click(screen.getByLabelText('Zoom in'))
    expect(screen.getByTestId('pdf-zoom-level')).toHaveTextContent('125%')

    fireEvent.click(screen.getByLabelText('Reset zoom'))
    expect(screen.getByTestId('pdf-zoom-level')).toHaveTextContent('100%')
  })

  it('shows a clear message for encrypted PDFs', async () => {
    mocks.loadPdfPreviewBytes.mockResolvedValue({
      success: true,
      data: new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d])
    })
    const err = new Error('No password given')
    err.name = 'PasswordException'
    mocks.getDocument.mockReturnValue({
      promise: Promise.reject(err),
      destroy: vi.fn()
    })

    render(<PdfPreview filePath="/p/locked.pdf" />)

    await waitFor(() =>
      expect(
        screen.getByText('This PDF is encrypted or password-protected and cannot be previewed.')
      ).toBeInTheDocument()
    )
  })

  it('shows a clear message for corrupted PDFs', async () => {
    mocks.loadPdfPreviewBytes.mockResolvedValue({
      success: false,
      code: 'INVALID_PDF',
      error: 'File is not a valid PDF document'
    })

    render(<PdfPreview filePath="/p/broken.pdf" />)

    await waitFor(() =>
      expect(screen.getByText('This PDF file is corrupted or invalid.')).toBeInTheDocument()
    )
  })
})

describe('ArchivePreview', () => {
  beforeEach(() => {
    mocks.listArchiveEntries.mockReset()
    mocks.readArchiveEntry.mockReset()
  })

  afterEach(() => {
    cleanup()
  })

  it('lists archive entries, filters by search, previews text, and displays .. paths as text', async () => {
    mocks.listArchiveEntries.mockResolvedValue({
      success: true,
      data: {
        format: 'tar.gz',
        fileSize: 2048,
        totalUncompressedSize: 4096,
        entryCount: 3,
        entries: [
          {
            path: 'docs/readme.md',
            size: 120,
            compressedSize: null,
            isDir: false,
            hasTraversal: false,
            encrypted: false
          },
          {
            path: '../escape.txt',
            size: 42,
            compressedSize: null,
            isDir: false,
            hasTraversal: true,
            encrypted: false
          },
          {
            path: 'bin/app.bin',
            size: 3000,
            compressedSize: null,
            isDir: false,
            hasTraversal: false,
            encrypted: false
          }
        ]
      }
    })
    mocks.readArchiveEntry.mockImplementation(async (_filePath: string, entryPath: string) => {
      if (entryPath === 'docs/readme.md') {
        return {
          success: true,
          data: {
            path: 'docs/readme.md',
            size: 16,
            content: '# Release Notes\n',
            hasTraversal: false
          }
        }
      }
      return {
        success: false,
        code: 'BINARY_ENTRY',
        error: 'Binary archive entry cannot be previewed as text'
      }
    })

    render(<ArchivePreview filePath="/p/release.tar.gz" />)

    await waitFor(() => expect(screen.getByText('docs/readme.md')).toBeInTheDocument())
    expect(screen.getByText('../escape.txt')).toBeInTheDocument()
    expect(screen.getByText('..')).toBeInTheDocument()

    fireEvent.click(screen.getByText('docs/readme.md'))
    await waitFor(() =>
      expect(screen.getByTestId('archive-entry-content')).toHaveTextContent('# Release Notes')
    )

    fireEvent.click(screen.getByText('bin/app.bin'))
    await waitFor(() =>
      expect(screen.getByText('Binary files cannot be previewed as text.')).toBeInTheDocument()
    )

    fireEvent.change(screen.getByLabelText('Search archive entries...'), {
      target: { value: 'escape' }
    })
    expect(screen.getByText('../escape.txt')).toBeInTheDocument()
    expect(screen.queryByText('docs/readme.md')).not.toBeInTheDocument()
  })

  it('shows safety limit and corruption errors cleanly', async () => {
    mocks.listArchiveEntries.mockResolvedValue({
      success: false,
      code: 'ARCHIVE_LIMIT_EXCEEDED',
      error: 'Too many entries'
    })

    render(<ArchivePreview filePath="/p/bomb.zip" />)

    await waitFor(() =>
      expect(screen.getByText('Archive exceeds safety preview limits.')).toBeInTheDocument()
    )
  })
})
