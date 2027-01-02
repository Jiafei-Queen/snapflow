"""`mach package` subcommands: macOS .app, Debian .deb, Windows installer, and slim CLI archive."""

from __future__ import annotations

import argparse
import os
import re
import shutil
import tarfile
import tempfile
import zipfile
from pathlib import Path

from snapbuild.commands.build import ensure_windows_ort, resolve_cargo_feature_args
from snapbuild.commands.fetch import ORT_ARCHES, check_ort_arch, ort_dir_for_arch
from snapbuild.common import (
    REPO_ROOT,
    MachError,
    host_arch,
    host_os,
    read_cargo_version,
    require_tool,
    run,
    windows_ort_arch_for_target,
)

APP_NAME = "SnapFlow"
BIN_NAME = "snapflow"
WIN_LAUNCHER_BIN = "snapflow-gui"
PACKAGE_NAME = "snapflow"
WINDOWS_ORT_LICENSE_FILES = (
    ("LICENSE", "ONNX_RUNTIME_LICENSE"),
    ("ThirdPartyNotices.txt", "ThirdPartyNotices.txt"),
    ("VC_RUNTIME_LICENSE.rtf", "VC_RUNTIME_LICENSE.rtf"),
)
WINDOWS_WEBGPU_DLLS = ("webgpu_dawn.dll", "dxcompiler.dll")
LINUX_WEBGPU_SONAME = "libwebgpu_dawn.so"
LINUX_PRIVATE_LIB_DIR = f"usr/lib/{PACKAGE_NAME}"
LINUX_WEBGPU_RPATH = f"$ORIGIN/../lib/{PACKAGE_NAME}"
BUNDLE_ID = "org.jiafeiown.snapflow"
MIN_MACOS = "14.0"
SUMMARY = "Screenshot OCR and translation tool"
DESCRIPTION = (
    "SnapFlow captures a screen region, runs local OCR, copies recognized text "
    "to the clipboard, and translates selected text in a result window."
)
DEFAULT_DEB_MAINTAINER = "Jiafei <cxkctrl1303@hotmail.com>"
LINUX_ICON_SIZES = (16, 24, 32, 48, 64, 128, 256, 512)
DEBIAN_VERSION_RE = re.compile(r"^[0-9][A-Za-z0-9.+:~-]*$")


