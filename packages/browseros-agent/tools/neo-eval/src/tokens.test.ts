import { describe, expect, test } from 'bun:test'
import type { OpenAIApi } from './models/openai'
import { OpenAIModelClient } from './models/openai'
import { imageTokenBound, jpegSize, requestTokenBound } from './tokens'

/**
 * A JPEG's opening segments up to its frame header: enough for jpegSize, not a decodable image.
 * Start of image, an APP0 (JFIF) segment of length 16 and a short quantization table, then the
 * start of frame (length 17: precision 8, height, width, 3 components).
 */
function jpegHeader(width: number, height: number, frame = 0xc0): Uint8Array {
  const size = Buffer.alloc(4)
  size.writeUInt16BE(height, 0)
  size.writeUInt16BE(width, 2)
  return new Uint8Array(
    Buffer.concat([
      Buffer.from(
        'ffd8ffe000104a46494600010100000100010000ffdb00040000',
        'hex',
      ),
      Buffer.from([0xff, frame, 0x00, 0x11, 0x08]),
      size,
      Buffer.from('03012200021101031101', 'hex'),
    ]),
  )
}

describe('jpegSize', () => {
  test('reads the size from a baseline or a progressive frame', () => {
    expect(jpegSize(jpegHeader(1600, 913))).toEqual({
      width: 1600,
      height: 913,
    })
    expect(jpegSize(jpegHeader(640, 480, 0xc2))).toEqual({
      width: 640,
      height: 480,
    })
  })

  test('returns null for bytes that are not a JPEG or stop short', () => {
    expect(jpegSize(new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0, 0, 0, 0]))).toBe(
      null,
    )
    expect(jpegSize(jpegHeader(1600, 913).slice(0, 30))).toBe(null)
  })
})

describe('imageTokenBound', () => {
  test('counts 32-pixel patches three times over, never under the tile ceiling', () => {
    // A Neo screenshot: 50 x 29 patches.
    expect(imageTokenBound(jpegHeader(1600, 913))).toBe(50 * 29 * 3)
    expect(imageTokenBound(jpegHeader(64, 64))).toBe(1_445)
  })

  test('reserves generously for an image it cannot read', () => {
    expect(imageTokenBound(new Uint8Array([1, 2, 3]))).toBe(20_000)
  })
})

describe('requestTokenBound', () => {
  test('bounds text by its UTF-8 bytes, so non-English text cannot outrun the reservation', () => {
    const text = '漢字'.repeat(500)
    // 1,000 characters, 3,000 bytes: three characters a token would have reserved 334.
    expect(requestTokenBound({ input: text })).toBeGreaterThanOrEqual(3_000)
  })

  test('adds each image on top of the JSON', () => {
    const json = { input: 'x' }
    expect(requestTokenBound(json, [jpegHeader(1600, 913)])).toBe(
      requestTokenBound(json) + 50 * 29 * 3,
    )
  })

  test("bounds an agent turn's request, tools and instructions included", () => {
    const client = new OpenAIModelClient({} as OpenAIApi, {
      provider: 'openai',
      model: 'm',
      maxOutputTokens: 100,
      attemptUsdEstimate: 0,
    })
    const system = 'Δ'.repeat(2_000)
    const user = '日本語のページ'.repeat(300)
    const conversation = client.start(
      system,
      user,
      [{ name: 'run', description: 'é'.repeat(1_000), parameters: {} }],
      'k',
    )
    conversation.addToolResult('c1', '🙂'.repeat(500))
    const bytes =
      Buffer.byteLength(system) +
      Buffer.byteLength(user) +
      Buffer.byteLength('é'.repeat(1_000)) +
      Buffer.byteLength('🙂'.repeat(500))
    expect(conversation.estimateInputTokens()).toBeGreaterThan(bytes)
  })
})
