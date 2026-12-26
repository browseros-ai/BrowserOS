"""Exercise Linux accounting and isolation of changed-capability results."""

import unittest

from diagnostic_process import account, classify, parse_stat, snapshot_memory


class Accounting(unittest.TestCase):
    def test_groups_by_executable_and_chromium_role(self):
        sdk = "/opt/neo/browseros-claw-server"
        browser = "/usr/lib/browserclaw/browserclaw"
        for executable, role, expected in (
            (sdk, "renderer", "sdk"),
            (browser, "", "browser"),
            (browser, "renderer", "renderer"),
            (browser, "gpu-process", "gpu"),
            (browser, "utility", "utility"),
            (browser, "zygote", "zygote"),
            ("/elsewhere/browseros-claw-server", "renderer", "other"),
            ("/usr/bin/Xtigervnc", "", "xvnc"),
            ("/usr/bin/openbox", "", "openbox"),
            ("/usr/local/bin/slimviewer", "", "viewer"),
        ):
            with self.subTest(executable=executable, role=role):
                argv = [executable.encode(), b"--type=" + role.encode()] if role else [executable.encode()]
                for separator in (b" ", b"\0"):
                    self.assertEqual(classify(executable, separator.join(argv) + b"\0", sdk), expected)

    def test_stat_command_can_contain_spaces_and_parentheses(self):
        stat = "731 (my ) name) S " + " ".join(map(str, range(4, 33)))
        self.assertEqual(parse_stat(stat), (22, 29))

    def test_exit_reuse_and_missed_read_have_separate_costs(self):
        samples = [
            dict(boot_ticks=18, processes=[[3, 8, "sdk", 80], [4, 7, "renderer", 65]], missed=[]),
            dict(boot_ticks=25, processes=[[4, 7, "renderer", 70]], missed=[3]),
            dict(boot_ticks=32, processes=[[3, 8, "sdk", 92], [4, 27, "utility", 3]], missed=[]),
        ]
        result = account(samples, 100, 0.24)
        self.assertEqual(result["cpu_s"], {"sdk": 0.12, "renderer": 0.05, "utility": 0.03})
        self.assertEqual(result["identities"], 3)
        self.assertEqual(result["new"], 1)
        self.assertEqual(result["gone"], 1)
        self.assertEqual(result["missed_reads"], 1)
        self.assertAlmostEqual(result["unassigned_s"], 0.04)

    def test_unknown_initial_cpu_is_not_charged_and_negative_residual_is_visible(self):
        first = dict(boot_ticks=50, processes=[], missed=[3])
        later = dict(boot_ticks=60, processes=[[3, 5, "sdk", 300]], missed=[])
        end = dict(boot_ticks=90, processes=[[3, 5, "sdk", 310]], missed=[])
        report = account([first, later, end], 100, 0.09)
        self.assertAlmostEqual(report["unassigned_s"], -0.01)
        with self.assertRaises(ValueError):
            account([end, later], 100, 1)

    def test_simultaneous_pss_has_coverage_and_signed_residual(self):
        sample = dict(
            memory=102400,
            processes=[[4, 10, "sdk", 9], [5, 15, "renderer", 0]],
            missed=[6],
            smaps={"4": [70, 55, 30, 38, 2]},
            smaps_missed=[5],
        )
        report = snapshot_memory(sample)
        self.assertEqual(report["covered"], 1)
        self.assertEqual(report["listed"], 3)
        self.assertEqual(report["pss_kib"], {"sdk": 70})
        self.assertEqual(report["private_kib"], {"sdk": 55})
        self.assertEqual(report["anon_kib"], {"sdk": 30})
        self.assertEqual(report["file_kib"], {"sdk": 38})
        self.assertEqual(report["shmem_kib"], {"sdk": 2})
        self.assertEqual(report["remainder_kib"], 30)


