"""`mach test` subcommand."""

from __future__ import annotations

import argparse
import os
import sys

from snapbuild.commands.build import FLAVORS, ensure_windows_ort, resolve_cargo_feature_args
from snapbuild.common import (
    REPO_ROOT,
    MachError,
    host_os,
    require_tool,
    run,
)


def register(subparsers: argparse._SubParsersAction[argparse.ArgumentParser]) -> None:
    parser = subparsers.add_parser(
        "test",
        help="Run Rust or build-system test suites",
    )
    parser.add_argument(
        "suite",
        nargs="?",
        choices=[
            "rust",
            "cli",
            "ocr-e2e",
            "translate-e2e",
            "macos-capture",
            "mach",
            "all",
        ],
        default="rust",
        help="Test suite to run (default: rust)",
    )
    parser.add_argument(
        "--flavor",
        choices=FLAVORS,
        default=None,
        help="Distribution flavor for rust tests: portable (default), desktop, or cli",
    )
    parser.add_argument(
        "--release",
        action="store_true",
        help="Run Cargo tests in release mode",
    )
    parser.add_argument(
        "--target",
        default=None,
        help="Cargo target triple",
    )
    parser.add_argument(
        "--no-default-features",
        action="store_true",
        help="Pass --no-default-features to cargo test",
    )
    parser.add_argument(
        "--features",
        default=None,
        help="Comma-separated Cargo features to enable",
    )
    parser.set_defaults(handler=cmd_test, accepts_passthrough=True)


def _reject_feature_overrides(args: argparse.Namespace) -> None:
    if args.flavor is not None or args.no_default_features or args.features is not None:
        raise MachError(
            f"`mach test {args.suite}` manages Cargo features itself and cannot be "
            "combined with --flavor, --no-default-features, or --features"
        )


def _cargo_test_base(
    args: argparse.Namespace, *, flavor_override: str | None = None
) -> list[str]:
    require_tool("cargo", "install Rust from https://rustup.rs")
    if flavor_override is not None:
        _reject_feature_overrides(args)
    flavor = flavor_override if flavor_override is not None else args.flavor
    no_default = False if flavor_override is not None else args.no_default_features
    features = None if flavor_override is not None else args.features
    feature_args, embeds_ort = resolve_cargo_feature_args(
        flavor=flavor,
        target=args.target,
        no_default_features=no_default,
        features=features,
    )
    ensure_windows_ort(args.target, needed=embeds_ort, skip=False)

    cmd = ["cargo", "test"]
    if args.release:
        cmd.append("--release")
    if args.target:
        cmd.extend(["--target", args.target])
    cmd.extend(feature_args)
    return cmd


def _run_mach_tests() -> None:
    tests_dir = REPO_ROOT / "python" / "tests"
    run(
        [
            sys.executable,
            "-m",
            "unittest",
            "discover",
            "-s",
            str(tests_dir),
            "-v",
        ],
        env={"PYTHONPATH": str(REPO_ROOT / "python")},
    )


def cmd_test(args: argparse.Namespace) -> int:
    extra = list(getattr(args, "passthrough", []))

    if args.suite == "mach":
        _run_mach_tests()
        return 0

    if args.suite == "rust":
        cmd = _cargo_test_base(args)
        cmd.extend(extra)
        run(cmd)
        return 0

    if args.suite == "cli":
        cmd = _cargo_test_base(args, flavor_override="cli")
        cmd.extend(extra)
        run(cmd)
        return 0

    if args.suite == "all":
        _reject_feature_overrides(args)
        _run_mach_tests()
        require_tool("cargo", "install Rust from https://rustup.rs")
        launcher_cmd = ["cargo", "test", "-p", "snapflow-gui"]
        if args.release:
            launcher_cmd.append("--release")
        if args.target:
            launcher_cmd.extend(["--target", args.target])
        launcher_cmd.extend(extra)
        run(launcher_cmd)
        for flavor in ("portable", "cli"):
            cmd = _cargo_test_base(args, flavor_override=flavor)
            cmd.extend(extra)
            run(cmd)
        return 0

    if args.suite == "ocr-e2e":
        missing = [
            name
            for name in ("SNAPFLOW_MODEL_DIR", "SNAPFLOW_OCR_TEST_IMAGE")
            if not os.environ.get(name)
        ]
        if missing:
            raise MachError(
                f"ocr-e2e requires environment variables: {', '.join(missing)}"
            )
        cmd = [*_cargo_test_base(args), "--test", "ocr_e2e", "--", "--nocapture", *extra]
        run(cmd)
        return 0

    if args.suite == "translate-e2e":
        if not os.environ.get("SNAPFLOW_TRANSLATE_MODEL_DIR"):
            raise MachError(
                "translate-e2e requires environment variable: SNAPFLOW_TRANSLATE_MODEL_DIR"
            )
        cmd = [
            *_cargo_test_base(args),
            "--test",
            "translate_e2e",
            "--",
            "--nocapture",
            *extra,
        ]
        run(cmd)
        return 0

    if args.suite == "macos-capture":
        if host_os() != "macos":
            raise MachError("macos-capture test can only run on macOS")
        cmd = [
            *_cargo_test_base(args),
            "--test",
            "macos_capture",
            "--",
            "--nocapture",
            *extra,
        ]
        run(cmd, env={"SNAPFLOW_CAPTURE_TEST": "1"})
        return 0

    raise MachError(f"unknown test suite: {args.suite}")