def register(subparsers: argparse._SubParsersAction[argparse.ArgumentParser]) -> None:
    parser = subparsers.add_parser(
        "package",
        help="Assemble distributable packages into dist/",
    )
    pkg_sub = parser.add_subparsers(dest="package_target", metavar="<TARGET>")

    macos_parser = pkg_sub.add_parser(
        "macos",
        help="Assemble dist/SnapFlow.app from the release binary and icon assets",
    )
    macos_parser.add_argument(
        "--no-build",
        action="store_true",
        help="Reuse existing target/release/snapflow without running cargo build",
    )
    macos_parser.add_argument(
        "--out",
        type=Path,
        default=REPO_ROOT / "dist",
        help="Output directory for SnapFlow.app (default: dist/)",
    )
    macos_parser.add_argument(
        "--identity",
        default=None,
        help="Developer ID signing identity (defaults to SNAPFLOW_SIGN_IDENTITY or ad-hoc)",
    )
    macos_parser.add_argument(
        "--build-number",
        default=None,
        help="CFBundleVersion override (defaults to SNAPFLOW_BUILD_NUMBER or Cargo version)",
    )
    macos_parser.set_defaults(handler=cmd_package_macos)

    deb_parser = pkg_sub.add_parser(
        "deb",
        help="Build a Debian .deb package from the release binary and desktop assets",
    )
    deb_parser.add_argument(
        "--no-build",
        action="store_true",
        help="Reuse existing target/release/snapflow without running cargo build",
    )
    deb_parser.add_argument(
        "--out",
        type=Path,
        default=REPO_ROOT / "dist",
        help="Output directory for the .deb package (default: dist/)",
    )
    deb_parser.add_argument(
        "--version",
        default=None,
        help="Override package version (default: Cargo.toml version)",
    )
    deb_parser.add_argument(
        "--maintainer",
        default=None,
        help="Maintainer field override (defaults to SNAPFLOW_DEB_MAINTAINER)",
    )
    deb_parser.set_defaults(handler=cmd_package_deb)

    windows_parser = pkg_sub.add_parser(
        "windows",
        help="Build the Windows Inno Setup desktop installer (or stage files with --stage-only)",
    )
    windows_parser.add_argument(
        "--arch",
        choices=sorted(ORT_ARCHES),
        default=None,
        help="Target Windows architecture (defaults to target triple or Windows host arch)",
    )
    windows_parser.add_argument(
        "--target",
        default=None,
        help="Cargo target triple (e.g. x86_64-pc-windows-msvc)",
    )
    windows_parser.add_argument(
        "--no-build",
        action="store_true",
        help="Reuse existing release binaries without running cargo build",
    )
    windows_parser.add_argument(
        "--stage-only",
        action="store_true",
        help="Assemble the installer staging directory without running Inno Setup (iscc)",
    )
    windows_parser.add_argument(
        "--out",
        type=Path,
        default=REPO_ROOT / "dist",
        help="Output directory for the installer or staging directory (default: dist/)",
    )
    windows_parser.add_argument(
        "--iscc",
        type=Path,
        default=None,
        help="Path to Inno Setup compiler ISCC.exe (defaults to PATH and standard install paths)",
    )
    windows_parser.set_defaults(handler=cmd_package_windows)

    cli_parser = pkg_sub.add_parser(
        "cli",
        help="Build and archive the slim headless CLI binary into dist/",
    )
    cli_parser.add_argument(
        "--no-build",
        action="store_true",
        help="Reuse existing release binary without running cargo build",
    )
    cli_parser.add_argument(
        "--out",
        type=Path,
        default=REPO_ROOT / "dist",
        help="Output directory for the CLI archive (default: dist/)",
    )
    cli_parser.add_argument(
        "--target",
        default=None,
        help="Cargo target triple (defaults to host target)",
    )
    cli_parser.set_defaults(handler=cmd_package_cli)

    parser.set_defaults(handler=lambda _args: _print_help(parser))


def _print_help(parser: argparse.ArgumentParser) -> int:
    parser.print_help()
    return 2


def _render_macos_plist(version: str, build_number: str) -> str:
    # LSUIElement keeps SnapFlow out of the Dock; the console is opened from the
    # menu bar item, matching the runtime Accessory activation policy.
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>{APP_NAME}</string>
  <key>CFBundleExecutable</key>
  <string>{BIN_NAME}</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIdentifier</key>
  <string>{BUNDLE_ID}</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>{APP_NAME}</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>{version}</string>
  <key>CFBundleVersion</key>
  <string>{build_number}</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.productivity</string>
  <key>LSEnvironment</key>
  <dict>
    <key>SNAPFLOW_DESKTOP_LAUNCH</key>
    <string>1</string>
  </dict>
  <key>LSMinimumSystemVersion</key>
  <string>{MIN_MACOS}</string>
  <key>LSUIElement</key>
  <true/>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
