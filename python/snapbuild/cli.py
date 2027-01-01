"""Top-level command parser and dispatch for `./mach`."""

from __future__ import annotations

import argparse
import sys
from typing import Sequence

from snapbuild.commands import assets, build, dev, doctor, fetch, package, test
from snapbuild.common import MachError


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="mach",
        description="SnapFlow build, test, asset, and packaging entry point.",
    )
    subparsers = parser.add_subparsers(dest="command", metavar="<COMMAND>")

    build.register(subparsers)
    test.register(subparsers)
    package.register(subparsers)
    fetch.register(subparsers)
    assets.register(subparsers)
    dev.register(subparsers)
    doctor.register(subparsers)

    return parser


def split_passthrough(argv: Sequence[str]) -> tuple[list[str], list[str]]:
    """Split CLI arguments at the first `--` into mach args and passthrough args."""
    items = list(argv)
    if "--" in items:
        idx = items.index("--")
        return items[:idx], items[idx + 1 :]
    return items, []


def parse_argv(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = build_parser()
    raw = list(sys.argv[1:] if argv is None else argv)
    mach_argv, passthrough = split_passthrough(raw)
    args = parser.parse_args(mach_argv)
    if passthrough and not getattr(args, "accepts_passthrough", False):
        command = getattr(args, "command", None) or "mach"
        raise MachError(f"`mach {command}` does not accept `--` passthrough arguments")
    args.passthrough = passthrough
    return args


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_parser()
    try:
        args = parse_argv(argv)
        handler = getattr(args, "handler", None)
        if handler is None:
            parser.print_help()
            return 2
        return int(handler(args))
    except MachError as error:
        print(f"error: {error}", file=sys.stderr)
        return error.exit_code
    except KeyboardInterrupt:
        print("\ninterrupted", file=sys.stderr)
        return 130
