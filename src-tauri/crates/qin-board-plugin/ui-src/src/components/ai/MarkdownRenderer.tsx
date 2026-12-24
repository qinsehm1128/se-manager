import { Check, Code2, Copy, Eye, FileText, FolderOpen, ImageOff, Loader2, Maximize2, X } from 'lucide-react'
import React, { createContext, memo, useCallback, useContext, useEffect, useMemo, useState } from 'react'
import { type Components, Streamdown } from 'streamdown'
import {
  type FileExistenceResolver,
  type FilesApi,
  type PathResolutionItem,
  isHtmlFenceLanguage,
  parseFileRef,
  relativeToRoot,
  splitTextWithFileRefs
} from '@qb/core/files'
import { isDirectImageUrl, isMermaidLanguage, isWorkspaceImagePath } from '@qb/core/mermaid'
import { HighlightText, highlightReactNode } from './HighlightText'
import { HtmlPreviewFrame } from './HtmlPreviewFrame'
import { MediaLightboxContext } from './MediaLightbox'

/** Opens a local/workspace file preview; provided by the chat view, absent elsewhere. */
export const FileLinkContext = createContext<((path: string, line: number | null) => void) | null>(null)

/** Optional batched workspace path existence resolver; suppresses chips for non-existent files like remote `run.sh`. */
export const FileExistenceContext = createContext<FileExistenceResolver | null>(null)

/** Reveals a local file in Finder (desktop only; null on remote/iOS clients). */
export const FileRevealContext = createContext<((path: string) => void) | null>(null)

/** Opens an external http(s)/mailto URL via sidecar (`open_url`), bypassing iframe restrictions. */
export const ExternalUrlContext = createContext<((url: string) => void) | null>(null)

/** Interactive inline file chip with preview click + hover quick Finder & Copy Path actions. */
export function FileChip({
  label,
  path,
  line,
  children
}: {
  label: string
  path: string
  line: number | null
  children?: React.ReactNode
}) {
  const openFile = useContext(FileLinkContext)
  const revealFile = useContext(FileRevealContext)
  const [copied, setCopied] = useState(false)

  const copyPath = (e: React.MouseEvent) => {
    e.stopPropagation()
    void navigator.clipboard?.writeText(line ? `${path}:${line}` : path).then(() => {
      setCopied(true)
      window.setTimeout(() => setCopied(false), 1400)
    })
  }

  return (
    <span className="group/chip inline-flex max-w-full items-center gap-1 rounded-md border border-primary/25 bg-primary/8 px-1.5 py-[1px] align-baseline font-mono text-[0.88em] transition-colors hover:border-primary/50 hover:bg-primary/14">
      <button
        type="button"
        onClick={() => openFile?.(path, line)}
        title="预览本地文件"
        className="inline-flex min-w-0 items-center gap-1 text-left text-primary hover:underline"
      >
        <FileText className="size-3 shrink-0 opacity-80" />
        <span className="truncate">{children ?? label}</span>
      </button>
      {revealFile ? (
        <button
          type="button"
          onClick={(e) => {
            e.stopPropagation()
            revealFile(path)
          }}
          title="在 Finder 中显示"
          aria-label={`在 Finder 中显示 ${label}`}
          className="inline-flex size-4 shrink-0 items-center justify-center rounded text-muted-foreground opacity-70 transition-opacity hover:bg-secondary hover:text-foreground sm:opacity-0 sm:group-hover/chip:opacity-100 focus-visible:opacity-100"
        >
          <FolderOpen className="size-2.5" />
        </button>
      ) : null}
      <button
        type="button"
        onClick={copyPath}
        title="复制路径"
        aria-label={`复制路径 ${label}`}
        className="inline-flex size-4 shrink-0 items-center justify-center rounded text-muted-foreground opacity-70 transition-opacity hover:bg-secondary hover:text-foreground sm:opacity-0 sm:group-hover/chip:opacity-100 focus-visible:opacity-100"
      >
        {copied ? <Check className="size-2.5 text-[var(--qb-run)]" /> : <Copy className="size-2.5" />}
      </button>
    </span>
  )
}

