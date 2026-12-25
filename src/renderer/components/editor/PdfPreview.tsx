import { ChevronLeft, ChevronRight, RotateCcw, ZoomIn, ZoomOut } from 'lucide-react'
import { useCallback, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Button } from '@/components/ui/button'
import { loadPdfPreviewBytes } from '@/lib/document-preview-api'
import { logFrontendError } from '@/lib/log-api'
import { PreviewFailure } from './FilePreview'

interface PdfPreviewProps {
  filePath: string
}

const MIN_ZOOM = 0.5
const MAX_ZOOM = 3
const ZOOM_STEP = 0.25

type PdfJsModule = typeof import('pdfjs-dist')
type PdfDocumentProxy = Awaited<ReturnType<PdfJsModule['getDocument']>['promise']>
type PdfRenderTask = { promise: Promise<void>; cancel: () => void }

let pdfjsReadyPromise: Promise<PdfJsModule> | null = null

async function loadPdfJs(): Promise<PdfJsModule> {
  if (!pdfjsReadyPromise) {
    pdfjsReadyPromise = Promise.all([
      import('pdfjs-dist'),
      import('pdfjs-dist/build/pdf.worker.min.mjs?url')
    ]).then(([pdfjs, workerModule]) => {
      if (pdfjs.GlobalWorkerOptions && workerModule.default) {
        pdfjs.GlobalWorkerOptions.workerSrc = workerModule.default
      }
      return pdfjs
    })
  }
  return pdfjsReadyPromise
}

function classifyPdfError(
  error: unknown,
  code?: string
): 'encrypted' | 'corrupt' | 'tooLarge' | 'generic' {
  if (code === 'FILE_TOO_LARGE') return 'tooLarge'
  if (code === 'INVALID_PDF' || code === 'UNSUPPORTED_PDF_FORMAT') return 'corrupt'
  const name = error && typeof error === 'object' && 'name' in error ? String(error.name) : ''
  const message = error instanceof Error ? error.message : typeof error === 'string' ? error : ''
  if (name === 'PasswordException' || /password|encrypted/i.test(message)) {
    return 'encrypted'
  }
  if (
    name === 'InvalidPDFException' ||
    name === 'FormatError' ||
    name === 'MissingPDFException' ||
    /invalid pdf/i.test(message)
  ) {
    return 'corrupt'
  }
  return 'generic'
}

export function PdfPreview({ filePath }: PdfPreviewProps): React.JSX.Element {
  const [attempt, setAttempt] = useState(0)
  return (
    <PdfPreviewSession
      key={`${filePath}:${attempt}`}
      filePath={filePath}
      onRetry={() => setAttempt((n) => n + 1)}
    />
  )
}

