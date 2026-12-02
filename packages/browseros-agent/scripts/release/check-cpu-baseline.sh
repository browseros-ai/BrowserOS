#!/usr/bin/env bash
# Boot a built BrowserClaw server on the oldest CPU the release supports.
#
# Usage: check-cpu-baseline.sh <binary> <rust-target>
#
# Runs the binary under qemu user-mode emulation with old CPU models and
# requires /system/health to answer. An instruction the model lacks (AVX2, FMA,
# BMI2, SSE4, ...) on the startup path kills the process with SIGILL, so this
# fails exactly where an old machine would. qemu also reports the model's CPUID,
# so runtime-dispatched code (aws-lc, ring, memchr) takes its baseline path.
#
# x86_64: qemu64 is x86-64-v1 (+SSE3); SandyBridge is the oldest CPU users run
# (SSE4.2 + AVX, no AVX2/FMA). aarch64: cortex-a53 is plain ARMv8.0-A.
# Override the models with CPU_BASELINE_MODELS="model1 model2".
set -euo pipefail

binary="$(realpath "$1")"
rust_target="$2"

case "$rust_target" in
  x86_64-unknown-linux-gnu)
    qemu=qemu-x86_64
    models="${CPU_BASELINE_MODELS:-qemu64 SandyBridge}"
    ;;
  aarch64-unknown-linux-gnu)
    qemu=qemu-aarch64
    models="${CPU_BASELINE_MODELS:-cortex-a53}"
    ;;
  *)
    echo "No CPU baseline check for $rust_target"
    exit 0
    ;;
esac

if ! command -v "$qemu" >/dev/null; then
  echo "::error::$qemu is required (apt-get install qemu-user)"
  exit 1
fi

# The runner image decides the C compiler's default -march (Ubuntu 26.04
# runners default to x86-64-v3). Log it so an ISA problem is easy to trace;
# .cargo/config.toml pins the C/C++ dependencies to the baseline regardless.
if command -v cc >/dev/null; then
  echo "Host C compiler default: $(cc -Q --help=target 2>/dev/null | awk '$1 == "-march=" { print $2 }')"
fi
apt-config dump 2>/dev/null | grep -i 'Architecture-Variants' || true

free_port() {
  python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'
}

status=0
for model in $models; do
  work="$(mktemp -d)"
  port="$(free_port)"
  cdp_port="$(free_port)"
  mkdir -p "$work/.browseros"
  printf '{"ports":{"server":%s,"cdp":%s}}\n' "$port" "$cdp_port" > "$work/.browseros/config.json"
  log="$work/server.log"

  # CLAW_ANALYTICS_ENABLED=0: the release binary embeds the PostHog key, and a
  # CI boot must not report server_started for a fresh random identity.
  HOME="$work" CLAW_ANALYTICS_ENABLED=0 "$qemu" -cpu "$model" "$binary" --config="$work/.browseros/config.json" > "$log" 2>&1 &
  pid=$!

  healthy=false
  for _ in $(seq 1 120); do
    if ! kill -0 "$pid" 2>/dev/null; then
      break
    fi
    if curl -fsS --max-time 2 "http://127.0.0.1:$port/system/health" >/dev/null 2>&1; then
      healthy=true
      break
    fi
    sleep 1
  done
  # Stay up past the first health answer: SQLite and the browser connection
  # loop initialize on background threads.
  if [ "$healthy" = true ]; then
    sleep 5
    kill -0 "$pid" 2>/dev/null || healthy=false
  fi

  if [ "$healthy" = true ]; then
    echo "CPU baseline OK on $model: /system/health answered and the server stayed up"
    kill -TERM "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  else
    code=0
    if kill -0 "$pid" 2>/dev/null; then
      kill -KILL "$pid" 2>/dev/null || true
      echo "::error::BrowserClaw server did not answer /system/health on $model within 120s"
    else
      wait "$pid" || code=$?
      echo "::error::BrowserClaw server exited with status $code on CPU model $model" \
        "(132 = SIGILL: the binary uses an instruction this CPU lacks)"
    fi
    tail -n 30 "$log" || true
    status=1
  fi
  rm -rf "$work"
done

exit "$status"
