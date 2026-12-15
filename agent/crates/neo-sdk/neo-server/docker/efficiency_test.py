"""Counter replay, browser outcome failures and teardown for the orders benchmark."""

import copy
import json
import struct
import tempfile
import unittest
import zlib
from pathlib import Path
from unittest.mock import patch

import efficiency
import efficiency_stats as stats
from efficiency_client import verify
from efficiency_orders import MIX, OPERATIONS, PICTURES, SIZES, pixels
from efficiency_stats import MIB, compare, noise, replay, summarize, window


def recording():
    samples, work = [], []

    def sample(at, phase, edge, memory=240):
        samples.append(
            dict(
                ns=at * 1_000_000,
                phase=phase,
                edge=edge,
                cpu={"usage_usec": at * 1500},
                client_us=at * 10,
                memory=memory * MIB,
                stat={"file": 12 * MIB, "shmem": 10 * MIB},
                events={"oom": 0, "oom_kill": 0},
                swap=0,
                system={
                    k: "some avg10=0 total=0" for k in ("cpu.pressure", "io.pressure", "memory.pressure")
                },
            )
        )

    sample(0, "idle", "start", 800)
    sample(10000, "idle", "end")
    sample(10001, "warmup", "start")
    sample(10051, "warmup", 0)
    sample(10101, "warmup", 1)
    sample(10102, "active", "start")
    for index, size in enumerate(SIZES + MIX):
        turns = []
        start = 10102 + (index - 2) * 50
        if index >= 2:
            sample(start + 50, "active", index, 300 if index == 7 else 250)
        for j, (step, names) in enumerate(OPERATIONS.items()):
            turns.append(
                dict(
                    step=step,
                    task=f"t{index}",
                    tab=10 + index,
                    run=f"r{index}-{j}",
                    request=f"q{index}-{j}",
                    ops=names.split(),
                    effects="done",
                    start_ns=(start + j * 5) * 1_000_000,
                    mcp_ns=3_000_000,
                    drain_ns=1_000_000,
                    text_bytes=25,
                    trace_bytes=140,
                    result_bytes=40,
                    host_reads=2 if step in ("open", "close") else 1,
                    pictures=len(PICTURES[step]),
                    pictured=PICTURES[step],
                    script_sha="script",
                    facts={},
                )
            )
        turns[3].update(png_bytes=120, png_sha="pixels", blob=False)
        work.append(dict(index=index, size=size, turns=turns))
    first = work[0]["turns"]
    first[1]["controls"] = dict(
        clicks=1, replay_id=first[1]["run"], values=True, jpeg_bytes=2000, isolated=[99]
    )
    first[2]["stale"] = "element_detached"
    sample(10603, "post", "start")
    sample(20603, "post", "end", 200)
    return samples, work