"""


def cmd_package_macos(args: argparse.Namespace) -> int:
    if host_os() != "macos":
        raise MachError("macOS app bundles can only be assembled on macOS")
    require_tool("codesign")
    require_tool("plutil")

    version = read_cargo_version()
    build_number = (
        args.build_number or os.environ.get("SNAPFLOW_BUILD_NUMBER") or version
    )
    sign_identity = args.identity or os.environ.get("SNAPFLOW_SIGN_IDENTITY") or ""

    if not args.no_build:
        require_tool("cargo", "install Rust from https://rustup.rs")
        run(["cargo", "build", "--release", "--no-default-features", "--features", "desktop"])

    binary = REPO_ROOT / "target" / "release" / BIN_NAME
    icon = REPO_ROOT / "assets" / "icons" / "app" / "macos" / "SnapFlow.icns"
    if not (binary.is_file() and os.access(binary, os.X_OK)):
        raise MachError(
            f"release binary not found: {binary} (run without --no-build)"
        )
    if not icon.is_file():
        raise MachError(f"icon not found: {icon}")

    out_dir = args.out.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    app_dir = out_dir / f"{APP_NAME}.app"
    if app_dir.exists():
        shutil.rmtree(app_dir)

    macos_dir = app_dir / "Contents" / "MacOS"
    resources_dir = app_dir / "Contents" / "Resources"
    macos_dir.mkdir(parents=True, exist_ok=True)
    resources_dir.mkdir(parents=True, exist_ok=True)

    shutil.copy2(binary, macos_dir / BIN_NAME)
    shutil.copy2(icon, resources_dir / "AppIcon.icns")

    plist_path = app_dir / "Contents" / "Info.plist"
    plist_path.write_text(_render_macos_plist(version, build_number), encoding="utf-8")
    run(["plutil", "-lint", plist_path], capture=True, echo=False)

    if sign_identity:
        run(
            [
                "codesign",
                "--force",
                "--options",
                "runtime",
                "--timestamp",
                "--sign",
                sign_identity,
                app_dir,
            ]
        )
    else:
        run(["codesign", "--force", "--sign", "-", app_dir])
        print(
            "note: ad-hoc signed; macOS may reset screen recording permission after a rebuild"
        )
    run(["codesign", "--verify", "--strict", app_dir])

    print(f"built {app_dir} ({BUNDLE_ID} {version})")
    return 0


def _install_file(source: Path, destination: Path, mode: int) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, destination)
    os.chmod(destination, mode)


def _dir_size_kib(root: Path) -> int:
    total = 0
    for dirpath, _dirnames, filenames in os.walk(root):
        for filename in filenames:
            path = Path(dirpath) / filename
            if not path.is_symlink():
                total += path.stat().st_size
    return max(1, (total + 1023) // 1024)


def _deb_uses_webgpu(arch: str) -> bool:
    """Return True when Debian packages for `arch` bundle the WebGPU GPU backend."""
    # ort 2.0.0-rc.15 (ORT 1.31.0) provides prebuilt Linux WebGPU binaries for amd64 only.
    return arch == "amd64"


def _elf_dynamic_output(binary: Path) -> str | None:
    if not shutil.which("readelf"):
        return None
    result = run(["readelf", "-d", binary], capture=True, echo=False)
    return result.stdout


def _elf_needs_webgpu_dawn(binary: Path, *, fallback: bool) -> tuple[bool, bool]:
    """Inspect ELF dynamic entries for `libwebgpu_dawn.so` and its private RPATH/RUNPATH."""
    output = _elf_dynamic_output(binary)
    if output is None:
        return fallback, True
    needs_dawn = f"[{LINUX_WEBGPU_SONAME}]" in output
    has_rpath = (
        f"/lib/{PACKAGE_NAME}" in output or f"../lib/{PACKAGE_NAME}" in output
    )
    return needs_dawn, has_rpath


def cmd_package_deb(args: argparse.Namespace) -> int:
    if host_os() != "linux":
        raise MachError("Debian packages can only be assembled on Linux")
    require_tool("dpkg-deb")
    require_tool("dpkg-shlibdeps")
    require_tool("dpkg")

    version = args.version or read_cargo_version()
    if not DEBIAN_VERSION_RE.match(version):
        raise MachError(f"invalid Debian version: {version}")
    maintainer = (
        args.maintainer
        or os.environ.get("SNAPFLOW_DEB_MAINTAINER")
        or DEFAULT_DEB_MAINTAINER
    )
    arch = run(["dpkg", "--print-architecture"], capture=True, echo=False).stdout.strip()
    if not arch:
        raise MachError("failed to determine Debian architecture via dpkg")

    use_webgpu = _deb_uses_webgpu(arch)
    if not args.no_build:
        require_tool("cargo", "install Rust from https://rustup.rs")
        if use_webgpu:
            # Pass rpath only to the final binary via `cargo rustc` so dependency
            # crates keep sharing the normal release build cache with CLI/portable.
            run(
                [
                    "cargo",
                    "rustc",
                    "--bin",
                    BIN_NAME,
                    "--release",
                    "--no-default-features",
                    "--features",
                    "desktop,webgpu",
                    "--",
                    "-C",
                    f"link-arg=-Wl,-rpath,{LINUX_WEBGPU_RPATH}",
                ]
            )
        else:
            run(
                [
                    "cargo",
                    "build",
                    "--release",
                    "--no-default-features",
                    "--features",
                    "desktop",
                ]
            )

    binary = REPO_ROOT / "target" / "release" / BIN_NAME
    if not (binary.is_file() and os.access(binary, os.X_OK)):
        raise MachError(
            f"release binary not found: {binary} (run without --no-build)"
        )

    needs_dawn, has_private_rpath = _elf_needs_webgpu_dawn(binary, fallback=use_webgpu)
    dawn_src = REPO_ROOT / "target" / "release" / LINUX_WEBGPU_SONAME
    if needs_dawn:
        if not dawn_src.is_file():
            raise MachError(
                f"WebGPU runtime library not found: {dawn_src} (run without --no-build)"
            )
        if not has_private_rpath:
            raise MachError(
                f"{binary} links against {LINUX_WEBGPU_SONAME} without an RPATH/RUNPATH "
                f"pointing to /usr/lib/{PACKAGE_NAME}; rebuild via `./mach package deb`"
            )

    desktop_src = REPO_ROOT / "assets" / "linux" / "snapflow.desktop"
    svg_light = REPO_ROOT / "assets" / "icons" / "src" / "snapflow-light.svg"
    svg_symbolic = REPO_ROOT / "assets" / "icons" / "src" / "snapflow-tray-template.svg"
    readme_src = REPO_ROOT / "README.md"

    required_assets = [desktop_src, svg_light, svg_symbolic, readme_src]
    required_assets.extend(
        REPO_ROOT / "assets" / "icons" / "app" / "linux" / f"{size}.png"
        for size in LINUX_ICON_SIZES
    )
    for asset in required_assets:
        if not asset.is_file():
            raise MachError(f"required asset not found: {asset}")

    old_umask = os.umask(0o022)
    try:
        with tempfile.TemporaryDirectory(prefix="snapflow-deb.") as temp_dir:
            work = Path(temp_dir)
            pkg_root = work / "root"
            shlib_work = work / "shlibdeps"

            _install_file(binary, pkg_root / "usr" / "bin" / BIN_NAME, 0o755)
            if needs_dawn:
                _install_file(
                    dawn_src,
                    pkg_root / LINUX_PRIVATE_LIB_DIR / LINUX_WEBGPU_SONAME,
                    0o644,
                )
            desktop_dest = (
                pkg_root / "usr" / "share" / "applications" / "snapflow.desktop"
            )
            _install_file(desktop_src, desktop_dest, 0o644)
            if shutil.which("desktop-file-validate"):
                run(["desktop-file-validate", desktop_dest], echo=False)

            for size in LINUX_ICON_SIZES:
                _install_file(
                    REPO_ROOT / "assets" / "icons" / "app" / "linux" / f"{size}.png",
                    pkg_root
                    / "usr"
                    / "share"
                    / "icons"
                    / "hicolor"
                    / f"{size}x{size}"
                    / "apps"
                    / "snapflow.png",
                    0o644,
                )
            _install_file(
                svg_light,
                pkg_root
                / "usr"
                / "share"
                / "icons"
                / "hicolor"
                / "scalable"
                / "apps"
                / "snapflow.svg",
                0o644,
            )
            _install_file(
                svg_symbolic,
                pkg_root
                / "usr"
                / "share"
                / "icons"
                / "hicolor"
                / "symbolic"
                / "apps"
                / "snapflow-symbolic.svg",
                0o644,
            )
            _install_file(
                readme_src,
                pkg_root / "usr" / "share" / "doc" / "snapflow" / "README.md",
                0o644,
            )

            shlib_bin = shlib_work / "debian" / PACKAGE_NAME / "usr" / "bin" / BIN_NAME
            _install_file(binary, shlib_bin, 0o755)
            shlib_cmd = ["dpkg-shlibdeps", "-O"]
            shlib_targets = [f"debian/{PACKAGE_NAME}/usr/bin/{BIN_NAME}"]
            if needs_dawn:
                shlib_lib_dir = (
                    shlib_work / "debian" / PACKAGE_NAME / LINUX_PRIVATE_LIB_DIR
                )
                _install_file(dawn_src, shlib_lib_dir / LINUX_WEBGPU_SONAME, 0o644)
                shlib_cmd.append(f"-l{shlib_lib_dir}")
                shlib_targets.append(
                    f"debian/{PACKAGE_NAME}/{LINUX_PRIVATE_LIB_DIR}/{LINUX_WEBGPU_SONAME}"
                )
            shlib_cmd.extend(shlib_targets)
            (shlib_work / "debian" / "control").write_text(
                f"""Source: {PACKAGE_NAME}
