#!/usr/bin/env python3
"""Run the SDK orders benchmark on a local Linux Docker Engine with cgroup v2."""

import argparse
import contextlib
import fcntl
import json
import os
import platform
import re
import secrets
import select
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from efficiency_orders import MIX, SIZES, pages, require, sha
from efficiency_stats import DELIVERY, EXPECTED, PAIRS, compare, noise, replay

HERE = Path(__file__).resolve().parent
SCRIPTS = ("efficiency_client.py", "efficiency_orders.py", "accept_client.py", "smoke.py")
CAPS = ("SETUID", "SETGID", "CHOWN", "FOWNER", "DAC_OVERRIDE", "KILL")
PIN = "8748f36cc8e6f080a7bbda9ce894fbca02baed6d"
PERIOD = 0.05


def docker(*args, timeout=40):
    return subprocess.check_output(["docker", *args], text=True, timeout=timeout).strip()


def save(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")


def inspect_image(image, baseline):
    require(re.fullmatch(r"sha256:[0-9a-f]{64}", image), "use an immutable image ID")
    info = json.loads(docker("image", "inspect", image))[0]
    require(
        info["Id"] == image and info["Architecture"] == "arm64" and info["Os"] == "linux",
        "wrong image identity or platform",
    )
    labels = info["Config"]["Labels"]
    run = ("run", "--rm", "--network=none", "--entrypoint", "sh", image, "-ec")
    proof = json.loads(docker(*run, "cat /usr/share/neo-sdk/provenance.json"))
    server = proof["server"]
    require(
        proof["arch"] == "arm64"
        and proof["dirty"] is False
        and not proof["captchaKeys"]
        and proof["revision"] == labels["org.opencontainers.image.revision"]
        and (not baseline or proof["revision"] == PIN)
        and proof["browser"]["version"] == "0.53.0.1"
        and server["binary"] == "browseros-claw-sdk"
        and proof["source_digest"] == server["source_digest"],
        "wrong SDK provenance",
    )
    pin = HERE.joinpath("browser.lock").read_bytes()
    require(
        sha(pin) == "c9a302a980bb3327aab3cd191ab5b96b2a42aec978b23301d74720915aefb801", "browser lock changed"
    )
    checks = docker(
        *run,
        """sha256sum /usr/share/neo-sdk/browser.lock /usr/local/bin/slimviewer "$(neo-server-info path)"
cat /usr/share/neo-sdk/source-digest
echo
dpkg-query -W browserclaw | cut -f2""",
    ).splitlines()
    require(
        [line.split()[0] for line in checks if line]
        == [
            sha(pin),
            proof["slimviewer"]["sha256"],
            server["sha256"],
            proof["source_digest"],
            proof["browser"]["deb"],
        ],
        "installed files differ",
    )
    docker(
        "run",
        "--rm",
        "--network=none",
        "--user",
        "neo",
        "--entrypoint",
        "test",
        image,
        "-r",
        "/etc/neo/openbox-rc.xml",
    )
    browser_sha = docker(*run, "sha256sum /usr/lib/browserclaw/browserclaw").split()[0]
    return dict(image=image, labels=labels, provenance=proof, browser_sha=browser_sha)


def counters(path):
    return {k: int(v) for k, v in (line.split() for line in path.read_text().splitlines())}


def identity(pid):
    proc = Path("/proc") / str(pid)
    start = (proc / "stat").read_text().rsplit(")", 1)[1].split()[19]
    group = next(line[3:] for line in (proc / "cgroup").read_text().splitlines() if line.startswith("0::"))
    return dict(pid=pid, start=start, group=group)


def container(name, image):
    info = json.loads(docker("inspect", name))[0]
    require(
        info["Image"] == image
        and info["State"]["Running"]
        and not info["State"]["OOMKilled"]
        and info["RestartCount"] == 0,
        "wrong container or restart",
    )
    ident = identity(info["State"]["Pid"])
    require(info["Id"] in ident["group"], "expected a private Docker cgroup")
    require(
        str(ident["pid"]) in (group_path(ident) / "cgroup.procs").read_text().split(),
        "container PID outside sampled group",
    )
    return ident


def group_path(ident):
    return Path("/sys/fs/cgroup") / ident["group"].lstrip("/")


def sample(ident, client):
    require(identity(ident["pid"]) == ident, "target PID or cgroup changed")
    group = group_path(ident)
    stamp = time.monotonic_ns()
    cpu = counters(group / "cpu.stat")
    memory = int((group / "memory.current").read_text())
    stat = counters(group / "memory.stat")
    return dict(
        ns=stamp,
        cpu=cpu,
        memory=memory,
        stat={k: stat[k] for k in ("anon", "file", "shmem")},
        events=counters(group / "memory.events"),
        swap=int((group / "memory.swap.current").read_text()),
        client_us=counters(group_path(client) / "cpu.stat")["usage_usec"],
    )


def pressure(group):
    return {
        key: (group / key).read_text()
        for key in ("cpu.pressure", "io.pressure", "memory.pressure", "io.stat", "memory.peak")
        if (group / key).exists()
    }


def services(flags, target, viewer=True):
    """A supervisor can replace the browser or server without restarting Docker."""
    result = {}
    for name in (
        "Xvnc",
        "openbox",
        "/usr/local/bin/slimviewer",
        "--browseros-proxy-port=9010",
        "/usr/lib/browserclaw/BrowserClawServer/default/resources/bin/browseros-claw-server",
    ):
        matches = [line.split()[0] for line in flags.splitlines() if name in line.split()]
        if not viewer and name == "/usr/local/bin/slimviewer":
            require(not matches, "viewer still running")
            continue
        require(len(matches) == 1, f"expected one {name} process")
        ident = identity(int(matches[0]))
        require(group_path(ident).is_relative_to(group_path(target)), f"{name} outside target")
        result[name] = ident
    return result


@contextlib.contextmanager
def trial_containers(path, image, helper, *, diagnostic=None, probe_mount=()):
    """Use unique names so even a failed docker run can be unwound without touching peers."""
    name = "neo-eff-" + secrets.token_hex(8)
    viewer = diagnostic != "viewer-off"
    require(diagnostic or not probe_mount, "profiling is diagnostic only")
    driver, volume, sockets = name + "-client", name + "-data", name + "-socket"
    label = ("--label", "neo.efficiency=" + name)
    with tempfile.TemporaryDirectory() as tmp, contextlib.ExitStack() as stack:

        def cleanup(*args):
            result = subprocess.run(["docker", *args], timeout=40, capture_output=True, text=True)
            if result.returncode and "no such" not in result.stderr.lower():
                raise RuntimeError(f"cleanup failed: {result.stderr.strip()}")

        token = Path(tmp, "token")
        token.write_text(secrets.token_hex(24))
        token.chmod(0o644)
        token_mount = ("-v", f"{token}:/token:ro")
        stack.callback(cleanup, "network", "rm", name)
        docker("network", "create", "--internal", *label, name)
        for vol in (volume, sockets):
            stack.callback(cleanup, "volume", "rm", vol)
            docker("volume", "create", *label, vol)
        stack.callback(cleanup, "rm", "-f", name)
        caps = [flag for cap in CAPS for flag in ("--cap-add", cap)]
        args = [
            "run",
            "-d",
            "--name",
            name,
            *label,
            "--network",
            name,
            "--memory",
            "3g",
            "--memory-swap",
            "3g",
            "--shm-size",
            "1g",
            "--stop-timeout",
            "25",
            "--cap-drop",
            "ALL",
            *caps,
            "--security-opt",
            "no-new-privileges",
            "-v",
            f"{volume}:/data",
            "-v",
            f"{sockets}:/run/neo",
            *token_mount,
            "-e",
            "CLAW_HOST_TOKEN_FILE=/token",
            "-e",
            "NEO_HOST_GID=2005",
            *([] if viewer else ["-e", "NEO_SLIMVIEWER=0"]),
            *probe_mount,
            image,
        ]
        save(path / "command.json", args)
        start = time.monotonic()
        docker(*args)
        stack.callback(cleanup, "stop", name)
        target = container(name, image)
        deadline = start + 90
        while docker("inspect", "-f", "{{.State.Health.Status}}", name) != "healthy":
            require(time.monotonic() < deadline, "health deadline")
            time.sleep(0.25)
        scripts = Path(tmp, "scripts")
        scripts.mkdir()
        scripts.chmod(0o755)
        scripts_needed = (*SCRIPTS, "diagnostic_client.py") if diagnostic else SCRIPTS
        for file in scripts_needed:
            copy = scripts / file
            copy.write_bytes((HERE / file).read_bytes())
            copy.chmod(0o644)
        stack.callback(cleanup, "rm", "-f", driver)
        log = stack.enter_context((path / "client.log").open("w"))
        command = [
            "docker",
            "run",
            "-i",
            "--name",
            driver,
            *label,
            "--network",
            "container:" + name,
            "--no-healthcheck",
            "--cap-drop",
            "ALL",
            "--user",
            "2001:2005",
            *token_mount,
            "-v",
            f"{sockets}:/run/neo:ro",
            "-v",
            f"{scripts}:/bench:ro",
            "--entrypoint",
            "python3",
            helper,
            "-Bu",
            *(["/bench/diagnostic_client.py", diagnostic] if diagnostic else ["/bench/efficiency_client.py"]),
        ]
        save(path / "client-command.json", command)
        proc = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log)
        try:
            require(
                select.select([proc.stdout], [], [], max(0, deadline - time.monotonic()))[0], "ready deadline"
            )
            line = proc.stdout.readline()
            require(line, f"client startup failed, see {path}/client.log")
            hello = json.loads(line)
            ready = time.monotonic() - start
            require(ready <= 90, "readiness deadline")
            client = container(driver, helper)
            group = group_path(target)
            require(
                client["group"] != target["group"]
                and not group_path(client).is_relative_to(group)
                and not group_path(identity(os.getpid())).is_relative_to(group),
                "sampler or client in target",
            )
            engine = json.loads(docker("exec", name, "curl", "-fsS", "http://127.0.0.1:9110/json/version"))[
                "Browser"
            ]
            require(engine == "Chrome/158.0.8127.18", "wrong Chromium engine")
            flags = docker("top", name, "-eo", "pid,args")
            processes = services(flags, target, viewer)
            config = json.loads(docker("inspect", name))[0]
            env = {
                k: v
                for k, v in (s.split("=", 1) for s in config["Config"]["Env"])
                if k in ("NEO_SCREEN", "NEO_SOFTWARE_GRAPHICS", "NEO_MCP_REMOTE", "BROWSERCLAW_HOSTED_MODE")
            }
            require(
                env
                == {
                    "NEO_SCREEN": "1600x1000",
                    "NEO_SOFTWARE_GRAPHICS": "true",
                    "NEO_MCP_REMOTE": "false",
                    "BROWSERCLAW_HOSTED_MODE": "1",
                }
                and config["HostConfig"]["ShmSize"] == 1024**3
                and not config["HostConfig"]["PortBindings"],
                "wrong image defaults or shared memory",
            )
            for flag in (
                "Xvnc",
                "1600x1000",
                *(["slimviewer"] if viewer else []),
                "--disable-gpu-compositing",
                "--disable-browseros-metrics",
                "--browseros-proxy-port=9010",
            ):
                require(flag in flags, f"missing {flag}")
            limits = {
                k: (group / k).read_text().strip()
                for k in ("cpu.max", "cpuset.cpus.effective", "memory.max", "memory.swap.max")
            }
            require(
                limits["memory.max"] == str(3 * 1024**3) and limits["memory.swap.max"] == "0",
                "wrong memory limits",
            )
            save(
                path / "boot.json",
                dict(
                    target=target,
                    client=client,
                    sampler=identity(os.getpid()),
                    processes=processes,
                    settings=hello["settings"],
                    engine=engine,
                    ready_s=ready,
                    limits=limits,
                    env=env,
                    flags=[
                        f
                        for f in flags.split()
                        if f.startswith(("--browseros-proxy-port=", "--disable-", "--enable-features="))
                    ],
                ),
            )
            yield proc, target, client
            require(container(name, image) == target and container(driver, helper) == client, "restart")
            current = services(docker("top", name, "-eo", "pid,args"), target, viewer)
            require(current == processes, "service restart")
            proc.stdin.write(b"finish\n")
            proc.stdin.flush()
            require(proc.wait(timeout=5) == 0, "client exit failure")
        finally:
            with contextlib.suppress(BrokenPipeError):
                proc.stdin.close()
            if proc.poll() is None:
                try:
                    proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
            proc.stdout.close()


