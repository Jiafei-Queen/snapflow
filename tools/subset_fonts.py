#!/usr/bin/env python3
"""把 YuanSora SC VF 子集化并实例化为应用内嵌的静态 CFF 字体。

开发期执行（cargo build 不依赖 Python）：
    uv run --offline --with fonttools python3 tools/subset_fonts.py \
        [--source ~/Library/Fonts/YuanSoraSCVF.otf]
    # 若本机尚未缓存 fontTools，去掉 --offline 首次拉取一次

字符集来源：src/**/*.rs 与 ui/**/*.slint 中出现的全部字符，外加完整可打印 ASCII
与常用中文全角标点。先子集（保留 CFF hinting 参数，避免 instancer 读取 None），
再把 wght 400 / 600 实例化为静态 CFF，最后统一族名为 `YuanSora SC`。
"""

import argparse
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_SOURCE = Path.home() / "Library/Fonts/YuanSoraSCVF.otf"
FAMILY_NAME = "YuanSora SC"

# (文件名后缀, wght 实例值, name ID 2 子族名, name ID 17 排印子族名)
INSTANCES = [
    ("Regular", 400, "Regular", "Regular"),
    ("SemiBold", 600, "Bold", "SemiBold"),
]

EXTRA_CHARS = (
    "".join(chr(code) for code in range(0x20, 0x7F))
    + "，。、；：？！「」『』（）【】《》—…·～％＃＠×÷± "
)

NAME_IDS_TO_REPLACE = (1, 2, 3, 4, 6, 16, 17)


def collect_characters() -> set[str]:
    chars = set(EXTRA_CHARS)
    paths = list((REPO_ROOT / "src").rglob("*.rs")) + list((REPO_ROOT / "ui").rglob("*.slint"))
    for path in paths:
        chars.update(path.read_text(encoding="utf-8"))
    chars.difference_update("\n\r\t")
    return chars


def set_english_names(font: TTFont, name_id: int, value: str) -> None:
    font["name"].setName(value, name_id, 3, 1, 0x409)
    font["name"].setName(value, name_id, 1, 0, 0)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, default=DEFAULT_SOURCE, help="YuanSora SC VF 源字体路径")
    args = parser.parse_args()
    if not args.source.is_file():
        raise SystemExit(f"找不到源字体：{args.source}（可用 --source 指定）")

    chars = collect_characters()

    var_font = TTFont(args.source)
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

    for suffix, weight, sub2, sub17 in INSTANCES:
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
        var_tables = [t for t in saved.keys() if t in ("fvar", "CFF2", "HVAR", "VVAR", "MVAR", "STAT")]
        assert not var_tables, f"{out_path} 仍残留可变表：{var_tables}"
        assert saved["name"].getDebugName(16) == FAMILY_NAME
        assert saved["OS/2"].usWeightClass == weight
        print(
            f"{out_path.relative_to(REPO_ROOT)}: {out_path.stat().st_size / 1024:.1f} KiB, "
            f"glyphs={saved['maxp'].numGlyphs}, family={saved['name'].getDebugName(16)!r}, weight={saved['OS/2'].usWeightClass}"
        )
        if missing:
            print(f"  源字体缺失的字符（回退系统字体）: {''.join(missing)}")


if __name__ == "__main__":
    main()
