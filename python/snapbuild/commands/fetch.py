"""`mach fetch` subcommands: ONNX Runtime DLLs and PP-OCRv6 model directories."""

from __future__ import annotations

import argparse
import hashlib
import http.client
import json
import os
import re
import shutil
import subprocess
import tempfile
import time
import urllib.error
import urllib.request
import zipfile
from pathlib import Path

from snapbuild.common import REPO_ROOT, MachError

ONNX_VERSION = "1.31.0"
ONNX_BASE = (
    f"https://github.com/microsoft/onnxruntime/releases/download/v{ONNX_VERSION}"
)

# 每个表项的文件顺序即 src/runtime.rs 计算 bundle SHA-256 的顺序。
ORT_ARCHES: dict[str, dict] = {
    "aarch64": {
        "onnx_url": f"{ONNX_BASE}/onnxruntime-win-arm64-{ONNX_VERSION}.zip",
        "onnx_member": f"onnxruntime-win-arm64-{ONNX_VERSION}/lib/onnxruntime.dll",
        "onnx_sha256": "b6da671624bce049c13c34a3b48b7ddfd1b521dbf07d20e83ff9af4441110641",
        "onnx_size": 17_507_640,
        "vc_redist_url": (
            "https://download.visualstudio.microsoft.com/download/pr/"
            "d7450eb5-03e1-436d-9e7e-deb5fe4759b3/"
            "5139E1440C3A20B92153A4DB561C069A0175AAF76C276C3E5B6F56099EDCF4B0/"
            "VC_redist.arm64.exe"
        ),
        "crt_files": {
            "vcruntime140.dll": (
                "vcruntime140.dll_arm64",
                "d8a8513921544569837e400d37cc71302819967ae6defa932266a7ecb41dbaf9",
                199_200,
            ),
            "msvcp140.dll": (
                "msvcp140.dll_arm64",
                "045faeab0b5710816ae160ea20dae8495ffc11bb51feca15d22aaf7ff3752cb3",
                1_372_216,
            ),
            "msvcp140_1.dll": (
                "msvcp140_1.dll_arm64",
                "af9dd287c5e5d47186fec391099e140bf9e758245d39c78e94f8cb4ffaada1e5",
                50_744,
            ),
        },
        "bundle_sha256": "51fe4c7dd7ebfdf96069ba4e87d0b24849ee75b6564db9e225c2f74019e7a719",
    },
    "x86_64": {
        "onnx_url": f"{ONNX_BASE}/onnxruntime-win-x64-{ONNX_VERSION}.zip",
        "onnx_member": f"onnxruntime-win-x64-{ONNX_VERSION}/lib/onnxruntime.dll",
        "onnx_sha256": "0c42dc4e278f0968fdf9ebf1b1e54a74c657a9942e70803e453c91993451cf4c",
        "onnx_size": 17_253_176,
        "vc_redist_url": (
            "https://download.visualstudio.microsoft.com/download/pr/"
            "ced55bd0-7b56-4221-832d-ba87f2f40e8c/"
            "CC0FF0EB1DC3F5188AE6300FAEF32BF5BEEBA4BDD6E8E445A9184072096B713B/"
            "VC_redist.x64.exe"
        ),
        "crt_files": {
            "vcruntime140.dll": (
                "vcruntime140.dll_amd64",
                "d5e4d9a3e835fa679450145d6a7d94e36573a509317111904d9b3712c30d9066",
                124_544,
            ),
            "vcruntime140_1.dll": (
                "vcruntime140_1.dll_amd64",
                "1f2d41c4aa5db0bc33ebf7b66d72943a817d7ce6cbe880502a9403823633093f",
                49_792,
            ),
            "msvcp140.dll": (
                "msvcp140.dll_amd64",
                "0f885b509a685d2bbfa652fed26b5fb31d88fbdab0a978c641d1c7b8aa460aa9",
                557_728,
            ),
            "msvcp140_1.dll": (
                "msvcp140_1.dll_amd64",
                "bfad5aef4c63a669e3c140655cdfdf395b6c979b400a447bd5dcb65ed8826c3d",
                35_952,
            ),
        },
        "bundle_sha256": "e62d36d54be5141557b75d40141759cd92ea8f9274759ec6b1ae9ac33e48ad5f",
    },
}

