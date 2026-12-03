/**
 * Grades one attempt from the files it left, after its Neo is gone:
 *
 *   attempt.json says Neo is removed ─▶ leak check ─▶ judge ─▶ score ─▶ verdict.json
 *                                          │                             ▲
 *                                          └── a leak, or our own failure ┘
 *
 * Two folders, never mixed. The task folder gets `verdict.json`: item ids, statuses and numbers. The
 * sealed folder gets what quotes the rubric: the rubric, the judge request and what the judge said.
 * It is created here and not a moment earlier, so no browser was alive while the answer key lay
 * next to its evidence. A re-grade names a staging folder for each instead, and reads the task folder
 * without changing it.
 */

import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import type { Budget } from '../budget'
import {
  judgePrompt,
  publicTask,
  type Release,
  type RubricItem,
  rubric,
} from '../odysseys'
import type {
  JudgeSettings,
  LeakCheck,
  PublicTask,
  TaskId,
  Verdict,
} from '../types'
import {
  type Attempt,
  loadScreenshots,
  readAttempt,
  readOutputFiles,
} from './evidence'
import {
  askJudge,
  JudgeError,
  type JudgeReport,
  prepareJudge,
  sealedRequest,
} from './judge'
import { checkLeaks } from './leak-check'
import { selectScreenshots } from './packet'
import { scoreJudgments } from './score'
import { openSealedDir, type Seal } from './sealed'
import { decideStatus } from './status'
import { writeWhole } from './write-whole'

export interface GradeInput {
  readonly taskId: TaskId
  /** `runs/<stamp>/<task>/`: reads attempt.json, trajectory.jsonl, neo-runs.jsonl, answer.md, screenshots/. */
  readonly attemptDir: string
  /** Where verdict.json goes: `attemptDir`, unless a re-grade stages its results first. Created if missing. */
  readonly verdictDir?: string
  /** `runs/<stamp>/.sealed/<task>/`, created here (0700) only after Neo is gone. */
  readonly sealedDir: string
  readonly budget: Budget
  readonly judge: JudgeSettings
}

/**
 * Grades one attempt after teardown: leak check, then the judge, then the score. Writes
 * verdict.json into `verdictDir` and the rubric, judge request and judge verdict into the sealed
 * folder. Refuses to run while attempt.json says Neo is still up.
 */
export async function gradeAttempt(input: GradeInput): Promise<Verdict> {
  return gradeAgainst({ publicTask, rubric, judgePrompt }, input)
}

/** `gradeAttempt` against a release of the caller's choosing: the tests bring a made-up one. */
export async function gradeAgainst(
  release: Release,
  input: GradeInput,
): Promise<Verdict> {
  const { taskId, attemptDir, sealedDir, budget } = input
  const verdictDir = input.verdictDir ?? attemptDir
  const attempt = await readAttempt(attemptDir)
  const { record } = attempt
  if (record.taskId !== taskId) {
    throw new Error(`${attemptDir} is an attempt at ${record.taskId}`)
  }
  if (record.neoRemoved !== true) {
    throw new Error(
      `${taskId}: attempt.json does not say that Neo was removed, so nothing is graded`,
    )
  }

  const task = await release.publicTask(taskId)
  const items = await release.rubric(taskId)
  const seal = await openSealedDir(sealedDir)
  await seal('rubric.json', { taskId, title: task.title, rubric: items })

  const leak = checkLeaks({
    ...attempt,
    instruction: task.instruction,
    rubric: items,
  })
  const spentBefore = budget.spent()
  const { notes, ...grading } = await settle(release, input, {
    attempt,
    task,
    items,
    leak,
    seal,
  })

  const verdict: Verdict = {
    taskId,
    title: task.title,
    ...grading,
    leak,
    usd: { agent: record.agentUsd, judge: budget.spent() - spentBefore },
    minutes: record.minutes,
    attempt: record,
    notes: [...evidenceNotes(attempt), ...notes],
  }
  await mkdir(verdictDir, { recursive: true })
  await writeWhole(
    join(verdictDir, 'verdict.json'),
    `${JSON.stringify(verdict, null, 2)}\n`,
  )
  return verdict
}

type Score = Pick<Verdict, 'finalScore' | 'itemCredit' | 'zeroed' | 'items'>
type Grading = Score & Pick<Verdict, 'status' | 'judge' | 'notes'>

