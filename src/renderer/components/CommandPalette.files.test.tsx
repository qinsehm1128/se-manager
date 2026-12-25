import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import '@/i18n'
import { useFileExplorerStore } from '@/stores/file-explorer-store'
import { useRecentFilesStore } from '@/stores/recent-files-store'
import { CommandPalette } from './CommandPalette'

window.HTMLElement.prototype.scrollIntoView = vi.fn()

const { search, saveRecentCommand } = vi.hoisted(() => ({
  search: vi.fn(),
  saveRecentCommand: vi.fn(async () => {})
}))

vi.mock('@/hooks/use-file-name-search', () => ({ useFileNameSearch: search }))
vi.mock('@/hooks/use-recent-commands', () => ({
  useRecentCommandIds: () => [],
  useSaveRecentCommand: () => saveRecentCommand
}))
vi.mock('@/hooks/use-pinned-commands', () => ({
  usePinnedCommandIds: () => [],
  useTogglePinnedCommand: () => vi.fn()
}))

function setup(filesOnly: boolean): { onOpenFile: ReturnType<typeof vi.fn> } {
  const onOpenFile = vi.fn()
  render(
    <CommandPalette
      isOpen
      filesOnly={filesOnly}
      onOpenFile={onOpenFile}
      onClose={vi.fn()}
      projects={[]}
      onSwitchProject={vi.fn()}
      onAddTerminal={vi.fn()}
      onShowAgentLauncher={vi.fn()}
      onSaveSnapshot={vi.fn()}
      onNewBrowserTab={vi.fn()}
      onOpenProjectSettings={vi.fn()}
      onOpenAppPreferences={vi.fn()}
    />
  )
  return { onOpenFile }
}

describe('CommandPalette files', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    search.mockReturnValue({ files: [], loading: false })
    useFileExplorerStore.setState({ rootPath: '/work/app', roots: [] })
    useRecentFilesStore.setState({ paths: ['/work/app/src/recent.ts', '/work/other/secret.ts'] })
  })

  it('lists the recent files of the project shown', async () => {
    setup(true)
    expect(await screen.findByText('recent.ts')).toBeInTheDocument()
    expect(screen.getByText('Recent Files')).toBeInTheDocument()
    expect(screen.queryByText('secret.ts')).toBeNull()
  })

  it('opens a file found on disk without recording a command', async () => {
    search.mockImplementation((query: string) => ({
      files: query ? ['/work/app/docs/guide.md'] : [],
      loading: false
    }))
    const { onOpenFile } = setup(false)
    fireEvent.change(screen.getByRole('combobox'), { target: { value: 'guide' } })
    fireEvent.click(await screen.findByText('docs/guide.md'))
    await waitFor(() => expect(onOpenFile).toHaveBeenCalledWith('/work/app/docs/guide.md'))
    expect(saveRecentCommand).not.toHaveBeenCalled()
  })

  it('shows nothing but files when asked to', async () => {
    setup(true)
    await screen.findByText('recent.ts')
    expect(screen.getAllByRole('option')).toHaveLength(1)
    fireEvent.change(screen.getByRole('combobox'), { target: { value: 'zzzz' } })
    expect(await screen.findByText('No files found.')).toBeInTheDocument()
  })
})