class ReplayTests(unittest.TestCase):
    def setUp(self):
        self.path = Path(self.enterContext(tempfile.TemporaryDirectory())) / "trial"
        self.path.mkdir()
        self.samples, self.work = recording()
        self.enterContext(patch.object(stats, "EXPECTED", stats.work_signature(self.work)))
        self.enterContext(patch.object(stats, "DELIVERY", stats.delivery_signature(self.work)))
        self.audit = self.path / "audit.json"
        self.audit.write_text(json.dumps(dict(crashes=0, distinct_runs=63)))
        self.save()

    def save(self):
        for name, rows in (("samples", self.samples), ("work", self.work)):
            (self.path / f"{name}.jsonl").write_text("".join(json.dumps(row) + "\n" for row in rows))

    def test_replay_charges_only_active_cpu_and_absolute_peak(self):
        result = replay(self.path)
        self.assertAlmostEqual(result["cpu_s"], 0.075)
        self.assertEqual(result["peak_mib"], 300)
        self.assertEqual(result["retained_mib"], 200)
        self.assertEqual(result["p95_ms"], 3)
        self.assertEqual(result["turns"], 50)
        self.assertEqual(result["host_reads"], 70)
        self.assertEqual(result["pictures"], 80)
        self.assertEqual(len(result["by_size"][20]), 5)
        self.assertEqual(result["by_size"][500][2]["peak_mib"], 300)

    def test_interrupted_after_post_idle_has_no_score(self):
        self.audit.unlink()
        with self.assertRaises(FileNotFoundError):
            replay(self.path)

    def test_failed_audit_or_recorded_failure_has_no_score(self):
        for audit in (
            dict(crashes=1, distinct_runs=63),
            dict(crashes=0, distinct_runs=62),
            {},
        ):
            self.audit.write_text(json.dumps(audit))
            with self.assertRaises(ValueError):
                replay(self.path)
        self.audit.write_text(json.dumps(dict(crashes=0, distinct_runs=63)))
        for path in (self.path, self.path.parent):
            failure = path / "failure.json"
            failure.write_text('{"reason":"interrupted"}')
            with self.assertRaisesRegex(ValueError, "recorded failure"):
                replay(self.path)
            failure.unlink()

    def test_requires_warmup_controls_and_pilot(self):
        for change in (
            lambda t: t[1].pop("controls"),
            lambda t: t[1]["controls"].update(clicks=2),
            lambda t: t[1]["controls"].update(isolated=[t[1]["tab"]]),
            lambda t: t[1]["controls"].update(values=False),
            lambda t: t[1]["controls"].update(replay_id="other"),
            lambda t: t[1]["controls"].update(jpeg_bytes=0),
            lambda t: t[2].pop("stale"),
            lambda t: t[3].update(png_sha="other"),
        ):
            self.samples, self.work = recording()
            change(self.work[0]["turns"])
            self.save()
            with self.assertRaises(ValueError):
                replay(self.path)

    def test_same_pixels_by_blob_are_diagnostic_only(self):
        inline = replay(self.path)
        for w in self.work[2:]:
            w["turns"][3].update(blob=True, host_reads=2, text_bytes=10, result_bytes=20)
        self.save()
        blob = summarize(self.samples, self.work)
        self.assertEqual(inline["signature"], blob["signature"])
        self.assertEqual(blob["host_reads"], 80)
        with self.assertRaisesRegex(ValueError, "mismatched work"):
            compare([dict(A=inline, B=blob)] * 6)
        with self.assertRaisesRegex(ValueError, "unverified"):
            compare([dict(A=blob, B=blob)] * 6)
        with self.assertRaisesRegex(ValueError, "transport"):
            replay(self.path)

    def test_normalizes_ids_but_preserves_per_turn_delivery(self):
        for t in self.work[2]["turns"]:
            t.update(tab=1234, text_bytes=27, result_bytes=42)
        self.save()
        self.assertEqual(replay(self.path)["errors"], 0)
        for key in ("host_reads", "result_bytes", "text_bytes"):
            self.samples, self.work = recording()
            turns = self.work[2]["turns"]
            turns[0][key] -= 1
            turns[1][key] += 1
            self.save()
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "payload"):
                replay(self.path)
        for change in (dict(png_bytes=121), dict(blob=True)):
            self.samples, self.work = recording()
            self.work[2]["turns"][3].update(change)
            self.save()
            with self.assertRaisesRegex(ValueError, "transport"):
                replay(self.path)

    def test_only_the_original_client_can_imply_reads_from_the_route(self):
        for w in self.work:
            for t in w["turns"]:
                del t["host_reads"]
        self.save()
        manifest = self.path.parent / "manifest.json"
        manifest.write_text(json.dumps({"files": {"efficiency_client.py": "new"}}))
        with self.assertRaisesRegex(ValueError, "missing host read"):
            replay(self.path)
        manifest.write_text(json.dumps({"files": {"efficiency_client.py": stats.ORIGINAL_CLIENT}}))
        self.assertEqual(replay(self.path)["host_reads"], 70)