Section: utils
Priority: optional
Maintainer: {maintainer}

Package: {PACKAGE_NAME}
Architecture: {arch}
Description: {SUMMARY}
 {DESCRIPTION}
""",
                encoding="utf-8",
            )
            shlib_res = run(
                shlib_cmd,
                cwd=shlib_work,
                capture=True,
                echo=False,
            )
            shlib_deps = ""
            for line in shlib_res.stdout.splitlines():
                if line.startswith("shlibs:Depends="):
                    shlib_deps = line.split("=", 1)[1].strip()
                    break
            if not shlib_deps:
                raise MachError("failed to determine shared library dependencies")

            debian_dir = pkg_root / "DEBIAN"
            debian_dir.mkdir(parents=True, exist_ok=True)
            installed_size = _dir_size_kib(pkg_root / "usr")
            recommends = "xdg-desktop-portal, xdg-desktop-portal-kde"
            if needs_dawn:
                recommends = f"{recommends}, libvulkan1"
            (debian_dir / "control").write_text(
                f"""Package: {PACKAGE_NAME}
Version: {version}
Section: utils
Priority: optional
Architecture: {arch}
Maintainer: {maintainer}
Installed-Size: {installed_size}
Depends: {shlib_deps}
Recommends: {recommends}
Description: {SUMMARY}
 {DESCRIPTION}
