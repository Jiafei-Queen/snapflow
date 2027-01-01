"""`mach test` subcommand."""

from __future__ import annotations

import argparse
import os
import sys

from snapbuild.common import (
    REPO_ROOT,
    MachError,
    host_os,
    require_tool,
    run,
    strip_leading_double_dash,
)


def register(subparsers: argparse._SubParsersAction[argparse.ArgumentParser]) -> None:
    parser = subparsers.add_parser(
        "test",
        help="Run Rust or build-system test suites",
    )
    parser.add_argument(
        "suite",
        nargs="?",
        choices=["rust", "ocr-e2e", "translate-e2e", "macos-capture", "mach", "all"],
        default="rust",
        help="Test suite to run (default: rust)",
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
    parser.add_argument(
        "extra_args",
        nargs=argparse.REMAINDER,
        help="Additional arguments passed through to cargo test (prefix with --)",
    )
    parser.set_defaults(handler=cmd_test)


def _cargo_test_base(args: argparse.Namespace) -> list[str]:
    require_tool("cargo", "install Rust from https://rustup.rs")
    cmd = ["cargo", "test"]
    if args.release:
        cmd.append("--release")
    if args.target:
        cmd.extend(["--target", args.target])
    if args.no_default_features:
        cmd.append("--no-default-features")
    if args.features:
        cmd.extend(["--features", args.features])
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
    extra = strip_leading_double_dash(args.extra_args)

    if args.suite == "mach":
        _run_mach_tests()
        return 0

    if args.suite == "rust":
        cmd = _cargo_test_base(args)
        cmd.extend(extra)
        run(cmd)
        return 0

    if args.suite == "all":
        _run_mach_tests()
        cmd = _cargo_test_base(args)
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
