"""Unit tests for the `mach` build system."""

from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from snapbuild.cli import build_parser
from snapbuild.commands.dev import escape_desktop_exec
from snapbuild.commands.fetch import check_ort_arch, parse_character_dict, parse_yaml_scalar
from snapbuild.commands.package import _render_macos_plist
from snapbuild.common import (
    REPO_ROOT,
    read_cargo_version,
    strip_leading_double_dash,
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
        parser = build_parser()
        cases = [
            ["build", "--release", "--", "--verbose"],
            ["check", "--clippy", "--fmt"],
            ["test", "mach"],
            ["test", "rust", "--", "--nocapture"],
            ["package", "macos", "--no-build"],
            ["package", "deb", "--no-build", "--version", "0.1.0"],
            ["fetch", "ort", "--arch", "x86_64"],
            ["fetch", "models", "--tier", "tiny"],
            ["assets", "icons"],
            ["assets", "fonts", "--offline"],
            ["dev", "linux-install", "--uninstall"],
            ["doctor"],
        ]
        for argv in cases:
            ns = parser.parse_args(argv)
            self.assertTrue(callable(getattr(ns, "handler", None)), f"no handler for {argv}")

    def test_strip_leading_double_dash(self) -> None:
        self.assertEqual(strip_leading_double_dash(["--", "--nocapture"]), ["--nocapture"])
        self.assertEqual(strip_leading_double_dash(["--nocapture"]), ["--nocapture"])
        self.assertEqual(strip_leading_double_dash([]), [])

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


if __name__ == "__main__":
    unittest.main()
