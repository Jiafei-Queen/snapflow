"""`mach assets` subcommands: regenerate platform icons and subset embedded fonts."""

from __future__ import annotations

import argparse
import os
import shutil
import tempfile
from pathlib import Path

from snapbuild.common import REPO_ROOT, MachError, require_tool, run

DEFAULT_FONT_SOURCE = Path.home() / "Library" / "Fonts" / "YuanSoraSCVF.otf"
FAMILY_NAME = "YuanSora SC"

# (文件名后缀, wght 实例值, name ID 2 子族名, name ID 17 排印子族名)
FONT_INSTANCES = [
    ("Regular", 400, "Regular", "Regular"),
    ("SemiBold", 600, "Bold", "SemiBold"),
]

EXTRA_FONT_CHARS = (
    "".join(chr(code) for code in range(0x20, 0x7F))
    + "，。、；：？！「」『』（）【】《》—…·～％＃＠×÷±\u00a0"
)

NAME_IDS_TO_REPLACE = (1, 2, 3, 4, 6, 16, 17)

MACOS_ICONSET_SPECS = (
    (16, "icon_16x16.png"),
    (32, "icon_16x16@2x.png"),
    (32, "icon_32x32.png"),
    (64, "icon_32x32@2x.png"),
    (128, "icon_128x128.png"),
    (256, "icon_128x128@2x.png"),
    (256, "icon_256x256.png"),
    (512, "icon_256x256@2x.png"),
    (512, "icon_512x512.png"),
    (1024, "icon_512x512@2x.png"),
)


def register(subparsers: argparse._SubParsersAction[argparse.ArgumentParser]) -> None:
    parser = subparsers.add_parser(
        "assets",
        help="Regenerate committed icon and font assets",
    )
    assets_sub = parser.add_subparsers(dest="assets_target", metavar="<TARGET>")

    icons_parser = assets_sub.add_parser(
        "icons",
        help="Regenerate app and tray icons from assets/icons/src SVG masters",
    )
    icons_parser.add_argument(
        "--out",
        type=Path,
        default=REPO_ROOT / "assets" / "icons",
        help="Output root directory (default: assets/icons)",
    )
    icons_parser.set_defaults(handler=cmd_assets_icons)

    fonts_parser = assets_sub.add_parser(
        "fonts",
        help="Subset and instantiate YuanSora SC VF into static CFF fonts in ui/fonts/",
    )
    fonts_parser.add_argument(
        "--source",
        type=Path,
        default=DEFAULT_FONT_SOURCE,
        help=f"Source YuanSora SC VF font path (default: {DEFAULT_FONT_SOURCE})",
    )
    fonts_parser.add_argument(
        "--offline",
        action="store_true",
        help="Pass --offline to uv when auto-launching with fonttools",
    )
    fonts_parser.add_argument(
        "--no-uv",
        action="store_true",
        help="Do not auto-invoke uv if fontTools is missing in the current Python",
    )
    fonts_parser.set_defaults(handler=cmd_assets_fonts)

    parser.set_defaults(handler=lambda _args: _print_help(parser))


def _print_help(parser: argparse.ArgumentParser) -> int:
    parser.print_help()
    return 2


def _render_svg(svg: Path, size: int, dest: Path) -> None:
    run(
        ["rsvg-convert", "-w", str(size), "-h", str(size), svg, "-o", dest],
        echo=False,
    )


def _build_ico(tmp_dir: Path, svg: Path, dest: Path, sizes: tuple[int, ...]) -> None:
    inputs: list[Path] = []
    for size in sizes:
        png = tmp_dir / f"ico-{size}.png"
        _render_svg(svg, size, png)
        inputs.append(png)
    run(
        ["magick", *inputs, "+set", "date:create", "+set", "date:modify", dest],
        echo=False,
    )


