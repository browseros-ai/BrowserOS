"""Manage the separate Git checkout that supplies Chromium patches to this worktree."""

import typer

from ..lib import paths
from ..patchkit.checkout import ensure_checkout

app = typer.Typer(
    no_args_is_help=True,
    pretty_exceptions_enable=False,
    pretty_exceptions_show_locals=False,
)


@app.command(
    help=(
        "Clone or update patches. Local work stays in place and blocks --ref.\n\n"
        "Files marked assume-unchanged or skip-worktree can hide edits. Even when "
        "status looks clean, ensure keeps the checkout and leaves those flags set."
    )
)
def ensure(
    ref: str | None = typer.Option(
        None, help="Commit or remote branch (default: main)"
    ),
) -> None:
    root = paths.default_patch_root()
    try:
        head, preserved = ensure_checkout(root, ref)
    except (OSError, ValueError, RuntimeError) as exc:
        typer.echo(str(exc), err=True)
        raise typer.Exit(1) from exc
    if preserved:
        typer.echo(f"Keeping {root} with {preserved}", err=True)
    # The footer always identifies the checkout on disk. Callers must check
    # the exit status before treating that commit as a successful pin.
    typer.echo(f"patches={head}")
    if preserved and ref is not None:
        raise typer.Exit(1)
