#!/usr/bin/env python3
"""Download PP-OCRv6 ONNX models and generate a SnapFlow model directory.

The official ONNX exports do not embed the character dictionary, so this
script extracts it from the model's inference.yml and writes charset.txt.
All preprocessing/postprocessing parameters in manifest.json also come from
that file, keeping a single source of truth.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
import urllib.request
from pathlib import Path

BASE = "https://huggingface.co/PaddlePaddle/{repo}/resolve/main/{file}"


def download(url: str, destination: Path, force: bool) -> None:
    if destination.exists() and not force:
        print(f"  跳过已存在文件 {destination.name}")
        return
    print(f"  下载 {url}")
    request = urllib.request.Request(url, headers={"User-Agent": "snapflow-model-fetch"})
    with urllib.request.urlopen(request) as response, destination.open("wb") as output:
        while chunk := response.read(1 << 20):
            output.write(chunk)


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        while chunk := source.read(1 << 20):
            digest.update(chunk)
    return digest.hexdigest()


def parse_scalar(raw: str) -> str:
    """Parse the YAML scalar forms used by PaddleOCR's character dictionary."""
    if len(raw) >= 2 and raw[0] == "'" and raw[-1] == "'":
        return raw[1:-1].replace("''", "'")
    if len(raw) >= 2 and raw[0] == '"' and raw[-1] == '"':
        return json.loads(raw)
    return raw


def parse_character_dict(text: str) -> list[str]:
    lines = text.splitlines()
    try:
        start = next(i for i, line in enumerate(lines) if line.strip() == "character_dict:")
    except StopIteration as error:
        raise SystemExit("inference.yml 中找不到 PostProcess.character_dict") from error

    entries: list[str] = []
    for line in lines[start + 1 :]:
        if not line.startswith("  - "):
            break
        # 不 trim：字典中存在全角空格等空白项。
        entries.append(parse_scalar(line[4:]))

    if not entries:
        raise SystemExit("character_dict 为空")
    if any(entry == "" for entry in entries):
        raise SystemExit("character_dict 含空项，拒绝生成不完整字典")
    return entries


def parse_postprocess(text: str) -> dict[str, float]:
    params: dict[str, float] = {}
    for key in ("thresh", "box_thresh", "unclip_ratio"):
        match = re.search(rf"^\s+{key}:\s*([0-9.]+)\s*$", text, re.MULTILINE)
        if match:
            params[key] = float(match.group(1))
    match = re.search(r"^\s+max_candidates:\s*([0-9]+)\s*$", text, re.MULTILINE)
    if match:
        params["max_candidates"] = int(match.group(1))
    return params


def parse_float_list(text: str, key: str) -> list[float] | None:
    lines = text.splitlines()
    for index, line in enumerate(lines):
        if line.strip() == f"{key}:":
            values: list[float] = []
            for item in lines[index + 1 :]:
                stripped = item.strip()
                if not stripped.startswith("- "):
                    break
                try:
                    values.append(float(stripped[2:]))
                except ValueError:
                    break
            return values
    return None


def parse_scale(text: str) -> float:
    match = re.search(r"^\s+scale:\s*(\S+)\s*$", text, re.MULTILINE)
    if not match:
        return 1.0 / 255.0
    raw = match.group(1)
    if "/" in raw:
        left, right = raw.split("/", 1)
        return float(left.rstrip(".") or "1") / float(right.rstrip(".") or "1")
    return float(raw)


def parse_rec_shape(text: str) -> list[int]:
    match = re.search(
        r"RecResizeImg:\s*\n\s+image_shape:\s*\n((?:\s*-\s*\d+\s*\n)+)", text
    )
    if not match:
        return [3, 48, 320]
    return [int(value) for value in re.findall(r"-\s*(\d+)", match.group(1))]


def build_manifest(
    det_text: str,
    rec_text: str,
    charset: list[str],
    files: dict[str, str],
    tier: str,
) -> dict:
    post = parse_postprocess(det_text)
    mean = parse_float_list(det_text, "mean") or [0.485, 0.456, 0.406]
    std = parse_float_list(det_text, "std") or [0.229, 0.224, 0.225]
    rec_shape = parse_rec_shape(rec_text)
    rec_height = rec_shape[1] if len(rec_shape) > 1 else 48
    rec_min_width = rec_shape[2] if len(rec_shape) > 2 else 320

    return {
        "schema": 1,
        "name": f"pp-ocrv6-{tier}",
        "version": "1.0.0",
        "files": files,
        "det": {
            "file": "det.onnx",
            "output": None,
            "limit_side_len": 960,
            "max_side_len": 1600,
            "align": 32,
            "scale": parse_scale(det_text),
            "mean": mean,
            "std": std,
            "thresh": post.get("thresh", 0.2),
            "box_thresh": post.get("box_thresh", 0.45),
            "unclip_ratio": post.get("unclip_ratio", 1.4),
            "min_size": 3,
            "max_candidates": int(post.get("max_candidates", 3000)),
            "dilate": False,
        },
        "rec": {
            "file": "rec.onnx",
            "output": None,
            "height": rec_height,
            "min_width": rec_min_width,
            "max_width": 3200,
            "batch": 8,
            "scale": 1.0 / 255.0,
            "mean": [0.5, 0.5, 0.5],
            "std": [0.5, 0.5, 0.5],
            "charset": "charset.txt",
            "blank_index": 0,
            "chars_offset": 1,
            "append_space": True,
        },
        "cls": None,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tier", default="small", choices=["tiny", "small", "medium"])
    parser.add_argument("--out", type=Path, default=None)
    parser.add_argument("--force", action="store_true", help="重新下载已存在的文件")
    args = parser.parse_args()

    output = args.out or Path("models") / f"pp-ocrv6-{args.tier}" / "1.0.0"
    output.mkdir(parents=True, exist_ok=True)

    repos = {
        "det": f"PP-OCRv6_{args.tier}_det_onnx",
        "rec": f"PP-OCRv6_{args.tier}_rec_onnx",
    }

    texts: dict[str, str] = {}
    for task, repo in repos.items():
        print(f"{task}: {repo}")
        download(
            BASE.format(repo=repo, file="inference.onnx"),
            output / f"{task}.onnx",
            args.force,
        )
        yml_path = output / f"{task}.yml"
        download(BASE.format(repo=repo, file="inference.yml"), yml_path, args.force)
        texts[task] = yml_path.read_text(encoding="utf-8")

    charset = parse_character_dict(texts["rec"])
    charset_path = output / "charset.txt"
    charset_path.write_text("\n".join(charset) + "\n", encoding="utf-8")
    print(f"charset: {len(charset)} 项 -> {charset_path}")

    files = {
        "det.onnx": sha256(output / "det.onnx"),
        "rec.onnx": sha256(output / "rec.onnx"),
        "charset.txt": sha256(charset_path),
    }
    manifest = build_manifest(texts["det"], texts["rec"], charset, files, args.tier)
    manifest_path = output / "manifest.json"
    manifest_path.write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )

    (output / "det.yml").unlink(missing_ok=True)
    (output / "rec.yml").unlink(missing_ok=True)

    expected = len(charset) + 1 + (1 if manifest["rec"]["append_space"] else 0)
    print(f"manifest: {manifest_path}")
    print(f"预期识别输出类别数: {expected}")


if __name__ == "__main__":
    sys.exit(main())
