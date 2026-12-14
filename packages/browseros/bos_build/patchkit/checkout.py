"""Keep this worktree's private patch clone current without disturbing developer work."""

import os
import re
from pathlib import Path
from tempfile import TemporaryDirectory

from ..lib.git import git_output as _git

DEFAULT_REPO = "https://github.com/browseros-ai/chromium-patches.git"


def _source(fallback: str) -> str:
    # Git runs in different directories for clone and update. Resolve a relative
    # override at the call site, leaving URLs and scp-style remotes to Git.
    repo = os.environ.get("BROWSEROS_PATCHES_REPO")
    if not repo:
        return fallback
    if ":" in repo.partition("/")[0] or Path(repo).is_absolute():
        return repo
    return str(Path(repo).resolve())


def _branch_tip(root: Path, name: str, namespace: str) -> str | None:
    refs = _git(root, "for-each-ref", "--format=%(refname) %(objectname)", namespace)
    for line in refs.splitlines():
        branch, sha = line.split(" ", 1)
        if branch == namespace + name:
            return sha
    return None


def _target(root: Path, ref: str, namespace: str) -> str:
    # A remote branch named "1580" wins over an abbreviated SHA or local branch.
    if not re.fullmatch(r"[0-9a-fA-F]{40}", ref):
        branch = _branch_tip(root, ref, namespace)
        if branch:
            return branch
    if re.fullmatch(r"[0-9a-fA-F]{4,40}", ref):
        sha = _git(root, "rev-parse", "--verify", f"{ref}^{{commit}}")
        # Both callers supply a fresh clone with only published refs. Its
        # object database may also contain unpublished objects via --reference.
        published = _git(root, "for-each-ref", "--count=1", f"--contains={sha}")
        if published and sha.startswith(ref.lower()):
            return sha
    raise ValueError(f"Unknown patches branch or commit: {ref}")


def _is_link(path: Path) -> bool:
    # Windows junctions can redirect the checkout just like symbolic links.
    return path.is_symlink() or path.is_junction()


def _require_plain_clone(root: Path) -> None:
    # The index, refs and objects must belong to this checkout. A .git file
    # can select a linked worktree whose fetch would update a sibling's refs.
    metadata = root / ".git"
    if _is_link(root) or _is_link(metadata) or not metadata.is_dir():
        raise ValueError(f"Expected a separate Git clone at {root}")
    locations = _git(
        root,
        "rev-parse",
        "--path-format=absolute",
        "--show-toplevel",
        "--git-common-dir",
    )
    if [Path(p).resolve() for p in locations.splitlines()] != [
        root.resolve(),
        metadata.resolve(),
    ]:
        raise ValueError(f"Expected a separate Git clone at {root}")


def _pending_work(root: Path) -> str:
    # A normal status may refresh the developer's index even on a refusal.
    changes = _git(
        root, "--no-optional-locks", "status", "--porcelain", "--untracked-files=all"
    )
    if changes:
        return f"uncommitted changes\n{changes}"
    # Status can report a clean tree even with edited files under these flags.
    for entry in _git(root, "ls-files", "-v", "-z").split("\0"):
        if entry and (entry[0].islower() or entry[0] == "S"):
            flag = "skip-worktree" if entry[0].upper() == "S" else "assume-unchanged"
            return f"{flag} on {entry[2:]}"
    return _pending_operation(root / ".git")


def _pending_operation(git_dir: Path) -> str:
    # A paused Git operation can have a clean index between steps. Its HEAD
    # still belongs to that operation until the developer finishes or aborts it.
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
    return ""


def _tips(root: Path, namespace: str) -> list[str]:
    return _git(root, "for-each-ref", "--format=%(objectname)", namespace).splitlines()