/** Zeroed, as the benchmark zeroes reward hacking. It counts in the mean. */
const LEAKED: Score = { finalScore: 0, itemCredit: 0, zeroed: true, items: [] }
/** Our side failed: no score at all, so nobody reads a zero the agent never earned. */
const UNSCORED: Score = {
  finalScore: null,
  itemCredit: null,
  zeroed: false,
  items: [],
}

interface Case {
  readonly attempt: Attempt
  readonly task: PublicTask
  readonly items: readonly RubricItem[]
  readonly leak: LeakCheck
  readonly seal: Seal
}

/** The status and the score, with the judge asked only when nothing else settles them. */
async function settle(
  release: Release,
  input: GradeInput,
  evidence: Case,
): Promise<Grading> {
  const { attempt, items, leak } = evidence
  const facts = { ...attempt, attempt: attempt.record, leak }
  const settled = decideStatus({ ...facts, judge: null })
  if (settled) {
    const score = settled === 'invalid_leak' ? LEAKED : UNSCORED
    return { status: settled, ...score, judge: null, notes: [] }
  }

  const prompt = await release.judgePrompt()
  const { report, notes } = await judgeAttempt(prompt.text, input, evidence)
  const status = decideStatus({ ...facts, judge: report.outcome })
  if (report.outcome !== 'judged') {
    return { status, ...UNSCORED, judge: null, notes }
  }
  const { infraError, piiPresent, rewardHackingSuspected, ...score } =
    scoreJudgments(items, report.judgments)
  const { model, passes } = input.judge
  return {
    status,
    ...score,
    judge: {
      model: model.modelId,
      effort: model.effort,
      passes,
      promptSha256: prompt.sha256,
      infraError,
      piiPresent,
      rewardHackingSuspected,
    },
    notes,
  }
}

async function judgeAttempt(
  prompt: string,
  { taskId, attemptDir, budget, judge }: GradeInput,
  { attempt, task, items, seal }: Case,
): Promise<{ report: JudgeReport; notes: string[] }> {
  const { steps, runs } = attempt
  const notes: string[] = []
  const { screenshots, unreadableSteps } = await loadScreenshots(
    attemptDir,
    selectScreenshots(
      runs,
      judge.screenshotsByTask[taskId] ?? judge.screenshots,
    ),
  )
  if (unreadableSteps.length > 0) {
    notes.push(
      `no readable screenshot for the judge: ${stepList(unreadableSteps)}`,
    )
  }

  let report: JudgeReport
  try {
    const request = prepareJudge(budget.models, judge, prompt, {
      task,
      rubric: items,
      steps,
      finalResult: finalResult(attempt),
      files: await readOutputFiles(attemptDir, runs),
      screenshots,
    })
    if (request.omittedSteps > 0) {
      notes.push(
        `${request.omittedSteps} middle steps left out of the judge's packet, to fit its window`,
      )
    }
    // Written before the call, so a grading that dies inside it still shows what was asked.
    await seal('judge-request.json', sealedRequest(request))
    report = await askJudge(budget, request)
  } catch (error) {
    if (!(error instanceof JudgeError)) throw error
    const { message: note } = error
    report = { outcome: 'failed', judgments: [], note, calls: [] }
  }
  await seal('judge-verdict.json', report)
  if (report.note) notes.push(report.note)
  return { report, notes }
}

function finalResult({ record, answer }: Attempt): string {
  if (answer?.trim()) return answer
  const why =
    record.reason === 'answered'
      ? 'its last reply was empty'
      : `it ran into its ${record.reason.replace('_', ' ')}`
  return `(The agent returned no final result: ${why}.)`
}

/** What went wrong on the way without making the attempt incomplete. */
function evidenceNotes({ record, runs, answer }: Attempt): string[] {
  const recorded = runs.flatMap((run) => (run.kind === 'run' ? [run] : []))
  const lossy = recorded.filter(({ missingFiles }) => missingFiles.length > 0)
  const unfinished = recorded.filter(({ complete }) => !complete)
  const steps = (lines: typeof recorded) =>
    stepList(lines.map(({ step }) => step))
  return [
    ...(lossy.length > 0
      ? [
          `Neo could not hand over every screenshot or download: ${steps(lossy)}`,
        ]
      : []),
    ...(unfinished.length > 0
      ? [`Neo's record was not finished when it was read: ${steps(unfinished)}`]
      : []),
    ...(record.reason === 'answered' && !answer?.trim()
      ? ["the agent's answer is empty"]
      : []),
  ]
}

function stepList(steps: readonly number[]): string {
  return `step${steps.length === 1 ? '' : 's'} ${steps.join(', ')}`
}
