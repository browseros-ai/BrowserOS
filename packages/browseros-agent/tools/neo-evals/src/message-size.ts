/**
 * The most input tokens one message can be billed as, whatever the model's tokenizer.
 *
 *   text     a token covers at least one byte, so the UTF-8 size is a bound
 *   images   OpenAI covers an image with 32-pixel patches and bills each patch
 *
 * The text is measured on the message's JSON. That holds all the provider sends of it: words, tool
 * definitions, tool-call arguments, encrypted reasoning. It also holds names, ids and usage the model
 * never reads, and those outweigh the few tokens a provider puts around each message.
 */

import type { ImageContent, Message } from '@earendil-works/pi-ai'

export interface MeasuredMessage {
  /** The whole message, image data included: the same JSON is the same message. */
  readonly json: string
  readonly maxTokens: number
}

export function measure(message: Message): MeasuredMessage {
  const json = JSON.stringify(message)
  const parts: readonly { type: string }[] = Array.isArray(message.content)
    ? message.content
    : []
  const images = parts.filter(
    (part): part is ImageContent => part.type === 'image',
  )
  let maxTokens = Buffer.byteLength(json)
  for (const { data } of images) {
    // Base64 needs no escapes, so its length is its size in the JSON.
    maxTokens += maxImageTokens(Buffer.from(data, 'base64')) - data.length
  }
  return { json, maxTokens }
}

/**
 * From https://developers.openai.com/api/docs/guides/images-vision. `detail` can only shrink an image, and
 * one of more than 30,000 patches is rejected. The GPT-5.4 and later models listed there bill a patch as
 * 1.2 tokens, the dearest model as 2.46. The newest models are not listed yet, so this assumes the dearest.
 *
 * Older models, such as GPT-4o, bill 512-pixel tiles instead, which can come to more. They take no input
 * longer than their catalog window, and the budget never holds for less than a full one.
 */
const PATCH_PIXELS = 32
const MAX_PATCHES = 30_000
const TOKENS_PER_PATCH = 2.5

function maxImageTokens(file: Buffer): number {
  const { width, height } = jpegSize(file)
  const patches =
    Math.ceil(width / PATCH_PIXELS) * Math.ceil(height / PATCH_PIXELS)
  // None: not a JPEG, so its size is not known. Neo's screenshots are all JPEGs.
  return Math.min(patches || MAX_PATCHES, MAX_PATCHES) * TOKENS_PER_PATCH
}

/** The size in a JPEG's frame header; 0 by 0 when there is none. */
function jpegSize(file: Buffer): { width: number; height: number } {
  const unknown = { width: 0, height: 0 }
  if (file[0] !== 0xff || file[1] !== 0xd8) return unknown
  // Segments follow the two start bytes: a two-byte marker, a two-byte length, the content.
  let at = 2
  while (at + 9 <= file.length && file[at] === 0xff) {
    const marker = file.readUInt8(at + 1)
    // C0 to CF are the frame headers, but for three markers that mean something else.
    if ((marker & 0xf0) === 0xc0 && ![0xc4, 0xc8, 0xcc].includes(marker))
      return {
        height: file.readUInt16BE(at + 5),
        width: file.readUInt16BE(at + 7),
      }
    at += 2 + file.readUInt16BE(at + 2)
  }
  return unknown
}
