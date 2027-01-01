"""`mach doctor` subcommand: inspect local toolchain, ORT DLLs, and packaging tools."""

from __future__ import annotations

import argparse
import shutil
import subprocess
import sys

from snapbuild.commands.fetch import ORT_ARCHES, check_ort_arch
from snapbuild.commands.package import find_iscc
from snapbuild.common import host_arch, host_os, read_cargo_version


def register(subparsers: argparse._SubParsersAction[argparse.ArgumentParser]) -> None:
    parser = subparsers.add_parser(
        "doctor",
        help="Check local toolchain, packaging tools, and bundled Windows ORT status",
    )
    parser.set_defaults(handler=cmd_doctor)


def _first_line(cmd: list[str]) -> str | None:
    if not shutil.which(cmd[0]):
        return None
    result = subprocess.run(
        cmd,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    if result.returncode != 0:
        return None
    lines = [line.strip() for line in result.stdout.splitlines() if line.strip()]
    return lines[0] if lines else None


def _print_row(label: str, status: str, detail: str = "") -> None:
    suffix = f"  ({detail})" if detail else ""
    print(f"  {label:<24} {status}{suffix}")


def cmd_doctor(_args: argparse.Namespace) -> int:
    os_name = host_os()
    arch_name = host_arch()
    version = read_cargo_version()

    print(f"SnapFlow v{version} — host: {os_name}/{arch_name}")
    print("\nCore toolchain:")
    _print_row("python", "ok", sys.version.split()[0])
    for tool in ("rustc", "cargo", "rustup"):
        info = _first_line([tool, "--version"])
        _print_row(tool, "ok" if info else "missing", info or "")

    if shutil.which("rustup"):
        res = subprocess.run(
            ["rustup", "target", "list", "--installed"],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        if res.returncode == 0:
            targets = [line.strip() for line in res.stdout.splitlines() if line.strip()]
            _print_row("rustup targets", f"{len(targets)} installed", ", ".join(targets))

    print("\nWindows ONNX Runtime bundles (assets/ort/):")
    for arch in ORT_ARCHES:
        invalid = check_ort_arch(arch)
        if not invalid:
            _print_row(f"windows-{arch}", "ready")
        else:
            _print_row(
                f"windows-{arch}",
                "missing/invalid",
                f"{len(invalid)} file(s): run `./mach fetch ort --arch {arch}`",
            )

    print("\nPackaging & asset tools:")
    tools: list[tuple[str, str]] = [
        ("7z/7zz/7za", "for `./mach fetch ort`"),
    ]
    if os_name == "macos":
        tools.extend(
            [
                ("codesign", "for `./mach package macos`"),
                ("plutil", "for `./mach package macos`"),
                ("iconutil", "for `./mach assets icons`"),
                ("rsvg-convert", "for `./mach assets icons`"),
                ("magick", "for `./mach assets icons`"),
            ]
        )
    elif os_name == "linux":
        tools.extend(
            [
                ("dpkg-deb", "for `./mach package deb`"),
                ("dpkg-shlibdeps", "for `./mach package deb`"),
                ("desktop-file-validate", "for Linux desktop integration"),
            ]
        )
    elif os_name == "windows":
        tools.extend(
            [
                ("iscc", "Inno Setup 6.3+ compiler for `./mach package windows`"),
            ]
        )

    for name, purpose in tools:
        if name == "iscc":
            found = find_iscc()
        elif "/" in name:
            found = next((shutil.which(item) for item in name.split("/") if shutil.which(item)), None)
        else:
            found = shutil.which(name)
        _print_row(name, "ok" if found else "not found", purpose)

    return 0