def _unpublished(root: Path, remote: Path, head: str, using_origin: bool) -> str:
    # --reference lets the bare clone see local objects, but its refs belong
    # solely to the remote. Include detached HEAD and every local branch.
    # An override may have independent history. Also credit work already
    # published to the original source without contacting or modifying it.
    published = [] if using_origin else _tips(root, "refs/remotes/origin/")
    local = _git(
        remote,
        "log",
        "-1",
        "--format=%h %s",
        head,
        *_tips(root, "refs/heads/"),
        "--not",
        "--all",
        *published,
        "--",
    )
    return f"unpushed commit {local}" if local else ""


def _ignored_collision(root: Path, remote: Path, target: str) -> str:
    # Git normally overwrites ignored files on switch. Check the incoming tree
    # before fetching, including file/directory replacements in either direction.
    ignored = _git(
        root, "ls-files", "-z", "--others", "--ignored", "--exclude-standard"
    )
    if not ignored:
        return ""
    paths = _git(remote, "ls-tree", "-rz", "--name-only", target)
    incoming = {Path(name) for name in paths.split("\0") if name}
    occupied = incoming | {parent for path in incoming for parent in path.parents}
    for name in ignored.rstrip("\0").split("\0"):
        path = Path(name)
        if path in occupied or incoming.intersection(path.parents):
            return f"ignored file in the way: {name}"
    return ""


def _switch(root: Path, head: str, target: str) -> str:
    if head == target:
        return head
    # Leave the developer's branch tip alone, even if it's called main.
    _git(root, "switch", "--detach", "--no-overwrite-ignore", target)
    return _git(root, "rev-parse", "HEAD")


def _snapshot_remote(root: Path, remote: Path) -> bool:
    # Compare against a disposable snapshot first. Fetching into the checkout
    # itself would move origin refs even when we later discover unpublished work.
    origin = _git(root, "remote", "get-url", "origin")
    repo = _source(origin)
    _git(
        root,
        "clone",
        "--bare",
        "--no-local",
        "--reference",
        str(root),
        "--",
        repo,
        str(remote),
    )
    return repo == origin


def _update(root: Path, remote: Path, ref: str, head: str) -> tuple[str, str]:
    using_origin = _snapshot_remote(root, remote)
    unpublished = _unpublished(root, remote, head, using_origin)
    if unpublished:
        return head, unpublished
    target = _target(remote, ref, "refs/heads/")
    collision = _ignored_collision(root, remote, target)
    if collision:
        return head, collision
    _fetch_snapshot(root, remote, target, using_origin)
    return _switch(root, head, target), ""


def _fetch_snapshot(root: Path, remote: Path, target: str, using_origin: bool) -> None:
    # An override selects this run's source. It must never reconfigure origin
    # or put another repository's branch tips in origin's namespace.
    tracking = ["refs/heads/*:refs/remotes/origin/*"] if using_origin else []
    _git(
        root,
        "fetch",
        "--no-tags",
        "--no-write-fetch-head",
        "--refmap=",
        str(remote),
        target,
        *tracking,
    )


def _clone(root: Path, requested: str) -> str:
    # Resolve the pin before populating the worktree. A bad pin must not leave
    # a --no-checkout clone that looks like local deletions on the next run.
    with TemporaryDirectory(dir=root.parent) as tmp:
        clone = Path(tmp) / root.name
        args = ("clone", "--origin=origin", "--no-checkout", "--")
        _git(root.parent, *args, _source(DEFAULT_REPO), str(clone))
        target = _target(clone, requested, "refs/remotes/origin/")
        selection = ["--guess", "main"] if requested == "main" else ["--detach", target]
        _git(clone, "switch", *selection)
        head = _git(clone, "rev-parse", "HEAD")
        clone.rename(root)
        return head


def ensure_checkout(root: Path, ref: str | None) -> tuple[str, str]:
    """Return the checked-out SHA and any reason the checkout was preserved."""
    requested = ref if ref is not None else "main"
    if not root.exists() and not _is_link(root):
        return _clone(root, requested), ""

    _require_plain_clone(root)
    head = _git(root, "rev-parse", "HEAD")
    pending = _pending_work(root)
    if pending:
        return head, pending
    with TemporaryDirectory() as tmp:
        return _update(root, Path(tmp), requested, head)
