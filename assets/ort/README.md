# Bundled ONNX Runtime

64-bit Windows builds with the `embed-ort` feature enabled (default for single-binary
portable and CLI flavors) embed the official CPU-only `onnxruntime.dll` and its VC++
runtime dependencies via `include_bytes!`, extracting and verifying them at runtime
under `%LOCALAPPDATA%\SnapFlow\runtime\<bundle sha256>\` if no `onnxruntime.dll` is
found via `ORT_DYLIB_PATH` or alongside the executable. Windows `aarch64` (and MinGW)
desktop installer builds disable `embed-ort` (using `ort-dynamic`) and ship these DLLs
directly in the application directory; Windows `x86_64` MSVC desktop installer builds
use static `webgpu` linking (`webgpu_dawn.dll` + `dxcompiler.dll`) and still reuse the
VC++ runtime DLLs and license notices from this directory. Each bundle directory name
is the SHA-256 of `(file name + NUL + file bytes)` for each file in the listed order.

The DLLs are ignored by git. Fetch or repair them before building Windows targets:

```bash
./mach fetch ort                # both architectures
./mach fetch ort --arch x86_64
./mach fetch ort --force        # re-download even if valid
```

The script pins all hashes below and requires `7z`/`7zz`/`7za` on `PATH` to unpack
the Microsoft `vc_redist` payload. Proxy environment variables (`ALL_PROXY`,
`HTTP_PROXY`, `HTTPS_PROXY`) are used as HTTP proxies via `urllib`; SOCKS proxy
protocols are not supported, so a `socks5://` URL only works if that port also accepts
HTTP requests.

## ONNX Runtime 1.31.0

Common metadata:

- Source archives:
  - ARM64: <https://github.com/microsoft/onnxruntime/releases/download/v1.31.0/onnxruntime-win-arm64-1.31.0.zip>
  - x64: <https://github.com/microsoft/onnxruntime/releases/download/v1.31.0/onnxruntime-win-x64-1.31.0.zip>
- Archive member: `onnxruntime-win-<arch>-1.31.0/lib/onnxruntime.dll`
- ONNX Runtime version: `1.31.0`
- Git commit: `402979ac1bef89dcd55add41eaa7277c407599eb`

### `windows-aarch64/onnxruntime.dll`

- SHA-256: `b6da671624bce049c13c34a3b48b7ddfd1b521dbf07d20e83ff9af4441110641`
- Size: `17,507,640` bytes

### `windows-x86_64/onnxruntime.dll`

- SHA-256: `0c42dc4e278f0968fdf9ebf1b1e54a74c657a9942e70803e453c91993451cf4c`
- Size: `17,253,176` bytes

`LICENSE` and `ThirdPartyNotices.txt` in each architecture directory are copied from the
matching official archive.

## Microsoft Visual C++ 2015-2022 Runtime (14.44.35211.0)

ONNX Runtime's Windows builds dynamically import `VCRUNTIME140.dll`, `MSVCP140.dll`,
and `MSVCP140_1.dll` (x64 additionally imports `VCRUNTIME140_1.dll`); clean Windows
installations do not necessarily have them.

- Sources:
  - ARM64: <https://aka.ms/vs/17/release/vc_redist.arm64.exe>
  - x64: <https://aka.ms/vs/17/release/vc_redist.x64.exe>
- Files extracted from the payload cab:

### `windows-aarch64/`

- `vcruntime140.dll` — size `199,200`, SHA-256 `d8a8513921544569837e400d37cc71302819967ae6defa932266a7ecb41dbaf9`
- `msvcp140.dll` — size `1,372,216`, SHA-256 `045faeab0b5710816ae160ea20dae8495ffc11bb51feca15d22aaf7ff3752cb3`
- `msvcp140_1.dll` — size `50,744`, SHA-256 `af9dd287c5e5d47186fec391099e140bf9e758245d39c78e94f8cb4ffaada1e5`

### `windows-x86_64/`

- `vcruntime140.dll` — size `124,544`, SHA-256 `d5e4d9a3e835fa679450145d6a7d94e36573a509317111904d9b3712c30d9066`
- `vcruntime140_1.dll` — size `49,792`, SHA-256 `1f2d41c4aa5db0bc33ebf7b66d72943a817d7ce6cbe880502a9403823633093f`
- `msvcp140.dll` — size `557,728`, SHA-256 `0f885b509a685d2bbfa652fed26b5fb31d88fbdab0a978c641d1c7b8aa460aa9`
- `msvcp140_1.dll` — size `35,952`, SHA-256 `bfad5aef4c63a669e3c140655cdfdf395b6c979b400a447bd5dcb65ed8826c3d`

License terms: `VC_RUNTIME_LICENSE.rtf` (Microsoft Visual C++ 2015 - 2022 Runtime license terms
from the installer).

## Bundles

- `windows-aarch64` order: `onnxruntime.dll`, `vcruntime140.dll`, `msvcp140.dll`, `msvcp140_1.dll`
  - Bundle SHA-256: `51fe4c7dd7ebfdf96069ba4e87d0b24849ee75b6564db9e225c2f74019e7a719`
- `windows-x86_64` order: `onnxruntime.dll`, `vcruntime140.dll`, `vcruntime140_1.dll`, `msvcp140.dll`, `msvcp140_1.dll`
  - Bundle SHA-256: `e62d36d54be5141557b75d40141759cd92ea8f9274759ec6b1ae9ac33e48ad5f`

When updating any bundled file, update the matching hash (and size assertion) in
`src/runtime.rs` and recompute `EMBEDDED_RUNTIME_BUNDLE_SHA256`. `cargo test runtime::embedded`
checks the embedded bytes against all pinned hashes for the build architecture.
