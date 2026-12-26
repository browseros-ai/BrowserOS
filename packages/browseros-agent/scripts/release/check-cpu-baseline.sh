#!/usr/bin/env bash
# Usage: check-cpu-baseline.sh <binary> <rust-target>
# Boot the binary under qemu-user on old CPU models and require /system/health.
# Override models with CPU_BASELINE_MODELS.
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

if command -v cc >/dev/null; then
  echo "Host C compiler default: $(cc -Q --help=target 2>/dev/null | awk '$1 == "-march=" { print $2 }')"
fi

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

  # The release binary embeds a PostHog key; don't report CI boots.
  HOME="$work" CLAW_ANALYTICS_ENABLED=0 "$qemu" -cpu "$model" "$binary" --config="$work/.browseros/config.json" > "$log" 2>&1 &
  pid=$!

  deadline=$((SECONDS + 120))
  healthy=false
  while [ "$SECONDS" -lt "$deadline" ]; do
    if ! kill -0 "$pid" 2>/dev/null; then
      break
    fi
    if curl -fsS --connect-timeout 1 --max-time 1 \
        "http://127.0.0.1:$port/system/health" >/dev/null 2>&1; then
      healthy=true
      break
    fi
    sleep 1
  done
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
