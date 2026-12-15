"""Apply private patches without forwarding Git's input excerpts to public jobs."""

import subprocess
from pathlib import Path

from .extract.utils import GitError


def apply_patch_file(
    patch_path: Path,
    chromium_src: Path,
    *,
    dry_run: bool = False,
    ignore_whitespace: bool = True,
    timeout: int | None = None,
) -> tuple[bool, str | None]:
    """Check once, or try normal application followed by the three-way fallback.

    Git may quote hunk contents and filenames from inside a diff on either
    stream. Discard both at the process boundary. Callers attach the known
    patch path to the stage and exit status returned here.
    """
    stages = [["--check"]] if dry_run else [[], ["--3way"]]
    options = ["--ignore-whitespace"] if ignore_whitespace else []
    if not dry_run:
        options.append("--whitespace=nowarn")

    failures = []
    for stage in stages:
        command = ["git", "apply", *stage]
        label = " ".join(command)
        try:
            result = subprocess.run(
                [*command, *options, "-p1", str(patch_path)],
                cwd=chromium_src,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=timeout,
            )
        except subprocess.TimeoutExpired:
            # Preserve the batch runner's abort on timeout. A killed apply
            # may have left a partially changed tree.
            raise GitError(
                f"{patch_path}: {label} timed out after {timeout}s"
            ) from None
        except OSError as exc:
            raise GitError(
                f"{patch_path}: cannot run {label} (errno {exc.errno})"
            ) from None
        if result.returncode == 0:
            return True, None
        failures.append(f"{label} exited {result.returncode}")
    return False, ", ".join(failures)