OCR_MODEL_BASE = "https://huggingface.co/PaddlePaddle/{repo}/resolve/main/{file}"


def register(subparsers: argparse._SubParsersAction[argparse.ArgumentParser]) -> None:
    parser = subparsers.add_parser(
        "fetch",
        help="Download external runtime binaries or dev model fixtures",
    )
    fetch_sub = parser.add_subparsers(dest="fetch_target", metavar="<TARGET>")

    ort_parser = fetch_sub.add_parser(
        "ort",
        help="Fetch pinned Windows ONNX Runtime and VC++ runtime DLLs",
    )
    ort_parser.add_argument(
        "--arch",
        choices=["all", *ORT_ARCHES],
        default="all",
        help="Target Windows architecture (default: all)",
    )
    ort_parser.add_argument(
        "--force",
        action="store_true",
        help="Re-download even if existing files match pinned hashes",
    )
    ort_parser.set_defaults(handler=cmd_fetch_ort)

    models_parser = fetch_sub.add_parser(
        "models",
        help="Download PP-OCRv6 ONNX models and generate a local model directory",
    )
    models_parser.add_argument(
        "--tier",
        default="small",
        choices=["tiny", "small", "medium"],
        help="Model tier (default: small)",
    )
    models_parser.add_argument(
        "--out",
        type=Path,
        default=None,
        help="Output directory (default: models/pp-ocrv6-<tier>/1.0.0)",
    )
    models_parser.add_argument(
        "--force",
        action="store_true",
        help="Re-download files that already exist",
    )
    models_parser.set_defaults(handler=cmd_fetch_models)

    parser.set_defaults(handler=lambda _args: _print_help(parser))


def _print_help(parser: argparse.ArgumentParser) -> int:
    parser.print_help()
    return 2


def ort_dir_for_arch(arch: str) -> Path:
    return REPO_ROOT / "assets" / "ort" / f"windows-{arch}"


def check_ort_arch(arch: str, output: Path | None = None) -> list[str]:
    """Return names of missing or corrupted ORT/VC++ runtime files for `arch`."""
    config = ORT_ARCHES[arch]
    directory = output or ort_dir_for_arch(arch)
    invalid: list[str] = []
    for name, (expected_sha, expected_size) in _arch_files(config).items():
        try:
            _verify_file(directory / name, expected_sha, expected_size, name)
        except MachError:
            invalid.append(name)
    return invalid


def _build_url_opener() -> urllib.request.OpenerDirector:
    proxies = {
        key.lower(): value
        for key, value in urllib.request.getproxies().items()
        if key.lower() != "no"
    }
    all_proxy = proxies.pop("all", None)
    if all_proxy:
        # Python's ProxyHandler ignores ALL_PROXY; map it to http/https.
        proxies.setdefault("http", all_proxy)
        proxies.setdefault("https", all_proxy)
    return urllib.request.build_opener(urllib.request.ProxyHandler(proxies))


def _sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        while chunk := source.read(1 << 20):
            digest.update(chunk)
    return digest.hexdigest()


def _bundle_sha256(directory: Path, names: list[str]) -> str:
    digest = hashlib.sha256()
    for name in names:
        digest.update(name.encode())
        digest.update(b"\0")
        with (directory / name).open("rb") as source:
            while chunk := source.read(1 << 20):
                digest.update(chunk)
    return digest.hexdigest()


def _verify_file(
    path: Path, expected_sha256: str, expected_size: int, label: str
) -> None:
    if not path.is_file():
        raise MachError(f"{label}: file not found: {path}")
    actual_size = path.stat().st_size
    if actual_size != expected_size:
        raise MachError(
            f"{label}: size mismatch: got {actual_size}, expected {expected_size} ({path})"
        )
    actual_sha256 = _sha256_file(path)
    if actual_sha256 != expected_sha256:
        raise MachError(
            f"{label}: SHA-256 mismatch: got {actual_sha256}, expected {expected_sha256} ({path})"
        )


