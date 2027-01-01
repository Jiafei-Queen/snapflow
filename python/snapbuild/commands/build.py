"""`mach build` and `mach check` subcommands."""

from __future__ import annotations

import argparse

from snapbuild.commands.fetch import check_ort_arch
from snapbuild.common import (
    MachError,
    require_tool,
    run,
    strip_leading_double_dash,
    windows_ort_arch_for_target,
)


def register(subparsers: argparse._SubParsersAction[argparse.ArgumentParser]) -> None:
    build_parser = subparsers.add_parser(
        "build",
        help="Build SnapFlow with Cargo",
    )
    build_parser.add_argument(
        "--release",
        action="store_true",
        help="Build with the release profile",
    )
    build_parser.add_argument(
        "--target",
        default=None,
        help="Cargo target triple (e.g. x86_64-pc-windows-msvc)",
    )
    build_parser.add_argument(
        "--locked",
        action="store_true",
        help="Pass --locked to cargo",
    )
    build_parser.add_argument(
        "--no-default-features",
        action="store_true",
        help="Pass --no-default-features to cargo",
    )
    build_parser.add_argument(
        "--features",
        default=None,
        help="Comma-separated Cargo features to enable",
    )
    build_parser.add_argument(
        "--skip-ort-check",
        action="store_true",
        help="Skip verifying bundled Windows ONNX Runtime DLLs before building",
    )
    build_parser.add_argument(
        "cargo_args",
        nargs=argparse.REMAINDER,
        help="Additional arguments passed through to cargo build (prefix with --)",
    )
    build_parser.set_defaults(handler=cmd_build)

    check_parser = subparsers.add_parser(
        "check",
        help="Run cargo check (and optionally clippy / rustfmt)",
    )
    check_parser.add_argument(
        "--target",
        default=None,
        help="Cargo target triple",
    )
    check_parser.add_argument(
        "--all-targets",
        action="store_true",
        help="Pass --all-targets to cargo check / clippy",
    )
    check_parser.add_argument(
        "--clippy",
        action="store_true",
        help="Run cargo clippy instead of plain cargo check",
    )
    check_parser.add_argument(
        "--fmt",
        action="store_true",
        help="Also run `cargo fmt --check`",
    )
    check_parser.add_argument(
        "--no-default-features",
        action="store_true",
        help="Pass --no-default-features to cargo",
    )
    check_parser.add_argument(
        "--features",
        default=None,
        help="Comma-separated Cargo features to enable",
    )
    check_parser.add_argument(
        "--skip-ort-check",
        action="store_true",
        help="Skip verifying bundled Windows ONNX Runtime DLLs",
    )
    check_parser.add_argument(
        "cargo_args",
        nargs=argparse.REMAINDER,
        help="Additional arguments passed through to cargo (prefix with --)",
    )
    check_parser.set_defaults(handler=cmd_check)


def _ensure_windows_ort(target: str | None, skip: bool) -> None:
    if skip:
        return
    arch = windows_ort_arch_for_target(target)
    if arch is None:
        return
    invalid = check_ort_arch(arch)
    if invalid:
        raise MachError(
            f"Windows {arch} ONNX Runtime files are missing or invalid "
            f"({', '.join(invalid)}); run `./mach fetch ort --arch {arch}` first"
        )


def cmd_build(args: argparse.Namespace) -> int:
    require_tool("cargo", "install Rust from https://rustup.rs")
    _ensure_windows_ort(args.target, args.skip_ort_check)

    cmd = ["cargo", "build"]
    if args.release:
        cmd.append("--release")
    if args.target:
        cmd.extend(["--target", args.target])
    if args.locked:
        cmd.append("--locked")
    if args.no_default_features:
        cmd.append("--no-default-features")
    if args.features:
        cmd.extend(["--features", args.features])
    cmd.extend(strip_leading_double_dash(args.cargo_args))

    run(cmd)
    return 0


def cmd_check(args: argparse.Namespace) -> int:
    require_tool("cargo", "install Rust from https://rustup.rs")
    _ensure_windows_ort(args.target, args.skip_ort_check)

    if args.fmt:
        run(["cargo", "fmt", "--all", "--", "--check"])

    cmd = ["cargo", "clippy" if args.clippy else "check"]
    if args.target:
        cmd.extend(["--target", args.target])
    if args.all_targets:
        cmd.append("--all-targets")
    if args.no_default_features:
        cmd.append("--no-default-features")
    if args.features:
        cmd.extend(["--features", args.features])
    cmd.extend(strip_leading_double_dash(args.cargo_args))

    run(cmd)
    return 0