def cmd_assets_icons(args: argparse.Namespace) -> int:
    require_tool("rsvg-convert", "install librsvg")
    require_tool("magick", "install ImageMagick")
    require_tool("iconutil", ".icns generation requires macOS")

    src_dir = REPO_ROOT / "assets" / "icons" / "src"
    out_dir = args.out.resolve()

    with tempfile.TemporaryDirectory(prefix="snapflow-icons.") as tmp:
        tmp_dir = Path(tmp)

        # macOS app .icns (light + dark)
        for variant in ("light", "dark"):
            app_dir = out_dir / "app" / "macos"
            app_dir.mkdir(parents=True, exist_ok=True)
            iconset = tmp_dir / f"{variant}.iconset"
            iconset.mkdir(parents=True, exist_ok=True)
            for size, filename in MACOS_ICONSET_SPECS:
                _render_svg(src_dir / f"snapflow-{variant}.svg", size, iconset / filename)
            name = "SnapFlow-dark.icns" if variant == "dark" else "SnapFlow.icns"
            run(["iconutil", "-c", "icns", iconset, "-o", app_dir / name], echo=False)

        # Windows app .ico (light + dark)
        for variant in ("light", "dark"):
            app_dir = out_dir / "app" / "windows"
            app_dir.mkdir(parents=True, exist_ok=True)
            name = "snapflow-dark.ico" if variant == "dark" else "snapflow.ico"
            _build_ico(
                tmp_dir,
                src_dir / f"snapflow-{variant}.svg",
                app_dir / name,
                (16, 24, 32, 48, 64, 128, 256),
            )

        # Linux app hicolor PNG ladder
        linux_app_dir = out_dir / "app" / "linux"
        linux_app_dir.mkdir(parents=True, exist_ok=True)
        for size in (16, 24, 32, 48, 64, 128, 256, 512):
            _render_svg(src_dir / "snapflow-light.svg", size, linux_app_dir / f"{size}.png")

        # macOS tray template PNGs (@1x / @2x)
        macos_tray_dir = out_dir / "tray" / "macos"
        macos_tray_dir.mkdir(parents=True, exist_ok=True)
        _render_svg(
            src_dir / "snapflow-tray-template.svg",
            18,
            macos_tray_dir / "tray-template.png",
        )
        _render_svg(
            src_dir / "snapflow-tray-template.svg",
            36,
            macos_tray_dir / "tray-template@2x.png",
        )

        # Windows tray light/dark .ico
        windows_tray_dir = out_dir / "tray" / "windows"
        windows_tray_dir.mkdir(parents=True, exist_ok=True)
        tray_sizes = (16, 20, 24, 32, 48, 64)
        _build_ico(
            tmp_dir,
            src_dir / "snapflow-tray-light.svg",
            windows_tray_dir / "tray-light.ico",
            tray_sizes,
        )
        _build_ico(
            tmp_dir,
            src_dir / "snapflow-tray-dark.svg",
            windows_tray_dir / "tray-dark.ico",
            tray_sizes,
        )

        # Linux tray PNGs (light / dark / symbolic)
        masters = {
            "light": src_dir / "snapflow-tray-light.svg",
            "dark": src_dir / "snapflow-tray-dark.svg",
            "symbolic": src_dir / "snapflow-tray-template.svg",
        }
        for variant, master in masters.items():
            tray_dir = out_dir / "tray" / "linux" / variant
            tray_dir.mkdir(parents=True, exist_ok=True)
            for size in (16, 22, 24, 32, 48, 64):
                _render_svg(master, size, tray_dir / f"{size}.png")

    print(f"icons written to {out_dir}")
    return 0


def _collect_font_characters() -> set[str]:
    chars = set(EXTRA_FONT_CHARS)
    paths = list((REPO_ROOT / "src").rglob("*.rs")) + list(
        (REPO_ROOT / "ui").rglob("*.slint")
    )
    for path in paths:
        chars.update(path.read_text(encoding="utf-8"))
    chars.difference_update("\n\r\t")
    return chars


