/**
 * Terminal color schemes (Ghostty themes, Alacritty TOML) read as Se themes.
 *
 * The scheme's own ANSI table is kept for the terminals; the window chrome is
 * grown from the ANSI color that plays each role.
 */

import { runtimeT } from '@/i18n/runtime'
import { hasBundledColorTheme } from './bundled-themes'
import { normalizeHex, relativeLuminance } from './color-utils'
import { type ColorThemeDefinition, TERMINAL_ANSI_KEYS, type ThemeTerminalColors } from './types'

const NORMAL_NAMES = ['black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white']

interface FoundColors {
  background?: string
  foreground?: string
  cursor?: string
  ansi: Array<string | undefined>
}

export type TerminalSchemeResult =
  | { ok: true; theme: ColorThemeDefinition }
  | { ok: false; code: 'unknown-format' | 'missing-colors'; message: string }

/** `#rgb`, `#rrggbb`, `0xrrggbb` or bare hex; anything else counts as absent. */
function readColor(value: unknown): string | undefined {
  if (typeof value !== 'string') return undefined
  const hex = value.trim().replace(/^(?:#|0x)/i, '')
  return /^(?:[0-9a-f]{3}|[0-9a-f]{6})$/i.test(hex) ? normalizeHex(`#${hex}`) : undefined
}

function asTable(value: unknown): Record<string, unknown> {
  return typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {}
}

async function readAlacritty(text: string): Promise<FoundColors | null> {
  // Loaded on import only: nothing else in the app reads TOML.
  const { parse } = await import('smol-toml')
  let root: Record<string, unknown>
  try {
    root = parse(text)
  } catch {
    return null
  }
  if (typeof root.colors !== 'object') return null
  const colors = asTable(root.colors)
  const primary = asTable(colors.primary)
  const normal = asTable(colors.normal)
  const bright = asTable(colors.bright)
  return {
    background: readColor(primary.background),
    foreground: readColor(primary.foreground),
    cursor: readColor(asTable(colors.cursor).cursor),
    ansi: [normal, bright].flatMap((table) => NORMAL_NAMES.map((name) => readColor(table[name])))
  }
}

function readGhostty(text: string): FoundColors | null {
  const found: FoundColors = { ansi: Array(16).fill(undefined) }
  let any = false
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim()
    if (line === '' || line.startsWith('#')) continue
    const entry = /^([\w-]+)\s*=\s*(.*)$/.exec(line)
    if (!entry) return null
    const value = entry[2].replace(/^"(.*)"$/, '$1')
    if (entry[1] === 'background') found.background = readColor(value)
    else if (entry[1] === 'foreground') found.foreground = readColor(value)
    else if (entry[1] === 'cursor-color') found.cursor = readColor(value)
    else if (entry[1] === 'palette') {
      const slot = /^(\d+)\s*=\s*(.+)$/.exec(value)
      if (!slot) return null
      if (Number(slot[1]) < 16) found.ansi[Number(slot[1])] = readColor(slot[2])
    } else continue
    any = true
  }
  return any ? found : null
}

function schemeId(name: string): string {
  const slug = name
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, '-')
    .replace(/^-|-$/g, '')
  const id = slug || 'imported'
  // A shipped theme keeps its id, so a scheme of the same name sits beside it.
  return hasBundledColorTheme(id) ? `${id}-imported` : id
}

/** Read a Ghostty or Alacritty scheme; `name` is usually the file's name. */
export async function parseTerminalScheme(
  text: string,
  name: string
): Promise<TerminalSchemeResult> {
  const found = (await readAlacritty(text)) ?? readGhostty(text)
  if (!found) {
    return {
      ok: false,
      code: 'unknown-format',
      message: runtimeT(
        'shell',
        'themes.errors.unknownFormat',
        'Not a Se, Ghostty or Alacritty theme'
      )
    }
  }

  const { background, foreground, ansi } = found
  const missing = [
    ...(background ? [] : ['background']),
    ...(foreground ? [] : ['foreground']),
    ...NORMAL_NAMES.filter((_, index) => !ansi[index])
  ]
  if (!background || !foreground || missing.length > 0) {
    return {
      ok: false,
      code: 'missing-colors',
      message: runtimeT(
        'shell',
        'themes.errors.missingColors',
        'Missing or unreadable colors: {{colors}}',
        { colors: missing.join(', ') }
      )
    }
  }

  // Schemes often leave the bright half out; terminals then reuse the normal one.
  const colors = Object.fromEntries(
    TERMINAL_ANSI_KEYS.map((key, index) => [key, ansi[index] ?? ansi[index % 8]])
  ) as unknown as ThemeTerminalColors
  const id = schemeId(name)
  return {
    ok: true,
    theme: {
      id,
      name: name.trim() || id,
      appearance: relativeLuminance(background) > 0.1791 ? 'light' : 'dark',
      familyId: id,
      dark: {
        palette: {
          neutral: background,
          ink: foreground,
          primary: colors.blue,
          accent: colors.magenta,
          success: colors.green,
          warning: colors.yellow,
          error: colors.red,
          info: colors.cyan
        },
        terminal: found.cursor ? { ...colors, cursor: found.cursor } : colors
      }
    }
  }
}
