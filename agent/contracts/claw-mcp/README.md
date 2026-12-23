# Claw MCP contract suite

The suite drives the production Rust server over MCP with a private BrowserOS
profile and deterministic fixtures. By default it exercises Playwright and
the named `neo.*` methods through the single `run` tool. The runner leaves
`CLAW_PLAYWRIGHT_RUN` unset for both the build and the default test process.

## Run the tests

From `agent`, set `BROWSEROS_BINARY` to the BrowserOS executable
and run the full suite or its smoke cases.

```bash
export BROWSEROS_BINARY='/Applications/BrowserOS neo.app/Contents/MacOS/BrowserOS neo'
bun run test:claw-mcp-contract
bun run test:claw-mcp-smoke
```

Choose one surface per invocation. Pull-request CI runs each surface as a
separate job whenever the MCP contracts are selected. The two desktop jobs
pair the same shop cases under names beginning with `parity:`. Each leg
checks its own synthetic cart, order list and write requests.

| Surface | Server and cases |
| --- | --- |
| `playwright` (default) | Desktop `run` and `neo.*`, including upgrades from saved catalog skills |
| `hosted` | `BROWSERCLAW_HOSTED_MODE=1` with the hosted browser catalog, including `setViewport`. Hosted agents use `taskName` and manage skills and human help themselves. |
| `catalog` | Desktop fallback with `CLAW_PLAYWRIGHT_RUN=0`, including `name_session` and catalog-dialect ultrafast skills |

An explicit `--surface` takes precedence over `CLAW_PLAYWRIGHT_RUN=0`, which
otherwise selects the desktop fallback. The hosted pass uses the server's
hosted defaults. Only the automatic grouping and working overlay cases opt in
to those features through a temporary `neo.toml`.

```bash
CLAW_PLAYWRIGHT_RUN=0 bun run test:claw-mcp-contract
bun run test:claw-mcp-contract --surface=playwright
bun run test:claw-mcp-contract --surface=hosted
bun run test:claw-mcp-smoke --surface=catalog
```

Without `BROWSEROS_BINARY`, the suite skips. Cases run sequentially. Cases
with different browser arguments, headless settings or hosted behaviour
files restart their private browser and server.

| Variable | Effect |
| --- | --- |
| `BROWSEROS_BINARY` | BrowserOS executable to test |
| `CLAW_MCP_SMOKE=1` | Run only cases marked as smoke. The smoke command sets this through `--smoke`. |
| `CLAW_MCP_ONLY=<text>` | Run cases whose names contain the text in the selected pass. |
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

Run the surface selection, skill seeding, synthetic shop, fixture server,
journal privacy and MCP client tests without a browser.

```bash
bun test contracts/claw-mcp/tests/{catalog-skills,fixture-server,journal-source,mcp-client,surface,ultrafast-shop,write-parity}.test.ts
```

## Check write safety without a browser

From `agent`, run the saved-flow comparison and the Pursue comparison
separately. Each prints the synthetic records at reply and after pending
writes settle. The Pursue comparison also reads the immutable
`fixtures/pursue-before.json` capture.

```bash
cargo test -p claw-server --lib saved_flow_parity -- --nocapture --test-threads=1
cargo test -p browseros-decide -p claw-server --lib --test write_safety -- --nocapture --test-threads=1 every_loop_guard shared_table_first_calls every_server_guard_and_shared_rerun catalog_pursue_without_proof
```

## Add a case

Add catalog cases to the relevant file under `tests/` and register them in
`tests/cases.ts`. The catalog case order matters. Keep the browser-kill case
last. The runner closes pages opened with `ctx.openPage` between cases.

Add Playwright cases under `tests/playwright/` and register them in
`tests/playwright/cases.ts`. Call `run` with Playwright code and assert the
observable result. The SDK starts fresh JavaScript for each call. To share
tabs across calls, create a task with `neo.createTask`, return its id, and
select it with `neo.task` on the next call. The runner enumerates the private
profile to close tabs, including those left behind by a failed script.

### Add a replacement for a retired tool

Update the action in `resources/skills/browserclaw/run-coverage.json` when its
`neo.*` method ships. Set the status to `host-method`, add a one-line
`example` and give it a `snippet` id. Use that id in
`tests/playwright/cases-coverage.ts` to set up the fixture and check the result.
The Playwright pass runs the example verbatim and checks that the method appears
in the tool description, instructions or guide. Cached callers see the same
example. Keep `apps/claw-server/tests/fixtures/desktop-actions.json` frozen
when the old tools go away.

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
   Only rollback checks switch back to the desktop catalog.

## Capture raw CDP fixtures

```bash
CLAW_MCP_CAPTURE_DIR="$PWD/crates/browseros-core/tests/data/captured" \
  bun run test:claw-mcp-smoke --surface=catalog
```
