#!/usr/bin/env python3
"""Run unscored Neo controls on a local arm64 Linux Docker host. Each mode gets a fresh target."""

import argparse
import fcntl
import json
import os
import platform
import select
import signal
import sys
import time
from pathlib import Path

from diagnostic_client import BATCHES, FEATURES, MEMORY, MICRO
from diagnostic_process import scan
from diagnostic_stats import replay
from efficiency import (
    HERE,
    SCRIPTS,
    docker,
    group_path,
    inspect_image,
    interrupted,
    pressure,
    sample,
    save,
    trial_containers,
)
from efficiency_orders import MIX, SIZES, pages, require, sha

MODES = FEATURES + MICRO + MEMORY
FILES = (
    *SCRIPTS,
    "efficiency.py",
    "efficiency_stats.py",
    "browser.lock",
    "diagnose.py",
    "diagnostic_client.py",
    "diagnostic_process.py",
    "diagnostic_stats.py",
)


def storage(trace):
    totals = {}
    for file in trace.rglob("*"):
        try:
            if file.is_file():
                key = file.relative_to(trace).parts[0]
                totals[key] = totals.get(key, 0) + file.stat().st_size
        except FileNotFoundError:
            continue
    return totals


def trial(path, manifest, mode, probe, late_idle):
    image = manifest["image"]["image"]
    sdk = manifest["image"]["provenance"]["server"]
    mount = ("-v", f"{probe}:{sdk['path']}:ro") if probe else ()
    with (
        trial_containers(path, image, image, diagnostic=mode, probe_mount=mount) as (proc, target, client),
        (path / "resources.jsonl").open("w", buffering=1) as samples,
        (path / "calls.jsonl").open("w", buffering=1) as work,
    ):
        group = group_path(target)
        boot = json.loads((path / "boot.json").read_text())
        pid = boot["processes"][sdk["path"]]["pid"]
        require(
            sha(Path(f"/proc/{pid}/exe").read_bytes()) == (manifest["probe_sha"] or sdk["sha256"]),
            "wrong running server",
        )
        root = Path(f"/proc/{pid}/root")
        executable = os.readlink(f"/proc/{pid}/exe")
        require(probe or executable == sdk["path"], "unexpected SDK path")
        trace = root / "data/browserclaw/claw-sdk"
        counters = root / "tmp/neo-costs"
        last_pss = 0

        def capture(phase, edge=None, tabs=None):
            nonlocal last_pss
            row = sample(target, client)
            memory = edge is not None or row["ns"] - last_pss >= 200_000_000
            row.update(scan(group, executable, manifest["hz"], memory))
            if memory:
                last_pss = row["ns"]
            if edge is not None:
                row.update(edge=edge, system=pressure(group))
                if tabs is not None:
                    row["tabs"] = tabs
                if phase != "active" or edge in ("start", "drained", count - 1) or (edge + 1) % len(MIX) == 0:
                    row["storage"] = storage(trace)
                if probe and phase == "active" and edge in ("start", count - 1):
                    row["probe"] = {
                        key: [int(n), int(ns), int(size)]
                        for key, n, ns, size in map(str.split, counters.read_text().splitlines())
                    }
            print(json.dumps(dict(phase=phase, **row)), file=samples)

        def idle(phase, seconds):
            capture(phase, "start")
            until = time.monotonic() + seconds
            while time.monotonic() < until:
                time.sleep(min(0.05 if seconds <= 10 else 5, max(0, until - time.monotonic())))
                if time.monotonic() < until:
                    capture(phase)
            capture(phase, "end")

        def request(command, phase=None):
            proc.stdin.write((command + "\n").encode())
            proc.stdin.flush()
            until = time.monotonic() + 450
            while not select.select([proc.stdout], [], [], 0.025)[0]:
                require(time.monotonic() < until, "client deadline")
                if phase:
                    capture(phase)
            line = proc.stdout.readline()
            require(line, f"failed {command}, see {path}/client.log")
            return json.loads(line)

        idle("idle", 10)
        capture("warmup", "start")
        for i in range(len(SIZES)):
            record = request("start", "warmup")
            capture("warmup", i)
            print(json.dumps(record), file=work)
        setup = request("prepare")
        save(path / "setup.json", setup)
        count = 1 if mode in MICRO else len(MIX) * (BATCHES if mode in MEMORY else 1)
        capture("active", "start", setup["tabs"])
        for index in range(count):
            record = request("start", "active")
            if record.get("drained"):
                capture("active", "drained", record["tabs"])
                record = request("continue", "active")
            capture("active", index, setup["tabs"])
            print(json.dumps(record), file=work)
        cleanup = request("cleanup")
        save(path / "cleanup.json", cleanup)
        idle("post", 10)
        if late_idle:
            idle("late", late_idle)
        audit = request("audit")
        if probe:
            (path / "counters.tsv").write_bytes(counters.read_bytes())
    save(path / "diagnostic-audit.json", audit)
    return replay(path)


