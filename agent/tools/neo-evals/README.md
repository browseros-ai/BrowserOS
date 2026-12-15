# neo-evals

A local eval runner, never shipped. It runs Odysseys v2 web tasks one at a time. Each task gets a
fresh Docker Neo container and a pi-durable agent whose only tool is `neo_run`. The runner saves the
evidence and removes Neo. Only then does a private grader score the task: a leak check, then an LLM
judge.

## Requirements

- **Bun 1.4.2 or newer.** pi-durable's storage uses `node:sqlite`, which older Bun lacks. The CLI
  checks the version before it loads anything else. If your default `bun` is older, run the repo's
  pinned one: `bunx bun@1.4.2 src/cli.ts <command>`.
- `OPENAI_API_KEY` for `run` and `grade`. Docker for `run` and `cleanup`.

## Commands

From `tools/neo-evals`: `bun src/cli.ts <command>` (or `bun run start <command>`).

| Command | What it does |
|---|---|
| `run` | Runs the tasks, grades each one after its Neo is removed, writes `scores.csv` |
| `grade <run-dir>` | Re-grades a run from its files and rewrites `scores.csv`. No Docker, no agent. A new invocation gets a new spend cap. All or nothing: a failed re-grade leaves the earlier results exactly as they were. One at a time: a run folder that a `run` or another `grade` is using is refused |
| `cleanup` | Removes Docker objects a crashed run left behind, found by this tool's label only |

`run` flags (defaults from `DEFAULTS` in `src/types.ts`):

| Flag | Default |
|---|---|
| `--tasks a,b` | the ten approved tasks, in order |
| `--max-usd N` | 50: hard cap for the whole invocation, agent and judge together |
| `--model ID` | `gpt-6.2-sol` |
| `--effort E` | `medium` |
| `--judge-model ID` | `gpt-6.2-sol` |
| `--judge-effort E` | `xhigh` |
| `--judge-passes N` | 1 |
| `--max-turns N` | 100 per task |
| `--max-minutes N` | 90 per task |
| `--jev on\|off` | off; `on` is refused for now (see Jev below) |
| `--image TAG` | the Neo image built from this checkout |

`grade` takes `--judge-model`, `--judge-effort`, `--judge-passes` (default: the judge the run
recorded) and `--max-usd`.

**Re-grading.** `grade` replaces the run's results whole or not at all. It stops at the first task
it cannot re-grade: one whose `attempt.json` is there but cannot be read, whose judge call the cap
refused or that failed, or whose grading threw. A status the attempt itself decided, such as a leak,
a missing `attempt.json` or missing logs, is not a failure. A failed re-grade publishes nothing. It
prints which task failed and why, exits 1, and leaves every `verdict.json`, `.sealed/` and
`scores.csv` byte for byte as they were. When a grading threw or a judge call failed, the re-grade's
`.regrade-*` folder holds the only copy of what went wrong (the sealed error, or what the judge was
asked and sent back), so it is kept and named. So is one where the cap refused a judge pass after an
earlier pass of that task came back: it holds the only copy of that paid reply. Once every task is
re-graded, the new verdicts, sealed folder and `scores.csv` move in together. If one move fails, the
moves already made are undone, newest first. If even the undo fails, the log names the `.regrade-*`
folder that holds every file not in place, the earlier ones under `backup/`.

**One process per run folder.** A `run` holds its folder's `.lock` until it ends, and `grade` takes
it before it reads anything. A `grade` on a folder that another `run` or `grade` is using is refused
before any paid call: it names that process and exits 2. A lock whose process is gone, such as one a
killed run left, is refused the same way, never taken over: two processes taking over one stale lock
at once could both end up owning the folder. The message names the file and the command and PID that
left it. If no `run` or `grade` is using the folder, remove the file and try again.

**Preflight.** Before any Neo starts and before any paid call, `run` checks the API key, both
models, Docker, the image and every task; `grade` checks the key and the judge. The key must be an
OpenAI API key, which starts with `sk-` (see Spend cap). Each model must be
in pi-ai's catalog, have a price there, support the chosen effort, and have an output cap
(`maxOutputTokens`) from 1 to the catalog's `maxTokens`. Otherwise the CLI names the model and the
reason and stops. It never swaps in another model or guesses a price.

**Spend cap.** `--max-usd` caps the whole invocation: agent, judge and compaction calls together.
Before each call, the budget holds the most that call can cost, measured from the request as it
goes out: its input, system prompt and tool list included (a full context window when that is more),
its output limit, and the dearest price it can reach. A call that could break the cap is never sent.
Neither is one whose body a pi-ai hook changed after its hold, one that sets `samplingParams`, or an
OpenAI one without the output limit that was held for: each is refused at $0 and stops the run like
any other refusal. pi-ai drops that limit for a key that does not start with `sk-`, so
`OPENAI_API_KEY` must be an API key, not a ChatGPT sign-in token. Every call pins OpenAI's standard
service tier, and a reply that names no tier is priced at it. At the default models a short agent
call holds about $0.84 and a short judge call about $1.32; an agent turn near compaction holds about
$1.69, and a long task's judge call about $3.5. So a canary's `--max-usd` must leave about $3.5 for
judging. A call then settles at what it was billed. A request OpenAI refuses with a 4xx costs $0; a
5xx, a broken connection or stream, or a reply without usage is charged its whole hold.

