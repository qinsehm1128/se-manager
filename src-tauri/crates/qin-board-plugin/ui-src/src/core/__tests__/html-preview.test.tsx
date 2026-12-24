// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import React from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { HTML_PREVIEW_SANDBOX } from '../../components/ai/HtmlPreviewFrame'
import {
  FileExistenceContext,
  FileLinkContext,
  MarkdownRenderer
} from '../../components/ai/MarkdownRenderer'
import { FilePreviewSheet } from '../../components/SidePanel'
import { createFileExistenceResolver, type FilesApi } from '../files'

afterEach(() => {
  cleanup()
})

function makeFilesApi(overrides: Partial<FilesApi> = {}): FilesApi {
  return {
    listDir: vi.fn(async () => ({ path: '', entries: [], truncated: false })),
    readFile: vi.fn(async () => ({
      kind: 'text',
      path: 'a.txt',
      size: 1,
      truncated: false,
      content: 'a'
    })),
    filePreview: vi.fn(async () => ({
      kind: 'text',
      path: 'report.html',
      abs_path: '/repo/report.html',
      name: 'report.html',
      size: 64,
      truncated: false,
      content: '<!doctype html><html><body><h1>Resume</h1><script>window.x=1</script></body></html>'
    })),
    resolvePaths: vi.fn(async () => ({ root: '/repo', items: [] })),
    openUrl: vi.fn(async (url) => ({ opened: true, url })),
    revealFile: vi.fn(async (path) => ({ revealed: true, path })),
    openFile: vi.fn(async (path) => ({ opened: true, path })),
    searchFiles: vi.fn(async () => ({ results: [], truncated: false })),
    gitStatus: vi.fn(async () => ({ repo: false })),
    gitDiff: vi.fn(async (path) => ({ kind: 'diff', path, diff: '', truncated: false })),
    ...overrides
  }
}

describe('File chip existence filtering, multi-candidate selection & stale path errors', () => {
  it('keeps non-existent bare filenames (like remote run.sh) as plain inline code and upgrades unique subdir matches to clickable FileChips', async () => {
    const resolvePaths = vi.fn(async (paths: string[]) => ({
      root: '/repo',
      items: paths.map((q) => {
        if (q === 'unique_run.sh') {
          return {
            query: q,
            exists: true,
            resolved: 'scripts/unique_run.sh',
            abs_path: '/repo/scripts/unique_run.sh',
            candidates: ['scripts/unique_run.sh']
          }
        }
        return { query: q, exists: false, candidates: [] }
      })
    }))

    const resolver = createFileExistenceResolver({ resolvePaths }, '/repo')
    const openFile = vi.fn()

    render(
      <FileExistenceContext.Provider value={resolver}>
        <FileLinkContext.Provider value={openFile}>
          <MarkdownRenderer content="远程脚本 `run.sh` 已完成，本地脚本 `unique_run.sh` 可查看。" />
        </FileLinkContext.Provider>
      </FileExistenceContext.Provider>
    )

    // Batched lookup fires once with both paths
    await waitFor(() => expect(resolvePaths).toHaveBeenCalledTimes(1))

    // Existing subdir file becomes a clickable FileChip pointing to the resolved real path
    const hitBtn = await screen.findByRole('button', { name: 'unique_run.sh' })
    fireEvent.click(hitBtn)
    expect(openFile).toHaveBeenCalledWith('scripts/unique_run.sh', null)

    // Non-existent remote `run.sh` remains plain inline <code>, NEVER a clickable FileChip button!
    expect(screen.queryByRole('button', { name: 'run.sh' })).toBeNull()
    expect(screen.getByText('run.sh').tagName.toLowerCase()).toBe('code')
  })

  it('FilePreviewSheet renders selectable candidates for ambiguous filenames and base-dir + copy-path for missing files', async () => {
    const onSwitch = vi.fn()
    const ambiguousApi = makeFilesApi({
      filePreview: vi.fn(async () => ({
        kind: 'ambiguous' as const,
        path: 'index.html',
        root: '/Users/qs/project/demo',
        candidates: ['apps/web/index.html', 'apps/admin/index.html']
      }))
    })

    const { unmount } = render(
      <FilePreviewSheet
        target={{ path: 'index.html', line: null, mode: 'file' }}
        root="/Users/qs/project/demo"
        api={ambiguousApi}
        onClose={vi.fn()}
        onReference={vi.fn()}
        onSwitch={onSwitch}
      />
    )

    const candList = await screen.findByTestId('file-preview-candidates')
    expect(candList.textContent).toContain('apps/web/index.html')
    expect(candList.textContent).toContain('apps/admin/index.html')
    fireEvent.click(screen.getByTestId('file-candidate-apps/admin/index.html'))
    expect(onSwitch).toHaveBeenCalledWith({
      path: 'apps/admin/index.html',
      line: null,
      mode: 'file'
    })
    unmount()

    // Missing file error shows base workspace root and 1-click copy path button
    const missingApi = makeFilesApi({
      filePreview: vi.fn(async () => {
        throw new Error('文件不存在：run.sh')
      })
    })
    render(
      <FilePreviewSheet
        target={{ path: 'run.sh', line: null, mode: 'file' }}
        root="/Users/qs/project/demo"
        api={missingApi}
        onClose={vi.fn()}
        onReference={vi.fn()}
        onSwitch={vi.fn()}
      />
    )
    const errBox = await screen.findByTestId('file-preview-error')
    expect(errBox.textContent).toContain('文件不存在：run.sh')
    expect(errBox.textContent).toContain('基准目录：/Users/qs/project/demo')
    expect(screen.getByTestId('file-preview-error-copy')).toBeTruthy()
  })
})

