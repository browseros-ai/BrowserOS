"""Run the Tests workflow's actual verdict, report renderer and retry loop offline."""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import yaml

WORKFLOWS = Path(__file__).resolve().parents[3] / ".github/workflows"
WORKFLOW = yaml.safe_load((WORKFLOWS / "test.yml").read_text())
JOBS = WORKFLOW["jobs"]
LINT = "claw-server-quality"
EXTENDED = ["claw-server", "claw-mcp"]
CATALOGUE = ["agent", "release", LINT, *EXTENDED]
PASS = '<testsuites><testsuite tests="3" failures="0" skipped="1"/></testsuites>'
LINT_PASS = '<testsuites tests="0" failures="0"><testsuite tests="0" failures="0"/></testsuites>'


def step(job, step_id):
    return next(s for s in JOBS[job]["steps"] if s.get("id") == step_id)


def needs(selected=("agent",), deferred=(), result="success", discovery="success"):
    include = [
        {
            "suite": name,
            "command": "run",
            "junit_path": f"test-results/{name}.xml",
            "needs_browser": False,
            "needs_rust": name == LINT,
        }
        for name in selected
    ]
    outputs = {
        "matrix": json.dumps({"include": include}),
        "has_any": str(bool(selected)).lower(),
        "selection": json.dumps(
            dict(all=CATALOGUE, extended=EXTENDED, selected=selected, deferred=deferred)
        ),
    }
    return {
        "discover": {"result": discovery, "outputs": outputs},
        "test": {"result": result},
    }


class TestMatrixWorkflowTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.output = self.root / "output"
        self.summary = self.root / "summary"

    def run_step(self, job, step_id, **env):
        script = step(job, step_id)
        self.assertEqual(script["shell"], "python")
        self.output.write_text("")
        result = subprocess.run(
            [sys.executable, "-c", script["run"]],
            cwd=self.root,
            env={
                **os.environ,
                "GITHUB_JOB": job,
                "GITHUB_STEP_SUMMARY": str(self.summary),
                "GITHUB_OUTPUT": str(self.output),
                "GITHUB_SERVER_URL": "https://github.com",
                "GITHUB_REPOSITORY": "example/repo",
                "GITHUB_RUN_ID": "42",
                **env,
            },
            capture_output=True,
            text=True,
        )
        outputs = dict(
            line.split("=", 1) for line in self.output.read_text().splitlines()
        )
        return result, outputs

    def gate(self, dependencies, passes, event="pull_request"):
        result, _ = self.run_step(
            "gate", "verdict", NEEDS=json.dumps(dependencies), GITHUB_EVENT_NAME=event
        )
        self.assertEqual(result.returncode == 0, passes, result.stderr)

    def comment(self, dependencies, reports, *, passes):
        for name, xml in reports.items():
            path = self.root / "junit" / f"junit-{name}" / f"{name}.xml"
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(xml)
        verdict, outputs = self.run_step(
            "comment",
            "verdict",
            NEEDS=json.dumps(dependencies),
            GITHUB_EVENT_NAME="pull_request",
        )
        render, ready = self.run_step(
            "comment",
            "render",
            STATUS="failure" if verdict.returncode else "success",
            MATRIX_RESULT=dependencies["test"]["result"],
            SELECTION=outputs.get("selection", ""),
        )
        self.assertEqual(
            not (verdict.returncode or render.returncode), passes, render.stderr
        )
        self.assertEqual(ready.get("ready"), "true")
        body = (self.root / "comment.md").read_text()
        self.assertIn("<!-- browseros-agent-tests-summary -->", body)
        self.assertIn("/example/repo/actions/runs/42", body)
        if not passes:
            self.assertIn("## :x:", body)
            self.assertNotIn(":white_check_mark:", body)
        return body

    def test_gate_accepts_only_the_expected_matrix_result(self):
        for result in ("success", "skipped", "failure", "cancelled", "timed_out", ""):
            with self.subTest(result=result):
                self.gate(needs(result=result), result == "success")
                self.gate(needs([], result=result), result == "skipped")
                self.gate(needs(discovery=result), result == "success")
        self.gate(needs([], EXTENDED, "skipped"), True)
        self.assertEqual(JOBS["gate"]["if"], "always()")
        self.assertTrue(
            any(
                s.get("if") == "cancelled()" and s["run"] == "exit 1"
                for s in JOBS["gate"]["steps"]
            )
        )

    def test_gate_rejects_missing_malformed_or_contradictory_outputs(self):
        for key in ("matrix", "selection", "has_any"):
            for value in (None, "", "invalid"):
                with self.subTest(key=key, value=value):
                    data = needs([], result="skipped")
                    outputs = data["discover"]["outputs"]
                    if value is None:
                        del outputs[key]
                    else:
                        outputs[key] = value
                    self.gate(data, False)
        for key, value in (
            ("matrix", '{"include":[]}'),
            ("matrix", '{"include":[{"suite":"agent"}]}'),
            ("has_any", "false"),
            ("selection", "{}"),
        ):
            data = needs()
            data["discover"]["outputs"][key] = value
            self.gate(data, False)
        self.gate(needs(["agent", "agent"]), False)
        self.gate(needs(["unknown"]), False)
        self.gate(needs(["agent"], ["agent"]), False)
        self.gate(needs(EXTENDED), False)

    def test_non_pr_coverage_must_be_complete(self):
        for event, expected in (("push", EXTENDED), ("workflow_dispatch", CATALOGUE)):
            self.gate(needs(expected), True, event)
            self.gate(needs(expected[:-1]), False, event)
            self.gate(needs([], result="skipped"), False, event)
        self.gate(needs(), False, "unsupported")

    def test_mixed_selection_and_count_free_lint(self):
        data = needs(["agent", LINT], ["claw-mcp"])
        self.gate(data, True)
        summary = self.summary.read_text()
        self.assertIn(f"Selected: agent, {LINT}", summary)
        self.assertIn("Deferred to main: claw-mcp", summary)
        self.assertIn("Unaffected: release, claw-server", summary)
        body = self.comment(
            data, {"agent": PASS, LINT: LINT_PASS, "claw-mcp": PASS}, passes=True
        )
        self.assertIn("Selected PR suites passed", body)
        self.assertIn("Selected for this PR: 2. Deferred to main: 1.", body)
        self.assertIn("agent` | Executed | 2 | 0 | 1", body)
        self.assertIn(f"{LINT}` | Executed (no counts) | — | — | —", body)
        self.assertIn("release` | Unaffected", body)
        self.assertIn("claw-mcp` | Deferred to main", body)

    def test_empty_and_all_deferred_are_different(self):
        empty = self.comment(needs([], result="skipped"), {}, passes=True)
        self.assertIn("No suites affected", empty)
        deferred = self.comment(needs([], EXTENDED, "skipped"), {}, passes=True)
        self.assertIn("All affected suites deferred to main", deferred)
        self.assertNotIn("No suites affected", deferred)
        self.assertNotIn("passed", deferred)

    def test_bun_wrapper_can_report_zero_tests_without_a_child_suite(self):
        report = '<testsuites tests="0" failures="0"></testsuites>'
        body = self.comment(needs(), {"agent": report}, passes=True)
        self.assertIn("agent` | Executed (no counts)", body)
        self.assertIn("Checks completed without test counts", body)

    def test_count_free_lint_does_not_mask_skips_or_failures(self):
        selected = ["agent", LINT]
        reports = {"agent": '<testsuite tests="2" skipped="2"/>', LINT: LINT_PASS}
        body = self.comment(needs(selected), reports, passes=True)
        self.assertIn("All reported tests were skipped", body)
        self.assertIn("agent` | Executed | 0 | 0 | 2", body)
        self.assertIn(f"{LINT}` | Executed (no counts)", body)
        self.assertNotIn("suites passed", body)

        for result, lint in (
            ("failure", LINT_PASS),
            ("success", '<testsuite tests="1" failures="1"/>'),
        ):
            body = self.comment(
                needs(selected, result=result), {**reports, LINT: lint}, passes=False
            )
            self.assertIn("Tests failed", body)
            self.assertNotIn("All reported tests were skipped", body)

    def test_only_count_free_lint_reports_neither_test_passes_nor_skips(self):
        body = self.comment(needs([LINT]), {LINT: LINT_PASS}, passes=True)
        self.assertIn("Checks completed without test counts", body)
        self.assertNotIn("suites passed", body)
        self.assertNotIn("tests were skipped", body)

    def test_discovery_and_setup_failures(self):
        discovery = self.comment(needs(discovery="failure"), {}, passes=False)
        self.assertIn("discovery failed", discovery)
        self.assertNotIn("Unaffected", discovery)
        for result in ("success", "failure"):
            missing = self.comment(needs(result=result), {}, passes=False)
            self.assertIn("agent` | :x: Missing report", missing)
        for result in ("failure", "skipped", "cancelled", "timed_out"):
            self.comment(needs(result=result), {"agent": PASS}, passes=False)

    def test_malformed_reports_never_pass(self):
        for xml in (
            "<broken",
            "<unrelated/>",
            "<testsuites/>",
            '<testsuites tests="1" failures="0"/>',
            '<testsuites tests="0" failures="0" errors="1"/>',
            '<testsuites tests="0" failures="0"><testcase><failure/></testcase></testsuites>',
            '<testsuites><testsuite tests="1"/><testcase><failure/></testcase></testsuites>',
            '<testsuite tests="1"><failure/></testsuite>',
            "<testsuite/>",
            '<testsuite tests="bad"/>',
            '<testsuite tests="-1"/>',
            '<testsuite tests="1" failures="2"/>',
            '<testsuites failures="1"><testsuite tests="1" failures="0"/></testsuites>',
            '<testsuite tests="1" errors="0"><testcase><error/></testcase></testsuite>',
            '<testsuite tests="1" skipped="0"><testcase><skipped/></testcase></testsuite>',
            '<testsuite tests="1"><testcase><failure/><skipped/></testcase></testsuite>',
            '<testsuite tests="1"><testsuite tests="1"/><testcase/></testsuite>',
            '<testsuite tests="1" skipped="1"><testcase/></testsuite>',
            '<testsuites tests="1" failures="0"><testsuite tests="1" failures="0">'
            '<testsuite tests="1" failures="1"/></testsuite></testsuites>',
        ):
            with self.subTest(xml=xml):
                body = self.comment(needs(), {"agent": xml}, passes=False)
                self.assertIn("Invalid report", body)

    def test_descendant_failures_and_errors_cannot_be_reported_as_passes(self):
        for report in (
            '<testsuite tests="1"><testsuite tests="1" failures="1"/></testsuite>',
            '<testsuite tests="1"><testcase><error/></testcase></testsuite>',
        ):
            with self.subTest(report=report):
                body = self.comment(needs(), {"agent": report}, passes=False)
                self.assertIn("agent` | :x: Failed | 0 | 1 | 0", body)

    def test_explicit_skip_without_a_suite_count(self):
        report = '<testsuite tests="1"><testcase name="only"><skipped/></testcase></testsuite>'
        body = self.comment(needs(), {"agent": report}, passes=True)
        self.assertIn("agent` | Executed | 0 | 0 | 1", body)
        self.assertNotIn("suites passed", body)

    def test_mixed_direct_cases_and_nested_outcomes_are_counted_once(self):
        report = """<testsuites tests="4" skipped="2" errors="1">
          <testsuite tests="4" skipped="2">
            <testcase name="ok"/>
            <testcase name="direct"><skipped/></testcase>
            <testsuite tests="2" errors="1">
              <testcase name="broken"><error/></testcase>
              <testsuite tests="1" skipped="1"><testcase><skipped/></testcase></testsuite>
            </testsuite>
          </testsuite>
        </testsuites>"""
        body = self.comment(needs(), {"agent": report}, passes=False)
        self.assertIn("agent` | :x: Failed | 1 | 1 | 2", body)
        self.assertEqual(body.count("`broken`"), 1)

    def test_failure_details_and_nested_bun_counts(self):
        report = """<testsuites tests="2" failures="1">
          <testsuite tests="2" failures="1">
            <testsuite tests="1" failures="1">
              <testcase classname="group" name="example"><failure/></testcase>
            </testsuite>
          </testsuite>
        </testsuites>"""
        body = self.comment(needs(), {"agent": report}, passes=False)
        self.assertIn(":x: Failed | 1 | 1 | 0", body)
        self.assertIn("group > example", body)

    def run_suite(self, name, command):
        script = step("test", "test")["run"].replace("${{ matrix.suite }}", name)
        path = f"test-results/{name}.xml"
        script = script.replace("${{ matrix.junit_path }}", path)
        script = script.replace("${{ matrix.command }}", command)
        self.output.write_text("")
        subprocess.run(
            ["bash", "-c", script],
            cwd=self.root,
            check=True,
            capture_output=True,
            env={**os.environ, "GITHUB_OUTPUT": str(self.output)},
        )
        return self.output.read_text().strip(), self.root / path

    def test_retry_and_junit_fallback(self):
        for name, attempts in ((LINT, 1), ("agent", 2)):
            (self.root / "attempts").write_text("")
            status, report = self.run_suite(name, "echo attempt >> attempts; false")
            self.assertEqual(
                (self.root / "attempts").read_text().splitlines(),
                ["attempt"] * attempts,
            )
            self.assertEqual(status, "exit_code=1")
            self.assertIn("<failure ", report.read_text())

    def test_missing_junit_is_only_expected_for_lint(self):
        status, lint_report = self.run_suite(LINT, "true")
        self.assertEqual(status, "exit_code=0")
        self.comment(needs([LINT]), {LINT: lint_report.read_text()}, passes=True)
        status, report = self.run_suite("agent", "true")
        self.assertEqual(status, "exit_code=1")
        self.assertFalse(report.exists())

    def test_event_routing_and_writer_boundaries(self):
        triggers = WORKFLOW.get("on", WORKFLOW.get(True))
        self.assertEqual(triggers["push"]["branches"], ["main"])
        self.assertEqual(
            set(triggers["push"]["paths"]), {"agent/**", ".github/workflows/test.yml"}
        )
        self.assertIn("workflow_dispatch", triggers)
        self.assertIn("github.run_id", WORKFLOW["concurrency"]["group"])
        self.assertEqual(
            WORKFLOW["concurrency"]["cancel-in-progress"],
            "${{ github.event_name == 'pull_request' }}",
        )
        self.assertFalse(JOBS["test"]["strategy"]["fail-fast"])
        self.assertEqual(WORKFLOW["permissions"], {"contents": "read"})
        comment = JOBS["comment"]
        self.assertIn("github.event_name == 'pull_request'", comment["if"])
        self.assertIn(
            "github.event.pull_request.head.repo.full_name == github.repository",
            comment["if"],
        )
        self.assertIn(
            "pr.head.sha !== triggerSha", comment["steps"][-1]["with"]["script"]
        )
        self.assertEqual(step("gate", "verdict"), step("comment", "verdict"))
        self.assertTrue(
            any(
                s.get("run") == "bun test ci/affected-suites.test.ts"
                for s in JOBS["discover"]["steps"]
            )
        )

    def test_warmer_owns_main_cache(self):
        warm = yaml.safe_load((WORKFLOWS / "turbo-cache-warm.yml").read_text())
        configs = []
        for job in (JOBS["test"], warm["jobs"]["warm-rust"]):
            uses = {s.get("uses"): s.get("with") for s in job["steps"]}
            self.assertIn("dtolnay/rust-toolchain@1.98.0", uses)
            configs.append(uses["Swatinem/rust-cache@v2"].copy())
        test, warmer = configs
        self.assertEqual(test.pop("save-if"), "${{ github.ref != 'refs/heads/main' }}")
        self.assertEqual(warmer.pop("save-if"), "true")
        self.assertEqual(test["shared-key"], "browseros-agent")
        self.assertEqual(test, warmer)