def _arch_files(config: dict) -> dict[str, tuple[str, int]]:
    files = {"onnxruntime.dll": (config["onnx_sha256"], config["onnx_size"])}
    for name, (_, sha256, size) in config["crt_files"].items():
        files[name] = (sha256, size)
    return files


def _download_with_retries(
    opener: urllib.request.OpenerDirector, url: str, destination: Path
) -> None:
    print(f"  downloading {url}")
    request = urllib.request.Request(url, headers={"User-Agent": "snapflow-ort-fetch"})
    for attempt in range(1, 4):
        try:
            with (
                opener.open(request, timeout=120) as response,
                destination.open("wb") as output,
            ):
                while chunk := response.read(1 << 20):
                    output.write(chunk)
            return
        except (urllib.error.URLError, OSError, http.client.HTTPException) as error:
            destination.unlink(missing_ok=True)
            if attempt == 3:
                raise MachError(f"failed to download {url}: {error}") from error
            print(f"  download failed (attempt {attempt}), retrying: {error}")
            time.sleep(2 * attempt)


def _find_7z() -> str:
    for name in ("7z", "7zz", "7za", "7z.exe"):
        executable = shutil.which(name)
        if executable:
            return executable
    raise MachError("7-Zip not found; install 7-Zip and add 7z/7zz/7za to PATH")


def _extract_7z(executable: str, archive: Path, destination: Path) -> bool:
    destination.mkdir(parents=True, exist_ok=True)
    result = subprocess.run(
        [executable, "x", "-y", f"-o{destination}", str(archive)],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    if result.returncode != 0:
        print(result.stdout)
    return result.returncode == 0


def _slice_payload_cab(executable: Path, destination: Path) -> Path:
    """Slice out the second MSCF stream (actual payload cab) from Burn vc_redist."""
    data = executable.read_bytes()
    offsets: list[int] = []
    cursor = 0
    while True:
        index = data.find(b"MSCF", cursor)
        if index < 0:
            break
        offsets.append(index)
        cursor = index + 4
    if len(offsets) < 2:
        raise MachError(f"failed to locate vc_redist payload cab in {executable.name}")
    destination.write_bytes(data[offsets[1] :])
    return destination


def _locate_vc_runtime_cab(
    extracted: Path, crt_sources: list[str], seven_zip: str
) -> Path:
    """Locate and unpack the inner cab containing VC++ CRT DLLs."""
    for candidate in sorted(extracted.iterdir()):
        if not candidate.is_file():
            continue
        data = candidate.read_bytes()
        if data[:4] != b"MSCF" or b"msvcp140.dll_" not in data:
            continue
        if not any(source.encode() in data for source in crt_sources):
            continue
        inner_dir = extracted / f"inner-{candidate.name}"
        if _extract_7z(seven_zip, candidate, inner_dir) and all(
            (inner_dir / source).is_file() for source in crt_sources
        ):
            return inner_dir
    raise MachError(f"failed to locate VC++ runtime cab inside {extracted}")


def _install_file(source: Path, destination: Path) -> None:
    temp = destination.with_name(f".{destination.name}.tmp-{os.getpid()}")
    shutil.copyfile(source, temp)
    os.replace(temp, destination)


def _fetch_ort_arch(
    opener: urllib.request.OpenerDirector,
    arch: str,
    output: Path,
    force: bool,
    seven_zip: str,
) -> None:
    config = ORT_ARCHES[arch]
    print(f"[{arch}] checking {output}")

    if not force:
        invalid = check_ort_arch(arch, output)
        if not invalid:
            print(f"[{arch}] up to date, skipping (use --force to re-download)")
            return
        print(f"[{arch}] missing or outdated: {', '.join(invalid)}")

    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=f"snapflow-ort-{arch}-") as temp_dir:
        work = Path(temp_dir)
        prepared: dict[str, Path] = {}

        print(f"[{arch}] fetching ONNX Runtime {ONNX_VERSION}")
        zip_path = work / "onnxruntime.zip"
        _download_with_retries(opener, config["onnx_url"], zip_path)
        with zipfile.ZipFile(zip_path) as archive:
            try:
                member = archive.getinfo(config["onnx_member"])
            except KeyError as error:
                raise MachError(
                    f"archive does not contain {config['onnx_member']}"
                ) from error
            onnx_temp = work / "onnxruntime.dll"
            with archive.open(member) as source, onnx_temp.open("wb") as destination:
                shutil.copyfileobj(source, destination, length=1 << 20)
        _verify_file(
            onnx_temp,
            config["onnx_sha256"],
            config["onnx_size"],
            "onnxruntime.dll",
        )
        prepared["onnxruntime.dll"] = onnx_temp

        print(f"[{arch}] fetching VC++ runtime")
        redist_path = work / "vc_redist.exe"
        _download_with_retries(opener, config["vc_redist_url"], redist_path)
        payload_cab = _slice_payload_cab(redist_path, work / "vc_redist_payload.cab")
        payload_dir = work / "vc_redist_payload"
        if not _extract_7z(seven_zip, payload_cab, payload_dir):
            raise MachError("7-Zip failed to extract vc_redist payload cab")
        crt_sources = [source for source, _, _ in config["crt_files"].values()]
        crt_dir = _locate_vc_runtime_cab(payload_dir, crt_sources, seven_zip)
        for name, (source, sha256, size) in config["crt_files"].items():
            temp = work / name
            shutil.copyfile(crt_dir / source, temp)
            _verify_file(temp, sha256, size, name)
            prepared[name] = temp

        for name, source in prepared.items():
            _install_file(source, output / name)

    _verify_file(
        output / "onnxruntime.dll",
        config["onnx_sha256"],
        config["onnx_size"],
        "onnxruntime.dll",
    )
    bundle_names = ["onnxruntime.dll", *config["crt_files"].keys()]
    actual_bundle = _bundle_sha256(output, bundle_names)
    if actual_bundle != config["bundle_sha256"]:
        raise MachError(
            f"[{arch}] bundle SHA-256 mismatch: got {actual_bundle}, "
            f"expected {config['bundle_sha256']}"
        )
    print(f"[{arch}] done -> {output} (bundle {actual_bundle})")