def measure(path, image, helper):
    """The sampler owns both edges. Allow one workflow in flight so each reply
    closes exactly one interval. Request the audit after post-idle to keep its
    host reads out of both the active and retained-memory measurements.
    """
    path.mkdir()
    with (
        trial_containers(path, image, helper) as (proc, target, client),
        (path / "samples.jsonl").open("w", buffering=1) as samples,
        (path / "work.jsonl").open("w", buffering=1) as work,
    ):

        def capture(phase, edge=None):
            data = sample(target, client)
            if edge is not None:
                data.update(edge=edge, system=pressure(group_path(target)))
            print(json.dumps(dict(phase=phase, **data)), file=samples)

        def idle(phase):
            capture(phase, "start")
            until = time.monotonic() + 10
            while time.monotonic() + PERIOD < until:
                time.sleep(PERIOD)
                capture(phase)
            time.sleep(max(0, until - time.monotonic()))
            capture(phase, "end")

        idle("idle")
        for index, size in enumerate(SIZES + MIX):
            phase = "warmup" if index < len(SIZES) else "active"
            if index in (0, len(SIZES)):
                capture(phase, "start")
            proc.stdin.write(b"start\n")
            proc.stdin.flush()
            until = time.monotonic() + 450
            while not select.select([proc.stdout], [], [], PERIOD)[0]:
                require(time.monotonic() < until, "client deadline")
                capture(phase)
            line = proc.stdout.readline()
            capture(phase, index)
            require(line, f"client failed during workflow {index}, see {path}/client.log")
            data = json.loads(line)
            require(data["index"] == index and data["size"] == size, "wrong workflow")
            print(line.decode().rstrip(), file=work)
        idle("post")
        proc.stdin.write(b"audit\n")
        proc.stdin.flush()
        require(select.select([proc.stdout], [], [], 25)[0], "missing post-run audit")
        audit = json.loads(proc.stdout.readline())
    # Publish the audit only after the live process checks and teardown succeeded.
    save(path / "audit.json", audit)


