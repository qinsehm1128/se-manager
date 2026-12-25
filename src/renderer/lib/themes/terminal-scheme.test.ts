import { beforeEach, describe, expect, it, vi } from 'vitest'

const mocks = vi.hoisted(() => ({ read: vi.fn(), write: vi.fn() }))
vi.mock('@/lib/persistence-api', () => ({
  CUSTOM_THEMES_KEY: 'themes/custom',
  persistenceApi: { read: mocks.read, write: mocks.write }
}))
vi.mock('@/lib/log-api', () => ({ logFrontendError: vi.fn(async () => {}) }))

import { resolveThemeForTest } from './apply-color-theme'
import { getCustomColorTheme, setCustomColorThemes } from './custom-theme-registry'
import {
  exportCustomColorTheme,
  importColorThemeFile,
  parseCustomColorTheme
} from './custom-themes'
import { parseTerminalScheme } from './terminal-scheme'

const COLORS = [
  '#000000',
  '#f2777a',
  '#99cc99',
  '#ffcc66',
  '#6699cc',
  '#cc99cc',
  '#66cccc',
  '#ffffff'
]
const NAMES = ['black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white']
const GHOSTTY = [
  '# Tomorrow Night Eighties',
  'background = #2d2d2d',
  'foreground = cccccc',
  'cursor-color = "#aabbcc"',
  'selection-background = #515151',
  ...[...COLORS, ...COLORS].map((color, index) => `palette = ${index}=${color}`)
].join('\r\n')
const table = (name: string): string =>
  [`[colors.${name}]`, ...NAMES.map((key, index) => `${key} = "${COLORS[index]}"`)].join('\n')
const ALACRITTY = [
  '[colors.primary]',
  'background = "0x2d2d2d"',
  'foreground = "#cccccc"',
  '[colors.cursor]',
  'cursor = "#aabbcc"',
  table('normal'),
  table('bright')
].join('\n')

/** jsdom's File has no `text()`. */
const themeFile = (text: string, name: string): File =>
  Object.assign(new File([text], name), { text: async () => text })

beforeEach(() => {
  setCustomColorThemes([])
  mocks.write.mockReset().mockResolvedValue({ success: true, data: undefined })
})

describe('terminal color schemes', () => {
  it('reads the same theme from Ghostty and Alacritty', async () => {
    const ghostty = await parseTerminalScheme(GHOSTTY, 'Tomorrow Night')
    expect(ghostty).toEqual(await parseTerminalScheme(ALACRITTY, 'Tomorrow Night'))
    expect(ghostty).toMatchObject({
      ok: true,
      theme: {
        id: 'tomorrow-night',
        name: 'Tomorrow Night',
        appearance: 'dark',
        dark: { palette: { neutral: '#2d2d2d', error: '#f2777a' }, terminal: { cursor: '#aabbcc' } }
      }
    })
  })

  it('fills a missing bright half and detects a light background', async () => {
    const text = ALACRITTY.replace(table('bright'), '').replace('0x2d2d2d', '#fafafa')
    const result = await parseTerminalScheme(text, 'Day')
    expect(result).toMatchObject({
      ok: true,
      theme: { appearance: 'light', dark: { terminal: { brightRed: '#f2777a' } } }
    })
  })

  it('says which colors are missing and refuses other files', async () => {
    const text = GHOSTTY.replace('palette = 3=#ffcc66', '').replace('foreground = cccccc', '')
    expect(await parseTerminalScheme(text, 'x')).toMatchObject({
      ok: false,
      code: 'missing-colors',
      message: expect.stringContaining('foreground, yellow')
    })
    expect(await parseTerminalScheme('<!DOCTYPE html>', 'x')).toMatchObject({
      ok: false,
      code: 'unknown-format'
    })
  })

  it('sits beside a built-in theme of the same name', async () => {
    expect(await parseTerminalScheme(GHOSTTY, 'Dracula')).toMatchObject({
      theme: { id: 'dracula-imported', name: 'Dracula' }
    })
  })

  it('stores an imported file and gives terminals its exact colors', async () => {
    const result = await importColorThemeFile(themeFile(ALACRITTY, 'night.toml'))
    expect(result.ok).toBe(true)
    const theme = getCustomColorTheme('night')
    if (!theme) throw new Error('theme was not registered')
    expect(resolveThemeForTest(theme).xterm).toMatchObject({
      black: '#000000',
      green: '#99cc99',
      brightWhite: '#ffffff',
      cursor: '#aabbcc'
    })
    expect(parseCustomColorTheme(exportCustomColorTheme(theme))).toEqual({ ok: true, theme })
  })

  it('reports a failed save and an oversized file without registering a theme', async () => {
    mocks.write.mockResolvedValue({ success: false, error: 'disk full', code: 'WRITE_FAILED' })
    expect(await importColorThemeFile(themeFile(GHOSTTY, 'night'))).toMatchObject({
      ok: false,
      error: { code: 'save-failed', message: 'disk full' }
    })
    const huge = new File(['x'.repeat(1024 * 1024 + 1)], 'huge')
    expect(await importColorThemeFile(huge)).toMatchObject({
      ok: false,
      error: { code: 'too-large' }
    })
    expect(getCustomColorTheme('night')).toBeUndefined()
  })
})
