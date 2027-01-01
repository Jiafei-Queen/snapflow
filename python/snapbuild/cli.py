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


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    handler = getattr(args, "handler", None)
    if handler is None:
        parser.print_help()
        return 2
    try:
        return int(handler(args))
    except MachError as error:
        print(f"error: {error}", file=sys.stderr)
        return error.exit_code
    except KeyboardInterrupt:
        print("\ninterrupted", file=sys.stderr)
        return 130
