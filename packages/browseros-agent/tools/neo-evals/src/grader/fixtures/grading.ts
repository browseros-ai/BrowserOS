/** Grades a made-up attempt end to end: a temporary run folder, the fixture release, a scripted judge. */

import { afterEach, beforeEach } from 'bun:test'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import type { UserMessage } from '@earendil-works/pi-ai'
import type { FauxResponseStep } from '@earendil-works/pi-ai/providers/faux'
import type { Release } from '../../odysseys'
import type { JudgeSettings, Verdict } from '../../types'
import { type GradeInput, gradeAgainst } from '../grade'
import { type AttemptFiles, writeAttempt } from './attempt'
import { ALL_MET, JUDGE, scriptedJudge, submits } from './judge'
import { FIXTURE_TASK, fixtureRelease } from './release'

export interface Scenario {
  /** Null leaves the task folder as it is. */
  readonly files?: AttemptFiles | null
  /** The judge's replies. By default it finds every item met. */
  readonly judge?: FauxResponseStep[]
  readonly settings?: Partial<JudgeSettings>
  /** The budget refuses the judge from this call on. */
  readonly allowedCalls?: number
  /** In place of the bench's own: a staging folder, or a budget that several gradings share. */
  readonly input?: Partial<GradeInput>
}

export interface GradingBench {
  /** Holds `run/<task>/` and `run/.sealed/<task>/`. New for every test. */
  root: string
  attemptDir: string
  sealedDir: string
  grade(scenario?: Scenario): Promise<{ verdict: Verdict; calls: number }>
}

/** Call it once at the top of a test file. */
export function useGradingBench(): GradingBench {
  let release: Release
  const bench: GradingBench = {
    root: '',
    attemptDir: '',
    sealedDir: '',
    async grade({
      files,
      judge = [submits(ALL_MET)],
      settings = {},
      allowedCalls,
      input = {},
    } = {}) {
      if (files !== null) await writeAttempt(bench.attemptDir, files)
      const scripted = scriptedJudge(judge, { allowedCalls })
      const verdict = await gradeAgainst(release, {
        taskId: FIXTURE_TASK,
        attemptDir: bench.attemptDir,
        sealedDir: bench.sealedDir,
        budget: scripted.budget,
        judge: { ...JUDGE, ...settings },
        ...input,
      })
      return { verdict, calls: scripted.calls() }
    },
  }
  beforeEach(async () => {
    bench.root = await mkdtemp(join(tmpdir(), 'neo-evals-grade-'))
    bench.attemptDir = join(bench.root, 'run', FIXTURE_TASK)
    bench.sealedDir = join(bench.root, 'run', '.sealed', FIXTURE_TASK)
    release = await fixtureRelease(bench.root)
  })
  afterEach(async () => {
    await rm(bench.root, { recursive: true, force: true })
  })
  return bench
}

/** A judge reply that also keeps what the provider was sent. */
export function capture(answer = submits(ALL_MET)) {
  let content: Exclude<UserMessage['content'], string> = []
  const respond: FauxResponseStep = (context) => {
    const user = context.messages.find(({ role }) => role === 'user')
    content = user?.content as typeof content
    return answer
  }
  return {
    respond,
    text: () =>
      content.map((part) => (part.type === 'text' ? part.text : '')).join('\n'),
    images: () =>
      content.flatMap((part) =>
        part.type === 'image' ? [Buffer.from(part.data, 'base64')] : [],
      ),
  }
}
