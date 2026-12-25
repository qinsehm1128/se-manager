import { persistenceApi } from '@/lib/persistence-api'
import { TERMINAL_BACKGROUND_OPACITY_MAX } from '@/types/settings'

// Keep image bytes out of settings/app, which is rewritten for every setting change.
const KEY = 'themes/terminal-background'
const MAX_URL_LENGTH = 512 * 1024
export const MAX_OPACITY = TERMINAL_BACKGROUND_OPACITY_MAX

export function clampOpacity(value: number): number {
  return Number.isFinite(value) ? Math.min(MAX_OPACITY, Math.max(0, value)) : 0
}

function isStaticImage(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    value.length <= MAX_URL_LENGTH &&
    /^data:image\/jpeg;base64,\/9j\/[A-Za-z0-9+/]+={0,2}$/.test(value)
  )
}

export async function loadBackground(revision: string): Promise<string> {
  const result = await persistenceApi.read<{ revision: string; image: string }>(KEY)
  if (!result.success || result.data?.revision !== revision || !isStaticImage(result.data.image)) {
    throw new Error('Background unavailable')
  }
  const image = new Image()
  image.src = result.data.image
  await image.decode()
  return result.data.image
}

export async function saveBackground(file: File): Promise<string> {
  if (
    file.size > 12 * 1024 * 1024 ||
    !['image/png', 'image/jpeg', 'image/webp'].includes(file.type)
  ) {
    throw new Error('Unsupported background')
  }
  const bitmap = await createImageBitmap(file)
  try {
    if (!bitmap.width || !bitmap.height || bitmap.width * bitmap.height > 40_000_000)
      throw new Error('Unsupported dimensions')
    const canvas = document.createElement('canvas')
    const ctx = canvas.getContext('2d')
    if (!ctx) throw new Error('Canvas unavailable')
    // Rasterize one frame, drop metadata, and bound the WS/store payload even for noisy photos.
    for (const size of [1920, 1280, 800, 512]) {
      const scale = Math.min(1, size / Math.max(bitmap.width, bitmap.height))
      canvas.width = Math.max(1, Math.round(bitmap.width * scale))
      canvas.height = Math.max(1, Math.round(bitmap.height * scale))
      ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height)
      const image = canvas.toDataURL('image/jpeg', 0.8)
      if (!isStaticImage(image)) continue
      const revision = `${Date.now()}-${Math.random()}`
      const result = await persistenceApi.write(KEY, { revision, image })
      if (!result.success) throw new Error('Background write failed')
      return revision
    }
    throw new Error('Background too large')
  } finally {
    bitmap.close()
  }
}

export async function removeBackground(): Promise<void> {
  const result = await persistenceApi.delete(KEY)
  if (!result.success && result.code !== 'KEY_NOT_FOUND')
    throw new Error('Background removal failed')
}
