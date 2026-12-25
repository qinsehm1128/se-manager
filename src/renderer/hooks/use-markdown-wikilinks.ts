import { useCallback, useMemo, useRef, useState } from 'react'
import {
  formatWikilinkTarget,
  listProjectMarkdownFiles,
  type MarkdownFileEntry,
  normalizeSlashes,
  notifyWikilinkNotFound,
  openWikilinkFile,
  type ParsedWikilink,
  rankMarkdownCandidates,
  resolveWikilink
} from '@/lib/markdown-wikilink'
import { useProjectStore } from '@/stores/project-store'

export interface WikilinkAnchor {
  left: number
  top: number
}

export interface ActiveWikilinkCompletion {
  query: string
  from: number
  to: number
  anchor: WikilinkAnchor
}

export interface ActiveWikilinkDisambiguation {
  query: string
  heading?: string
  candidates: MarkdownFileEntry[]
  anchor: WikilinkAnchor
}

function resolveProjectRootForFile(
  filePath: string,
  projects: Array<{ path?: string | null }>,
  activeProjectId: string | null,
  activeProjectPath?: string | null
): string {
  const normalizedFile = normalizeSlashes(filePath).toLowerCase()
  let bestMatch = ''
  for (const project of projects) {
    if (!project.path) continue
    const root = normalizeSlashes(project.path)
    const lowerRoot = root.toLowerCase()
    if (normalizedFile === lowerRoot || normalizedFile.startsWith(`${lowerRoot}/`)) {
      if (root.length > bestMatch.length) bestMatch = root
    }
  }
  if (bestMatch) return bestMatch
  if (activeProjectId && activeProjectPath) {
    return normalizeSlashes(activeProjectPath)
  }
  const normalized = normalizeSlashes(filePath)
  const lastSlash = normalized.lastIndexOf('/')
  return lastSlash > 0 ? normalized.slice(0, lastSlash) : ''
}

export function useMarkdownWikilinks(filePath: string) {
  const projects = useProjectStore((state) => state.projects)
  const activeProjectId = useProjectStore((state) => state.activeProjectId)
  const activeProjectPath = useProjectStore((state) =>
    state.activeProjectId
      ? state.projects.find((p) => p.id === state.activeProjectId)?.path
      : undefined
  )

  const projectRoot = useMemo(
    () => resolveProjectRootForFile(filePath, projects, activeProjectId, activeProjectPath),
    [activeProjectId, activeProjectPath, filePath, projects]
  )

  const [allFiles, setAllFiles] = useState<MarkdownFileEntry[]>([])
  const [completion, setCompletion] = useState<ActiveWikilinkCompletion | null>(null)
  const [selectedIndex, setSelectedIndex] = useState(0)
  const [disambiguation, setDisambiguation] = useState<ActiveWikilinkDisambiguation | null>(null)
  const loadTokenRef = useRef(0)

  const ensureFilesLoaded = useCallback(async (): Promise<MarkdownFileEntry[]> => {
    if (!projectRoot) return []
    const token = ++loadTokenRef.current
    const files = await listProjectMarkdownFiles(projectRoot)
    if (token === loadTokenRef.current) {
      setAllFiles(files)
    }
    return files
  }, [projectRoot])

  const completionItems = useMemo(() => {
    if (!completion || !projectRoot) return []
    return rankMarkdownCandidates(allFiles, filePath, projectRoot, completion.query)
  }, [allFiles, completion, filePath, projectRoot])

  const openCompletion = useCallback(
    (next: ActiveWikilinkCompletion) => {
      setCompletion((prev) => {
        if (prev?.query !== next.query) setSelectedIndex(0)
        return next
      })
      void ensureFilesLoaded()
    },
    [ensureFilesLoaded]
  )

  const closeCompletion = useCallback(() => {
    setCompletion(null)
    setSelectedIndex(0)
  }, [])

  const closeDisambiguation = useCallback(() => {
    setDisambiguation(null)
  }, [])

  const formatInsertTarget = useCallback(
    (entry: MarkdownFileEntry): string => formatWikilinkTarget(entry, allFiles),
    [allFiles]
  )

  const handleOpenWikilink = useCallback(
    async (link: ParsedWikilink, anchor: WikilinkAnchor): Promise<void> => {
      const files = await ensureFilesLoaded()
      const resolution = resolveWikilink(link, filePath, projectRoot, files)
      if (resolution.status === 'not_found') {
        notifyWikilinkNotFound(resolution.query)
        return
      }
      if (resolution.hasDistanceTie && resolution.candidates.length > 1) {
        setDisambiguation({
          query: link.target,
          heading: link.heading,
          candidates: resolution.candidates,
          anchor
        })
        return
      }
      await openWikilinkFile(resolution.best, {
        heading: link.heading,
        duplicateCount: resolution.hasDuplicateNames ? resolution.candidates.length : undefined
      })
    },
    [ensureFilesLoaded, filePath, projectRoot]
  )

  const pickDisambiguationCandidate = useCallback(
    async (entry: MarkdownFileEntry): Promise<void> => {
      const heading = disambiguation?.heading
      setDisambiguation(null)
      await openWikilinkFile(entry, { heading })
    },
    [disambiguation?.heading]
  )

  return {
    projectRoot,
    allFiles,
    completion,
    completionItems,
    selectedIndex,
    setSelectedIndex,
    openCompletion,
    closeCompletion,
    formatInsertTarget,
    disambiguation,
    closeDisambiguation,
    handleOpenWikilink,
    pickDisambiguationCandidate
  }
}