def cmd_fetch_ort(args: argparse.Namespace) -> int:
    selected = list(ORT_ARCHES) if args.arch == "all" else [args.arch]
    opener = _build_url_opener()
    seven_zip = ""
    for arch in selected:
        output = ort_dir_for_arch(arch)
        if not args.force and not check_ort_arch(arch, output):
            print(f"[{arch}] up to date, skipping (use --force to re-download)")
            continue
        if not seven_zip:
            seven_zip = _find_7z()
        _fetch_ort_arch(opener, arch, output, args.force, seven_zip)
    return 0


def _download_model_file(url: str, destination: Path, force: bool) -> None:
    if destination.exists() and not force:
        print(f"  skipping existing {destination.name}")
        return
    print(f"  downloading {url}")
    request = urllib.request.Request(
        url, headers={"User-Agent": "snapflow-model-fetch"}
    )
    with urllib.request.urlopen(request) as response, destination.open("wb") as output:
        while chunk := response.read(1 << 20):
            output.write(chunk)


def parse_yaml_scalar(raw: str) -> str:
    """Parse the YAML scalar forms used by PaddleOCR's character dictionary."""
    if len(raw) >= 2 and raw[0] == "'" and raw[-1] == "'":
        return raw[1:-1].replace("''", "'")
    if len(raw) >= 2 and raw[0] == '"' and raw[-1] == '"':
        return json.loads(raw)
    return raw


