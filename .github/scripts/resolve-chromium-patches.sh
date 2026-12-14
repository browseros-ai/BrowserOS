#!/usr/bin/env bash
set -euo pipefail

# Resolve before matrix expansion. A called platform must reuse its parent's
# commit, even if main advances between products, architectures or retries.
sha="${PATCHES_REF:-}"
if [[ -z "$sha" ]]; then
  : "${GH_TOKEN:?A read token is required to resolve the Chromium patches}"
  sha="$(gh api repos/browseros-ai/chromium-patches/git/ref/heads/main --jq .object.sha)"
fi
if ! [[ "$sha" =~ ^[0-9a-f]{40}$ ]]; then
  echo "::error::Expected a full Chromium patches commit SHA" >&2
  exit 1
fi
echo "sha=$sha" >> "$GITHUB_OUTPUT"
