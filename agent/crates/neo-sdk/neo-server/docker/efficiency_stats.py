"""Score saved trials against the pilot. Only the live driver can check browser state and processes."""

import json
import math
import statistics
from itertools import groupby, pairwise
from pathlib import Path

from efficiency_orders import MIX, OPERATIONS, PICTURES, SIZES, STEPS, require, sha

MIB = 1024**2
PAIRS = 6
METRICS = ("cpu_s", "peak_mib", "p50_ms", "p95_ms", "retained_mib")
# The pilot fixes both the browser work and how the client received and verified it.
EXPECTED = "c1dfcf9967ad66f474f5b0356dfa3bc7b1d8d10486770324785787699b45f8e6"
DELIVERY = "41002036efeb5476e2ca81dae367dbd063a439b3bcb16d2b8d651eabaeab6beb"
ORIGINAL_CLIENT = "433f69928756b77843ac6927fd4ff727dab31b656ece6de15e24afaa45e39f60"


def p95(data):
    return sorted(data)[math.ceil(0.95 * len(data)) - 1]


def usage(sample):
    return sample["cpu"]["usage_usec"]


def window(samples, count):
    """Charge the whole cgroup, including file cache, between the two edge reads."""
    start, end = samples[0], samples[-1]
    wall = (end["ns"] - start["ns"]) / 1e9
    cpu = (usage(end) - usage(start)) / 1e6
    require(count > 0 and wall > 0 and cpu > 0, "empty measurement")
    memory = [s["memory"] / MIB for s in samples]
    return dict(
        cpu_s=cpu / count,
        peak_mib=max(memory),
        median_mib=statistics.median(memory),
        p95_mib=p95(memory),
        wall_s=wall,
        throughput=count / wall,
        peak_stat=samples[memory.index(max(memory))]["stat"],
    )


def work_signature(work):
    require([w["size"] for w in work] == list(SIZES + MIX), "wrong workload mix")
    unique = set()
    stable = []
    for index, workflow in enumerate(work):
        turns = workflow["turns"]
        require(workflow["index"] == index and [t["step"] for t in turns] == list(STEPS), "partial workflow")
        task, tab = turns[0]["task"], turns[0]["tab"]
        require(isinstance(task, str) and task.isascii() and task and task not in unique, "invalid or reused task")
        require(type(tab) is int and tab > 0, "invalid tab")
        unique.add(task)
        for t in turns:
            require((task, tab) == (t["task"], t["tab"]), "changed task or tab")
            for key in ("run", "request"):
                require(t[key] and t[key] not in unique, f"repeated {key}")
                unique.add(t[key])
            step = t["step"]
            require(
                t["ops"] == OPERATIONS[step].split() and t["effects"] == "done",
                f"{step}: unexpected work or effects: {t['ops']}",
            )
            require(
                t["pictured"] == PICTURES[step] and t["pictures"] == len(t["pictured"]),
                f"{step}: unexpected automatic pictures: {t['pictured']}",
            )
            require(
                0 < t["mcp_ns"] < 60e9
                and t["drain_ns"] > 0
                and t["text_bytes"] > 0
                and t["result_bytes"] > 0
                and t["trace_bytes"] > 0,
                "empty turn",
            )
            stable.append({k: t[k] for k in ("step", "ops", "effects", "pictured", "script_sha", "facts")})
        picture = turns[STEPS.index("picture")]
        require(picture["png_bytes"] > 0 and picture["png_sha"], "missing explicit screenshot")
        stable.append(picture["png_sha"])
    return sha(json.dumps(stable, sort_keys=True).encode())


def host_reads(turn):
    # The original driver recorded the route. It read one trace per turn, the
    # inventory at each end of a workflow and one extra GET for each blob.
    if "host_reads" in turn:
        return turn["host_reads"]
    return 1 + (turn["step"] in ("open", "close")) + bool(turn.get("blob"))