class Modes(unittest.TestCase):
    def test_one_feature_only_and_never_scored(self):
        from diagnostic_stats import check_mode

        settings = {"trace": {"screenshots": "perOperation", "values": "on"}, "tabs": {"scope": "task"}}
        for mode, viewer, patch in (
            ("default", True, {}),
            ("screenshots-off", True, {"screenshots": "off"}),
            ("values-off", True, {"values": "off"}),
            ("viewer-off", False, {}),
            ("scalar", True, {}),
        ):
            changed = settings | {"trace": settings["trace"] | patch}
            with self.subTest(mode=mode):
                self.assertEqual(
                    check_mode(mode, changed, viewer, False),
                    {"mode": mode, "scored": False, "instrumented": False},
                )
                with self.assertRaises(ValueError):
                    check_mode(mode, changed, not viewer, False)
                with self.assertRaises(ValueError):
                    check_mode(mode, {"trace": {"screenshots": "off", "values": "off"}}, viewer, False)

    def test_wrong_label_or_missing_feature_change_fails(self):
        from diagnostic_stats import check_mode

        defaults = {"trace": {"screenshots": "perOperation", "values": "on"}, "tabs": {"scope": "task"}}
        for mode in ("not-a-trial", "screenshots-off", "values-off"):
            with self.assertRaises(ValueError):
                check_mode(mode, defaults, True, False)
        self.assertEqual(
            check_mode("default", defaults, True, True),
            {"mode": "default", "scored": False, "instrumented": True},
        )


class Validation(unittest.TestCase):
    def test_synthetic_reads_reject_completed_writes(self):
        from diagnostic_client import check_micro_turn

        for mode, ops in (("scalar", []), ("tab", ["page.title"])):
            with self.subTest(mode=mode):
                turn = dict(step=mode, effects="none", ops=ops, pictures=len(ops), host_reads=1)
                check_micro_turn(mode, turn)
                with self.assertRaises(ValueError):
                    check_micro_turn(mode, turn | {"effects": "done"})

    def test_disabled_screenshots_cannot_hide_a_missing_action_or_explicit_png(self):
        from diagnostic_stats import check_batch
        from efficiency_test import recording

        _, orders = recording()
        for row in orders:
            for turn in row["turns"]:
                turn.update(pictured=[], pictures=0)
        with self.assertRaisesRegex(ValueError, "browser differs"):
            check_batch(orders, "screenshots-off")
        orders[-1]["turns"][3]["ops"] = []
        with self.assertRaisesRegex(ValueError, "actions"):
            check_batch(orders, "screenshots-off")
        with self.assertRaisesRegex(ValueError, "pictures"):
            check_batch(orders, "default")

    def test_probe_counts_match_drained_runs_and_camera(self):
        from diagnostic_stats import probe_deltas

        counts = {
            k: [3, 80, 300]
            for k in (
                "qjs_runtime",
                "playwright_prelude.js",
                "mcp_format",
                "run_clone",
                "replay_encode",
                "probe_inner",
                "cdp_inbound",
                "camera_taken",
            )
        }
        before = {"probe": {k: [2, 10, 100] for k in counts}}
        after = {"probe": counts}
        turns = [{"pictures": 1}]
        result = probe_deltas(before, after, "default", turns)
        self.assertEqual(result["cdp_inbound"], {"count": 1, "thread_ns": 70, "bytes": 200})
        for key in ("qjs_runtime", "camera_taken", "run_clone"):
            with self.subTest(key=key), self.assertRaises(ValueError):
                probe_deltas(before, {"probe": counts | {key: [2, 10, 100]}}, "default", turns)

    def test_diagnostic_records_cannot_enter_score(self):
        import tempfile
        from pathlib import Path
        from efficiency_stats import replay

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            for name in ("resources.jsonl", "calls.jsonl", "diagnostic-audit.json", "summary.json"):
                (path / name).write_text('{"scored":false}')
            with self.assertRaises(FileNotFoundError):
                replay(path)
