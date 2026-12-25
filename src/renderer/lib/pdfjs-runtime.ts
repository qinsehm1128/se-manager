import type { PDFDocumentLoadingTask } from 'pdfjs-dist'
// The default build calls very recent built-ins (`Map.prototype.getOrInsertComputed`)
// that older system WebViews lack; the legacy build ships the polyfills.
import { GlobalWorkerOptions, getDocument } from 'pdfjs-dist/legacy/build/pdf.mjs'
import workerUrl from 'pdfjs-dist/legacy/build/pdf.worker.min.mjs?url'

type ResourceKind = 'cMapUrl' | 'standardFontDataUrl' | 'wasmUrl'

function byFileName(urls: Record<string, string>): Map<string, string> {
  return new Map(Object.entries(urls).map(([path, url]) => [path.split('/').pop() ?? path, url]))
}

// CJK character maps, the standard fonts, and the JPEG 2000 / JBIG2 decoders
// that scanned documents need. Each file is fetched only when a page uses it.
const RESOURCES: Record<ResourceKind, Map<string, string>> = {
  cMapUrl: byFileName(
    import.meta.glob<string>('/node_modules/pdfjs-dist/cmaps/*.bcmap', {
      query: '?url&no-inline',
      import: 'default',
      eager: true
    })
  ),
  standardFontDataUrl: byFileName(
    import.meta.glob<string>('/node_modules/pdfjs-dist/standard_fonts/*.{pfb,ttf}', {
      query: '?url&no-inline',
      import: 'default',
      eager: true
    })
  ),
  wasmUrl: byFileName(
    import.meta.glob<string>('/node_modules/pdfjs-dist/wasm/*.wasm', {
      query: '?url&no-inline',
      import: 'default',
      eager: true
    })
  )
}

export class BundledPdfResources {
  async fetch({ kind, filename }: { kind: string; filename: string }): Promise<Uint8Array> {
    const url = RESOURCES[kind as ResourceKind]?.get(filename)
    if (!url) throw new Error(`Unknown PDF resource: ${kind} ${filename}`)
    const response = await fetch(url)
    if (!response.ok) throw new Error(`PDF resource ${filename} failed: ${response.status}`)
    return new Uint8Array(await response.arrayBuffer())
  }
}

export function openPdfDocument(data: Uint8Array): PDFDocumentLoadingTask {
  GlobalWorkerOptions.workerSrc = workerUrl
  return getDocument({
    data,
    BinaryDataFactory: BundledPdfResources,
    useWorkerFetch: false,
    // pdf.js only asks the factory for a kind whose base URL is set.
    cMapUrl: '/',
    standardFontDataUrl: '/',
    wasmUrl: '/'
  })
}