""",
                encoding="utf-8",
            )

            out_dir = args.out.resolve()
            out_dir.mkdir(parents=True, exist_ok=True)
            deb_path = out_dir / f"{PACKAGE_NAME}_{version}_{arch}.deb"
            run(
                ["dpkg-deb", "--root-owner-group", "-Zxz", "--build", pkg_root, deb_path],
                capture=True,
                echo=False,
            )
    finally:
        os.umask(old_umask)

    print(f"built {deb_path} ({PACKAGE_NAME} {version} {arch})")
    return 0


def _target_os_and_arch(target: str | None) -> tuple[str, str]:
    if not target:
        return host_os(), host_arch()
    lower = target.lower()
    arch = lower.split("-", 1)[0]
    if "windows" in lower:
        os_name = "windows"
    elif "darwin" in lower or "apple" in lower:
        os_name = "macos"
    elif "linux" in lower:
        os_name = "linux"
    else:
        os_name = "unknown"
    return os_name, arch


def resolve_windows_arch(arch: str | None, target: str | None) -> str:
    """Resolve and validate the 64-bit Windows architecture for installer packaging."""
    if target:
        target_arch = windows_ort_arch_for_target(target)
        if target_arch is None:
            raise MachError(
                f"unsupported Windows target triple for installer packaging: {target}"
            )
        if arch is not None and arch != target_arch:
            raise MachError(
                f"--arch {arch} conflicts with --target {target} ({target_arch})"
            )
        return target_arch
    if arch is not None:
        return arch
    if host_os() == "windows" and host_arch() in ORT_ARCHES:
        return host_arch()
    raise MachError(
        "cannot infer Windows architecture on this host; pass --arch x86_64|aarch64 or --target <triple>"
    )


def validate_windows_package_target(
    arch: str,
    target: str | None,
    *,
    host_os_name: str | None = None,
    host_arch_name: str | None = None,
) -> None:
    """Require an explicit `--target` whenever packaging for a non-host OS or arch."""
    if target is not None:
        return
    current_os = host_os_name if host_os_name is not None else host_os()
    current_arch = host_arch_name if host_arch_name is not None else host_arch()
    if current_os != "windows" or current_arch != arch:
        raise MachError(
            f"packaging windows/{arch} on a {current_os}/{current_arch} host "
            "requires an explicit --target <triple> to avoid using host target/release binaries"
        )


def find_iscc(explicit: Path | None = None) -> str | None:
    """Locate Inno Setup's command-line compiler (`iscc` / `ISCC.exe`)."""
    if explicit is not None:
        return str(explicit) if explicit.is_file() else None
    found = shutil.which("iscc") or shutil.which("ISCC.exe")
    if found:
        return found
    candidates: list[Path] = []
    for install_dir in ("Inno Setup 7", "Inno Setup 6"):
        for env_var in ("ProgramFiles(x86)", "ProgramFiles"):
            base = os.environ.get(env_var)
            if base:
                candidates.append(Path(base) / install_dir / "ISCC.exe")
        local_app_data = os.environ.get("LOCALAPPDATA")
        if local_app_data:
            candidates.append(
                Path(local_app_data) / "Programs" / install_dir / "ISCC.exe"
            )
    for candidate in candidates:
        if candidate.is_file():
            return str(candidate)
    return None