def parse_character_dict(text: str) -> list[str]:
    lines = text.splitlines()
    try:
        start = next(
            i for i, line in enumerate(lines) if line.strip() == "character_dict:"
        )
    except StopIteration as error:
        raise MachError("PostProcess.character_dict not found in inference.yml") from error

    entries: list[str] = []
    for line in lines[start + 1 :]:
        if not line.startswith("  - "):
            break
        # Do not strip: full-width space and other whitespace characters are valid tokens.
        entries.append(parse_yaml_scalar(line[4:]))

    if not entries:
        raise MachError("character_dict is empty")
    if any(entry == "" for entry in entries):
        raise MachError("character_dict contains an empty entry")
    return entries


def _parse_postprocess(text: str) -> dict[str, float]:
    params: dict[str, float] = {}
    for key in ("thresh", "box_thresh", "unclip_ratio"):
        match = re.search(rf"^\s+{key}:\s*([0-9.]+)\s*$", text, re.MULTILINE)
        if match:
            params[key] = float(match.group(1))
    match = re.search(r"^\s+max_candidates:\s*([0-9]+)\s*$", text, re.MULTILINE)
    if match:
        params["max_candidates"] = int(match.group(1))
    return params


def _parse_float_list(text: str, key: str) -> list[float] | None:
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


def _parse_scale(text: str) -> float:
    match = re.search(r"^\s+scale:\s*(\S+)\s*$", text, re.MULTILINE)
    if not match:
        return 1.0 / 255.0
    raw = match.group(1)
    if "/" in raw:
        left, right = raw.split("/", 1)
        return float(left.rstrip(".") or "1") / float(right.rstrip(".") or "1")
    return float(raw)


def _parse_rec_shape(text: str) -> list[int]:
    match = re.search(
        r"RecResizeImg:\s*\n\s+image_shape:\s*\n((?:\s*-\s*\d+\s*\n)+)", text
    )
    if not match:
        return [3, 48, 320]
    return [int(value) for value in re.findall(r"-\s*(\d+)", match.group(1))]


def _build_ocr_manifest(
    det_text: str,
    rec_text: str,
    files: dict[str, str],
    tier: str,
) -> dict:
    post = _parse_postprocess(det_text)
    mean = _parse_float_list(det_text, "mean") or [0.485, 0.456, 0.406]
    std = _parse_float_list(det_text, "std") or [0.229, 0.224, 0.225]
    rec_shape = _parse_rec_shape(rec_text)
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
            "scale": _parse_scale(det_text),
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


def cmd_fetch_models(args: argparse.Namespace) -> int:
    output = args.out or (REPO_ROOT / "models" / f"pp-ocrv6-{args.tier}" / "1.0.0")
    output.mkdir(parents=True, exist_ok=True)

    repos = {
        "det": f"PP-OCRv6_{args.tier}_det_onnx",
        "rec": f"PP-OCRv6_{args.tier}_rec_onnx",
    }

    texts: dict[str, str] = {}
    for task, repo in repos.items():
        print(f"{task}: {repo}")
        _download_model_file(
            OCR_MODEL_BASE.format(repo=repo, file="inference.onnx"),
            output / f"{task}.onnx",
            args.force,
        )
        yml_path = output / f"{task}.yml"
        _download_model_file(
            OCR_MODEL_BASE.format(repo=repo, file="inference.yml"),
            yml_path,
            args.force,
        )
        texts[task] = yml_path.read_text(encoding="utf-8")

    charset = parse_character_dict(texts["rec"])
    charset_path = output / "charset.txt"
    charset_path.write_text("\n".join(charset) + "\n", encoding="utf-8")
    print(f"charset: {len(charset)} entries -> {charset_path}")

    files = {
        "det.onnx": _sha256_file(output / "det.onnx"),
        "rec.onnx": _sha256_file(output / "rec.onnx"),
        "charset.txt": _sha256_file(charset_path),
    }
    manifest = _build_ocr_manifest(texts["det"], texts["rec"], files, args.tier)
    manifest_path = output / "manifest.json"
    manifest_path.write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )

    (output / "det.yml").unlink(missing_ok=True)
    (output / "rec.yml").unlink(missing_ok=True)

    expected = len(charset) + 1 + (1 if manifest["rec"]["append_space"] else 0)
    print(f"manifest: {manifest_path}")
    print(f"expected rec output classes: {expected}")
    return 0