def run(args):
    require(
        platform.machine() == "aarch64" and docker("info", "-f", "{{.CgroupVersion}}") == "2",
        "need local Linux arm64 cgroup v2",
    )
    probe = args.probe_server
    manifest = dict(
        kind="diagnostic",
        scored=False,
        image=inspect_image(args.baseline, True),
        files={f: sha((HERE / f).read_bytes()) for f in FILES},
        fixtures={k: sha(v) for k, v in pages().items()},
        kernel=platform.release(),
        hz=os.sysconf("SC_CLK_TCK"),
        cpus=os.cpu_count(),
        docker=docker("version", "-f", "{{.Server.Version}}"),
        python=platform.python_version(),
        argv=sys.argv,
        start=time.time(),
        load=os.getloadavg(),
        rounds=args.rounds,
        modes=args.modes,
        probe_sha=sha(probe.read_bytes()) if probe else None,
        late_idle=args.late_idle,
    )
    save(args.out / "manifest.json", manifest)
    results = []
    for index in range(args.rounds):
        for mode in args.modes[:: -1 if index % 2 else 1]:
            path = args.out / f"{index + 1}-{mode}"
            path.mkdir()
            print(time.strftime("%FT%TZ", time.gmtime()), path, flush=True)
            save(path / "mode.json", dict(mode=mode, scored=False, start=time.time(), load=os.getloadavg()))
            try:
                require(
                    all(sha((HERE / f).read_bytes()) == h for f, h in manifest["files"].items()),
                    "diagnostic changed during run",
                )
                require(not docker("ps", "-q"), "engine busy")
                data = trial(path, manifest, mode, probe, args.late_idle)
            except (Exception, KeyboardInterrupt) as error:
                save(path / "failure.json", dict(reason=repr(error), time=time.time()))
                raise
            save(path / "summary.json", data)
            results.append(dict(path=path.name, finish=time.time(), load=os.getloadavg()))
            save(args.out / "completed.json", results)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--modes", nargs="+", choices=MODES, default=MODES)
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--probe-server", type=Path, help="read-only diagnostic binary mounted over A's SDK")
    parser.add_argument("--late-idle", type=int, default=0, help="extra idle seconds after cooldown")
    args = parser.parse_args()
    if args.rounds < 1 or args.late_idle < 0 or len(set(args.modes)) != len(args.modes):
        parser.error("need positive rounds, unique modes and a nonnegative idle window")
    if args.probe_server:
        args.probe_server = args.probe_server.resolve(strict=True)
    args.out.mkdir(parents=True)
    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGHUP, interrupted)
    try:
        with open("/var/lock/neo-efficiency.lock", "a+") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            lock.truncate(0)
            print(os.getpid(), args.out, file=lock, flush=True)
            run(args)
    except (Exception, KeyboardInterrupt) as error:
        save(args.out / "failure.json", dict(reason=repr(error), time=time.time()))
        raise


if __name__ == "__main__":
    main()