def windows_installer_uses_webgpu(arch: str, target: str | None) -> bool:
    """Return True when the Windows desktop installer bundles the WebGPU GPU backend.

    pyke.io provides prebuilt Windows WebGPU binaries for `x86_64-pc-windows-msvc`
    only; ARM64 and MinGW (`*-windows-gnu*`) targets stay CPU-only with dynamic ORT.
    """
    if arch != "x86_64":
        return False
    if target is not None and "gnu" in target.lower():
        return False
    return True


def stage_windows_package(
    stage_dir: Path,
    *,
    arch: str,
    snapflow_bin: Path,
    launcher_bin: Path,
    ort_dir: Path | None = None,
    readme_path: Path | None = None,
    use_webgpu: bool = False,
    webgpu_dll_dir: Path | None = None,
) -> list[Path]:
    """Assemble the Windows installer payload directory with binaries, DLLs, and licenses."""
    if not snapflow_bin.is_file():
        raise MachError(
            f"release binary not found: {snapflow_bin} (run without --no-build)"
        )
    if not launcher_bin.is_file():
        raise MachError(
            f"Windows GUI launcher binary not found: {launcher_bin} (run without --no-build)"
        )

    ort_root = ort_dir or ort_dir_for_arch(arch)
    invalid = check_ort_arch(arch, ort_root)
    if invalid:
        raise MachError(
            f"Windows {arch} ONNX Runtime files are missing or invalid "
            f"({', '.join(invalid)}); run `./mach fetch ort --arch {arch}` first"
        )

    for src_name, _dst_name in WINDOWS_ORT_LICENSE_FILES:
        src = ort_root / src_name
        if not src.is_file():
            raise MachError(f"required license file not found: {src}")

    webgpu_root = webgpu_dll_dir or snapflow_bin.parent
    if use_webgpu:
        missing_webgpu = [
            dll_name
            for dll_name in WINDOWS_WEBGPU_DLLS
            if not (webgpu_root / dll_name).is_file()
        ]
        if missing_webgpu:
            raise MachError(
                f"Windows WebGPU runtime DLLs not found in {webgpu_root} "
                f"({', '.join(missing_webgpu)}); run without --no-build"
            )

    if stage_dir.exists():
        shutil.rmtree(stage_dir)
    stage_dir.mkdir(parents=True, exist_ok=True)
    licenses_dir = stage_dir / "licenses"
    licenses_dir.mkdir(parents=True, exist_ok=True)

    staged: list[Path] = []

    def copy_into(src: Path, rel_dest: str) -> None:
        dest = stage_dir / rel_dest
        shutil.copy2(src, dest, follow_symlinks=True)
        staged.append(Path(rel_dest))

    copy_into(snapflow_bin, f"{BIN_NAME}.exe")
    copy_into(launcher_bin, f"{WIN_LAUNCHER_BIN}.exe")
    if use_webgpu:
        for dll_name in WINDOWS_WEBGPU_DLLS:
            copy_into(webgpu_root / dll_name, dll_name)
    else:
        copy_into(ort_root / "onnxruntime.dll", "onnxruntime.dll")
    for dll_name in ORT_ARCHES[arch]["crt_files"]:
        copy_into(ort_root / dll_name, dll_name)

    readme = readme_path if readme_path is not None else (REPO_ROOT / "README.md")
    if readme.is_file():
        copy_into(readme, "README.md")

    for src_name, dst_name in WINDOWS_ORT_LICENSE_FILES:
        copy_into(ort_root / src_name, f"licenses/{dst_name}")

    return staged


