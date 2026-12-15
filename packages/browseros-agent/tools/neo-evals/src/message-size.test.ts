import { describe, expect, it } from 'bun:test'
import type { ImageContent } from '@earendil-works/pi-ai'
import { measure } from './message-size'

/** What OpenAI's dearest model bills for one 32-pixel patch, and the most patches it takes per image. */
const TOKENS_PER_PATCH = 2.46
const MOST_PATCHES = 30_000

/** The image counts as `patches` patches, at the dearest price or a little above it. */
function expectPatches(image: ImageContent, patches: number) {
  const { json, maxTokens } = measure({
    role: 'user',
    content: [image],
    timestamp: 0,
  })
  const aroundIt = Buffer.byteLength(json) - image.data.length
  const perPatch = (maxTokens - aroundIt) / patches
  expect(perPatch).toBeGreaterThanOrEqual(TOKENS_PER_PATCH)
  expect(perPatch).toBeLessThan(TOKENS_PER_PATCH * 1.05)
}

describe('an image counts', () => {
  it('by its pixels, not by the size of its file', () => {
    for (const bytes of [100, 400_000])
      expectPatches(jpeg({ width: 1600, height: 913, bytes }), 50 * 29)
  })

  it('by the frame header, wherever it sits and whichever kind it is', () => {
    const tables = [0xff, 0xc4, 0x00, 0x06, 0x00, 0x09, 0x00, 0x09]
    const progressive = { before: tables, frame: 0xc2 }

    expectPatches(jpeg({ width: 640, height: 320, ...progressive }), 20 * 10)
  })

  it('as the largest one OpenAI takes when it is larger, or its size cannot be read', () => {
    const file = (bytes: number[]): ImageContent => ({
      type: 'image',
      mimeType: 'image/jpeg',
      data: Buffer.from(bytes).toString('base64'),
    })
    const frame = [0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x20, 0x00, 0x20]
    const images = [
      jpeg({ width: 65_000, height: 65_000 }),
      file([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), // a PNG's first bytes
      file([0x00, 0x00, ...frame]), // a frame header, but no JPEG around it
      file([0xff, 0xd8]), // cut off before its frame header
      file([]),
    ]

    for (const image of images) expectPatches(image, MOST_PATCHES)
  })
})

/** A JPEG as far as its header goes: the segment they all start with, `before`, and the frame's size. */
function jpeg({
  width,
  height,
  bytes = 100,
  before = [],
  frame = 0xc0,
}: {
  width: number
  height: number
  bytes?: number
  before?: number[]
  frame?: number
}): ImageContent {
  const file = Buffer.alloc(bytes)
  const at = 20 + before.length
  file.set([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10], 0)
  file.set(before, 20)
  file.set([0xff, frame, 0x00, 0x11, 0x08], at)
  file.writeUInt16BE(height, at + 5)
  file.writeUInt16BE(width, at + 7)
  return {
    type: 'image',
    mimeType: 'image/jpeg',
    data: file.toString('base64'),
  }
}