function PdfPreviewSession({
  filePath,
  onRetry
}: {
  filePath: string
  onRetry: () => void
}): React.JSX.Element {
  const { t } = useTranslation('settings')
  const [doc, setDoc] = useState<PdfDocumentProxy | null>(null)
  const [numPages, setNumPages] = useState(0)
  const [pageNumber, setPageNumber] = useState(1)
  const [pageInput, setPageInput] = useState('1')
  const [zoom, setZoom] = useState(1)
  const [rendering, setRendering] = useState(false)
  const [failure, setFailure] = useState<{
    kind: 'encrypted' | 'corrupt' | 'tooLarge' | 'generic'
    detail?: string
  } | null>(null)
  const canvasRef = useRef<HTMLCanvasElement | null>(null)

  useEffect(() => {
    const controller = new AbortController()
    let active = true
    let loadingTask: ReturnType<PdfJsModule['getDocument']> | null = null

    const load = async (): Promise<void> => {
      const bytesResult = await loadPdfPreviewBytes(filePath, controller.signal)
      if (!active) return
      if (!bytesResult.success || !bytesResult.data) {
        if (!bytesResult.success && bytesResult.code === 'ABORTED') return
        const code = bytesResult.success ? undefined : bytesResult.code
        const errorText = bytesResult.success ? undefined : bytesResult.error
        setFailure({
          kind: classifyPdfError(errorText, code),
          detail: errorText
        })
        return
      }

      try {
        const pdfjs = await loadPdfJs()
        if (!active) return
        loadingTask = pdfjs.getDocument({
          data: bytesResult.data
        })
        const pdfDoc = await loadingTask.promise
        if (!active) {
          void loadingTask.destroy()
          return
        }
        setDoc(pdfDoc)
        setNumPages(pdfDoc.numPages)
        setPageNumber(1)
        setPageInput('1')
      } catch (error) {
        if (!active) return
        const kind = classifyPdfError(error)
        const detail = error instanceof Error ? error.message : String(error)
        void logFrontendError({
          level: 'warn',
          source: 'PdfPreview.loadDocument',
          message: `${kind}: ${detail}`
        })
        setFailure({ kind, detail })
      }
    }

    void load()

    return () => {
      active = false
      controller.abort()
      if (loadingTask) {
        void loadingTask.destroy()
      }
    }
  }, [filePath])

  useEffect(() => {
    if (!doc) return
    const canvas = canvasRef.current
    if (!canvas) return
    let active = true
    let renderTask: PdfRenderTask | null = null
    setRendering(true)

    const renderPage = async (): Promise<void> => {
      try {
        const page = await doc.getPage(pageNumber)
        if (!active) return
        const dpr = typeof window !== 'undefined' ? Math.min(window.devicePixelRatio || 1, 2) : 1
        const cssViewport = page.getViewport({ scale: zoom })
        const pixelViewport = page.getViewport({ scale: zoom * dpr })
        canvas.width = Math.max(1, Math.floor(pixelViewport.width))
        canvas.height = Math.max(1, Math.floor(pixelViewport.height))
        canvas.style.width = `${Math.max(1, Math.floor(cssViewport.width))}px`
        canvas.style.height = `${Math.max(1, Math.floor(cssViewport.height))}px`
        const context = canvas.getContext('2d')
        if (!context) {
          setRendering(false)
          return
        }
        renderTask = page.render({
          canvasContext: context,
          viewport: pixelViewport,
          canvas
        }) as unknown as PdfRenderTask
        await renderTask.promise
        if (active) setRendering(false)
      } catch (error) {
        if (!active) return
        const name = error && typeof error === 'object' && 'name' in error ? String(error.name) : ''
        if (name === 'RenderingCancelledException') return
        const detail = error instanceof Error ? error.message : String(error)
        void logFrontendError({
          level: 'warn',
          source: 'PdfPreview.renderPage',
          message: `page=${pageNumber}: ${detail}`
        })
        setFailure({ kind: classifyPdfError(error), detail })
        setRendering(false)
      }
    }

    void renderPage()

    return () => {
      active = false
      renderTask?.cancel()
    }
  }, [doc, pageNumber, zoom])

  const goToPage = useCallback(
    (next: number) => {
      if (numPages <= 0) return
      const clamped = Math.max(1, Math.min(numPages, Math.floor(next)))
      setPageNumber(clamped)
      setPageInput(String(clamped))
    },
    [numPages]
  )

  const handlePageSubmit = useCallback(
    (event: React.FormEvent) => {
      event.preventDefault()
      const parsed = Number.parseInt(pageInput, 10)
      if (Number.isFinite(parsed)) {
        goToPage(parsed)
      } else {
        setPageInput(String(pageNumber))
      }
    },
    [goToPage, pageInput, pageNumber]
  )

  if (failure) {
    const detail =
      failure.kind === 'encrypted'
        ? t('editor.pdfEncrypted')
        : failure.kind === 'corrupt'
          ? t('editor.pdfCorrupt')
          : failure.kind === 'tooLarge'
            ? t('editor.pdfTooLarge')
            : failure.detail
    return <PreviewFailure filePath={filePath} onRetry={onRetry} detail={detail} />
  }

  if (!doc) {
    return (
      <div
        role="status"
        className="flex h-full items-center justify-center text-sm text-muted-foreground"
      >
        {t('editor.loading')}
      </div>
    )
  }

  return (
    <div className="flex h-full w-full flex-col overflow-hidden bg-muted/20">
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border/70 bg-background/95 px-3 py-1.5 text-xs">
        <div className="flex items-center gap-1">
          <Button
            variant="ghost"
            size="sm"
            className="h-6 px-1.5"
            disabled={pageNumber <= 1}
            onClick={() => goToPage(pageNumber - 1)}
            aria-label={t('editor.pdfPreviousPage')}
            title={t('editor.pdfPreviousPage')}
          >
            <ChevronLeft size={14} />
          </Button>
          <form onSubmit={handlePageSubmit} className="flex items-center gap-1">
            <input
              type="text"
              inputMode="numeric"
              aria-label={t('editor.pdfPageNumber')}
              value={pageInput}
              onChange={(event) => setPageInput(event.target.value)}
              onBlur={() => {
                const parsed = Number.parseInt(pageInput, 10)
                if (Number.isFinite(parsed)) goToPage(parsed)
                else setPageInput(String(pageNumber))
              }}
              className="h-6 w-12 rounded border border-border bg-background px-1.5 text-center text-xs tabular-nums"
            />
            <span className="text-muted-foreground tabular-nums">/ {numPages}</span>
          </form>
          <Button
            variant="ghost"
            size="sm"
            className="h-6 px-1.5"
            disabled={pageNumber >= numPages}
            onClick={() => goToPage(pageNumber + 1)}
            aria-label={t('editor.pdfNextPage')}
            title={t('editor.pdfNextPage')}
          >
            <ChevronRight size={14} />
          </Button>
        </div>

        <div className="flex items-center gap-1">
          <Button
            variant="ghost"
            size="sm"
            className="h-6 px-1.5"
            disabled={zoom <= MIN_ZOOM}
            onClick={() => setZoom((z) => Math.max(MIN_ZOOM, Number((z - ZOOM_STEP).toFixed(2))))}
            aria-label={t('editor.pdfZoomOut')}
            title={t('editor.pdfZoomOut')}
          >
            <ZoomOut size={14} />
          </Button>
          <span
            data-testid="pdf-zoom-level"
            className="min-w-11 text-center text-xs tabular-nums text-muted-foreground"
          >
            {Math.round(zoom * 100)}%
          </span>
          <Button
            variant="ghost"
            size="sm"
            className="h-6 px-1.5"
            disabled={zoom >= MAX_ZOOM}
            onClick={() => setZoom((z) => Math.min(MAX_ZOOM, Number((z + ZOOM_STEP).toFixed(2))))}
            aria-label={t('editor.pdfZoomIn')}
            title={t('editor.pdfZoomIn')}
          >
            <ZoomIn size={14} />
          </Button>
          <Button
            variant="ghost"
            size="sm"
            className="h-6 px-1.5"
            disabled={zoom === 1}
            onClick={() => setZoom(1)}
            aria-label={t('editor.pdfResetZoom')}
            title={t('editor.pdfResetZoom')}
          >
            <RotateCcw size={13} />
          </Button>
        </div>
      </div>

      <div className="relative flex min-h-0 flex-1 items-start justify-center overflow-auto p-4">
        <canvas
          ref={canvasRef}
          data-testid="pdf-canvas"
          className="max-w-none rounded bg-white shadow-sm"
        />
        {rendering && (
          <span role="status" className="sr-only">
            {t('editor.loading')}
          </span>
        )}
      </div>
    </div>
  )
}