describe('Sandboxed HTML rendering preview (FilePreviewSheet + chat ```html code blocks)', () => {
  it('renders .html/.htm files in FilePreviewSheet using strict sandbox="allow-scripts" (forbidding allow-same-origin and allow-top-navigation) with Render/Source toggle and Finder/Open controls', async () => {
    const api = makeFilesApi()
    render(
      <FilePreviewSheet
        target={{ path: 'report.html', line: null, mode: 'file' }}
        root="/repo"
        api={api}
        onClose={vi.fn()}
        onReference={vi.fn()}
        onSwitch={vi.fn()}
      />
    )

    // Defaults to rendered sandboxed iframe
    const iframe = (await screen.findByTestId('file-preview-html-iframe')) as HTMLIFrameElement
    expect(iframe.getAttribute('sandbox')).toBe(HTML_PREVIEW_SANDBOX)
    expect(iframe.getAttribute('sandbox')).toBe('allow-scripts')
    expect(iframe.getAttribute('sandbox')).not.toContain('allow-same-origin')
    expect(iframe.getAttribute('sandbox')).not.toContain('allow-top-navigation')
    expect(iframe.getAttribute('srcdoc')).toContain('<h1>Resume</h1>')

    // Top-bar preserves Finder & Default App Open actions
    expect(screen.getByLabelText('在 Finder 中显示')).toBeTruthy()
    expect(screen.getByLabelText('用默认应用打开')).toBeTruthy()

    // Toggle to source view and back to rendered view
    const toggle = screen.getByTestId('preview-mode-toggle')
    expect(toggle.textContent).toBe('源码')
    fireEvent.click(toggle)
    expect(screen.queryByTestId('file-preview-html-iframe')).toBeNull()
    expect(toggle.textContent).toBe('渲染')
    expect(screen.getByText(/<h1>Resume<\/h1>/)).toBeTruthy()

    fireEvent.click(toggle)
    expect(screen.getByTestId('file-preview-html-iframe')).toBeTruthy()
  })

  it('renders ```html and ```htm chat code blocks with Render/Source toggle and expanded drawer preview in strict sandbox', () => {
    const md = '```html\n<section><h2>Report</h2><style>h2{color:teal}</style></section>\n```'
    render(<MarkdownRenderer content={md} />)

    // Defaults to sandboxed rendered iframe for non-streaming html block
    const inlineFrame = screen.getByTestId('html-codeblock-iframe') as HTMLIFrameElement
    expect(inlineFrame.getAttribute('sandbox')).toBe('allow-scripts')
    expect(inlineFrame.getAttribute('sandbox')).not.toContain('allow-same-origin')
    expect(inlineFrame.getAttribute('sandbox')).not.toContain('allow-top-navigation')
    expect(inlineFrame.getAttribute('srcdoc')).toContain('<h2>Report</h2>')

    // Toggle to source and back
    const toggle = screen.getByTestId('html-codeblock-toggle')
    fireEvent.click(toggle)
    expect(screen.queryByTestId('html-codeblock-iframe')).toBeNull()
    expect(screen.getByText(/<h2>Report<\/h2>/)).toBeTruthy()

    // Expand modal preview also enforces strict sandbox
    fireEvent.click(screen.getByTestId('html-codeblock-expand'))
    const modalFrame = screen.getByTestId('html-codeblock-modal-iframe') as HTMLIFrameElement
    expect(modalFrame.getAttribute('sandbox')).toBe('allow-scripts')
    expect(modalFrame.getAttribute('sandbox')).not.toContain('allow-same-origin')
    expect(modalFrame.getAttribute('sandbox')).not.toContain('allow-top-navigation')
    fireEvent.click(screen.getByLabelText('关闭 HTML 预览'))
    expect(screen.queryByTestId('html-codeblock-modal')).toBeNull()
  })
})