def cmd_package_windows(args: argparse.Namespace) -> int:
    arch = resolve_windows_arch(args.arch, args.target)
    validate_windows_package_target(arch, args.target)
    version = read_cargo_version()
    use_webgpu = windows_installer_uses_webgpu(arch, args.target)

    iscc_path: str | None = None
    if not args.stage_only:
        if host_os() != "windows" and args.iscc is None:
            raise MachError(
                "Windows Inno Setup installers must be compiled on Windows "
                "(pass --stage-only to assemble the staging directory on this host)"
            )
        iscc_path = find_iscc(args.iscc)
        if not iscc_path:
            raise MachError(
                "Inno Setup compiler (`iscc`) not found; install Inno Setup 6.3+ "
                "or pass --iscc <path-to-ISCC.exe>"
            )

    invalid_ort = check_ort_arch(arch)
    if invalid_ort:
        raise MachError(
            f"Windows {arch} ONNX Runtime files are missing or invalid "
            f"({', '.join(invalid_ort)}); run `./mach fetch ort --arch {arch}` first"
        )

    if not args.no_build:
        require_tool("cargo", "install Rust from https://rustup.rs")
        main_features = "desktop,webgpu" if use_webgpu else "desktop,ort-dynamic"
        main_cmd = [
            "cargo",
            "build",
            "--release",
            "--no-default-features",
            "--features",
            main_features,
        ]
        launcher_cmd = ["cargo", "build", "--release", "-p", WIN_LAUNCHER_BIN]
        if args.target:
            main_cmd.extend(["--target", args.target])
            launcher_cmd.extend(["--target", args.target])
        run(main_cmd)
        run(launcher_cmd)

    release_dir = (
        REPO_ROOT / "target" / args.target / "release"
        if args.target
        else REPO_ROOT / "target" / "release"
    )
    snapflow_bin = release_dir / f"{BIN_NAME}.exe"
    launcher_bin = release_dir / f"{WIN_LAUNCHER_BIN}.exe"

    out_dir = args.out.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    if args.stage_only:
        stage_dir = out_dir / f"snapflow-{version}-windows-{arch}-stage"
        staged = stage_windows_package(
            stage_dir,
            arch=arch,
            snapflow_bin=snapflow_bin,
            launcher_bin=launcher_bin,
            use_webgpu=use_webgpu,
        )
        print(f"staged {stage_dir} ({len(staged)} files)")
        return 0

    iss_script = REPO_ROOT / "assets" / "windows" / "snapflow.iss"
    setup_icon = REPO_ROOT / "assets" / "icons" / "app" / "windows" / "snapflow.ico"
    for required in (iss_script, setup_icon):
        if not required.is_file():
            raise MachError(f"required packaging asset not found: {required}")

    output_base = f"{APP_NAME}-{version}-windows-{arch}-setup"
    with tempfile.TemporaryDirectory(prefix="snapflow-win-stage.") as temp_dir:
        stage_dir = Path(temp_dir) / "stage"
        stage_windows_package(
            stage_dir,
            arch=arch,
            snapflow_bin=snapflow_bin,
            launcher_bin=launcher_bin,
            use_webgpu=use_webgpu,
        )
        assert iscc_path is not None
        run(
            [
                iscc_path,
                f"/DAppVersion={version}",
                f"/DAppArch={arch}",
                f"/DStageDir={stage_dir}",
                f"/DOutDir={out_dir}",
                f"/DOutputBaseFilename={output_base}",
                f"/DSetupIconFile={setup_icon}",
                iss_script,
            ]
        )

    installer_path = out_dir / f"{output_base}.exe"
    print(f"built {installer_path} ({APP_NAME} {version} windows/{arch})")
    return 0


