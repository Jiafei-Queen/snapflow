#!/usr/bin/env python3
"""拉取 Windows 内嵌运行时所需的 ONNX Runtime 与 VC++ 运行时 DLL。

DLL 不进入 git（见 .gitignore），首次构建 Windows 目标前执行：

    python3 tools/fetch_ort_runtime.py
    python3 tools/fetch_ort_runtime.py --arch aarch64
    python3 tools/fetch_ort_runtime.py --force

产物放在 assets/ort/windows-<arch>/，由 src/runtime.rs 通过 include_bytes! 内嵌。
需要 PATH 中有 7-Zip（7z / 7zz / 7za）来解包 vc_redist 里的 payload cab。
脚本通过 urllib 使用 HTTP 代理（读取 ALL_PROXY / HTTP_PROXY / HTTPS_PROXY）；
不支持按 SOCKS 协议连接代理，socks5:// 地址只有在代理端口同时兼容 HTTP 时才可用。
"""

from __future__ import annotations

import argparse
import hashlib
import http.client
import os
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import zipfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
ONNX_VERSION = "1.31.0"
ONNX_BASE = (
    f"https://github.com/microsoft/onnxruntime/releases/download/v{ONNX_VERSION}"
)

# 每个表项的文件顺序即 src/runtime.rs 计算 bundle SHA-256 的顺序。
ARCHES: dict[str, dict] = {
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


def build_url_opener() -> urllib.request.OpenerDirector:
    proxies = {
        key.lower(): value
        for key, value in urllib.request.getproxies().items()
        if key.lower() != "no"
    }
    all_proxy = proxies.pop("all", None)
    if all_proxy:
        # Python 的 ProxyHandler 不识别 ALL_PROXY；补齐 http/https 代理。
        proxies.setdefault("http", all_proxy)
        proxies.setdefault("https", all_proxy)
    return urllib.request.build_opener(urllib.request.ProxyHandler(proxies))


URL_OPENER = build_url_opener()


def download(url: str, destination: Path) -> None:
    print(f"  下载 {url}")
    request = urllib.request.Request(url, headers={"User-Agent": "snapflow-ort-fetch"})
    for attempt in range(1, 4):
        try:
            with URL_OPENER.open(request, timeout=120) as response, destination.open(
                "wb"
            ) as output:
                while chunk := response.read(1 << 20):
                    output.write(chunk)
            return
        except (urllib.error.URLError, OSError, http.client.HTTPException) as error:
            destination.unlink(missing_ok=True)
            if attempt == 3:
                raise SystemExit(f"下载失败 {url}: {error}") from error
            print(f"  下载失败（第 {attempt} 次），重试: {error}")
            time.sleep(2 * attempt)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        while chunk := source.read(1 << 20):
            digest.update(chunk)
    return digest.hexdigest()


def bundle_sha256(directory: Path, names: list[str]) -> str:
    digest = hashlib.sha256()
    for name in names:
        digest.update(name.encode())
        digest.update(b"\0")
        with (directory / name).open("rb") as source:
            while chunk := source.read(1 << 20):
                digest.update(chunk)
    return digest.hexdigest()


def verify_file(path: Path, expected_sha256: str, expected_size: int, label: str) -> None:
    if not path.is_file():
        raise SystemExit(f"{label}: 文件不存在：{path}")
    actual_size = path.stat().st_size
    if actual_size != expected_size:
        raise SystemExit(
            f"{label}: 大小不匹配：实际 {actual_size}，期望 {expected_size}（{path}）"
        )
    actual_sha256 = sha256_file(path)
    if actual_sha256 != expected_sha256:
        raise SystemExit(
            f"{label}: SHA-256 不匹配：实际 {actual_sha256}，期望 {expected_sha256}（{path}）"
        )


def find_7z() -> str:
    for name in ("7z", "7zz", "7za", "7z.exe"):
        executable = shutil.which(name)
        if executable:
            return executable
    raise SystemExit("找不到 7-Zip，请先安装 7-Zip 并将 7z/7zz/7za 加入 PATH")


def extract_7z(executable: str, archive: Path, destination: Path) -> bool:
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


def slice_payload_cab(executable: Path, destination: Path) -> Path:
    """从 Burn 引导的 vc_redist exe 中切出第二个 MSCF（实际 payload cab）。"""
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
        raise SystemExit(f"无法在 {executable.name} 中找到 vc_redist payload cab")
    destination.write_bytes(data[offsets[1] :])
    return destination


def locate_vc_runtime_cab(
    extracted: Path, crt_sources: list[str], seven_zip: str
) -> Path:
    """在 vc_redist payload 目录中找到包含 VC++ CRT DLL 的内层 cab 并解包。"""
    for candidate in sorted(extracted.iterdir()):
        if not candidate.is_file():
            continue
        data = candidate.read_bytes()
        if data[:4] != b"MSCF" or b"msvcp140.dll_" not in data:
            continue
        if not any(source.encode() in data for source in crt_sources):
            continue
        inner_dir = extracted / f"inner-{candidate.name}"
        if extract_7z(seven_zip, candidate, inner_dir) and all(
            (inner_dir / source).is_file() for source in crt_sources
        ):
            return inner_dir
    raise SystemExit(f"无法在 {extracted} 中定位 VC++ 运行时 cab")


def arch_files(config: dict) -> dict[str, tuple[str, int]]:
    files = {"onnxruntime.dll": (config["onnx_sha256"], config["onnx_size"])}
    for name, (_, sha256, size) in config["crt_files"].items():
        files[name] = (sha256, size)
    return files


def check_installed(output: Path, config: dict) -> list[str]:
    invalid: list[str] = []
    for name, (sha256, size) in arch_files(config).items():
        try:
            verify_file(output / name, sha256, size, name)
        except SystemExit:
            invalid.append(name)
    return invalid


def install_file(source: Path, destination: Path) -> None:
    temp = destination.with_name(f".{destination.name}.tmp-{os.getpid()}")
    shutil.copyfile(source, temp)
    os.replace(temp, destination)


def fetch_arch(arch: str, output: Path, force: bool, seven_zip: str) -> None:
    config = ARCHES[arch]
    print(f"[{arch}] 检查 {output}")

    if not force:
        invalid = check_installed(output, config)
        if not invalid:
            print(f"[{arch}] 已就绪，跳过（使用 --force 重新拉取）")
            return
        print(f"[{arch}] 需要更新: {', '.join(invalid)}")

    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=f"snapflow-ort-{arch}-") as temp_dir:
        work = Path(temp_dir)
        prepared: dict[str, Path] = {}

        print(f"[{arch}] 获取 ONNX Runtime {ONNX_VERSION}")
        zip_path = work / "onnxruntime.zip"
        download(config["onnx_url"], zip_path)
        with zipfile.ZipFile(zip_path) as archive:
            try:
                member = archive.getinfo(config["onnx_member"])
            except KeyError as error:
                raise SystemExit(
                    f"ONNX Runtime 压缩包中找不到 {config['onnx_member']}"
                ) from error
            onnx_temp = work / "onnxruntime.dll"
            with archive.open(member) as source, onnx_temp.open("wb") as destination:
                shutil.copyfileobj(source, destination, length=1 << 20)
        verify_file(
            onnx_temp,
            config["onnx_sha256"],
            config["onnx_size"],
            "onnxruntime.dll",
        )
        prepared["onnxruntime.dll"] = onnx_temp

        print(f"[{arch}] 获取 VC++ 运行时")
        redist_path = work / "vc_redist.exe"
        download(config["vc_redist_url"], redist_path)
        payload_cab = slice_payload_cab(redist_path, work / "vc_redist_payload.cab")
        payload_dir = work / "vc_redist_payload"
        if not extract_7z(seven_zip, payload_cab, payload_dir):
            raise SystemExit("7-Zip 解包 vc_redist payload cab 失败")
        crt_sources = [source for source, _, _ in config["crt_files"].values()]
        crt_dir = locate_vc_runtime_cab(payload_dir, crt_sources, seven_zip)
        for name, (source, sha256, size) in config["crt_files"].items():
            temp = work / name
            shutil.copyfile(crt_dir / source, temp)
            verify_file(temp, sha256, size, name)
            prepared[name] = temp

        for name, source in prepared.items():
            install_file(source, output / name)

    verify_file(
        output / "onnxruntime.dll",
        config["onnx_sha256"],
        config["onnx_size"],
        "onnxruntime.dll",
    )
    bundle_names = ["onnxruntime.dll", *config["crt_files"].keys()]
    actual_bundle = bundle_sha256(output, bundle_names)
    if actual_bundle != config["bundle_sha256"]:
        raise SystemExit(
            f"[{arch}] bundle SHA-256 不匹配：实际 {actual_bundle}，"
            f"期望 {config['bundle_sha256']}"
        )
    print(f"[{arch}] 完成 -> {output}（bundle {actual_bundle}）")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--arch",
        choices=["all", *ARCHES],
        default="all",
        help="目标架构（默认全部）",
    )
    parser.add_argument("--force", action="store_true", help="即使文件已完整也重新下载")
    args = parser.parse_args()

    selected = list(ARCHES) if args.arch == "all" else [args.arch]
    seven_zip = ""
    for arch in selected:
        output = REPO_ROOT / "assets" / "ort" / f"windows-{arch}"
        config = ARCHES[arch]
        if not args.force and not check_installed(output, config):
            print(f"[{arch}] 已就绪，跳过（使用 --force 重新拉取）")
            continue
        if not seven_zip:
            seven_zip = find_7z()
        fetch_arch(arch, output, args.force, seven_zip)


if __name__ == "__main__":
    sys.exit(main())
