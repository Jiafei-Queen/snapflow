"""Unit tests for the `mach` build system."""

from __future__ import annotations

import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

from snapbuild.cli import parse_argv, split_passthrough
from snapbuild.commands.build import resolve_cargo_feature_args
from snapbuild.commands.dev import escape_desktop_exec
from snapbuild.commands.fetch import (
    ORT_ARCHES,
    check_ort_arch,
    ort_dir_for_arch,
    parse_character_dict,
    parse_yaml_scalar,
)
from snapbuild.commands.package import (
    _deb_uses_webgpu,
    _render_macos_plist,
    _target_os_and_arch,
    resolve_windows_arch,
    stage_windows_package,
    validate_windows_package_target,
    windows_installer_uses_webgpu,
)
from snapbuild.commands.test import _reject_feature_overrides
from snapbuild.common import (
    REPO_ROOT,
    MachError,
    read_cargo_version,
    windows_ort_arch_for_target,
)


class MachTests(unittest.TestCase):
    def test_reads_cargo_version(self) -> None:
        version = read_cargo_version(REPO_ROOT / "Cargo.toml")
        self.assertRegex(version, r"^\d+\.\d+\.\d+")

    def test_reads_cargo_version_from_custom_manifest(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            manifest = Path(tmp) / "Cargo.toml"
            manifest.write_text(
                '[package]\nname = "demo"\nversion = "1.2.3-rc.1"\n',
                encoding="utf-8",
            )
            self.assertEqual(read_cargo_version(manifest), "1.2.3-rc.1")

    def test_cli_parses_all_top_level_commands(self) -> None:
        cases = [
            ["build", "--flavor", "cli", "--release", "--", "--verbose"],
            ["check", "--flavor", "desktop", "--clippy", "--fmt"],
            ["test", "mach"],
            ["test", "cli"],
            ["test", "rust", "--flavor", "desktop", "--", "--test", "runtime_smoke"],
            ["package", "macos", "--no-build"],
            ["package", "deb", "--no-build", "--version", "0.1.0"],
            ["package", "windows", "--arch", "x86_64", "--stage-only", "--no-build"],
            ["package", "cli", "--no-build"],
            ["fetch", "ort", "--arch", "x86_64"],
            ["fetch", "models", "--tier", "tiny"],
            ["assets", "icons"],
            ["assets", "fonts", "--offline"],
            ["dev", "linux-install", "--uninstall"],
            ["doctor"],
        ]
        for argv in cases:
            ns = parse_argv(argv)
            self.assertTrue(callable(getattr(ns, "handler", None)), f"no handler for {argv}")

        test_ns = parse_argv(
            ["test", "rust", "--flavor", "desktop", "--", "--test", "runtime_smoke"]
        )
        self.assertEqual(test_ns.suite, "rust")
        self.assertEqual(test_ns.flavor, "desktop")
        self.assertEqual(test_ns.passthrough, ["--test", "runtime_smoke"])

        with self.assertRaises(MachError):
            parse_argv(["doctor", "--", "--extra"])

    def test_split_passthrough(self) -> None:
        self.assertEqual(
            split_passthrough(["test", "rust", "--", "--", "--nocapture"]),
            (["test", "rust"], ["--", "--nocapture"]),
        )
        self.assertEqual(split_passthrough(["build", "--release"]), (["build", "--release"], []))
        self.assertEqual(split_passthrough([]), ([], []))

    def test_windows_ort_arch_for_target(self) -> None:
        self.assertEqual(windows_ort_arch_for_target("x86_64-pc-windows-msvc"), "x86_64")
        self.assertEqual(windows_ort_arch_for_target("x86_64-pc-windows-gnullvm"), "x86_64")
        self.assertEqual(windows_ort_arch_for_target("aarch64-pc-windows-msvc"), "aarch64")
        self.assertIsNone(windows_ort_arch_for_target("x86_64-unknown-linux-gnu"))
        self.assertIsNone(windows_ort_arch_for_target("aarch64-apple-darwin"))
        self.assertIsNone(windows_ort_arch_for_target("i686-pc-windows-msvc"))

    def test_escape_desktop_exec(self) -> None:
        self.assertEqual(escape_desktop_exec("/usr/bin/snapflow"), "/usr/bin/snapflow")
        self.assertEqual(
            escape_desktop_exec("/home/user/My Apps/snapflow"),
            '"/home/user/My Apps/snapflow"',
        )
        self.assertEqual(
            escape_desktop_exec("/tmp/100%/snapflow"),
            "/tmp/100%%/snapflow",
        )
        self.assertEqual(
            escape_desktop_exec('/tmp/a"b/snapflow'),
            '"/tmp/a\\\\"b/snapflow"',
        )

    def test_parse_character_dict(self) -> None:
        sample = """PostProcess:
  character_dict:
  - 'a'
  - "b"
  - \u3000
  - ''
"""
        self.assertEqual(parse_yaml_scalar("'it''s'"), "it's")
        self.assertEqual(parse_yaml_scalar('"hello"'), "hello")
        # Empty entry must be rejected
        with self.assertRaises(Exception):
            parse_character_dict(sample)

        valid = """PostProcess:
  character_dict:
  - 'a'
  - "b"
  - \u3000
"""
        self.assertEqual(parse_character_dict(valid), ["a", "b", "\u3000"])

    def test_check_ort_arch_reports_missing_in_empty_dir(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            missing = check_ort_arch("x86_64", Path(tmp))
            self.assertIn("onnxruntime.dll", missing)
            self.assertIn("vcruntime140.dll", missing)

    def test_render_macos_plist_includes_required_keys(self) -> None:
        plist = _render_macos_plist("0.2.0", "42")
        self.assertIn("<string>org.jiafeiown.snapflow</string>", plist)
        self.assertIn("<string>0.2.0</string>", plist)
        self.assertIn("<string>42</string>", plist)
        self.assertIn("<key>SNAPFLOW_DESKTOP_LAUNCH</key>", plist)
        self.assertIn("<key>LSUIElement</key>\n  <true/>", plist)

    def test_resolve_cargo_feature_args_by_flavor_and_target(self) -> None:
        self.assertEqual(
            resolve_cargo_feature_args(
                flavor="portable",
                target="x86_64-pc-windows-msvc",
                no_default_features=False,
                features=None,
            ),
            ([], True),
        )
        self.assertEqual(
            resolve_cargo_feature_args(
                flavor="desktop",
                target="x86_64-pc-windows-msvc",
                no_default_features=False,
                features=None,
            ),
            (["--no-default-features", "--features", "desktop,ort-dynamic"], False),
        )
        self.assertEqual(
            resolve_cargo_feature_args(
                flavor="desktop",
                target="x86_64-unknown-linux-gnu",
                no_default_features=False,
                features=None,
            ),
            (["--no-default-features", "--features", "desktop"], False),
        )
        self.assertEqual(
            resolve_cargo_feature_args(
                flavor="cli",
                target="x86_64-pc-windows-msvc",
                no_default_features=False,
                features=None,
            ),
            (["--no-default-features", "--features", "embed-ort"], True),
        )
        self.assertEqual(
            resolve_cargo_feature_args(
                flavor="cli",
                target="x86_64-unknown-linux-gnu",
                no_default_features=False,
                features=None,
            ),
            (["--no-default-features"], False),
        )
        self.assertEqual(
            resolve_cargo_feature_args(
                flavor=None,
                target="x86_64-pc-windows-msvc",
                no_default_features=True,
                features="desktop embed-ort",
            ),
            (["--no-default-features", "--features", "desktop embed-ort"], True),
        )
        with self.assertRaises(MachError):
            resolve_cargo_feature_args(
                flavor="cli",
                target=None,
                no_default_features=True,
                features=None,
            )

    def test_test_cli_and_all_reject_conflicting_feature_flags(self) -> None:
        for argv in [
            ["test", "cli", "--flavor", "desktop"],
            ["test", "all", "--no-default-features"],
            ["test", "all", "--features", "desktop"],
        ]:
            ns = parse_argv(argv)
            with self.assertRaises(MachError):
                _reject_feature_overrides(ns)

    def test_target_os_and_arch_parsing(self) -> None:
        self.assertEqual(
            _target_os_and_arch("x86_64-pc-windows-msvc"), ("windows", "x86_64")
        )
        self.assertEqual(
            _target_os_and_arch("aarch64-apple-darwin"), ("macos", "aarch64")
        )
        self.assertEqual(
            _target_os_and_arch("x86_64-unknown-linux-gnu"), ("linux", "x86_64")
        )

    def test_win_launcher_version_matches_root_package(self) -> None:
        root_ver = read_cargo_version(REPO_ROOT / "Cargo.toml")
        launcher_ver = read_cargo_version(
            REPO_ROOT / "crates" / "win-launcher" / "Cargo.toml"
        )
        self.assertEqual(launcher_ver, root_ver)

    def test_resolve_windows_arch_validates_target_and_arch(self) -> None:
        self.assertEqual(resolve_windows_arch("x86_64", None), "x86_64")
        self.assertEqual(resolve_windows_arch("aarch64", None), "aarch64")
        self.assertEqual(
            resolve_windows_arch(None, "x86_64-pc-windows-msvc"), "x86_64"
        )
        self.assertEqual(
            resolve_windows_arch("aarch64", "aarch64-pc-windows-msvc"), "aarch64"
        )
        with self.assertRaises(MachError):
            resolve_windows_arch("x86_64", "aarch64-pc-windows-msvc")
        with self.assertRaises(MachError):
            resolve_windows_arch(None, "x86_64-unknown-linux-gnu")

    def test_validate_windows_package_target_requires_target_for_cross_packaging(self) -> None:
        validate_windows_package_target(
            "x86_64", None, host_os_name="windows", host_arch_name="x86_64"
        )
        validate_windows_package_target(
            "aarch64", None, host_os_name="windows", host_arch_name="aarch64"
        )
        validate_windows_package_target(
            "aarch64",
            "aarch64-pc-windows-gnullvm",
            host_os_name="windows",
            host_arch_name="x86_64",
        )
        validate_windows_package_target(
            "x86_64",
            "x86_64-pc-windows-msvc",
            host_os_name="macos",
            host_arch_name="aarch64",
        )
        with self.assertRaises(MachError):
            validate_windows_package_target(
                "aarch64", None, host_os_name="windows", host_arch_name="x86_64"
            )
        with self.assertRaises(MachError):
            validate_windows_package_target(
                "x86_64", None, host_os_name="macos", host_arch_name="aarch64"
            )

    def test_windows_manifest_and_iss_assets(self) -> None:
        manifest_path = REPO_ROOT / "assets" / "windows" / "snapflow.exe.manifest"
        self.assertTrue(manifest_path.is_file())
        manifest_text = manifest_path.read_text(encoding="utf-8")
        ET.fromstring(manifest_text)
        self.assertIn("PerMonitorV2", manifest_text)
        self.assertIn("asInvoker", manifest_text)

        iss_path = REPO_ROOT / "assets" / "windows" / "snapflow.iss"
        self.assertTrue(iss_path.is_file())
        iss_text = iss_path.read_text(encoding="utf-8")
        for token in (
            "VER < 0x06030000",
            "AppVersion",
            "AppArch",
            "StageDir",
            "snapflow-gui.exe",
            "snapflow.exe",
            "uninsrestartdelete",
            "AddBackslash(NormalizeDir(AppDir))",
            "CurUninstallStep = usUninstall",
            "PrivilegesRequired=lowest",
            "PrivilegesRequiredOverridesAllowed=dialog",
        ):
            self.assertIn(token, iss_text)

    def test_installer_webgpu_selection(self) -> None:
        self.assertTrue(_deb_uses_webgpu("amd64"))
        self.assertFalse(_deb_uses_webgpu("arm64"))
        self.assertTrue(windows_installer_uses_webgpu("x86_64", None))
        self.assertTrue(
            windows_installer_uses_webgpu("x86_64", "x86_64-pc-windows-msvc")
        )
        self.assertFalse(
            windows_installer_uses_webgpu("x86_64", "x86_64-pc-windows-gnu")
        )
        self.assertFalse(
            windows_installer_uses_webgpu("x86_64", "x86_64-pc-windows-gnullvm")
        )
        self.assertFalse(
            windows_installer_uses_webgpu("aarch64", "aarch64-pc-windows-msvc")
        )

    def test_stage_windows_package_layout(self) -> None:
        if check_ort_arch("x86_64"):
            self.skipTest("local assets/ort/windows-x86_64 DLLs not fetched")

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fake_main = root / "snapflow.exe"
            fake_gui = root / "snapflow-gui.exe"
            fake_main.write_bytes(b"main")
            fake_gui.write_bytes(b"gui")
            stage_dir = root / "stage"

            staged = stage_windows_package(
                stage_dir,
                arch="x86_64",
                snapflow_bin=fake_main,
                launcher_bin=fake_gui,
                ort_dir=ort_dir_for_arch("x86_64"),
            )
            rel_names = {path.as_posix() for path in staged}
            self.assertIn("snapflow.exe", rel_names)
            self.assertIn("snapflow-gui.exe", rel_names)
            self.assertIn("onnxruntime.dll", rel_names)
            self.assertNotIn("webgpu_dawn.dll", rel_names)
            for crt_dll in ORT_ARCHES["x86_64"]["crt_files"]:
                self.assertIn(crt_dll, rel_names)
            self.assertIn("licenses/ONNX_RUNTIME_LICENSE", rel_names)
            self.assertIn("licenses/ThirdPartyNotices.txt", rel_names)
            self.assertIn("licenses/VC_RUNTIME_LICENSE.rtf", rel_names)
            self.assertTrue((stage_dir / "onnxruntime.dll").is_file())

            # WebGPU installer layout ships webgpu_dawn.dll + dxcompiler.dll instead of onnxruntime.dll.
            (root / "webgpu_dawn.dll").write_bytes(b"dawn")
            (root / "dxcompiler.dll").write_bytes(b"dxc")
            webgpu_stage = root / "stage-webgpu"
            staged_webgpu = stage_windows_package(
                webgpu_stage,
                arch="x86_64",
                snapflow_bin=fake_main,
                launcher_bin=fake_gui,
                ort_dir=ort_dir_for_arch("x86_64"),
                use_webgpu=True,
            )
            webgpu_names = {path.as_posix() for path in staged_webgpu}
            self.assertIn("snapflow.exe", webgpu_names)
            self.assertIn("snapflow-gui.exe", webgpu_names)
            self.assertIn("webgpu_dawn.dll", webgpu_names)
            self.assertIn("dxcompiler.dll", webgpu_names)
            self.assertNotIn("onnxruntime.dll", webgpu_names)
            for crt_dll in ORT_ARCHES["x86_64"]["crt_files"]:
                self.assertIn(crt_dll, webgpu_names)
            self.assertIn("licenses/ONNX_RUNTIME_LICENSE", webgpu_names)


if __name__ == "__main__":
    unittest.main()