def cmd_assets_fonts(args: argparse.Namespace) -> int:
    source = args.source.expanduser()
    if not source.is_file():
        raise MachError(f"source font not found: {source} (override with --source)")

    try:
        from fontTools import subset  # type: ignore[import-not-found]
        from fontTools.ttLib import TTFont  # type: ignore[import-not-found]
        from fontTools.varLib.instancer import (  # type: ignore[import-not-found]
            instantiateVariableFont,
        )
    except ModuleNotFoundError:
        if not args.no_uv and os.environ.get("SNAPFLOW_MACH_IN_UV") != "1":
            uv = shutil.which("uv")
            if uv:
                cmd: list[str | Path] = [uv, "run"]
                if args.offline:
                    cmd.append("--offline")
                cmd.extend(
                    [
                        "--with",
                        "fonttools",
                        "python3",
                        REPO_ROOT / "mach",
                        "assets",
                        "fonts",
                        "--no-uv",
                        "--source",
                        source,
                    ]
                )
                run(cmd, env={"SNAPFLOW_MACH_IN_UV": "1"})
                return 0
        raise MachError(
            "fontTools is required for `mach assets fonts`; install `uv` or run "
            "`uv run --with fonttools python3 ./mach assets fonts --no-uv`"
        )

    chars = _collect_font_characters()

    var_font = TTFont(source)
    options = subset.Options()
    options.hinting = True
    options.name_IDs = [0, 5, 13, 14]
    options.name_languages = [0x409]
    options.notdef_outline = True
    options.recommended_glyphs = True
    options.glyph_names = False
    subsetter = subset.Subsetter(options=options)
    subsetter.populate(text="".join(sorted(chars)))
    subsetter.subset(var_font)

    out_dir = REPO_ROOT / "ui" / "fonts"
    out_dir.mkdir(parents=True, exist_ok=True)

    def set_english_names(font: TTFont, name_id: int, value: str) -> None:
        font["name"].setName(value, name_id, 3, 1, 0x409)
        font["name"].setName(value, name_id, 1, 0, 0)

    for suffix, weight, sub2, sub17 in FONT_INSTANCES:
        font = instantiateVariableFont(
            var_font,
            {"wght": weight},
            updateFontNames=True,
            inplace=False,
            static=True,
            downgradeCFF2=True,
        )
        if "STAT" in font:
            del font["STAT"]

        font["OS/2"].usWeightClass = weight
        fs_selection = font["OS/2"].fsSelection
        if sub2 == "Bold":
            font["head"].macStyle = 0x01
            font["OS/2"].fsSelection = (fs_selection & ~(1 << 6)) | (1 << 5)
        else:
            font["head"].macStyle = 0x00
            font["OS/2"].fsSelection = (fs_selection & ~(1 << 5)) | (1 << 6)

        font["name"].names = [
            n for n in font["name"].names if n.nameID not in NAME_IDS_TO_REPLACE
        ]
        full_name = f"{FAMILY_NAME} {sub17}"
        set_english_names(font, 1, FAMILY_NAME)
        set_english_names(font, 2, sub2)
        set_english_names(font, 3, f"1.000;SnapFlow;YuanSoraSC-{sub17}")
        set_english_names(font, 4, full_name)
        set_english_names(font, 6, f"YuanSoraSC-{sub17}")
        set_english_names(font, 16, FAMILY_NAME)
        set_english_names(font, 17, sub17)

        out_path = out_dir / f"YuanSoraSC-{suffix}.otf"
        font.save(out_path)

        saved = TTFont(out_path)
        cmap = saved.getBestCmap() or {}
        missing = sorted(c for c in chars if ord(c) not in cmap and c.isprintable())
        var_tables = [
            t
            for t in saved.keys()
            if t in ("fvar", "CFF2", "HVAR", "VVAR", "MVAR", "STAT")
        ]
        if var_tables:
            raise MachError(f"{out_path} still contains variable tables: {var_tables}")
        if saved["name"].getDebugName(16) != FAMILY_NAME:
            raise MachError(f"{out_path} has unexpected family name")
        if saved["OS/2"].usWeightClass != weight:
            raise MachError(f"{out_path} has unexpected weight class")
        print(
            f"{out_path.relative_to(REPO_ROOT)}: {out_path.stat().st_size / 1024:.1f} KiB, "
            f"glyphs={saved['maxp'].numGlyphs}, "
            f"family={saved['name'].getDebugName(16)!r}, "
            f"weight={saved['OS/2'].usWeightClass}"
        )
        if missing:
            print(f"  missing in source font (fallback to system font): {''.join(missing)}")

    return 0