def delivery_signature(work):
    stable = []
    for workflow in work:
        for t in workflow["turns"]:
            # Each reply includes one decimal tab ID and one ASCII task ID.
            # Trace lengths vary with timing and internal event subscriptions.
            ids = len(str(t["tab"])) + len(t["task"])
            stable.append(
                [
                    t["step"],
                    t.get("blob"),
                    host_reads(t),
                    t["text_bytes"] - ids,
                    t["result_bytes"] - ids,
                    t.get("png_bytes"),
                ]
            )
    return sha(json.dumps(stable).encode())


def summarize(samples, work):
    """Compute diagnostic counters. The error count stays unknown until replay verifies the trial."""
    signature = work_signature(work)
    for a, b in pairwise(samples):
        require(
            b["ns"] > a["ns"] and usage(b) >= usage(a) and b["client_us"] >= a["client_us"],
            "counter reset or timestamp reversal",
        )
    require(
        all(
            s["memory"] > 0 and not s["swap"] and not s["events"]["oom"] and not s["events"]["oom_kill"]
            for s in samples
        ),
        "invalid memory or OOM",
    )
    phases = [(key, list(group)) for key, group in groupby(samples, lambda s: s["phase"])]
    require([p for p, _ in phases] == ["idle", "warmup", "active", "post"], "missing or repeated phase")
    idle, warmup, active, post = [rows for _, rows in phases]
    for segment in (idle, post):
        require(
            [s["edge"] for s in segment if "edge" in s] == ["start", "end"]
            and segment[-1]["ns"] - segment[0]["ns"] >= 10e9,
            "short idle",
        )
    for segment, expected in ((warmup, range(len(SIZES))), (active, range(len(SIZES), len(work)))):
        require(
            [s["edge"] for s in segment if "edge" in s] == ["start", *expected]
            and "edge" in segment[0]
            and "edge" in segment[-1],
            "missing workflow boundary",
        )
    gap = max(b["ns"] - a["ns"] for a, b in pairwise(active))
    require(gap <= 100_000_000, "active sampling gap over 100 ms")
    result = window(active, len(MIX))
    start, end = active[0], active[-1]
    stall = {}

    def total(row, key):
        return int(row["system"][key].splitlines()[0].split("total=")[1])

    for key in ("cpu.pressure", "io.pressure", "memory.pressure"):
        stall[key] = (total(end, key) - total(start, key)) / 1e6 / result["wall_s"]
        require(0 <= stall[key] < 0.2, f"sustained {key}")
    busy = (end["client_us"] - start["client_us"]) / 1e6 / result["wall_s"]
    require(
        0 < busy < 0.9 and end["cpu"].get("nr_throttled", 0) == start["cpu"].get("nr_throttled", 0),
        "driver saturated or target throttled",
    )
    measured = work[len(SIZES) :]
    turns = [t for w in measured for t in w["turns"]]
    latency = [t["mcp_ns"] / 1e6 for t in turns]
    by_size = {size: [] for size in SIZES}
    boundary = 0
    for i, s in enumerate(active):
        if i and "edge" in s:
            w = work[s["edge"]]
            previous = active[boundary]["ns"]
            for t in w["turns"]:
                require(previous <= t["start_ns"], "overlapping or early turns")
                previous = t["start_ns"] + t["mcp_ns"] + t["drain_ns"]
            require(previous <= s["ns"], "turns outside window")
            by_size[w["size"]].append(window(active[boundary : i + 1], 1))
            boundary = i
    return dict(
        **result,
        signature=signature,
        delivery=delivery_signature(work),
        by_size=by_size,
        max_gap_ms=gap / 1e6,
        p50_ms=statistics.median(latency),
        p95_ms=p95(latency),
        drain_s=sum(t["drain_ns"] for t in turns) / 1e9,
        client_cores=busy,
        retained_mib=post[-1]["memory"] / MIB,
        idle_mib=idle[-1]["memory"] / MIB,
        idle_cpu_s=(usage(idle[-1]) - usage(idle[0])) / 1e6,
        post_cpu_s=(usage(post[-1]) - usage(post[0])) / 1e6,
        warmup=window(warmup, len(SIZES)),
        lifetime_peak=post[-1]["system"].get("memory.peak"),
        pressure_fraction=stall,
        startup_cpu_s=usage(idle[0]) / 1e6,
        automatic_by_turn=[t["pictures"] for t in turns[: len(STEPS)]],
        workflows=len(measured),
        turns=len(turns),
        errors=None,
        explicit=len(measured),
        operations=sum(len(t["ops"]) for t in turns),
        pictures=sum(t["pictures"] for t in turns),
        host_reads=sum(map(host_reads, turns)),
        **{
            k: sum(t.get(k, 0) for t in turns)
            for k in ("trace_bytes", "text_bytes", "result_bytes", "png_bytes")
        },
    )