/** Provides read-only workspace access for Markdown inline images using local/relative paths. */
export const WorkspaceImageContext = createContext<{ root: string | null; api: FilesApi | null }>({
  root: null,
  api: null
})

const MarkdownMetaContext = createContext<{
  streaming?: boolean
  highlightQuery?: string
  activeHighlight?: boolean
}>({})

const LazyMermaidDiagram = React.lazy(() => import('./MermaidDiagram'))

function MermaidFallback({ code }: { code: string }) {
  return (
    <div className="my-2.5 overflow-hidden rounded-xl border border-border/80 bg-[color-mix(in_srgb,var(--qb-page)_82%,var(--qb-surface))]">
      <div className="flex items-center gap-2 border-b border-border/60 bg-secondary/40 px-3 py-1 text-[11px] text-muted-foreground">
        <span className="font-mono uppercase tracking-wide">mermaid</span>
        <Loader2 className="size-3 animate-spin text-primary" />
        <span>加载图表引擎…</span>
      </div>
      <pre className="max-h-48 overflow-auto p-3 text-[11.5px] leading-relaxed text-muted-foreground">{code}</pre>
    </div>
  )
}

function extractCodeText(node: React.ReactNode, astNode?: unknown): string {
  const astVal = (astNode as { value?: unknown } | null | undefined)?.value
  if (typeof astVal === 'string') return astVal
  if (typeof node === 'string') return node
  if (typeof node === 'number') return String(node)
  if (Array.isArray(node)) return node.map((c) => extractCodeText(c)).join('')
  if (React.isValidElement(node)) {
    return extractCodeText((node.props as { children?: React.ReactNode }).children)
  }
  return ''
}

