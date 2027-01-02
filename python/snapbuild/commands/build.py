"""`mach build` and `mach check` subcommands."""

from __future__ import annotations

import argparse
import re

from snapbuild.commands.fetch import check_ort_arch
from snapbuild.common import (
    MachError,
    require_tool,
    run,
    windows_ort_arch_for_target,
)

FLAVORS = ("portable", "desktop", "cli")


def resolve_cargo_feature_args(
    *,
    flavor: str | None,
    target: str | None,
    no_default_features: bool,
    features: str | None,
) -> tuple[list[str], bool]:
    """Translate `--flavor` or explicit feature flags into Cargo args and ORT embed check."""
    is_win64 = windows_ort_arch_for_target(target) is not None

    if no_default_features or features is not None:
        if flavor is not None:
            raise MachError(
                "--flavor cannot be combined with --no-default-features or --features"
            )
        cargo_args: list[str] = []
        if no_default_features:
            cargo_args.append("--no-default-features")
        if features:
            cargo_args.extend(["--features", features])
        enabled = {item for item in re.split(r"[,\s]+", features or "") if item}
        embeds_ort = is_win64 and (not no_default_features or "embed-ort" in enabled)
        return cargo_args, embeds_ort

    effective = flavor or "portable"
    if effective == "portable":
        return [], is_win64
    if effective == "desktop":
        if is_win64:
            return ["--no-default-features", "--features", "desktop,ort-dynamic"], False
        return ["--no-default-features", "--features", "desktop"], False
    if effective == "cli":
        if is_win64:
            return ["--no-default-features", "--features", "embed-ort"], True
        return ["--no-default-features"], False

    raise MachError(f"unknown build flavor: {effective}")


def ensure_windows_ort(target: str | None, *, needed: bool, skip: bool) -> None:
    if skip or not needed:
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


def register(subparsers: argparse._SubParsersAction[argparse.ArgumentParser]) -> None:
    build_parser = subparsers.add_parser(
        "build",
        help="Build SnapFlow with Cargo",
    )
    build_parser.add_argument(
        "--flavor",
        choices=FLAVORS,
        default=None,
        help="Distribution flavor: portable (default), desktop (no embedded Windows ORT), or cli (headless)",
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
    build_parser.set_defaults(handler=cmd_build, accepts_passthrough=True)

    check_parser = subparsers.add_parser(
        "check",
        help="Run cargo check (and optionally clippy / rustfmt)",
    )
    check_parser.add_argument(
        "--flavor",
        choices=FLAVORS,
        default=None,
        help="Distribution flavor: portable (default), desktop, or cli",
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
    check_parser.set_defaults(handler=cmd_check, accepts_passthrough=True)


def cmd_build(args: argparse.Namespace) -> int:
    require_tool("cargo", "install Rust from https://rustup.rs")
    feature_args, embeds_ort = resolve_cargo_feature_args(
        flavor=args.flavor,
        target=args.target,
        no_default_features=args.no_default_features,
        features=args.features,
    )
    ensure_windows_ort(args.target, needed=embeds_ort, skip=args.skip_ort_check)

    cmd = ["cargo", "build"]
    if args.release:
        cmd.append("--release")
    if args.target:
        cmd.extend(["--target", args.target])
    if args.locked:
        cmd.append("--locked")
    cmd.extend(feature_args)
    cmd.extend(getattr(args, "passthrough", []))

    run(cmd)
    return 0


def cmd_check(args: argparse.Namespace) -> int:
    require_tool("cargo", "install Rust from https://rustup.rs")
    feature_args, embeds_ort = resolve_cargo_feature_args(
        flavor=args.flavor,
        target=args.target,
        no_default_features=args.no_default_features,
        features=args.features,
    )
    ensure_windows_ort(args.target, needed=embeds_ort, skip=args.skip_ort_check)

    if args.fmt:
        run(["cargo", "fmt", "--all", "--", "--check"])

    cmd = ["cargo", "clippy" if args.clippy else "check"]
    if args.target:
        cmd.extend(["--target", args.target])
    if args.all_targets:
        cmd.append("--all-targets")
    cmd.extend(feature_args)
    cmd.extend(getattr(args, "passthrough", []))

    run(cmd)
    return 0
