#!/usr/bin/env bash
# Even in a debug run, never trace the token check or Git's credential exchange.
{ set +x; } 2>/dev/null
set -euo pipefail
unset "${!GIT_TRACE@}" GIT_CURL_VERBOSE

# The persistent build tree lives outside GITHUB_WORKSPACE. Give only this
# invocation of patches ensure a read credential, without writing it to a
# remote URL, a config file, or the runner account's normal credential store.
[[ "$PATCHES_SHA" =~ ^[0-9a-f]{40}$ ]] || exit 1
: "${CHROMIUM_PATCHES_TOKEN:?Missing read token for Chromium patches}"
export BROWSEROS_PATCHES_REPO=https://github.com/browseros-ai/chromium-patches.git
export GIT_TERMINAL_PROMPT=0
export GIT_CONFIG_COUNT=3
export GIT_CONFIG_KEY_0=credential.helper GIT_CONFIG_VALUE_0=
export GIT_CONFIG_KEY_1=credential.useHttpPath GIT_CONFIG_VALUE_1=true
export GIT_CONFIG_KEY_2="credential.$BROWSEROS_PATCHES_REPO.helper"
# Keep the token reference literal until Git requests credentials for this URL.
export GIT_CONFIG_VALUE_2='!f() { if [ "$1" = get ]; then printf "username=x-access-token\npassword=%s\n" "$CHROMIUM_PATCHES_TOKEN"; fi; }; f'

# Git can print private commit subjects. Publish only the verified SHA.
if ! uv run browseros patches ensure --ref "$PATCHES_SHA" >/dev/null 2>&1; then
  echo "::error::Cannot prepare the pinned Chromium patches. Check builder access and local changes."
  exit 1
fi
test "$(git -C ../../browser/chromium rev-parse HEAD)" = "$PATCHES_SHA"
echo "patches=$PATCHES_SHA" | tee -a "$GITHUB_STEP_SUMMARY"
