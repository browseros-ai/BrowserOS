# neo-eval

Runs a benchmark task against a throwaway Neo in Docker. A model drives Neo's `run` tool and the
benchmark's own judge grades the result. The harness saves the transcript, traces, screenshots,
the verdict and the cost, and prints a short report. Jev helpers can be on or off for each attempt.

This first slice has one benchmark (Odysseys v2) and runs one attempt at a time. The model comes
from the spec and goes through the OpenAI Responses API. GPT-5.6 Luna is the default; GPT-6.2 Astra
and GPT-6 Luna are available with `--model`.

## Run it

From `packages/browseros-agent`:

```sh
bun run eval:neo:build      # build the Neo image from the spec's source ref (once per commit)
bun run eval:claw:probe     # the $0 probe: launch, block check, one run, trace fetch, teardown
bun run eval:claw:watch:new --openai-key-file <file>   # the pilot spec, each step printed live
bun run eval:claw:new --openai-key-file <file>         # the same, report only
```

Flags (on `run`): `--model <name>` (an entry of the spec's `models`), `--tasks a,b`,
`--jev on|off|on,off`, `--reps N`, `--budget-usd N`, `--max-runs N`, `--spec <yaml>`,
`--ledger <file>`, `--jev-key-file <file>`. Other commands:
`bun tools/neo-eval/src/cli.ts <smoke|report <batch>|scan <dir>|ledger>`.

- **OpenAI key.** Read at run time from `--openai-key-file` (or the file named by
  `NEO_EVAL_OPENAI_KEY_FILE`). Only the OpenAI client gets it.
- **Jev key.** Read from `--jev-key-file`, `NEO_EVAL_JEV_KEY_FILE`, or the dev kit's
  `~/.config/neo-jev/jev-api-key`. It is mounted read-only into Jev-on containers only.
- **Scrubbing.** Every saved file is scrubbed of both keys and the Neo host token, then scanned
  for them byte by byte.

## The spec

`evals/odysseys2-pilot.yaml` holds the plan:

- tasks (a list) and Jev arms, plus reps
- `model`, which names one of `models`; each entry has its reasoning setting, prices and expected cost per attempt
- budgets
- the Neo source ref and the pinned egress image
- the benchmark's pinned commit, judge model and judge-prompt hash

Change the list to run more tasks. Change `model`, or pass `--model`, to switch models.

## Money and limits

- **Ledger.** `~/.cache/neo-eval/ledger.jsonl` records every OpenAI call made by every invocation.
  Invocations sharing it take turns through `ledger.jsonl.lock`, so two cannot spend the same
  balance.
- **Budget.** Before a call, the harness reserves the call's worst case. It refuses any call that
  would push spending past `budgets.usd`. After the call, it charges the cost from the API's own
  usage fields.
- **Worst case.** Every byte of the request counts as a token (OpenAI's tokenizers never use more),
  each screenshot is priced from its pixel size, and the whole output allowance is assumed spent.
  On the pilot runs this came to 3x the judge's billed input and 5-7x an agent turn's.
- **Run cap.** `budgets.maxRuns` caps how many full task runs ever start.
- **Wall time.** An attempt stops at `attemptMinutes`. The last `gradeReserveMinutes` of that time
  are kept for the judge.

## What isolates the Neo

Neo can browse the open web, but it must never reach this Mac or its networks. That includes the
owner's own BrowserOS Neo on ports 9010 and 9200.

```
 Neo container ── internal Docker network (no route out) ── gateway container ── internet
                                                              ├─ egress proxy :3128
                                                              └─ 127.0.0.1 forwards to Neo's ports
```

- **The proxy.** The browser and Jev send all traffic through the proxy. It resolves each name
  itself and checks the address it will dial. It refuses loopback, private, link-local, CGNAT and
  other reserved ranges, the Docker gateways and the host's address, `host.docker.internal` and
  other `.internal`/`.local` names, any port but 80 and 443, and the benchmark's own sites
  (odysseysbench.com, GitHub), since the rubrics are public there.
- **Logging.** Each attempt keeps `neo/egress.jsonl` (every decision) and `neo/hosts.json` (hosts
  reached and refused).
- **Block check.** Every launch runs this check before the model gets control. Neo's browser
  opens the owner's Neo ports, the gateways, the host's address, a private address and a decoy
  on this Mac, and each must come back as the proxy's refusal. curl inside the container, with
  the proxy bypassed, must fail. curl through the proxy must be refused for every inward name and
  address on port 80. The decoy must see no request. Anything else aborts the launch.
- **Clean-up.** Each instance's containers, networks and volume carry its own label, and only
  those are removed. Ctrl-C removes every instance this run made, one still starting included, and
  removal runs even when saving Neo's files fails.

## Files

Each batch goes to `~/.cache/neo-eval/runs/<spec>/<stamp>/`, outside Git. It holds `report.md`,
`summary.json`, a manifest (Neo commit and image digest, gateway image, run-tool hash), and one
folder per attempt. Each attempt folder holds:

- `transcript.json`, `steps.jsonl` and `turns.jsonl`
- `runs/` (Neo's run records with every operation) and `screenshots/`
- `neo/` (Neo's log, `trace.db`, the egress log and the block check)
- `evidence.json` and `metrics` (inside `result.json`)
- `sealed/` (the rubric and the judge's verdict)

The model loop never reads `sealed/`. After each attempt, the transcript is checked for rubric
text.

## Code

| Path | Role |
|---|---|
| `src/cli.ts`, `src/run-eval.ts` | commands; plans a batch and runs attempts in order |
| `src/attempt.ts`, `src/loop.ts`, `src/evidence.ts` | one attempt: launch, model loop, evidence, grade, teardown |
| `src/benchmarks/` | the benchmark boundary (`benchmark.ts`), Odysseys v2, and the probe |
| `src/neo/` | Docker launch and teardown, block check, Jev arm switch, MCP and host API clients, image builds |
| `src/egress/` | the proxy and its policy (runs inside the gateway container) |
| `src/models/` | the OpenAI Responses client and the scripted client the probe uses |
| `src/ledger.ts`, `src/pricing.ts` | spending cap and cost |
| `src/scrub.ts`, `src/store.ts`, `src/report.ts`, `src/metrics.ts` | scrubbing, files, report, metrics |

## Not in this slice

These are not built yet:

- the REAL adapter (the benchmark boundary is ready for it)
- serving small models
- a context policy (replies are only cut in the middle above a size cap)
- running several instances at once
- re-running when the Neo source changes
- an offline comparer across batches
