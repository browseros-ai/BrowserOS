"""Run Git in a selected checkout and keep URL credentials out of build logs."""

import os
import re
import subprocess
from pathlib import Path

# A trace can echo even a malformed URL. Hide everything through the last
# userinfo separator in the authority if the password contains a raw @.
_URL_CREDENTIALS_RE = re.compile(r"://[^/\s]+@")
_CHECKOUT_CONFIG = {"core.bare", "core.worktree"}


# A hook or CI process can export another checkout's Git paths. Keep
# credentials, config and SSH settings, but let cwd select the repository.
_REPOSITORY_ENV = {
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_PREFIX",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_NAMESPACE",
    "GIT_QUARANTINE_PATH",
    "GIT_SHALLOW_FILE",
    "GIT_GRAFT_FILE",
    "GIT_REPLACE_REF_BASE",
    "GIT_CONFIG",
}


def redact_git_credentials(text: str) -> str:
    return _URL_CREDENTIALS_RE.sub("://***@", text)


def _filter_parent_parameters(parameters: str) -> str:
    # A parent git -c passes 'key=value' or 'key'='value' to its hooks.
    # Match whole arguments, including quoted spaces and backslash escapes,
    # so credential headers and helpers keep their original quoting.
    arguments = re.findall(r"(?:'[^']*'|\\.|[^\s'\\])+", parameters)
    return " ".join(
        arg
        for arg in arguments
        if arg.partition("=")[0].strip("'").lower() not in _CHECKOUT_CONFIG
    )


def _filter_numbered_config(env: dict[str, str]) -> None:
    # CI can pass checkout settings alongside credentials and URL rewrites.
    # Preserve the latter in order. Git requires contiguous key/value indices.
    count = int(env.get("GIT_CONFIG_COUNT", "0") or "0")
    kept = 0
    for index in range(count):
        key = env.pop(f"GIT_CONFIG_KEY_{index}", None)
        value = env.pop(f"GIT_CONFIG_VALUE_{index}", None)
        if key is None or value is None:
            raise ValueError(f"Incomplete Git configuration at index {index}")
        if key.lower() in _CHECKOUT_CONFIG:
            continue
        env[f"GIT_CONFIG_KEY_{kept}"] = key
        env[f"GIT_CONFIG_VALUE_{kept}"] = value
        kept += 1
    if kept != count:
        env["GIT_CONFIG_COUNT"] = str(kept)


def _git_environment() -> dict[str, str]:
    env = {k: v for k, v in os.environ.items() if k not in _REPOSITORY_ENV}
    if "GIT_CONFIG_PARAMETERS" in env:
        env["GIT_CONFIG_PARAMETERS"] = _filter_parent_parameters(
            env["GIT_CONFIG_PARAMETERS"]
        )
    _filter_numbered_config(env)
    return env


def _git_bytes(root: Path, *args: str) -> bytes:
    """Run Git with the selected checkout's index, worktree and object database."""
    try:
        result = subprocess.run(
            ["git", *args],
            cwd=root,
            env=_git_environment(),
            capture_output=True,
            check=True,
        )
    except subprocess.CalledProcessError as exc:
        # Keep Git's diagnostic without echoing the clone command and its URL.
        reason = redact_git_credentials(exc.stderr.decode(errors="replace").strip())
        raise RuntimeError(reason or f"git {args[0]} failed in {root}") from None
    return result.stdout


def git_output(root: Path, *args: str) -> str:
    """Decode Git's line-oriented output for commands and diagnostics."""
    return _git_bytes(root, *args).decode(errors="replace").rstrip("\r\n")


def git_path_records(root: Path, command: str, *args: str) -> list[str]:
    """Split Git's -z protocol before decoding paths with filesystem semantics."""
    # Text mode folds CR into LF. Replacement decoding can also collapse two
    # different filenames. os.fsdecode preserves native path bytes on POSIX.
    raw = _git_bytes(root, command, "-z", *args)
    return [os.fsdecode(record) for record in raw.split(b"\0") if record]
