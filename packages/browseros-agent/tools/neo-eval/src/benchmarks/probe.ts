/**
 * The $0 probe's benchmark: one task on a page the harness writes itself, so the probe needs no
 * network, no model and no judge. Its answer key is a fresh nonce: `seal()` keeps it, `prepare()`
 * writes it into the attempt's tab, the scripted model reads it back through a real `run`, and
 * `grade()` compares. A pass therefore proves the whole path (launch, task-scoped tab, one model
 * run, trace record, screenshots, teardown) without spending anything.
 */

import { mkdir, readFile, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import type { ScriptStep } from '../models/scripted'
import type {
  AttemptBrowser,
  Benchmark,
  Evidence,
  Goal,
  GradeContext,
  GradeVerdict,
} from './benchmark'

export const PROBE_TASK = 'probe-heading'

export class ProbeBenchmark implements Benchmark {
  readonly id = 'probe' as const
  readonly isolation = { kind: 'fresh-instance-per-task' } as const
  readonly provenance = { kind: 'built-in probe', task: PROBE_TASK }

  goal(taskId: string): Goal {
    if (taskId !== PROBE_TASK) throw new Error(`probe: unknown task ${taskId}`)
    return {
      taskId,
      instruction:
        'Read the heading of the page open in your tab and finish with it.',
      startUrl: 'about:blank',
    }
  }

  async seal(_taskId: string, sealedDir: string): Promise<void> {
    await mkdir(sealedDir, { recursive: true, mode: 0o700 })
    const nonce = `probe-${crypto.randomUUID()}`
    await writeFile(
      join(sealedDir, 'answer.json'),
      `${JSON.stringify({ nonce })}\n`,
      { mode: 0o600 },
    )
  }

  async prepare(
    browser: AttemptBrowser,
    _goal: Goal,
    sealedDir: string,
  ): Promise<{ ok: boolean; detail: string }> {
    const { nonce } = JSON.parse(
      await readFile(join(sealedDir, 'answer.json'), 'utf8'),
    ) as { nonce: string }
    const html = `<!doctype html><title>neo-eval probe</title><main><h1>${nonce}</h1><p>A page the harness wrote.</p></main>`
    const reply = await browser.harnessRun(
      'prepare',
      `await page.setContent(${JSON.stringify(html)}); return await page.title()`,
      30_000,
    )
    return {
      ok: reply.status === 'ok' && reply.text.includes('neo-eval probe'),
      detail: `${reply.status}: ${reply.text.slice(0, 200)}`,
    }
  }

  async collect(): Promise<Record<string, unknown>> {
    return {}
  }

  async leakProbes(): Promise<string[]> {
    // The probe's answer is on the page by design, so nothing is secret from the model.
    return []
  }

  async grade(evidence: Evidence, ctx: GradeContext): Promise<GradeVerdict> {
    const { nonce } = JSON.parse(
      await readFile(join(ctx.sealedDir, 'answer.json'), 'utf8'),
    ) as { nonce: string }
    const ok = evidence.finalAnswer?.trim() === nonce
    return {
      overall: ok ? 'PASS' : 'FAIL',
      score: ok ? 1 : 0,
      itemsMet: ok ? 1 : 0,
      itemsTotal: 1,
      zeroed: false,
      flags: {},
      grader: 'probe: exact nonce match',
      items: [{ id: 'nonce', status: ok ? 'met' : 'violated' }],
    }
  }
}

/**
 * The probe's fixed script: one `run` that reads the heading (and takes a screenshot, so the
 * screenshot path is exercised), then `finish` with what that run returned.
 */
export const PROBE_SCRIPT: ScriptStep[] = [
  () => ({
    name: 'run',
    args: {
      code: "const heading = await page.locator('h1').textContent(); await page.screenshot(); return { heading }",
      timeout: 30_000,
    },
  }),
  (lastResult) => {
    const match = /probe-[0-9a-f-]{36}/.exec(lastResult)
    return {
      name: 'finish',
      args: { answer: match?.[0] ?? '(no heading in the run reply)' },
    }
  },
]
