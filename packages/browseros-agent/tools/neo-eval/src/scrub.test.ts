import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { readKeyFile, Scrubber } from './scrub'

// Planted fake secrets, shaped like the real ones; none is a working key.
const FAKE_OPENAI = `sk-proj-${'A1b2C3d4'.repeat(6)}`
const FAKE_JEV = `jev_dev_${'z9y8x7w6'.repeat(4)}`
const FAKE_TOKEN = 'f'.repeat(64)

let dir = ''

beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), 'neo-eval-scrub-'))
})

afterEach(async () => {
  await rm(dir, { recursive: true, force: true })
})

function scrubber(): Scrubber {
  const s = new Scrubber()
  s.register('openai-key', FAKE_OPENAI)
  s.register('jev-key', FAKE_JEV)
  s.register('host-token', FAKE_TOKEN)
  return s
}

describe('Scrubber.scrub', () => {
  test('replaces every registered secret, every time it appears', () => {
    const text = `Authorization: Bearer ${FAKE_OPENAI}\nkey=${FAKE_JEV} again ${FAKE_JEV}\ntoken ${FAKE_TOKEN}`
    const out = scrubber().scrub(text)
    expect(out).not.toContain(FAKE_OPENAI)
    expect(out).not.toContain(FAKE_JEV)
    expect(out).not.toContain(FAKE_TOKEN)
    expect(out).toContain('[REDACTED:openai-key]')
    expect(out.match(/\[REDACTED:jev-key\]/g)?.length).toBe(2)
  })

  test('redacts an unregistered OpenAI-shaped key too', () => {
    const stray = `sk-${'Q'.repeat(40)}`
    expect(new Scrubber().scrub(`oops ${stray} end`)).toBe(
      'oops [REDACTED:openai-key-shape] end',
    )
  })

  test('leaves ordinary text alone', () => {
    const text = 'Young adult literature revision 1234567 by an IP editor'
    expect(scrubber().scrub(text)).toBe(text)
  })

  test('refuses a secret too short to scrub safely', () => {
    expect(() => new Scrubber().register('short', 'abc123')).toThrow(
      /shorter than/,
    )
  })

  test('lists secret names, never values', () => {
    const names = scrubber().names()
    expect(names).toEqual(['openai-key', 'jev-key', 'host-token'])
    expect(JSON.stringify(names)).not.toContain(FAKE_JEV)
  })
})

describe('Scrubber.scan', () => {
  test('finds a planted secret in text and binary files, naming file and secret only', async () => {
    await mkdir(join(dir, 'neo'), { recursive: true })
    await writeFile(join(dir, 'clean.json'), '{"ok":true}\n')
    await writeFile(join(dir, 'neo', 'neo.log'), `line\nleaked ${FAKE_JEV}\n`)
    const binary = Buffer.concat([
      Buffer.from([0xff, 0xd8, 0x00]),
      Buffer.from(FAKE_OPENAI),
      Buffer.from([0x00, 0xd9]),
    ])
    await writeFile(join(dir, 'shot.jpg'), binary)
    const findings = await scrubber().scan(dir)
    expect(findings).toEqual(
      expect.arrayContaining([
        { file: join('neo', 'neo.log'), secret: 'jev-key' },
        { file: 'shot.jpg', secret: 'openai-key' },
      ]),
    )
    expect(findings).toHaveLength(2)
    expect(JSON.stringify(findings)).not.toContain(FAKE_JEV)
    expect(JSON.stringify(findings)).not.toContain(FAKE_OPENAI)
  })

  test('a scrubbed file scans clean', async () => {
    const s = scrubber()
    await writeFile(
      join(dir, 'transcript.json'),
      s.scrub(`{"error":"Bearer ${FAKE_OPENAI}"}`),
    )
    expect(await s.scan(dir)).toEqual([])
  })
})

describe('readKeyFile', () => {
  test('returns the trimmed value', async () => {
    const file = join(dir, 'key')
    await writeFile(file, `${FAKE_JEV}\n`, { mode: 0o600 })
    expect(await readKeyFile(file, 'Jev')).toBe(FAKE_JEV)
  })

  test('errors without echoing anything from the file', async () => {
    const file = join(dir, 'empty')
    await writeFile(file, '  \n')
    await expect(readKeyFile(file, 'Jev')).rejects.toThrow(/empty/)
    await expect(readKeyFile(join(dir, 'missing'), 'OpenAI')).rejects.toThrow(
      /OpenAI/,
    )
  })
})
