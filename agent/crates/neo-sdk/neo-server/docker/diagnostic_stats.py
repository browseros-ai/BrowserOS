"""Replay unscored controls. The browser digest omits only the separately checked automatic pictures."""

import json
from itertools import groupby, pairwise
from pathlib import Path

from diagnostic_client import BATCHES, CALLS, FEATURES, MEMORY, MICRO
from diagnostic_process import account, snapshot_memory
from efficiency_orders import MIX, OPERATIONS, PICTURES, SIZES, STEPS, require, sha
from efficiency_stats import DELIVERY, MIB, delivery_signature, usage, window

BROWSER = "4a6c9bb30ceeb63ab64d92e5a198f48436702132cb9920be77428186164e0a9e"
# Each long batch adds a host inventory at the drained, pre-close marker of its last workflow.
MEMORY_DELIVERY = "4b2f49cf4c2df7941afb040d6b46e80e6d5b565cea2db6fc74e7ff1731bedcd4"


def check_mode(mode, settings, viewer, instrumented):
    require(mode in FEATURES + MICRO + MEMORY, "unknown diagnostic")
    trace = settings.get("trace", {})
    require(
        trace.get("screenshots") == ("off" if mode == "screenshots-off" else "perOperation")
        and trace.get("values") == ("off" if mode == "values-off" else "on")
        and settings.get("tabs", {}).get("scope") == "task"
        and viewer == (mode != "viewer-off"),
        "diagnostic label and observed settings disagree",
    )
    return dict(mode=mode, scored=False, instrumented=instrumented)


def check_batch(work, mode):
    require([w["size"] for w in work] == list(SIZES + MIX), "wrong workload")
    stable = []
    for index, workflow in enumerate(work):
        turns = workflow["turns"]
        require(workflow["index"] == index and [t["step"] for t in turns] == list(STEPS), "missing turn")
        require(len({(t["task"], t["tab"]) for t in turns}) == 1, "task or tab changed")
        for t in turns:
            step = t["step"]
            pictures = [] if mode == "screenshots-off" else PICTURES[step]
            require(
                t["ops"] == OPERATIONS[step].split()
                and t["effects"] == "done"
                and t["pictures"] == len(pictures)
                and t["pictured"] == pictures,
                "wrong actions or pictures",
            )
            expected = 1 + int(step in ("open", "close"))
            if mode in MEMORY and index == len(work) - 1 and step == "close":
                expected += 1
            require(t["host_reads"] == expected, "changed reads")
            stable.append({k: t[k] for k in ("step", "ops", "effects", "script_sha", "facts")})
        stable.append(turns[3]["png_sha"])
    require(sha(json.dumps(stable, sort_keys=True).encode()) == BROWSER, "browser differs from orders pilot")
    require(
        delivery_signature(work) == (MEMORY_DELIVERY if mode in MEMORY else DELIVERY),
        "changed reply or transport",
    )


def phase_stats(samples, hz):
    total = window(samples, 1)
    pss_rows = [s for s in samples if "smaps" in s]
    near = max(pss_rows, key=lambda s: s["memory"])
    return dict(
        **total,
        processes=account(samples, hz, total["cpu_s"]),
        near_peak=dict(memory_mib=near["memory"] / MIB, ns=near["ns"], **snapshot_memory(near)),
        end=dict(
            memory_mib=samples[-1]["memory"] / MIB,
            stat=samples[-1]["stat"],
            storage=samples[-1]["storage"],
            **snapshot_memory(samples[-1]),
        ),
        max_gap_ms=max(b["ns"] - a["ns"] for a, b in pairwise(samples)) / 1e6,
    )


