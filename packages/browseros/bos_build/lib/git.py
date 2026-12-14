"""Run Git in a selected checkout and keep URL credentials out of build logs."""

import os
import re
import subprocess
from pathlib import Path

_URL_CREDENTIALS_RE = re.compile(r"://[^/@\s]+@")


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


def git_output(root: Path, *args: str) -> str:
    """Run Git with the selected checkout's index, worktree and object database."""
    env = {k: v for k, v in os.environ.items() if k not in _REPOSITORY_ENV}
    try:
        result = subprocess.run(
            ["git", *args],
            cwd=root,
            env=env,
            capture_output=True,
            text=True,
            errors="replace",
            check=True,
        )
    except subprocess.CalledProcessError as exc:
        # Keep Git's diagnostic without echoing the clone command and its URL.
        reason = redact_git_credentials(exc.stderr.strip())
        raise RuntimeError(reason or f"git {args[0]} failed in {root}") from None
    return result.stdout.rstrip("\n")