**Jev is refused for now.** With `--jev on`, Neo's helpers call Jev
(`https://api.typesafe.ai/v1/systemone`) on the mounted key. That spend never passes through the
runner, so the cap cannot hold it, and preflight refuses `--jev on`. The pinned Neo has no limit on
Jev's calls, tokens or dollars. It learns a request's cost only afterwards, from `usage.input_tokens`
in the reply and the `jev calls= tokens= ms=` note on the operation. No dollar price for Jev exists
in Neo or in pi-ai's catalog. An estimate made after the spend, such as max(calls × $0.0002, input
tokens × $0.05 per million), cannot refuse a request before it is billed.

The smallest way to cap Jev uses a seam Neo already has. Neo reads Jev's endpoint from
`NEO_JEV_URL`. The runner can serve that endpoint on loopback and hold each request's worst case
from the same budget before it forwards the request. It then settles at the reported input tokens,
and answers a refused hold with an HTTP error. That needs Jev's price per input token. The plumbing
for `--jev on` stays for that change.

**Stopping.** A spend-cap refusal or Ctrl-C lets the current task remove its Neo (and finish its
grading), then stops the run. Tasks not started get a `not_run` row. A second Ctrl-C does not skip
the teardown. A Neo that could not be removed also stops the run: run `cleanup`, then run that task
again. Ctrl-C during `grade` lets the current task's grading finish, then drops the re-grade and
keeps the earlier results. Exit codes: 0, every task scored or leaked; 1, some task incomplete or
not run, or a re-grade that failed; 2, a usage error, a preflight refusal or a locked run folder;
130, stopped by Ctrl-C.

## Judge

The agent and the judge are the same model, `gpt-6.2-sol`, by the owner's choice: the agent at
`medium`, the judge at `xhigh`, one pass. The benchmark's own recipe judges with `gpt-5.6-luna`, so
these scores do not compare one-to-one with published ones. `verdict.json` records the judge model.

## Output

Runs live outside the repo: `$NEO_EVALS_HOME/runs/<stamp>/` (default `~/.cache/neo-evals`).

```
runs/<stamp>/
  run.json              # the selected tasks and the run settings; grade rebuilds every row from it
  scores.csv            # task_id,title,model,final_score,item_credit,zeroed,minutes,status
  .sealed/<task>/       # 0700, grader only: rubric.json, judge-request.json, judge-verdict.json,
                        #   and grade-error.txt when grading threw (verdict.json names only its class)
  .lock                 # while a run or grade uses the folder: that process's PID
  .regrade-*/           # a re-grade in progress; removed once published, dropped or undone. Kept,
                        #   and named in the log, when a grading threw, a judge call failed, the
                        #   cap refused a judge pass after one came back, or an undo failed
  <task>/
    instruction.md      # the task's instruction and start URL
    attempt.json        # how the attempt ended, written after Neo is removed, always
    trajectory.sqlite   # pi-durable's own journal, kept for debugging; nothing reads it later
    trajectory.jsonl    # one line per neo_run call
    replies.jsonl       # one line per model reply, also one cut off or broken off; for the leak check
    neo-runs.jsonl      # one line per Neo run: pages, screenshots, downloads, Neo's record
    answer.md           # the model's final reply
    screenshots/  downloads/
    verdict.json        # status, score, item ids and statuses, leak check, cost, settings
```

`status` is `scored`, `scored:turn_limit`, `scored:time_limit`, `invalid_leak` (score 0, counts in
the mean), `incomplete:<reason>` (our side failed: no score, left out of the mean) or `not_run`.

## Proof ladder

| Step | What | Cost |
|---|---|---|
| 1 | `bun run test`: unit tests, scripted model and judge, no Docker | $0 |
| 2 | `bun run test:real-neo`: real Docker Neo, scripted model and judge. A normal task is scored; a seeded leak is `invalid_leak` with no judge call; container and volume are gone after each. Then the CLI's own `grade`, with a dummy key, under a cap that refuses its judge call before it is sent: it exits 1 and the run's results stay byte for byte | $0 |
| 3 | Canary: one real task, real model and judge; `--max-usd` leaves about $3.5 for the judge | paid |
| 4 | The ten | paid, under the cap |

Step 2 needs a built Neo image: this checkout's own, or another named with
`NEO_EVALS_IMAGE=<tag> bun run test:real-neo`. It serves its pages on this Mac's loopback, which the
container reaches as `host.docker.internal`, and grades two real task ids against the pinned
benchmark (a free git fetch the first time).

Steps 3 and 4 spend real money. Run them only with an explicit spend OK.
