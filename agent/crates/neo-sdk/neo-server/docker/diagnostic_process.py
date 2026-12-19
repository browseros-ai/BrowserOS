"""Attribute a private cgroup to Linux process lifetimes, keeping gaps and residuals visible."""

import os
import time
from collections import Counter
from pathlib import Path
from typing import NamedTuple

from efficiency_orders import require


class RollupKiB(NamedTuple):
    """Field order matches the per-process arrays in saved smaps samples."""

    pss: int
    private: int
    anon: int
    file: int
    shmem: int


def classify(exe, cmdline, sdk):
    if exe == sdk:
        return "sdk"
    if exe == "/usr/lib/browserclaw/browserclaw":
        # Chromium rewrites a child's argv as one space-separated process title.
        args = cmdline.replace(b"\0", b" ").split()
        role = next((arg[7:].decode("ascii", "replace") for arg in args if arg.startswith(b"--type=")), "")
        return {
            "": "browser",
            "renderer": "renderer",
            "gpu-process": "gpu",
            "utility": "utility",
            "zygote": "zygote",
        }.get(role, "chromium-other")
    return {
        "Xvnc": "xvnc",
        "Xtigervnc": "xvnc",
        "openbox": "openbox",
        "slimviewer": "viewer",
    }.get(Path(exe).name, "other")


def parse_stat(text):
    fields = text.rsplit(")", 1)[1].split()
    return int(fields[19]), int(fields[11]) + int(fields[12])


def scan(group, sdk, hz, memory):
    """Read start ticks on both sides of procfs lookups. Exits can race any read."""
    start = time.monotonic_ns()
    boot_ticks = int(time.clock_gettime(time.CLOCK_BOOTTIME) * hz)
    pids = {int(pid) for file in group.rglob("cgroup.procs") for pid in file.read_text().split()}
    result = dict(boot_ticks=boot_ticks, processes=[], missed=[])
    if memory:
        result.update(smaps={}, smaps_missed=[])
    for pid in sorted(pids):
        proc = Path("/proc") / str(pid)
        rollup = None
        try:
            born, ticks = parse_stat((proc / "stat").read_text())
            exe = os.readlink(proc / "exe")
            cmdline = (proc / "cmdline").read_bytes()
            if memory:
                try:
                    values = {
                        line.split(":")[0]: int(line.split()[1])
                        for line in (proc / "smaps_rollup").read_text().splitlines()[1:]
                    }
                    rollup = RollupKiB(
                        pss=values["Pss"],
                        private=values["Private_Clean"] + values["Private_Dirty"],
                        anon=values["Pss_Anon"],
                        file=values["Pss_File"],
                        shmem=values["Pss_Shmem"],
                    )
                except (OSError, KeyError):
                    result["smaps_missed"].append(pid)
            if parse_stat((proc / "stat").read_text())[0] != born:
                result["missed"].append(pid)
                continue
        except OSError:
            result["missed"].append(pid)
            continue
        result["processes"].append([pid, born, classify(exe, cmdline, sdk), ticks])
        if rollup is not None:
            result["smaps"][str(pid)] = rollup
    result["scan_ns"] = time.monotonic_ns() - start
    return result


def account(samples, hz, cpu_s):
    """A later read can recover an earlier miss, but cannot recover an unseen process's exit ticks."""
    last = {}
    ticks = Counter()
    initial = samples[0]["boot_ticks"]
    for sample in samples:
        for pid, born, group, total in sample["processes"]:
            key = pid, born
            previous = last.get(key, 0 if born > initial else total)
            require(total >= previous, "process counter reset")
            ticks[group] += total - previous
            last[key] = total
    first, end = (set((p, b) for p, b, *_ in s["processes"]) for s in (samples[0], samples[-1]))
    return dict(
        cpu_s={k: v / hz for k, v in ticks.items()},
        unassigned_s=cpu_s - sum(ticks.values()) / hz,
        identities=len(last),
        new=len(last.keys() - first),
        gone=len(last.keys() - end),
        missed_reads=sum(len(s["missed"]) for s in samples),
        reads=sum(len(s["processes"]) for s in samples),
    )


def snapshot_memory(sample):
    pss, private, anon, file, shmem = (Counter() for _ in range(5))
    for pid, _, group, _ in sample["processes"]:
        if (row := sample["smaps"].get(str(pid))) is not None:
            rollup = RollupKiB(*row)
            pss[group] += rollup.pss
            private[group] += rollup.private
            anon[group] += rollup.anon
            file[group] += rollup.file
            shmem[group] += rollup.shmem
    return dict(
        pss_kib=dict(pss),
        private_kib=dict(private),
        anon_kib=dict(anon),
        file_kib=dict(file),
        shmem_kib=dict(shmem),
        covered=len(sample["smaps"]),
        listed=len(sample["processes"]) + len(sample["missed"]),
        remainder_kib=sample["memory"] / 1024 - sum(pss.values()),
    )