class MeasurementTests(unittest.TestCase):
    def test_rejects_incomplete_or_invalid_samples(self):
        for change in (
            lambda s: s.pop(),
            lambda s: s.pop(4),
            lambda s: s[7].update(phase="post"),
            lambda s: s[7]["cpu"].update(usage_usec=0),
            lambda s: s[7].update(memory=0),
            lambda s: s[8]["events"].update(oom_kill=1),
            lambda s: s[7].update(swap=10),
            lambda s: s[7].update(ns=s[6]["ns"]),
            lambda s: s[14].update(client_us=0),
            lambda s: s[15]["system"].update({"cpu.pressure": "some avg10=2 total=200000"}),
            lambda s: s[15].update(ns=s[14]["ns"] + 101_000_000),
        ):
            samples, work = recording()
            change(samples)
            with self.assertRaises(ValueError):
                summarize(samples, work)
        with self.assertRaises(ValueError):
            window(samples, 0)

    def test_rejects_partial_repeated_or_different_work(self):
        for changes in (
            {"run": "r0-0"},
            {"request": "q2-1"},
            {"task": "other"},
            {"tab": 1234},
            {"effects": "unknown"},
            {"ops": []},
            {"pictures": 0},
            {"start_ns": 0},
            {"trace_bytes": 0},
            {"mcp_ns": 60_000_000_000},
        ):
            samples, work = recording()
            work[2]["turns"][0].update(changes)
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                summarize(samples, work)
        with self.assertRaises(ValueError):
            summarize(samples, work[:-1])

    def test_noise_and_regression_are_signed_and_paired(self):
        a = dict(summarize(*recording()), errors=0)
        pairs = [{"A": a, "B": dict(a, peak_mib=n)} for n in [309, 297, 300, 315, 321, 330]]
        metrics = compare(pairs)
        self.assertAlmostEqual(noise(metrics)["peak_mib"], 10)
        self.assertEqual(noise(metrics)["cpu_s"], 5)
        self.assertAlmostEqual(metrics["peak_mib"]["saved_pct"], -4)
        self.assertEqual(metrics["peak_mib"]["lower_pairs"], 1)
        self.assertEqual(metrics["peak_mib"]["excess"], 282)
        with self.assertRaises(ValueError):
            compare(pairs[:-1])
        for bad in (
            {"signature": "different"},
            {"host_reads": 80},
            {"errors": 1},
            {"cpu_s": 0},
            {"p95_ms": float("nan")},
        ):
            broken = copy.deepcopy(pairs)
            broken[-1]["B"].update(bad)
            with self.assertRaises(ValueError):
                compare(broken)

    def test_rejects_tags_wrong_images_and_reused_pid(self):
        with self.assertRaises(ValueError):
            efficiency.inspect_image("latest", True)
        with (
            patch.object(efficiency, "docker", return_value='[{"Id":"wrong"}]'),
            self.assertRaises(ValueError),
        ):
            efficiency.inspect_image("sha256:" + "0" * 64, True)
        with (
            patch.object(efficiency, "identity", return_value={"pid": 45, "start": 23}),
            self.assertRaises(ValueError),
        ):
            efficiency.sample({"pid": 45, "start": 1}, {})

    def test_cancellation_releases_resources_and_token(self):
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch.object(
                efficiency, "docker", side_effect=["net", "data", "socket", KeyboardInterrupt]
            ) as docker,
            patch("subprocess.run") as run,
            self.assertRaises(KeyboardInterrupt),
        ):
            run.return_value.returncode = 0
            with efficiency.trial_containers(Path(tmp), "image", "image"):
                self.fail("cancelled startup")
        self.assertEqual(
            [call.args[0][1] for call in run.call_args_list], ["rm", "volume", "volume", "network"]
        )
        mount = next(arg for arg in docker.call_args.args if arg.endswith(":/token:ro"))
        self.assertFalse(Path(mount.split(":")[0]).exists())


class BrowserTests(unittest.TestCase):
    def test_bad_form_and_missing_delta_fail(self):
        value = dict(input="x", submitted="x", status="Submitted x", clicks=1, delta="# changes\nSubmitted x")
        verify("submit", value, 20, "x")
        for bad in (
            {"clicks": 2},
            {"input": "y"},
            {"submitted": "y"},
            {"status": "pending"},
            {"delta": "# whole page"},
        ):
            with self.assertRaises(ValueError):
                verify("submit", value | bad, 20, "x")

    def test_wrong_browser_outcome_fails(self):
        for step, value in (
            ("open", dict(title="Orders 20", path="/orders/20", snapshot="no refs")),
            ("detail", dict(title="Details 20", depot="wrong")),
            ("detail", dict(title="Details 20", depot="Oakland-731", snapshot="Details 20", extract={})),
            ("picture", dict(viewport=[800, 600])),
            ("close", dict(remaining=[1])),
        ):
            with self.assertRaises(ValueError):
                verify(step, value, 20, "x")

    def test_png_requires_the_right_pixels_and_dimensions(self):
        def chunk(kind, data):
            return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

        row = b"\0" + bytes.fromhex("175bd7") * 50 + bytes.fromhex("fa8711") * 50
        png = (
            b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", 100, 24, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(row * 24))
            + chunk(b"IEND", b"")
        )
        pixels(png, 20, 100, 24)
        for bad in ((png, 500, 100, 24), (png, 20, 99, 24), (png[:-12], 20, 100, 24)):
            with self.assertRaises(ValueError):
                pixels(*bad)
