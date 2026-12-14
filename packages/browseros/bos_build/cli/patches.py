"""Manage the separate Git checkout that supplies Chromium patches to this worktree."""

import os
import re
import subprocess
from pathlib import Path

import typer

from ..lib import paths

DEFAULT_REPO = "https://github.com/browseros-ai/chromium-patches.git"

app = typer.Typer(
    no_args_is_help=True,
    pretty_exceptions_enable=False,
    pretty_exceptions_show_locals=False,
)


def _git(root: Path, *args: str) -> str:
    try:
        result = subprocess.run(
            ["git", *args],
            cwd=root,
            capture_output=True,
            text=True,
            errors="replace",
            check=True,
        )
    except subprocess.CalledProcessError as exc:
        # Keep Git's diagnostic without echoing the clone command and its URL.
        typer.echo(exc.stderr.strip() or f"git {args[0]} failed in {root}", err=True)
        raise typer.Exit(1) from exc
    except OSError as exc:
        typer.echo(str(exc), err=True)
        raise typer.Exit(1) from exc
    return result.stdout.strip()


def _target(root: Path, ref: str) -> str:
    # Resolve names only in origin's namespace. A branch name like "1580"
    # could otherwise resolve to a stale local branch or an abbreviated SHA.
    if not re.fullmatch(r"[0-9a-fA-F]{40}", ref):
        branches = _git(
            root,
            "for-each-ref",
            "--format=%(refname:strip=3) %(objectname)",
            "refs/remotes/origin/",
        )
        for line in branches.splitlines():
            name, sha = line.split(" ", 1)
            if ref == name:
                return sha
    if re.fullmatch(r"[0-9a-fA-F]{4,40}", ref):
        sha = _git(root, "rev-parse", "--verify", f"{ref}^{{commit}}")
        if sha.startswith(ref.lower()):
            return sha
    typer.echo(f"Unknown patches branch or commit: {ref}", err=True)
    raise typer.Exit(1)


def _prepare(root: Path) -> str:
    """Return a description of work to preserve, or leave a clean clone ready."""
    if not root.exists() and not root.is_symlink():
        repo = os.environ.get("BROWSEROS_PATCHES_REPO") or DEFAULT_REPO
        _git(
            root.parent,
            "clone",
            "--origin=origin",
            "--branch=main",
            "--",
            repo,
            str(root),
        )
        return ""

    # Git walks up to the public worktree from an ordinary directory. Never
    # let a missing .git or a link to a shared clone redirect a switch there.
    if (
        root.is_symlink()
        or not (root / ".git").exists()
        or Path(_git(root, "rev-parse", "--show-toplevel")).resolve() != root.resolve()
    ):
        typer.echo(f"Expected a separate Git checkout at {root}", err=True)
        raise typer.Exit(1)

    changes = _git(root, "status", "--porcelain", "--untracked-files=all")
    if changes:
        return f"uncommitted changes\n{changes}"

    # A paused Git operation can have a clean index between steps. Its HEAD
    # still belongs to that operation until the developer finishes or aborts it.
    git_dir = Path(_git(root, "rev-parse", "--absolute-git-dir"))
    for marker, operation in (
        ("MERGE_HEAD", "merge"),
        ("rebase-merge", "rebase"),
        ("rebase-apply", "rebase or am"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
        ("sequencer", "cherry-pick or revert"),
        ("BISECT_START", "bisect"),
    ):
        if (git_dir / marker).exists():
            return f"git {operation} in progress"

    # Refresh all origin branches even in a single-branch clone. Pruning
    # keeps deleted remote branches from masking work that is now local only.
    _git(
        root,
        "fetch",
        "--prune",
        "--no-tags",
        "--no-write-fetch-head",
        "--refmap=",
        "origin",
        "refs/heads/*:refs/remotes/origin/*",
    )
    # Include detached HEAD as well as branches without an upstream.
    local = _git(
        root,
        "log",
        "-1",
        "--format=%h %s",
        "HEAD",
        "--branches",
        "--not",
        "--remotes=origin",
        "--",
    )
    return f"unpushed commit {local}" if local else ""


@app.command()
def ensure(
    ref: str | None = typer.Option(
        None, help="Commit or remote branch (default: main)"
    ),
) -> None:
    """Clone or update Chromium patches.

    Keeps local work in place and exits with an error if --ref was requested.
    """
    root = paths.default_patch_root()
    work = _prepare(root)
    head = _git(root, "rev-parse", "HEAD")
    if work:
        typer.echo(f"Keeping {root} with {work}", err=True)
    else:
        target = _target(root, ref if ref is not None else "main")
        if target != head:
            # Leave the developer's branch tip alone, even if it's called main.
            _git(root, "switch", "--detach", "--no-overwrite-ignore", target)
            head = _git(root, "rev-parse", "HEAD")
    typer.echo(f"patches={head}")
    if work and ref is not None:
        raise typer.Exit(1)
