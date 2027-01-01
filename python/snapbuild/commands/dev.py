"""`mach dev` subcommands for local developer environment integration."""

from __future__ import annotations

import argparse
import os
import re
import shutil
import sys
import tempfile
from pathlib import Path

from snapbuild.common import REPO_ROOT, MachError, host_os, run

LINUX_ICON_SIZES = (16, 24, 32, 48, 64, 128, 256, 512)
DESKTOP_RESERVED_RE = re.compile(r"[\s\"'\\><~|&;$*?#()`]")


def register(subparsers: argparse._SubParsersAction[argparse.ArgumentParser]) -> None:
    parser = subparsers.add_parser(
        "dev",
        help="Developer workflow helpers",
    )
    dev_sub = parser.add_subparsers(dest="dev_command", metavar="<COMMAND>")

    linux_parser = dev_sub.add_parser(
        "linux-install",
        help="Install or remove user-level Linux desktop entry and icons for dev builds",
    )
    linux_parser.add_argument(
        "--bin",
        dest="bin_path",
        type=Path,
        default=None,
        help="Path to snapflow binary (default: target/release/snapflow or target/debug/snapflow)",
    )
    linux_parser.add_argument(
        "--data-dir",
        type=Path,
        default=None,
        help="Target XDG data directory (default: $XDG_DATA_HOME or ~/.local/share)",
    )
    linux_parser.add_argument(
        "--uninstall",
        action="store_true",
        help="Remove installed user-level desktop entry and icons",
    )
    linux_parser.set_defaults(handler=cmd_linux_install)

    parser.set_defaults(handler=lambda _args: _print_help(parser))


def _print_help(parser: argparse.ArgumentParser) -> int:
    parser.print_help()
    return 2


def escape_desktop_exec(arg: str) -> str:
    """Escape an Exec argument according to the FreeDesktop Desktop Entry spec."""
    if not arg or DESKTOP_RESERVED_RE.search(arg):
        arg = arg.replace("\\", "\\\\")
        arg = arg.replace('"', '\\"')
        arg = arg.replace("`", "\\`")
        arg = arg.replace("$", "\\$")
        arg = f'"{arg}"'
    arg = arg.replace("%", "%%")
    arg = arg.replace("\\", "\\\\")
    return arg


def _default_data_dir() -> Path:
    xdg = os.environ.get("XDG_DATA_HOME")
    if xdg:
        return Path(xdg)
    return Path.home() / ".local" / "share"


def _default_bin_path() -> Path:
    release = REPO_ROOT / "target" / "release" / "snapflow"
    if release.is_file() and os.access(release, os.X_OK):
        return release
    debug = REPO_ROOT / "target" / "debug" / "snapflow"
    if debug.is_file() and os.access(debug, os.X_OK):
        return debug
    return debug


def _install_file(source: Path, destination: Path) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, destination)
    os.chmod(destination, 0o644)


def cmd_linux_install(args: argparse.Namespace) -> int:
    if host_os() != "linux" and args.data_dir is None:
        raise MachError(
            "linux-install is intended for Linux (pass --data-dir to test elsewhere)"
        )

    data_dir = (args.data_dir or _default_data_dir()).expanduser()
    apps_dir = data_dir / "applications"
    icons_dir = data_dir / "icons" / "hicolor"
    desktop_dest = apps_dir / "snapflow.desktop"

    if args.uninstall:
        desktop_dest.unlink(missing_ok=True)
        for size in LINUX_ICON_SIZES:
            (icons_dir / f"{size}x{size}" / "apps" / "snapflow.png").unlink(
                missing_ok=True
            )
        (icons_dir / "scalable" / "apps" / "snapflow.svg").unlink(missing_ok=True)
        (icons_dir / "symbolic" / "apps" / "snapflow-symbolic.svg").unlink(
            missing_ok=True
        )
        if shutil.which("update-desktop-database"):
            run(
                ["update-desktop-database", apps_dir],
                capture=True,
                check=False,
                echo=False,
            )
        print(f"Removed SnapFlow user desktop integration from {data_dir}")
        return 0

    bin_path = args.bin_path or _default_bin_path()
    if not bin_path.is_absolute():
        bin_path = (Path.cwd() / bin_path).resolve()

    template = REPO_ROOT / "assets" / "linux" / "snapflow.desktop"
    if not template.is_file():
        raise MachError(f"desktop file template not found: {template}")

    escaped_bin = escape_desktop_exec(str(bin_path))
    rendered_lines: list[str] = []
    for line in template.read_text(encoding="utf-8").splitlines():
        if line.startswith("Exec="):
            rendered_lines.append(f"Exec={escaped_bin} desktop start")
        else:
            rendered_lines.append(line)
    rendered = "\n".join(rendered_lines) + "\n"

    apps_dir.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(
        prefix=".snapflow.", suffix=".desktop", dir=apps_dir
    )
    tmp_path = Path(tmp_name)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(rendered)
        if shutil.which("desktop-file-validate"):
            run(["desktop-file-validate", tmp_path], echo=False)
        else:
            print(
                "Warning: desktop-file-validate not found; skipping validation",
                file=sys.stderr,
            )
        os.chmod(tmp_path, 0o644)
        os.replace(tmp_path, desktop_dest)
    except Exception:
        tmp_path.unlink(missing_ok=True)
        raise

    for size in LINUX_ICON_SIZES:
        src = REPO_ROOT / "assets" / "icons" / "app" / "linux" / f"{size}.png"
        if src.is_file():
            _install_file(src, icons_dir / f"{size}x{size}" / "apps" / "snapflow.png")

    svg_light = REPO_ROOT / "assets" / "icons" / "src" / "snapflow-light.svg"
    if svg_light.is_file():
        _install_file(svg_light, icons_dir / "scalable" / "apps" / "snapflow.svg")

    svg_symbolic = REPO_ROOT / "assets" / "icons" / "src" / "snapflow-tray-template.svg"
    if svg_symbolic.is_file():
        _install_file(
            svg_symbolic, icons_dir / "symbolic" / "apps" / "snapflow-symbolic.svg"
        )

    if shutil.which("update-desktop-database"):
        run(
            ["update-desktop-database", apps_dir],
            capture=True,
            check=False,
            echo=False,
        )
    if shutil.which("gtk-update-icon-cache") and (icons_dir / "index.theme").is_file():
        run(
            ["gtk-update-icon-cache", "-q", "-t", "-f", icons_dir],
            capture=True,
            check=False,
            echo=False,
        )

    print(f"Installed SnapFlow desktop entry: {desktop_dest}")
    print(f"Exec target: {bin_path}")
    return 0