function CodeBlockCard({
  lang,
  raw,
  streaming,
  highlightQuery,
  activeHighlight
}: {
  lang: string
  raw: string
  streaming?: boolean
  highlightQuery?: string
  activeHighlight?: boolean
}) {
  const isHtml = isHtmlFenceLanguage(lang)
  const [copied, setCopied] = useState(false)
  const [mode, setMode] = useState<'rendered' | 'source'>(() => (isHtml && !streaming ? 'rendered' : 'source'))
  const [expanded, setExpanded] = useState(false)

  useEffect(() => {
    if (!expanded) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setExpanded(false)
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [expanded])

  const onCopy = useCallback(() => {
    if (!raw) return
    void navigator.clipboard?.writeText(raw).then(() => {
      setCopied(true)
      window.setTimeout(() => setCopied(false), 1600)
    })
  }, [raw])

  const showHtmlRender = isHtml && mode === 'rendered'

  return (
    <>
      <div className="my-2.5 overflow-hidden rounded-lg border border-border/80 bg-[color-mix(in_srgb,var(--qb-page)_82%,var(--qb-surface))]">
        <div className="flex items-center justify-between gap-2 border-b border-border/60 bg-secondary/40 px-3 py-1 text-[11px] text-muted-foreground">
          <span className="font-mono uppercase tracking-wide">{lang || 'code'}</span>
          <div className="flex items-center gap-1">
            {isHtml ? (
              <>
                <button
                  type="button"
                  data-testid="html-codeblock-toggle"
                  onClick={() => setMode((m) => (m === 'rendered' ? 'source' : 'rendered'))}
                  className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground"
                  title={showHtmlRender ? '查看 HTML 源码' : '渲染 HTML 预览'}
                >
                  {showHtmlRender ? <Code2 className="size-3" /> : <Eye className="size-3" />}
                  <span>{showHtmlRender ? '源码' : '渲染'}</span>
                </button>
                <button
                  type="button"
                  data-testid="html-codeblock-expand"
                  onClick={() => setExpanded(true)}
                  className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground"
                  title="放大预览 HTML"
                  aria-label="放大预览 HTML"
                >
                  <Maximize2 className="size-3" />
                  <span>放大</span>
                </button>
              </>
            ) : null}
            <button
              type="button"
              onClick={onCopy}
              className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground"
              title="复制代码"
              aria-label="复制代码"
            >
              {copied ? <Check className="size-3 text-[var(--qb-run)]" /> : <Copy className="size-3" />}
              <span>{copied ? '已复制' : '复制'}</span>
            </button>
          </div>
        </div>
        {showHtmlRender ? (
          <div className="h-[340px] w-full bg-white">
            <HtmlPreviewFrame html={raw} title="HTML 代码块预览" testId="html-codeblock-iframe" />
          </div>
        ) : (
          <pre className="overflow-x-auto p-3 text-[12px] leading-relaxed">
            <code>
              {highlightQuery ? (
                <HighlightText text={raw} query={highlightQuery} active={activeHighlight} />
              ) : (
                raw
              )}
            </code>
          </pre>
        )}
      </div>

      {expanded && isHtml ? (
        <div
          data-testid="html-codeblock-modal"
          className="fixed inset-0 z-50 flex justify-end bg-background/60 backdrop-blur-[1px]"
          onClick={() => setExpanded(false)}
        >
          <section
            role="dialog"
            aria-label="HTML 代码块放大预览"
            onClick={(e) => e.stopPropagation()}
            className="flex h-full w-full flex-col border-l border-border bg-card shadow-2xl sm:w-[min(960px,82vw)]"
          >
            <header className="flex shrink-0 items-center justify-between gap-2 border-b border-border/60 px-3 py-2">
              <span className="font-mono text-[12px] font-medium text-foreground">HTML 渲染预览</span>
              <div className="flex items-center gap-1">
                <button
                  type="button"
                  onClick={onCopy}
                  className="inline-flex h-7 items-center gap-1 rounded-md px-2 text-[11.5px] text-muted-foreground hover:bg-secondary hover:text-foreground"
                >
                  {copied ? <Check className="size-3.5 text-[var(--qb-run)]" /> : <Copy className="size-3.5" />}
                  <span>{copied ? '已复制' : '复制源码'}</span>
                </button>
                <button
                  type="button"
                  onClick={() => setExpanded(false)}
                  className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-secondary hover:text-foreground"
                  aria-label="关闭 HTML 预览"
                >
                  <X className="size-4" />
                </button>
              </div>
            </header>
            <div className="min-h-0 flex-1 bg-white">
              <HtmlPreviewFrame html={raw} title="HTML 代码块放大预览" testId="html-codeblock-modal-iframe" />
            </div>
          </section>
        </div>
      ) : null}
    </>
  )
}

function useVerifiedPath(path: string, resolver: FileExistenceResolver | null): PathResolutionItem | null | undefined {
  const [item, setItem] = useState<PathResolutionItem | undefined>(() => resolver?.peek(path))
  useEffect(() => {
    if (!resolver) {
      setItem(undefined)
      return
    }
    setItem(resolver.peek(path))
    return resolver.subscribe(path, (next) => setItem(next))
  }, [path, resolver])
  return resolver ? item : null
}

function VerifiedInlineCodeFile({
  label,
  path,
  line,
  className,
  cleanRest,
  rendered
}: {
  label: string
  path: string
  line: number | null
  className?: string
  cleanRest: Record<string, unknown>
  rendered: React.ReactNode
}) {
  const resolver = useContext(FileExistenceContext)
  const resolution = useVerifiedPath(path, resolver)

  // When a workspace existence resolver is active, keep unverified/missing/blocked files
  // (like remote `run.sh`) as plain inline `<code>` instead of broken clickable chips.
  if (resolver) {
    if (!resolution || !resolution.exists || resolution.blocked) {
      return (
        <code className={className} {...cleanRest}>
          {rendered}
        </code>
      )
    }
    const targetPath = resolution.resolved || path
    return (
      <FileChip label={label} path={targetPath} line={line}>
        {rendered}
      </FileChip>
    )
  }

  return (
    <FileChip label={label} path={path} line={line}>
      {rendered}
    </FileChip>
  )
}

function VerifiedProseFileRef({
  label,
  path,
  line,
  rendered
}: {
  label: string
  path: string
  line: number | null
  rendered: React.ReactNode
}) {
  const resolver = useContext(FileExistenceContext)
  const resolution = useVerifiedPath(path, resolver)

  if (resolver) {
    if (!resolution || !resolution.exists || resolution.blocked) {
      return <>{rendered}</>
    }
    const targetPath = resolution.resolved || path
    return (
      <FileChip label={label} path={targetPath} line={line}>
        {rendered}
      </FileChip>
    )
  }

  return (
    <FileChip label={label} path={path} line={line}>
      {rendered}
    </FileChip>
  )
}

/**
 * Streamdown 2.5 `components.code` override:
 * - Inline code (`!('data-block' in props)`): recognizes local file paths as clickable preview links.
 * - Fenced code (`'data-block' in props`): routes `mermaid`/`mmd` fences directly to LazyMermaidDiagram
 *   and other languages to CodeBlockCard.
 */
function MarkdownCode({
  children,
  className,
  node,
  ...rest
}: React.ComponentProps<'code'> & Record<string, unknown>) {
  const openFile = useContext(FileLinkContext)
  const meta = useContext(MarkdownMetaContext)
  const isBlock = 'data-block' in rest
  const cleanRest = { ...rest }
  delete cleanRest['data-block']

  if (isBlock) {
    const langMatch = /language-([^\s]+)/.exec(String(className || ''))
    const lang = langMatch ? langMatch[1] : ''
    const raw = extractCodeText(children, node).replace(/\n$/, '')

    if (isMermaidLanguage(lang)) {
      return (
        <React.Suspense fallback={<MermaidFallback code={raw} />}>
          <LazyMermaidDiagram
            code={raw}
            streaming={meta.streaming}
            highlightQuery={meta.highlightQuery}
            activeHighlight={meta.activeHighlight}
          />
        </React.Suspense>
      )
    }

    return (
      <CodeBlockCard
        lang={lang}
        raw={raw}
        streaming={meta.streaming}
        highlightQuery={meta.highlightQuery}
        activeHighlight={meta.activeHighlight}
      />
    )
  }

  const text = extractCodeText(children, node)
  const ref = openFile ? parseFileRef(text) : null
  const rendered = meta.highlightQuery
    ? highlightReactNode(children, meta.highlightQuery, meta.activeHighlight)
    : children

  if (!openFile || !ref) {
    return (
      <code className={className} {...cleanRest}>
        {rendered}
      </code>
    )
  }

  return (
    <VerifiedInlineCodeFile
      label={text}
      path={ref.path}
      line={ref.line}
      className={className}
      cleanRest={cleanRest}
      rendered={rendered}
    />
  )
}

function linkifyLocalPathsNode(
  node: React.ReactNode,
  openFile: ((path: string, line: number | null) => void) | null,
  highlightQuery?: string,
  activeHighlight?: boolean
): React.ReactNode {
  if (!openFile || node == null || typeof node === 'boolean') {
    return highlightQuery ? highlightReactNode(node, highlightQuery, activeHighlight) : node
  }
  if (typeof node === 'string') {
    const segs = splitTextWithFileRefs(node)
    if (segs.length === 1 && segs[0].kind === 'text') {
      return highlightQuery ? highlightReactNode(node, highlightQuery, activeHighlight) : node
    }
    return segs.map((seg, idx) =>
      seg.kind === 'file' ? (
        <VerifiedProseFileRef
          key={idx}
          label={seg.text}
          path={seg.path}
          line={seg.line}
          rendered={
            highlightQuery ? (
              <HighlightText text={seg.text} query={highlightQuery} active={activeHighlight} />
            ) : (
              seg.text
            )
          }
        />
      ) : (
        <React.Fragment key={idx}>
          {highlightQuery ? (
            <HighlightText text={seg.text} query={highlightQuery} active={activeHighlight} />
          ) : (
            seg.text
          )}
        </React.Fragment>
      )
    )
  }
  if (Array.isArray(node)) {
    return node.map((child, idx) => (
      <React.Fragment key={idx}>
        {linkifyLocalPathsNode(child, openFile, highlightQuery, activeHighlight)}
      </React.Fragment>
    ))
  }
  return highlightQuery ? highlightReactNode(node, highlightQuery, activeHighlight) : node
}

function ProseTag<K extends keyof React.JSX.IntrinsicElements>(Tag: K) {
  return function WrappedProse({
    children,
    node: _node,
    ...props
  }: React.ComponentPropsWithoutRef<K> & { node?: unknown }) {
    const openFile = useContext(FileLinkContext)
    const meta = useContext(MarkdownMetaContext)
    const El = Tag as any
    return (
      <El {...props}>
        {linkifyLocalPathsNode(children, openFile, meta.highlightQuery, meta.activeHighlight)}
      </El>
    )
  }
}

function MarkdownLink({
  href,
  children,
  node: _node,
  ...props
}: React.ComponentProps<'a'> & { node?: unknown }) {
  const openUrl = useContext(ExternalUrlContext)
  const openFile = useContext(FileLinkContext)
  const meta = useContext(MarkdownMetaContext)
  const url = typeof href === 'string' ? href.trim() : ''
  const isExternal = /^(?:https?:\/\/|mailto:)/i.test(url)
  const localRef = !isExternal && url ? parseFileRef(url.replace(/^file:\/\//i, '')) : null

  const onClick = useCallback(
    (e: React.MouseEvent<HTMLAnchorElement>) => {
      if (isExternal && openUrl) {
        e.preventDefault()
        openUrl(url)
        return
      }
      if (localRef && openFile) {
        e.preventDefault()
        openFile(localRef.path, localRef.line)
      }
    },
    [isExternal, openUrl, url, localRef, openFile]
  )

  const content = meta.highlightQuery
    ? highlightReactNode(children, meta.highlightQuery, meta.activeHighlight)
    : children

  return (
    <a
      href={url || undefined}
      target={isExternal ? '_blank' : undefined}
      rel={isExternal ? 'noreferrer noopener' : undefined}
      onClick={onClick}
      {...props}
    >
      {content}
    </a>
  )
}

function MarkdownImage({
  src,
  alt,
  title
}: React.ComponentProps<'img'> & Record<string, unknown>) {
  const openLightbox = useContext(MediaLightboxContext)
  const { root, api } = useContext(WorkspaceImageContext)
  const rawSrc = typeof src === 'string' ? src.trim() : ''
  const [resolvedSrc, setResolvedSrc] = useState<string | null>(() =>
    isDirectImageUrl(rawSrc) ? rawSrc : null
  )
  const [failed, setFailed] = useState(false)
  const [loadingLocal, setLoadingLocal] = useState(false)

  useEffect(() => {
    setFailed(false)
    if (!rawSrc) {
      setResolvedSrc(null)
      setLoadingLocal(false)
      return
    }
    if (isDirectImageUrl(rawSrc)) {
      setResolvedSrc(rawSrc)
      setLoadingLocal(false)
      return
    }
    if (isWorkspaceImagePath(rawSrc) && api) {
      let cancelled = false
      setLoadingLocal(true)
      setResolvedSrc(null)
      const cleaned = rawSrc.split(/[?#]/)[0]
      const targetPath = root ? relativeToRoot(root, cleaned) : cleaned
      api
        .filePreview(targetPath, root)
        .then((res) => {
          if (cancelled) return
          if (res.kind === 'image' && res.data_url) {
            setResolvedSrc(res.data_url)
          } else {
            setFailed(true)
          }
          setLoadingLocal(false)
        })
        .catch(() => {
          if (cancelled) return
          setFailed(true)
          setLoadingLocal(false)
        })
      return () => {
        cancelled = true
      }
    }
    setResolvedSrc(rawSrc)
    setLoadingLocal(false)
  }, [rawSrc, root, api])

  if (loadingLocal) {
    return (
      <span className="my-2 inline-flex items-center gap-1.5 rounded-lg border border-border/60 bg-card/60 px-2.5 py-1.5 text-[11.5px] text-muted-foreground">
        <Loader2 className="size-3.5 animate-spin text-primary" />
        <span>{alt || '加载图片…'}</span>
      </span>
    )
  }

  if (failed || !resolvedSrc) {
    return (
      <span className="my-2 inline-flex items-center gap-1.5 rounded-lg border border-border/60 bg-secondary/45 px-2.5 py-1.5 text-[11.5px] text-muted-foreground">
        <ImageOff className="size-3.5 shrink-0" />
        <span className="truncate">{alt || rawSrc || '图片无法加载'}</span>
      </span>
    )
  }

  return (
    <img
      src={resolvedSrc}
      alt={alt || ''}
      title={title || (openLightbox ? '点击放大查看' : alt)}
      loading="lazy"
      onError={() => setFailed(true)}
      onClick={
        openLightbox
          ? () => openLightbox({ kind: 'image', src: resolvedSrc, alt: alt || title || undefined })
          : undefined
      }
      className={
        openLightbox
          ? 'my-2 block max-h-80 max-w-full cursor-zoom-in rounded-xl border border-border/60 bg-background/40 object-contain transition-opacity hover:opacity-95'
          : 'my-2 block max-h-80 max-w-full rounded-xl border border-border/60 bg-background/40 object-contain'
      }
    />
  )
}

const STREAMDOWN_COMPONENTS: Components = {
  pre: ({ children }) =>
    React.isValidElement(children)
      ? React.cloneElement(children as React.ReactElement<Record<string, unknown>>, { 'data-block': 'true' })
      : children,
  code: MarkdownCode as Components['code'],
  img: MarkdownImage as Components['img'],
  a: MarkdownLink as Components['a'],
  p: ProseTag('p'),
  li: ProseTag('li'),
  td: ProseTag('td'),
  th: ProseTag('th'),
  blockquote: ProseTag('blockquote'),
  h1: ProseTag('h1'),
  h2: ProseTag('h2'),
  h3: ProseTag('h3'),
  h4: ProseTag('h4'),
  h5: ProseTag('h5'),
  h6: ProseTag('h6'),
  strong: ProseTag('strong'),
  em: ProseTag('em'),
  del: ProseTag('del')
}

export const MarkdownRenderer = memo(function MarkdownRenderer({
  content,
  streaming,
  highlightQuery,
  activeHighlight
}: {
  content: string
  streaming?: boolean
  highlightQuery?: string
  activeHighlight?: boolean
}) {
  const trimmedQuery = !streaming && highlightQuery ? highlightQuery.trim() : ''
  const meta = useMemo(
    () => ({ streaming, highlightQuery: trimmedQuery, activeHighlight }),
    [streaming, trimmedQuery, activeHighlight]
  )

  return (
    <MarkdownMetaContext.Provider value={meta}>
      <div className="qb-markdown">
        <Streamdown isAnimating={!!streaming} components={STREAMDOWN_COMPONENTS}>
          {content}
        </Streamdown>
        {streaming ? (
          <span
            className="ml-0.5 inline-block h-[13px] w-[6px] translate-y-[2px] rounded-[2px] bg-primary/80 animate-pulse"
            aria-hidden="true"
          />
        ) : null}
      </div>
    </MarkdownMetaContext.Provider>
  )
})
