#!/usr/bin/env bash
# The read token is step-scoped. Keep it out of shell and API debug logs.
{ set +x; } 2>/dev/null
set -euo pipefail
unset GH_DEBUG

# Resolve before matrix expansion. A called platform must reuse its parent's
# commit, even if main advances between products, architectures or retries.
sha="${PATCHES_REF:-}"
if [[ -n "${PATCHES_RESERVATION_SHA+x}" ]]; then
  # Only the reservation that won publication owns the nightly pin. Never
  # fall back to main, even for an empty output or a pre-split reservation.
  [[ "$PATCHES_RESERVATION_SHA" =~ ^[0-9a-f]{40}$ ]]
  sha="$(git show -s --format='%(trailers:key=Chromium-Patches,valueonly,separator=%x2C)' "$PATCHES_RESERVATION_SHA")"
elif [[ -z "$sha" ]]; then
  # Failed-job retries can reuse a successful parent's output. An all-jobs
  # retry with no saved input must not select today's main for the same run.
  # Only nightlies reconcile a candidate against a durable reservation first.
  if [[ "${GITHUB_RUN_ATTEMPT:-}" != 1 && "${1:-}" != --nightly-candidate ]]; then
    echo "::error::Missing original Chromium patches pin. Re-run failed jobs or start a new dispatch." >&2
    exit 1
  fi
  : "${GH_TOKEN:?A read token is required to resolve the Chromium patches}"
  sha="$(gh api repos/browseros-ai/chromium-patches/git/ref/heads/main --jq .object.sha)"
fi
if ! [[ "$sha" =~ ^[0-9a-f]{40}$ ]]; then
  echo "::error::Expected a full Chromium patches commit SHA" >&2
  exit 1
fi
echo "sha=$sha" >> "$GITHUB_OUTPUT"