def benchmark(baseline, candidate, out):
    require(
        platform.system() == "Linux"
        and platform.machine() == "aarch64"
        and docker("info", "-f", "{{.CgroupVersion}}") == "2",
        "need local Linux arm64 cgroup v2",
    )
    images = {"A": baseline, "B": candidate or baseline}
    proofs = {side: inspect_image(image, side == "A") for side, image in images.items()}
    require(proofs["A"]["browser_sha"] == proofs["B"]["browser_sha"], "different browser binaries")
    inputs = {
        f: sha((HERE / f).read_bytes())
        for f in (*SCRIPTS, "efficiency.py", "efficiency_stats.py", "browser.lock")
    }
    manifest = dict(
        images=proofs,
        pilot=dict(signature=EXPECTED, delivery=DELIVERY),
        files=inputs,
        fixtures={k: sha(v) for k, v in pages().items()},
        kernel=platform.release(),
        cpus=os.cpu_count(),
        python=platform.python_version(),
        docker=docker("version", "-f", "{{.Server.Version}}"),
        start=time.time(),
        load=os.getloadavg(),
        argv=sys.argv,
        cadence_ms=PERIOD * 1000,
    )
    save(out / "manifest.json", manifest)
    pairs = []
    fixed = None
    for index in range(PAIRS):
        pair = {}
        for side in "AB" if index % 2 == 0 else "BA":
            path = out / f"{index + 1}-{side}"
            print(path, flush=True)
            require(
                all(sha((HERE / name).read_bytes()) == digest for name, digest in inputs.items()),
                "benchmark changed during comparison",
            )
            require(not docker("ps", "-q"), "another container is running on this engine")
            try:
                measure(path, images[side], baseline)
                data = replay(path)
            except (Exception, KeyboardInterrupt) as error:
                if path.is_dir():
                    save(path / "failure.json", dict(errors=1, reason=repr(error), time=time.time()))
                raise
            boot = json.loads((path / "boot.json").read_text())
            data.update(image=images[side], ready_s=boot["ready_s"], finish=time.time(), load=os.getloadavg())
            save(path / "summary.json", data)
            config = (data["signature"], boot["limits"], boot["settings"], boot["engine"], boot["env"])
            if fixed is None:
                fixed = config
            require(config == fixed, f"settings, engine, limits or work changed in {path}")
            pair[side] = data
        pairs.append(pair)
        save(out / "pairs.json", pairs)
    metrics = compare(pairs)
    result = dict(metrics=metrics, pairs=len(pairs), errors=0, signature=fixed[0])
    if candidate is None:
        result["noise_pct"] = noise(metrics)
        result["investigate"] = [k for k in ("cpu_s", "peak_mib") if result["noise_pct"][k] > 10]
    return result


def interrupted(*_):
    raise KeyboardInterrupt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True)
    parser.add_argument("--candidate")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(exist_ok=True, parents=True)
    if any(args.out.iterdir()):
        parser.error("use an empty output directory")
    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGHUP, interrupted)
    try:
        with open("/var/lock/neo-efficiency.lock", "a+") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            lock.truncate(0)
            print(os.getpid(), args.out, file=lock, flush=True)
            result = benchmark(args.baseline, args.candidate, args.out)
            save(args.out / "summary.json", result)
            print(json.dumps(result))
    except (Exception, KeyboardInterrupt) as error:
        save(
            args.out / "failure.json",
            dict(errors=1, type=type(error).__name__, reason=str(error), time=time.time()),
        )
        raise


if __name__ == "__main__":
    main()
