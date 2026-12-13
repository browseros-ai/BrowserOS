#!/usr/bin/env python3
"""run_smoke.py — wrapper-pack smoke runner (extends Agent 31's style).

Agent 31's suite discriminates buggy-vs-fixed fakes for the SERVER
contract. This runner discriminates nothing: it proves each wrapper-pack
component behaves with FAKE transports (no network, no neo, no installs):

    python3 run_smoke.py             # all suites; exit 0 iff every suite passes
    python3 run_smoke.py --only 02-retry   # substring filter on suite names

Writes results.json beside this file. Stdlib only.
"""
from __future__ import annotations

import argparse
import json
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
PACK = HERE.parent
PY = sys.executable


def run_suite(name: str, argv: list[str], cwd: Path) -> dict:
    t0 = time.monotonic()
    try:
        proc = subprocess.run(argv, cwd=str(cwd), capture_output=True,
                              text=True, timeout=120)
        out = (proc.stdout or "") + (proc.stderr or "")
        ok = proc.returncode == 0
    except subprocess.TimeoutExpired as e:
        out = f"TIMEOUT after 120s: {e}"
        ok = False
    # last meaningful summary line for the report table
    tail = ""
    for line in reversed(out.strip().splitlines()):
        if line.strip():
            tail = line.strip()
            break
    return {"suite": name, "ok": ok, "seconds": round(time.monotonic() - t0, 2),
            "summary": tail[:200], "output_tail": "\n".join(out.strip().splitlines()[-6:])}


def config_text_checks() -> list[tuple[str, bool]]:
    """06-config-snippets: TEXT ONLY — verify banners + key knobs present."""
    checks = []
    snippets = {
        "litellm": PACK / "06-config-snippets" / "litellm-mcp.yaml.snippet",
        "opencode": PACK / "06-config-snippets" / "opencode-mcp.json.snippet",
        "watchdog": PACK / "06-config-snippets" / "watchdog-probe.sh.snippet",
    }
    texts = {}
    for label, path in snippets.items():
        text = path.read_text(encoding="utf-8") if path.exists() else ""
        texts[label] = text
        checks.append((f"{label}: exists + NOT APPLIED banner",
                       "NOT APPLIED" in text))
    lit = texts.get("litellm", "")
    checks.append(("litellm: timeout + max_concurrent_requests knobs",
                   "timeout:" in lit and "max_concurrent_requests" in lit))
    checks.append(("litellm: 60/60 coincidence rationale present",
                   "60/60" in lit or "coincidence" in lit))
    opc = texts.get("opencode", "")
    checks.append(("opencode: guarded + direct entries distinguished",
                   "browseros-neo-guarded" in opc and "9010" in opc))
    wd = texts.get("watchdog", "")
    checks.append(("watchdog: -m 8 before / -m raise after shown",
                   "-m 8" in wd and "PROBE_TIMEOUT" in wd))
    toml = PACK / "config.example.toml"
    checks.append(("config.example.toml: gate/retry/router/watchdog sections",
                   toml.exists() and "[gate]" in toml.read_text(encoding="utf-8")
                   and "[watchdog]" in toml.read_text(encoding="utf-8")))
    return checks


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--only", help="substring filter on suite names")
    args = ap.parse_args()
    only = args.only.lower() if args.only else None

    suites = [
        ("01-gate JS neo-guard (agent07 copy)",
         ["node", "--test", "neo-guard.test.js"], PACK / "01-gate"),
        ("01-gate PY open_gate (agent17 copy)",
         [PY, "-m", "unittest", "test_open_gate"], PACK / "01-gate"),
        ("02-retry PY ladder (new)",
         [PY, "-m", "unittest", "test_retry_client"], PACK / "02-retry"),
        ("02-retry JS ladder (new mirror)",
         ["node", "--test", "retry_backoff.test.mjs"], PACK / "02-retry"),
        ("03-router slicing+fetch+discover fakes (new+agent15/22)",
         [PY, "-m", "unittest", "test_router"], PACK / "03-router"),
        ("04-groupid recorder (new)",
         [PY, "-m", "unittest", "test_groupid_recorder"], PACK / "04-groupid"),
        ("05-human-help poller vs agent19 service fake (new+copy)",
         [PY, "-m", "unittest", "test_human_help_poller"], PACK / "05-human-help"),
    ]
    rows = []
    for name, argv, cwd in suites:
        if only and only not in name.lower():
            continue
        row = run_suite(name, argv, cwd)
        rows.append(row)
        print(f"{'PASS' if row['ok'] else 'FAIL'}  {row['suite']}  "
              f"({row['seconds']}s)  {row['summary']}")

    if not only or "06" in only or "config" in only:
        t0 = time.monotonic()
        checks = config_text_checks()
        ok = all(v for _, v in checks)
        failed = [k for k, v in checks if not v]
        rows.append({"suite": "06-config text snippets (not applied)",
                     "ok": ok, "seconds": round(time.monotonic() - t0, 2),
                     "summary": f"{sum(v for _, v in checks)}/{len(checks)} text checks"
                                + (f"; FAILED: {failed}" if failed else ""),
                     "output_tail": ""})
        print(f"{'PASS' if ok else 'FAIL'}  06-config text snippets (not applied)  "
              f"({sum(v for _, v in checks)}/{len(checks)} checks)")

    out_path = HERE / "results.json"
    out_path.write_text(json.dumps(
        {"suites": rows, "all_ok": all(r["ok"] for r in rows)}, indent=2) + "\n",
        encoding="utf-8")
    passed = sum(1 for r in rows if r["ok"])
    print(f"\n{passed}/{len(rows)} suites passed; results: {out_path}")
    return 0 if rows and all(r["ok"] for r in rows) else 1


if __name__ == "__main__":
    sys.exit(main())
