#!/usr/bin/env bash
# The signing runner reuses a checkout across releases. Git moves tracked files
# on checkout but leaves ignored caches behind. Run after the verified sync and
# before Bun or Cargo can populate the new destinations.
set -euo pipefail

legacy_workspace=browseros-agent
old="packages/$legacy_workspace"
[[ -d "$old" && ! -L packages && ! -L "$old" ]] || exit 0
[[ -d agent && ! -L agent && -f agent/package.json ]] || exit 1

move_cache() {
  local relative="$1" src="$old/$1" dst="agent/$1" tracked
  [[ -d "$src" && ! -L "$src" && ! -e "$dst" && ! -L "$dst" ]] || return 0
  # A package directory itself can be a link. Never follow an old path out of
  # the checkout or move a cache into a redirected destination.
  [[ "$(cd "$src" && pwd -P)" == "$(pwd -P)/$src" ]] || return 0
  [[ "$(cd "${dst%/*}" && pwd -P)" == "$(pwd -P)/${dst%/*}" ]] || return 0
  tracked="$(git ls-files -- "$src" "$dst")"
  [[ -z "$tracked" ]] || return 0
  git check-ignore -q -- "$src" || return 0
  git check-ignore -q -- "$dst/" || return 0
  mv -n "$src" "$dst"
  echo "Migrated agent/$relative"
}

# Only the workspace root owns Cargo output. In particular, src/target is Rust
# source. Bun also keeps dependencies alongside individual package manifests.
move_cache target
move_cache node_modules
while IFS= read -r -d '' manifest; do
  relative="${manifest#agent/}"
  move_cache "${relative%/*}/node_modules"
done < <(git ls-files -z -- 'agent/*/package.json')