def replay(directory):
    """Require the recorded warmup controls, final audit and both pilot signatures before scoring."""
    path = Path(directory)

    def rows(name):
        return [json.loads(line) for line in (path / name).read_text().splitlines()]

    require(
        not any((p / "failure.json").exists() for p in (path, path.parent)),
        "recorded failure",
    )
    audit = json.loads((path / "audit.json").read_text())
    require(audit.get("crashes") == 0, "renderer crash or missing crash counter")
    # The warmup adds a click readback, an isolation run and a stale ref.
    # Replaying the submit request must reuse its existing run.
    require(
        audit.get("distinct_runs") == len(STEPS) * len(SIZES + MIX) + 3,
        "control run count",
    )
    work = rows("work.jsonl")
    result = summarize(rows("samples.jsonl"), work)
    require(result["signature"] == EXPECTED, "workflow differs from pilot")
    if any("host_reads" not in t for w in work for t in w["turns"]):
        manifest = json.loads((path.parent / "manifest.json").read_text())
        require(
            manifest["files"]["efficiency_client.py"] == ORIGINAL_CLIENT,
            "missing host read counts",
        )
    require(
        result["delivery"] == DELIVERY,
        "transport, verification reads or payload differs from pilot",
    )
    _, submit, detail, _, _ = work[0]["turns"]
    controls = submit.get("controls", {})
    isolated = controls.get("isolated", [])
    require(
        controls.get("clicks") == 1
        and controls.get("replay_id") == submit["run"]
        and controls.get("values") is True
        and controls.get("jpeg_bytes", 0) > 1000
        and isinstance(isolated, list)
        and len(isolated) == 1
        and type(isolated[0]) is int
        and isolated[0] > 0
        and isolated[0] != submit["tab"]
        and detail.get("stale") == "element_detached",
        "missing or failed warmup controls",
    )
    return dict(result, errors=0)


def compare(pairs):
    require(
        len(pairs) == PAIRS and all(set(p) == {"A", "B"} for p in pairs),
        "incomplete pairs",
    )
    trials = [s for pair in pairs for s in pair.values()]
    require(
        len({(s["signature"], s["delivery"], s["host_reads"]) for s in trials}) == 1,
        "mismatched work",
    )
    require(all(s.get("errors") == 0 for s in trials), "unverified trial")
    result = {}
    for metric in METRICS:
        a, b = ([p[side][metric] for p in pairs] for side in "AB")
        require(all(math.isfinite(n) and n > 0 for n in a + b), "invalid denominator")
        swings = [100 * (y / x - 1) for x, y in zip(a, b, strict=True)]
        before, after = statistics.median(a), statistics.median(b)
        result[metric] = dict(
            A=before,
            B=after,
            range_A=[min(a), max(a)],
            range_B=[min(b), max(b)],
            paired_pct=swings,
            median_pct=statistics.median(swings),
            lower_pairs=sum(x < 0 for x in swings),
            factor=before / after,
            saved_pct=100 * (1 - after / before),
            target=before / 10,
            excess=after - before / 10,
            remaining_factor=10 * after / before,
        )
    return result


def noise(metrics):
    return {k: max(5, *map(abs, v["paired_pct"])) for k, v in metrics.items()}
