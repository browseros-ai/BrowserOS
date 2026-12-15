#!/usr/bin/env bash
# Hosted runners start with a public checkout. Keep Git's private diagnostics
# (including commit authors in debug mode) out of the runner log and trace files.
{ set +x; } 2>/dev/null
set -euo pipefail
exec 3>&2 2>/dev/null
trap 'rc=$?; if (( rc )); then printf "::error::Chromium patches checkout failed (exit %d)\n" "$rc" >&3; fi' EXIT
unset "${!GIT_TRACE@}" GIT_CURL_VERBOSE

repo=https://github.com/browseros-ai/chromium-patches.git
target=browser/chromium
# macOS Bash 3.2 does not honor errexit on a failed [[ ... ]] command.
[[ "${PATCHES_SHA:-}" =~ ^[0-9a-f]{40}$ && -n "${CHROMIUM_PATCHES_TOKEN:-}" ]] || exit 1
[[ -n "${GITHUB_STEP_SUMMARY:-}" && ! -e "$target" && ! -L "$target" ]] || exit 1
git init --quiet --template= "$target" >/dev/null
cd "$target"

# Replace any inherited credential store for this fetch only. The helper
# expands the environment variable when Git asks for this repository's URL.
(
  export GIT_TERMINAL_PROMPT=0 GIT_CONFIG_COUNT=3
  export GIT_CONFIG_KEY_0=credential.helper GIT_CONFIG_VALUE_0=
  export GIT_CONFIG_KEY_1=credential.useHttpPath GIT_CONFIG_VALUE_1=true
  export GIT_CONFIG_KEY_2="credential.$repo.helper"
  export GIT_CONFIG_VALUE_2='!f() { if [ "$1" = get ]; then printf "username=x-access-token\npassword=%s\n" "$CHROMIUM_PATCHES_TOKEN"; fi; }; f'
  git fetch --quiet --depth=1 --no-tags --no-recurse-submodules "$repo" "$PATCHES_SHA"
) >/dev/null
unset CHROMIUM_PATCHES_TOKEN
git checkout --quiet --detach FETCH_HEAD >/dev/null
head="$(git rev-parse --verify HEAD)"
[[ "$head" == "$PATCHES_SHA" ]] || exit 1

# Count NUL-delimited entries so unusual filenames never become log lines.
files="$(git ls-files -z | {
  count=0
  while IFS= read -r -d '' _; do ((count += 1)); done
  printf '%d' "$count"
})"
printf 'patches=%s\n' "$head" >> "$GITHUB_STEP_SUMMARY"
printf 'patches=%s files=%s\n' "$head" "$files"
