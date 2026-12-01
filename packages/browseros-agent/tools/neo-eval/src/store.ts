/**
 * The one writer of results. Everything lands under `<cache>/runs/<spec>/<batch>/`, outside git:
 *
 *   manifest.json  report.md  summary.json          the batch (one CLI invocation)
 *   attempts/<task>-jev-<arm>-r<rep>/
 *     manifest.json      what ran: image commit and digest, run-tool hash, settings, model, prompts
 *     transcript.json    the model's exact items, turn by turn
 *     steps.jsonl        each `run`: code, reply as shown, Neo run id, status
 *     runs/              Neo's own run records (host API), one per step
 *     screenshots/       Neo's per-operation JPEGs
 *     neo/               neo.log, egress.jsonl, hosts.json, trace.db
 *     result.json        end reason, verdict summary, metrics
 *     sealed/  (0700)    the answer key and the judge's full request and verdict
 *
 * Every text file passes through the scrubber on its way to disk; binary files (screenshots, the
 * trace store) are checked byte for byte by `Scrubber.scan` before the batch is reported.
 */

import { chmod, mkdir, writeFile } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { cacheRoot } from './paths'
import type { Scrubber } from './scrub'

export class Store {
  private constructor(
    readonly dir: string,
    private readonly scrubber: Scrubber,
  ) {}

  static async create(
    specName: string,
    scrubber: Scrubber,
    now = new Date(),
  ): Promise<Store> {
    const stamp = now
      .toISOString()
      .replace(/[-:]/g, '')
      .replace(/\.\d+Z$/, 'Z')
      .replace('T', '-')
    const dir = join(
      cacheRoot(),
      'runs',
      specName,
      `${stamp}-${crypto.randomUUID().slice(0, 4)}`,
    )
    await mkdir(dir, { recursive: true, mode: 0o700 })
    return new Store(dir, scrubber)
  }

  /** A sub-store rooted at `rel` (an attempt's folder), sharing the scrubber. */
  async child(rel: string): Promise<Store> {
    const dir = join(this.dir, rel)
    await mkdir(dir, { recursive: true, mode: 0o700 })
    return new Store(dir, this.scrubber)
  }

  path(rel: string): string {
    return join(this.dir, rel)
  }

  async text(rel: string, text: string): Promise<string> {
    const path = this.path(rel)
    await mkdir(dirname(path), { recursive: true })
    await writeFile(path, this.scrubber.scrub(text))
    return path
  }

  async json(rel: string, value: unknown): Promise<string> {
    return this.text(rel, `${JSON.stringify(value, null, 2)}\n`)
  }

  async jsonl(rel: string, values: unknown[]): Promise<string> {
    return this.text(
      rel,
      values.map((value) => JSON.stringify(value)).join('\n') +
        (values.length ? '\n' : ''),
    )
  }

  async bytes(rel: string, data: Uint8Array): Promise<string> {
    const path = this.path(rel)
    await mkdir(dirname(path), { recursive: true })
    await writeFile(path, data)
    return path
  }

  /** The attempt's sealed folder: the answer key and grader files, readable by this user only. */
  async sealedDir(): Promise<string> {
    const dir = this.path('sealed')
    await mkdir(dir, { recursive: true, mode: 0o700 })
    await chmod(dir, 0o700)
    return dir
  }
}