def cmd_package_cli(args: argparse.Namespace) -> int:
    version = read_cargo_version()
    target_os, target_arch = _target_os_and_arch(args.target)
    bin_filename = f"{BIN_NAME}.exe" if target_os == "windows" else BIN_NAME

    if not args.no_build:
        require_tool("cargo", "install Rust from https://rustup.rs")
        feature_args, embeds_ort = resolve_cargo_feature_args(
            flavor="cli",
            target=args.target,
            no_default_features=False,
            features=None,
        )
        ensure_windows_ort(args.target, needed=embeds_ort, skip=False)
        cmd = ["cargo", "build", "--release"]
        if args.target:
            cmd.extend(["--target", args.target])
        cmd.extend(feature_args)
        run(cmd)

    if args.target:
        binary = REPO_ROOT / "target" / args.target / "release" / bin_filename
    else:
        binary = REPO_ROOT / "target" / "release" / bin_filename
    if not binary.is_file():
        raise MachError(
            f"CLI release binary not found: {binary} (run without --no-build)"
        )

    out_dir = args.out.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    stem = f"snapflow-cli-{version}-{target_os}-{target_arch}"
    readme = REPO_ROOT / "README.md"

    if target_os == "windows":
        archive_path = out_dir / f"{stem}.zip"
        with zipfile.ZipFile(archive_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            zf.write(binary, f"{stem}/{bin_filename}")
            if readme.is_file():
                zf.write(readme, f"{stem}/README.md")
    else:
        archive_path = out_dir / f"{stem}.tar.gz"
        with tarfile.open(archive_path, "w:gz") as tf:
            tf.add(binary, arcname=f"{stem}/{bin_filename}")
            if readme.is_file():
                tf.add(readme, arcname=f"{stem}/README.md")

    size_mib = binary.stat().st_size / (1024 * 1024)
    print(f"built {archive_path} (binary {size_mib:.1f} MiB)")
    return 0
