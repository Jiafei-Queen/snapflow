"""Shared helpers for the SnapFlow `mach` build system."""

from __future__ import annotations

import os
import platform
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Mapping, Sequence

try:
    import tomllib  # type: ignore[import-not-found]
except ModuleNotFoundError:  # Python 3.10 fallback
    tomllib = None

REPO_ROOT = Path(__file__).resolve().parent.parent.parent


class MachError(Exception):
    """Expected user-facing build system error."""

    def __init__(self, message: str, exit_code: int = 1) -> None:
        super().__init__(message)
        self.exit_code = exit_code


def host_os() -> str:
    """Return normalized host OS name: macos, linux, windows, or raw lower."""
    system = platform.system().lower()
    if system == "darwin":
        return "macos"
    return system


def host_arch() -> str:
    """Return normalized host CPU architecture (x86_64 / aarch64 / raw)."""
    machine = platform.machine().lower()
    if machine in ("x86_64", "amd64"):
        return "x86_64"
    if machine in ("arm64", "aarch64"):
        return "aarch64"
    return machine


def read_cargo_version(cargo_toml: Path | None = None) -> str:
    """Read `[package].version` from Cargo.toml."""
    path = cargo_toml or (REPO_ROOT / "Cargo.toml")
    text = path.read_text(encoding="utf-8")
    if tomllib is not None:
        data = tomllib.loads(text)
        version = data.get("package", {}).get("version")
        if isinstance(version, str) and version:
            return version
        raise MachError(f"failed to read [package].version from {path}")

    in_pkg = False
    for line in text.splitlines():
        stripped = line.strip()
        if stripped == "[package]":
            in_pkg = True
            continue
        if stripped.startswith("["):
            in_pkg = False
            continue
        if in_pkg:
            match = re.match(r'^version\s*=\s*"([^"]+)"', stripped)
            if match:
                return match.group(1)
    raise MachError(f"failed to read [package].version from {path}")


def require_tool(name: str, hint: str | None = None) -> str:
    """Locate an executable on PATH or raise a clear error."""
    found = shutil.which(name)
    if found:
        return found
    message = f"required tool `{name}` not found on PATH"
    if hint:
        message = f"{message}; {hint}"
    raise MachError(message)


def run(
    cmd: Sequence[str | os.PathLike[str]],
    *,
    cwd: Path | None = None,
    env: Mapping[str, str] | None = None,
    capture: bool = False,
    check: bool = True,
    echo: bool = True,
) -> subprocess.CompletedProcess[str]:
    """Run a subprocess with consistent logging and error handling."""
    argv = [os.fspath(part) for part in cmd]
    if echo:
        print(f"+ {' '.join(_format_arg(part) for part in argv)}", flush=True)

    merged_env: dict[str, str] | None = None
    if env is not None:
        merged_env = os.environ.copy()
        merged_env.update(env)

    result = subprocess.run(
        argv,
        cwd=cwd or REPO_ROOT,
        env=merged_env,
        stdout=subprocess.PIPE if capture else None,
        stderr=subprocess.PIPE if capture else None,
        text=True,
    )
    if check and result.returncode != 0:
        if capture:
            if result.stdout:
                sys.stderr.write(result.stdout)
            if result.stderr:
                sys.stderr.write(result.stderr)
        raise MachError(
            f"command failed with exit code {result.returncode}: {argv[0]}",
            exit_code=result.returncode,
        )
    return result


def windows_ort_arch_for_target(target: str | None) -> str | None:
    """Return `x86_64` or `aarch64` if the build targets 64-bit Windows."""
    if target:
        lower = target.lower()
        if "windows" not in lower:
            return None
        if lower.startswith("x86_64-"):
            return "x86_64"
        if lower.startswith("aarch64-"):
            return "aarch64"
        return None
    if host_os() == "windows":
        arch = host_arch()
        if arch in ("x86_64", "aarch64"):
            return arch
    return None


def strip_leading_double_dash(args: list[str]) -> list[str]:
    """Drop a leading `--` separator left by argparse.REMAINDER."""
    if args and args[0] == "--":
        return args[1:]
    return args


def _format_arg(arg: str) -> str:
    if not arg or any(ch.isspace() or ch in "\"'" for ch in arg):
        escaped = arg.replace("\\", "\\\\").replace('"', '\\"')
        return f'"{escaped}"'
    return arg
