# Claw MCP contract suite

The suite drives the production Rust server over MCP with a private BrowserOS
profile and deterministic fixtures. It tests the desktop server's single
`run` tool, including Playwright, the named `neo.*` methods and upgrades
from saved catalog skills.

## Run the tests

From `agent`, set `BROWSEROS_BINARY` to the BrowserOS executable
and run the full suite or its smoke cases.

```bash
export BROWSEROS_BINARY='/Applications/BrowserOS neo.app/Contents/MacOS/BrowserOS neo'
bun run test:claw-mcp-contract
bun run test:claw-mcp-smoke
```

The Tests workflow defers `claw-mcp` on pull requests. It runs the desktop suite
on pushes to `main` that change `agent/**` or `.github/workflows/test.yml`, and
on [manual runs](../../../CONTRIBUTING.md#validate-risky-changes-before-merge).
Cases named `parity:` check delayed and rejected writes against the synthetic
shop's cart, order list and write requests.

Without `BROWSEROS_BINARY`, the suite skips. Cases run sequentially. Changing
browser arguments or headless settings restarts the private browser and server.

| Variable | Effect |
| --- | --- |
| `BROWSEROS_BINARY` | BrowserOS executable to test |
| `CLAW_MCP_SMOKE=1` | Run only cases marked as smoke. The smoke command sets this through `--smoke`. |
| `CLAW_MCP_ONLY=<text>` | Run cases whose names contain the text. |
| `BROWSEROS_JUNIT_PATH` | Write the JUnit report to this path. |
| `BROWSEROS_TEST_HEADLESS=false` | Run headed. |
| `BROWSEROS_TEST_EXTRA_ARGS` | Add browser process arguments. |
| `BROWSEROS_TEST_DEBUG=true` | Stream browser output. |
| `CLAW_MCP_DECISIONS_PORT=<port>` | Direct Pursue shop and input cases to an existing HTTP decisions worker on `127.0.0.1` (port 1–65535). Leave unset to use the scripted worker. |
| `CLAW_MCP_CAPTURE_DIR=<dir>` | Refresh raw CDP capture fixtures. |

For a manual shop replay, select `CLAW_MCP_ONLY=pursue` and set
`CLAW_MCP_DECISIONS_PORT` to the port of a test worker that accepts
`POST /v1/jev/systemone`. Supply only the port number. The suite never
starts or stops an external worker. Its responses can change the result.
The busy, takeover and cancellation probes always use their own scripted
worker because they pause and resume requests.

On Linux, the repeated screenshot case runs headed. The CI browser wrapper
starts Xvfb for it.

Run the launcher, skill seeding, synthetic shop, fixture server,
journal privacy and MCP client tests without a browser.

```bash
bun test contracts/claw-mcp/tests/{catalog-skills,fixture-server,journal-source,mcp-client,playwright-shop-flows,pursue-shop,run,ultrafast-shop,write-parity}.test.ts
```

## Check write safety without a browser

From `agent`, run the saved-flow and Pursue checks separately. Each prints
the synthetic records at reply and after pending writes settle. The Pursue
check also reads the immutable `fixtures/pursue-before.json` capture.

```bash
cargo test -p claw-server --lib playwright_saved_flow_parity -- --nocapture --test-threads=1
cargo test -p browseros-decide -p claw-server --lib --test write_safety -- --nocapture --test-threads=1 every_loop_guard shared_table_first_calls every_server_guard_and_shared_rerun
```

## Add a case

Add Playwright cases under `tests/playwright/` and register them in
`tests/playwright/cases.ts`. Call `run` with Playwright code and assert the
observable result. The SDK starts fresh JavaScript for each call. To share
tabs across calls, create a task with `neo.createTask`, return its id, and
select it with `neo.task` on the next call. The runner enumerates the private
profile to close tabs, including those left behind by a failed script.

### Test something that needs the plan

The production executable trusts no licence a test can sign, so a case can only
see it without the plan. Start the private server with `startPursueServer`
instead: it begins on a signed test plan, and `/api/v1/plan/key` routes end and
restart it. Its worker is the loopback port you pass. `connector-relay.ts`
answers connector calls there.

### Add a replacement for a retired tool

Update the action in `resources/skills/browserclaw/run-coverage.json` when its
`neo.*` method ships. Set the status to `host-method`, add a one-line
`example` and give it a `snippet` id. Use that id in
`tests/playwright/cases-coverage.ts` to set up the fixture and check the result.
The suite runs the example verbatim and checks that the method appears
in the tool description, instructions or guide. Cached callers see the same
example. Keep `apps/claw-server/tests/fixtures/desktop-actions.json` frozen.

## Seed a catalog-era skill

The Playwright upgrade cases use the documents in [fixtures/catalog-skills](fixtures/catalog-skills)
and the helpers in [catalog-skills.ts](tests/playwright/catalog-skills.ts).
A standalone `SKILL.md` is invisible to the server without its database row.

1. Start the current desktop server with a fresh temporary `BROWSERCLAW_DIR`.
   Use `seedCatalogSkill` to POST the name and description to `/api/v1/skills`.
   This creates the `skills` row and `skills/neo-<slug>/SKILL.md`. PUT the
   fixture as the raw `body` at `/api/v1/skills/neo-<slug>` to preserve the old
   instructions without a Playwright marker.
2. For the book flow, stop the server before calling `installCatalogFlow`.
   It substitutes the loopback library origin in `flow.md`, writes the file
   beside `SKILL.md` and inserts the matching verified `skill_flows` row in
   `browserclaw.sqlite`. The old file omits `dialect`. The row carries no
   write approval.
3. Restart on the same directory with the case's ultrafast setting. Startup
   reads the flow row to refresh the instructions. The upgrade case checks
   that the old file survives until a Playwright replacement verifies.

## Capture raw CDP fixtures

```bash
CLAW_MCP_CAPTURE_DIR="$PWD/crates/browseros-core/tests/data/captured" \
  bun run test:claw-mcp-smoke
```
