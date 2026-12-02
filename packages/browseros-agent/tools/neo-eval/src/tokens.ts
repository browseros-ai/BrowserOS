/**
 * Upper bounds on a request's input tokens, so the ledger can reserve a call's true worst case
 * before making it (ledger.ts, `worstCaseUsd` in pricing.ts). The real count is only known after the
 * call, so an estimate that runs low could let one call cross the hard dollar cap.
 *
 * - Text: OpenAI's tokenizers are byte-level BPE, where every token covers at least one UTF-8 byte,
 *   so no text has more tokens than bytes, whatever its language or encoding. A request is bounded
 *   by the bytes of its JSON (instructions, tools, schema and input; the JSON's own punctuation more
 *   than covers per-message framing) plus an allowance for the header the provider adds.
 * - Images: one token per 32-pixel patch of the image as sent, times 3 (every multiplier OpenAI
 *   publishes is lower, and capped schemes only shrink an image), and never less than the tile
 *   scheme's ceiling of 1,445 tokens (85 plus 8 tiles of 170).
 */

/** The provider's own header and channel markers, beyond the request's JSON. */
const PROVIDER_FRAMING_TOKENS = 1_000
const PATCH_PIXELS = 32
const PATCH_MULTIPLIER_BOUND = 3
const TILE_SCHEME_CEILING = 1_445
/** For an image whose size cannot be read: far above any published per-image cost. */
const UNREADABLE_IMAGE_TOKENS = 20_000

/** Start-of-frame markers, which carry the pixel size (C4, C8 and CC are other segments). */
const FRAME_MARKERS = new Set([
  0xc0, 0xc1, 0xc2, 0xc3, 0xc5, 0xc6, 0xc7, 0xc9, 0xca, 0xcb, 0xcd, 0xce, 0xcf,
])

/** The most input tokens a request can bill: its JSON's bytes, framing, and each image's bound. */
export function requestTokenBound(
  json: unknown,
  images: Uint8Array[] = [],
): number {
  return (
    Buffer.byteLength(JSON.stringify(json), 'utf8') +
    PROVIDER_FRAMING_TOKENS +
    images.reduce((sum, image) => sum + imageTokenBound(image), 0)
  )
}

/** The most input tokens one JPEG can bill, from its pixel size. */
export function imageTokenBound(jpeg: Uint8Array): number {
  const size = jpegSize(jpeg)
  if (!size) return UNREADABLE_IMAGE_TOKENS
  const patches =
    Math.ceil(size.width / PATCH_PIXELS) * Math.ceil(size.height / PATCH_PIXELS)
  return Math.max(TILE_SCHEME_CEILING, patches * PATCH_MULTIPLIER_BOUND)
}

/** A JPEG's pixel size from its start-of-frame segment, or null when the bytes are not a JPEG. */
export function jpegSize(
  bytes: Uint8Array,
): { width: number; height: number } | null {
  if (bytes.length < 4 || bytes[0] !== 0xff || bytes[1] !== 0xd8) return null
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  // Segments follow the start-of-image marker: FF <marker> <2-byte length> <payload>.
  let at = 2
  while (at + 9 <= bytes.length && bytes[at] === 0xff) {
    if (FRAME_MARKERS.has(view.getUint8(at + 1))) {
      const height = view.getUint16(at + 5)
      const width = view.getUint16(at + 7)
      return width > 0 && height > 0 ? { width, height } : null
    }
    at += 2 + view.getUint16(at + 2)
  }
  return null
}