def probe_deltas(start, end, mode, turns):
    before, after = start["probe"], end["probe"]
    require(before.keys() <= after.keys(), "counter disappeared")
    delta = {}
    for key, values in after.items():
        row = [b - a for a, b in zip(before.get(key, [0, 0, 0]), values, strict=True)]
        require(min(row) >= 0, "probe reset")
        delta[key] = dict(zip(("count", "thread_ns", "bytes"), row, strict=True))
    for key in ("qjs_runtime", "playwright_prelude.js", "mcp_format", "run_clone", "replay_encode"):
        require(delta[key]["count"] == len(turns), f"wrong {key} count")
    if mode in FEATURES:
        shots = sum(t["pictures"] for t in turns)
        require(delta.get("camera_taken", {}).get("count", 0) == shots, "picture counter mismatch")
        require(delta["probe_inner"]["count"] and delta["cdp_inbound"]["bytes"], "inactive browser probes")
    return delta


def replay(directory):
    path = Path(directory)

    def read(file):
        return json.loads((path / file).read_text())

    def rows(file):
        return list(map(json.loads, (path / file).read_text().splitlines()))

    require(not (path / "failure.json").exists(), "failed trial")
    manifest = read("../manifest.json")
    meta = read("mode.json")
    mode = meta["mode"]
    command = read("command.json")
    client = read("client-command.json")
    image = manifest["image"]["image"]
    require(
        manifest["scored"] is meta["scored"] is False
        and mode in manifest["modes"]
        and path.name.partition("-")[2] == mode
        and command[-1] == image
        and client[-4:] == [image, "-Bu", "/bench/diagnostic_client.py", mode]
        and ("NEO_SLIMVIEWER=0" in command) == (mode == "viewer-off")
        and any(
            arg.endswith(":" + manifest["image"]["provenance"]["server"]["path"] + ":ro") for arg in command
        )
        == bool(manifest["probe_sha"]),
        "wrong trial label",
    )
    boot = read("boot.json")
    result = check_mode(
        mode, boot["settings"], "/usr/local/bin/slimviewer" in boot["processes"], bool(manifest["probe_sha"])
    )
    setup, cleanup = read("setup.json"), read("cleanup.json")
    parked = setup["parked"]
    require(
        len(parked) == {"four-tabs": 4, "tab": 1}.get(mode, 0)
        and setup["tabs"] == sorted(cleanup["tabs"] + list(parked.values())),
        "wrong parked inventory",
    )
    work = rows("calls.jsonl")
    warmup, measured = work[: len(SIZES)], work[len(SIZES) :]
    submit = warmup[0]["turns"][1]
    control = submit["controls"]
    require(
        control["replay_id"] == submit["run"]
        and control["clicks"] == 1
        and len(control["isolated"]) == 1
        and submit["tab"] not in control["isolated"]
        and control["values"] == (mode != "values-off")
        and (control["jpeg_bytes"] == 0 if mode == "screenshots-off" else control["jpeg_bytes"] > 1000)
        and warmup[0]["turns"][2]["stale"] == "element_detached",
        "warmup controls failed",
    )
    audit = read("diagnostic-audit.json")
    turns = [t for row in measured for t in row["turns"]]
    all_turns = [t for row in work for t in row["turns"]]
    require(
        audit["crashes"] == 0
        and audit["distinct_runs"] == len(all_turns) + 3 + 2 * len(parked)
        and audit["full_bytes"] > 0,
        "wrong audit",
    )
    for key in ("run", "request"):
        ids = {t[key] for t in all_turns}
        require(all(ids) and len(ids) == len(all_turns), "replayed turn")
    if mode in MICRO:
        require(
            len(measured) == 1
            and len(turns) == CALLS
            and all(
                t["step"] == mode
                and t["ops"] == (["page.title"] if mode == "tab" else [])
                and t["pictures"] == int(mode == "tab")
                and t["host_reads"] == 1
                for t in turns
            ),
            "incomplete micro control",
        )
        if mode.endswith("k"):
            size = int(mode[:-1]) * 1024
            require(
                all(t["text_bytes"] == size + 2 and t["result_bytes"] == size + 12 for t in turns),
                "wrong payload",
            )
    else:
        batches = BATCHES if mode in MEMORY else 1
        require(len(measured) == batches * len(MIX), "wrong workflow count")
        require(
            len({t["task"] for t in turns}) == (1 if mode == "reuse" else len(measured)), "wrong task reuse"
        )
        for i in range(batches):
            batch = measured[i * len(MIX) : (i + 1) * len(MIX)]
            require(all(w["batch"] == i for w in batch), "wrong batch order")
            check_batch(warmup + batch, mode)
    samples = rows("resources.jsonl")
    for a, b in pairwise(samples):
        require(
            a["ns"] < b["ns"] and usage(a) <= usage(b) and a["client_us"] <= b["client_us"], "counter reset"
        )
    require(
        all(not s["swap"] and not s["events"]["oom"] and s["memory"] > 0 for s in samples), "memory fault"
    )
    phases = [(k, list(g)) for k, g in groupby(samples, lambda s: s["phase"])]
    expected = ["idle", "warmup", "active", "post"] + (["late"] if manifest["late_idle"] else [])
    require([k for k, _ in phases] == expected, "wrong phases")
    for name, group in phases:
        if name in ("idle", "post", "late"):
            seconds = manifest["late_idle"] if name == "late" else 10
            require(
                group[0].get("edge") == "start"
                and group[-1].get("edge") == "end"
                and group[-1]["ns"] - group[0]["ns"] >= seconds * 1e9,
                "incomplete idle",
            )
    result["phases"] = {k: phase_stats(group, manifest["hz"]) for k, group in phases}
    active = dict(phases)["active"]
    start, end = active[0], active[-1]
    if result["instrumented"]:
        result["counters"] = probe_deltas(start, end, mode, turns)
    require(
        [s["edge"] for s in active if "edge" in s and s["edge"] != "drained"]
        == ["start", *range(len(measured))],
        "missing active measurements",
    )
    if mode in MEMORY:
        drained = [s for s in active if s.get("edge") == "drained"]
        require(
            len(drained) == BATCHES and all(len(s["tabs"]) == 1 + len(setup["tabs"]) for s in drained),
            "wrong pre-close markers",
        )
    edges = [s["ns"] for s in active if "edge" in s and s["edge"] != "drained"]
    for row, (previous, finish) in zip(measured, pairwise(edges), strict=True):
        for t in row["turns"]:
            require(
                t["start_ns"] >= previous and 0 < t["mcp_ns"] < 60e9 and t["drain_ns"] > 0, "invalid turn"
            )
            previous = t["start_ns"] + t["mcp_ns"] + t["drain_ns"]
        require(previous <= finish, "turn outside workflow")
    stats = result["phases"]["active"]
    busy = (end["client_us"] - start["client_us"]) / 1e6 / stats["wall_s"]
    require(
        0 < busy < 0.9
        and stats["max_gap_ms"] < 100
        and start["cpu"]["nr_throttled"] == end["cpu"]["nr_throttled"],
        "load or sampling fault",
    )
    stall = {}
    for key in ("cpu.pressure", "io.pressure", "memory.pressure"):
        a, b = (int(s["system"][key].splitlines()[0].split("total=")[1]) for s in (start, end))
        stall[key] = (b - a) / 1e6 / stats["wall_s"]
        require(0 <= stall[key] < 0.2, f"sustained {key}")
    roles = stats["processes"]["cpu_s"]
    require(
        all(k in roles for k in ("browser", "sdk", "gpu", "renderer", "utility", "xvnc", "openbox"))
        and ("viewer" in roles) == (mode != "viewer-off"),
        "wrong process roles",
    )
    result.update(
        turns=len(turns),
        workflows=0 if mode in MICRO else len(measured),
        client_cores=busy,
        pressure=stall,
        full_bytes=audit["full_bytes"],
        startup_cpu_s=usage(samples[0]) / 1e6,
        ready_s=boot["ready_s"],
        operations=sum(len(t["ops"]) for t in turns),
        **{
            k: sum(t.get(k, 0) for t in turns)
            for k in ("pictures", "text_bytes", "result_bytes", "trace_bytes", "png_bytes", "host_reads")
        },
    )
    return result
