"""Keep this worktree's private patch clone current without disturbing developer work."""

import os
import re
import stat
from pathlib import Path
from tempfile import TemporaryDirectory

from ..lib.git import git_output as _git
from ..lib.git import git_path_records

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


def _pending_work(root: Path, *, include_paths: bool = True) -> str:
    # A normal status may refresh the developer's index even on a refusal.
    changes = _git(
        root, "--no-optional-locks", "status", "--porcelain", "--untracked-files=all"
    )
    if changes:
        return f"uncommitted changes\n{changes}" if include_paths else "uncommitted changes"
    # Status can report a clean tree even with edited files under these flags.
    for entry in git_path_records(root, "ls-files", "-v"):
        if entry[0].islower() or entry[0] == "S":
            flag = "skip-worktree" if entry[0].upper() == "S" else "assume-unchanged"
            return f"{flag} on {entry[2:]}" if include_paths else flag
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


def require_patches_sha(value: object) -> str:
    """Validate the canonical Git object ID shared by build and release evidence."""
    if (
        not isinstance(value, str)
        or not re.fullmatch(r"[0-9a-f]{40}", value)
        or value == "0" * 40
    ):
        raise ValueError("patches_sha must be a full Chromium patches commit SHA")
    return value


def release_patches_sha(root: Path) -> str:
    """Read the commit covering the Chromium pin and patch inputs without fetching."""
    # Git would otherwise walk up to the public checkout for a copied store.
    # A hosted runner can have a detached shallow checkout with no origin.
    try:
        _require_plain_clone(root)
        head = _git(root, "rev-parse", "--verify", "HEAD^{commit}")
        # Keep private status lines out of public build logs. Also check for
        # extra patch inputs hidden from status by global ignore rules.
        pending = _pending_work(root, include_paths=False)
        if not pending and git_path_records(
            root, "ls-files", "--others", "--", "CHROMIUM_VERSION", "BASE_COMMIT",
            "chromium_patches", "v8_patches", "series_patches",
        ):
            pending = "ignored patch inputs"
        if pending:
            raise ValueError(
                f"Release evidence requires a clean Chromium patches checkout ({pending})"
            )
    except (OSError, RuntimeError) as exc:
        raise ValueError("Cannot verify the Chromium patches checkout") from exc
    return require_patches_sha(head)


def _tips(root: Path, namespace: str) -> list[str]:
    return _git(root, "for-each-ref", "--format=%(objectname)", namespace).splitlines()


def _unpublished(
    root: Path, snapshot: Path, head: str, cached_origin: list[str]
) -> str:
    # --reference exposes local objects to the bare snapshot, but --all sees
    # only the selected source's refs. Check detached HEAD and every branch.
    local = _git(
        snapshot,
        "log",
        "-1",
        "--format=%h %s",
        head,
        *_tips(root, "refs/heads/"),
        "--not",
        "--all",
        *cached_origin,
        "--",
    )
    return f"unpushed commit {local}" if local else ""


# Map each (device, inode) to the original Git path to report on a conflict.
IgnoredEntries = dict[tuple[int, int], str]


def _ignored_entries(root: Path) -> IgnoredEntries:
    # A new file can replace a whole directory. Remember one ignored child
    # for each ancestor so the diagnostic names the work that would be lost.
    names = git_path_records(
        root, "ls-files", "--others", "--ignored", "--exclude-standard"
    )
    entries = {}
    for name in names:
        path = root
        for part in Path(name).parts:
            path = path / part
            info = path.lstat()
            entries[info.st_dev, info.st_ino] = name
    return entries


def _blocking_file(root: Path, incoming: str, ignored: IgnoredEntries) -> str:
    # Ask the checkout filesystem which entry each component selects. This
    # handles case and normalization aliases without folding distinct names.
    # Stop at symlinks and never follow them outside the checkout.
    path = root
    parts = Path(incoming).parts
    for depth, part in enumerate(parts, 1):
        path = path / part
        try:
            info = path.lstat()
        except FileNotFoundError:
            return ""
        local = ignored.get((info.st_dev, info.st_ino))
        if not local:
            return ""
        if depth == len(parts) or not stat.S_ISDIR(info.st_mode):
            return local
    return ""


def _ignored_collision(root: Path, snapshot: Path, head: str, target: str) -> str:
    ignored = _ignored_entries(root)
    if not ignored:
        return ""
    # Only newly occupied paths can collide with untracked work. Treat a
    # rename as delete/add so its destination is always checked.
    additions = ("--name-only", "--no-renames", "--diff-filter=A")
    incoming = git_path_records(snapshot, "diff", *additions, head, target, "--")
    for name in incoming:
        if local := _blocking_file(root, name, ignored):
            return f"ignored file in the way: {local}"
    return ""


def _switch(root: Path, head: str, target: str) -> str:
    if head == target:
        return head
    # Leave the developer's branch tip alone, even if it's called main.
    _git(root, "switch", "--detach", "--no-overwrite-ignore", target)
    return _git(root, "rev-parse", "HEAD")


def _snapshot_remote(root: Path, snapshot: Path, source: str) -> None:
    # Compare against a disposable snapshot first. Fetching into the checkout
    # itself would move origin refs even when we later discover unpublished work.
    _git(
        root,
        "clone",
        "--bare",
        "--no-local",
        "--reference",
        str(root),
        "--",
        source,
        str(snapshot),
    )


def _update(root: Path, snapshot: Path, ref: str, head: str) -> tuple[str, str]:
    origin = _git(root, "remote", "get-url", "origin")
    source = _source(origin)
    _snapshot_remote(root, snapshot, source)
    # An alternate source may have independent history. Only then credit old
    # origin tips. A stale tracking ref must never mask missing work on origin.
    refresh_origin = source == origin
    cached = [] if refresh_origin else _tips(root, "refs/remotes/origin/")
    unpublished = _unpublished(root, snapshot, head, cached)
    if unpublished:
        return head, unpublished
    target = _target(snapshot, ref, "refs/heads/")
    collision = _ignored_collision(root, snapshot, head, target)
    if collision:
        return head, collision
    # First durable write. A later switch failure can leave fetched objects
    # and tracking refs in place. Git checks for concurrent edits at switch.
    _fetch_snapshot(root, snapshot, target, refresh_origin)
    return _switch(root, head, target), ""


def _fetch_snapshot(
    root: Path, snapshot: Path, target: str, refresh_origin: bool
) -> None:
    # Prune only origin's tracking namespace to allow topic -> topic/next.
    # An alternate source contributes objects only. Neither source may prune
    # local tags or branches, even with fetch.pruneTags enabled.
    tracking = ["refs/heads/*:refs/remotes/origin/*"] if refresh_origin else []
    _git(
        root,
        "fetch",
        "--prune" if refresh_origin else "--no-prune",
        "--no-prune-tags",
        "--no-tags",
        "--no-write-fetch-head",
        "--refmap=",
        str(snapshot),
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
