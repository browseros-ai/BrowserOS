"""Routing and validation contracts for the standalone Windows and Neo checks."""

import unittest
from pathlib import Path

import yaml


WORKFLOWS = Path(__file__).resolve().parents[3] / ".github" / "workflows"
FILES = {
    "smoke": "claw-server-windows.yml",
    "live": "neo-sdk-live.yml",
    "spec": "neo-spec.yml",
}


def matches_path(path: str, patterns: list[str]) -> bool:
    """These filters use literals and trailing /**. The last matching rule wins."""
    included = False
    for pattern in patterns:
        glob = pattern.removeprefix("!")
        if path == glob or (glob.endswith("/**") and path.startswith(glob[:-2])):
            included = not pattern.startswith("!")
    return included


class PlatformWorkflowTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.workflows = {
            name: yaml.safe_load((WORKFLOWS / file).read_text(encoding="utf-8"))
            for name, file in FILES.items()
        }
        # PyYAML reads an unquoted "on" as True.
        cls.events = {
            name: workflow.get("on", workflow.get(True)) for name, workflow in cls.workflows.items()
        }
        cls.jobs = {name: workflow["jobs"][name] for name, workflow in cls.workflows.items()}

    def test_only_main_push_and_manual_dispatch_even_for_workflow_edits(self):
        for name, events in self.events.items():
            with self.subTest(job=name):
                # Neither same-repo nor fork PRs get a runner, even via pull_request_target.
                self.assertEqual(set(events), {"push", "workflow_dispatch"})
                self.assertIsNone(events["workflow_dispatch"])
                self.assertEqual(set(events["push"]), {"branches", "paths"})
                self.assertEqual(events["push"]["branches"], ["main"])

    def test_main_push_paths(self):
        all_jobs = set(FILES)
        linux = {"live", "spec"}
        fixtures = {
            "agent/ci/claw-server-smoke.mjs": {"smoke"},
            "agent/apps/claw-server/src/main.rs": {"smoke"},
            "agent/resources/skills/browserclaw/SKILL.md": {"smoke"},
            "agent/crates/neo-sdk/neo-playwright/src/lib.rs": all_jobs,
            "agent/crates/browseros-core/src/lib.rs": all_jobs,
            "agent/crates/neo-sdk/neo-captcha/src/lib.rs": all_jobs,
            "agent/crates/neo-sdk/neo-captcha/testbed/index.html": {"smoke", "live"},
            "agent/Cargo.toml": all_jobs,
            "agent/Cargo.lock": all_jobs,
            "agent/package.json": linux,
            "agent/tools/browser-process.mjs": linux,
            "agent/tools/test-browser.mjs": linux,
            "agent/apps/server/package.json": set(),
            ".github/workflows/test.yml": set(),
            "README.md": set(),
        }
        for name, file in FILES.items():
            fixtures[f".github/workflows/{file}"] = {name}
        for path, expected in fixtures.items():
            with self.subTest(path=path):
                actual = {
                    name
                    for name, events in self.events.items()
                    if matches_path(path, events["push"]["paths"])
                }
                self.assertEqual(actual, expected)

    def test_successive_pushes_and_dispatch_have_no_shared_pending_slot(self):
        for name, workflow in self.workflows.items():
            with self.subTest(job=name):
                self.assertNotIn("concurrency", workflow)
                self.assertNotIn("concurrency", self.jobs[name])

    def test_read_only_checkout_of_event_revision(self):
        for name, workflow in self.workflows.items():
            with self.subTest(job=name):
                job = self.jobs[name]
                self.assertEqual(set(workflow["jobs"]), {name})
                self.assertEqual(workflow["permissions"], {"contents": "read"})
                self.assertNotIn("permissions", job)
                self.assertNotIn("secrets.", str(workflow))
                self.assertNotIn("pull_request", str(workflow))
                checkouts = [
                    step
                    for step in job["steps"]
                    if step.get("uses", "").startswith("actions/checkout@")
                ]
                self.assertEqual(len(checkouts), 1)
                options = {"persist-credentials": False} if name == "smoke" else {}
                self.assertEqual(checkouts[0].get("with", {}), options)

    def test_fork_pushes_and_dispatches_cannot_use_warp(self):
        for name in ("live", "spec"):
            with self.subTest(job=name):
                job = self.jobs[name]
                self.assertEqual(job["if"], "github.repository == 'browseros-ai/BrowserOS'")
                self.assertEqual(job["runs-on"], "warp-custom-browseros-ubuntu-2204-x64-16x")

    def test_failures_propagate(self):
        for name, job in self.jobs.items():
            with self.subTest(job=name):
                for scope in [job, *job["steps"]]:
                    self.assertNotIn("continue-on-error", scope)

    def command(self, job: str, prefix: str) -> dict:
        """Find the required validation step, independent of setup and display names."""
        steps = [s for s in self.jobs[job]["steps"] if s.get("run", "").startswith(prefix)]
        self.assertEqual(len(steps), 1, prefix)
        self.assertNotIn("if", steps[0])
        return steps[0]

    def test_windows_release_file_rules_routes_and_pinned_smoke(self):
        job = self.jobs["smoke"]
        self.assertEqual(job["runs-on"], "windows-latest")
        self.assertNotIn("if", job)
        self.assertEqual(job["timeout-minutes"], 60)
        target = "--release --locked --target x86_64-pc-windows-msvc"
        self.command("smoke", f"cargo build {target} -p claw-server --bin browseros-claw-server-rs")
        rules = self.command("smoke", f"cargo test {target} -p neo-playwright --lib -- windows_")[
            "run"
        ]
        self.assertIn("tests_that_a_missing_path_is_refused_before_any_page_work", rules)
        self.assertIn(
            "tests_that_the_recheck_reads_a_path_gone_by_now_as_upstreams_access_error", rules
        )
        self.assertIn("allowed_missing_files_keep_upstreams_client_error", rules)
        self.command(
            "smoke", f"cargo test {target} -p claw-server --test routes playwright::discovery"
        )
        unpack = self.command("smoke", "$url = 'https://cdn.browseros.com/releases/")["run"]
        self.assertRegex(unpack, r"\(Get-FileHash neo\.exe\)\.Hash -ne '[0-9a-f]{64}'")
        self.assertIn("throw 'Unexpected BrowserOS neo installer digest'", unpack)
        smoke = self.command("smoke", "node ci/claw-server-smoke.mjs")["run"]
        self.assertIn("release/browseros-claw-server-rs.exe", smoke)
        self.assertIn(r"Chrome-bin\chrome.exe", smoke)

    def test_linux_browser_pin_and_snapshot_guards(self):
        suites = {
            "live": 'python3 crates/neo-sdk/live.py --output "$RUNNER_TEMP/neo-sdk-live"',
            "spec": 'bun run test:neo-spec --ci --workers "$NEO_SPEC_WORKERS"',
        }
        for name, suite in suites.items():
            with self.subTest(job=name):
                steps = self.jobs[name]["steps"]
                actions = {s["uses"]: s.get("with") for s in steps if "uses" in s}
                self.assertEqual(
                    actions["oven-sh/setup-bun@v2"]["bun-version-file"], "agent/package.json"
                )
                self.assertEqual(actions["actions/setup-node@v6"]["node-version"], "26.13.0")
                self.assertIn("dtolnay/rust-toolchain@1.98.0", actions)
                self.assertEqual(actions["Swatinem/rust-cache@v2"]["cache-provider"], "warpbuild")
                install = next(s["run"] for s in steps if "browser.lock" in s.get("run", ""))
                self.assertIn(". crates/neo-sdk/neo-server/docker/browser.lock", install)
                self.assertIn("NEO_BROWSER_URL_AMD64", install)
                self.assertIn(
                    'NEO_BROWSER_SHA256_AMD64  $RUNNER_TEMP/neo.deb" | sha256sum -c -', install
                )
                run = self.command(name, suite)
                self.assertEqual(run["run"], suite)
                self.assertEqual(run["env"]["NEO_COMPARE_SNAPSHOTS"], "1")
                log = run["env"]["NEO_COMPARE_SNAPSHOTS_LOG"]
                count = next(
                    s for s in steps if "count-snapshot-comparisons.sh" in s.get("run", "")
                )
                self.assertEqual(count["if"], "always()")
                self.assertEqual(
                    count["run"], f'crates/neo-sdk/count-snapshot-comparisons.sh "{log}"'
                )

    def test_live_coverage_and_cleanup_receipts(self):
        job = self.jobs["live"]
        self.assertEqual(job["timeout-minutes"], 25)
        self.assertEqual(job["env"]["CLAW_SDK_E2E_BROWSER"], "/usr/bin/browserclaw")
        self.assertEqual(job["env"]["NEO_E2E_BROWSER"], "/usr/bin/browserclaw")
        self.command(
            "live",
            "node tools/test-browser.mjs bun test ./crates/browseros-core/tests/agent-overlay.live.ts",
        )
        self.command("live", "python3 -m unittest discover -s crates/neo-sdk/tests -p test_live.py")
        (upload,) = [s for s in job["steps"] if s.get("uses") == "actions/upload-artifact@v7"]
        self.assertEqual(upload["if"], "always()")
        self.assertEqual(upload["with"]["name"], "neo-sdk-live-report-${{ github.run_attempt }}")
        self.assertTrue(upload["with"]["include-hidden-files"])
        self.assertEqual(
            upload["with"]["path"].splitlines(),
            [
                "${{ runner.temp }}/neo-sdk-live",
                "agent/.llm/test-browser",
            ],
        )

    def test_spec_verdict_and_expected_list_proof_survive_a_red_run(self):
        job = self.jobs["spec"]
        self.assertEqual(job["timeout-minutes"], 45)
        self.assertEqual(job["env"]["NEO_SPEC_WORKERS"], "16")
        self.command("spec", "bun run test:browser -- node")
        self.assertEqual(self.command("spec", "bun run test:neo-spec --ci")["id"], "spec")
        uploads = {
            s["with"]["name"]: s
            for s in job["steps"]
            if s.get("uses") == "actions/upload-artifact@v7"
        }
        results = "${{ steps.spec.outputs.results }}"
        for artifact, path in (
            ("neo-spec-report", results),
            ("neo-spec-expected", results + "/expected/"),
        ):
            self.assertEqual(
                uploads[artifact]["if"], "always() && steps.spec.outputs.results != ''"
            )
            self.assertEqual(uploads[artifact]["with"]["path"], path)
