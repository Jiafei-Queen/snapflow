# 构建系统（`mach`）

SnapFlow 在仓库根目录提供统一的 Python 3 构建、测试、资源与打包入口：

- macOS / Linux：`./mach <command> ...`
- Windows：`mach.bat <command> ...`（自动查找 `py -3`、`python` 或 `python3`）

构建系统本体位于 `python/snapbuild/`，仅依赖 Python 3.10+ 标准库，无需预装第三方 Python 包即可执行常规构建、测试与打包。

## 命令总览

| 命令 | 说明 |
|------|------|
| `./mach build [--flavor portable\|desktop\|cli] [--release] [--target <TRIPLE>]` | 调用 `cargo build`；仅在需要内嵌 ORT 的 64 位 Windows 构建前校验 `assets/ort/` |
| `./mach check [--flavor portable\|desktop\|cli] [--clippy] [--fmt] [--target <TRIPLE>]` | 调用 `cargo check` / `cargo clippy` / `cargo fmt --check` |
| `./mach test [rust\|cli\|mach\|all\|ocr-e2e\|translate-e2e\|macos-capture]` | 运行 Rust（完整版 / 精简 CLI）、`mach` 自测或端到端测试；`all` 同时验证 `mach` + `snapflow-gui` + 完整版 + 精简 CLI |
| `./mach package macos [--no-build] [--out DIR] [--identity ID]` | 组装并签名 `dist/SnapFlow.app` |
| `./mach package deb [--no-build] [--out DIR] [--version VER]` | 构建 `dist/snapflow_<version>_<arch>.deb` |
| `./mach package windows [--arch x86_64\|aarch64] [--stage-only] [--no-build] [--out DIR]` | 构建 Windows Inno Setup 桌面安装包（`dist/SnapFlow-<version>-windows-<arch>-setup.exe`） |
| `./mach package cli [--no-build] [--out DIR] [--target TRIPLE]` | 构建精简无头 CLI 二进制并打包为 `dist/snapflow-cli-<version>-<os>-<arch>.tar.gz/.zip` |
| `./mach fetch ort [--arch all\|x86_64\|aarch64] [--force]` | 下载并校验 Windows 64 位 ONNX Runtime 与 VC++ 运行时 DLL |
| `./mach fetch models [--tier tiny\|small\|medium] [--out DIR]` | 下载 PP-OCRv6 ONNX 模型并生成本地模型目录 |
| `./mach assets icons [--out DIR]` | 从 `assets/icons/src/` SVG 母版重建各平台 App 与托盘图标 |
| `./mach assets fonts [--source PATH] [--offline]` | 子集化并实例化 `YuanSora SC` 字体到 `ui/fonts/`（缺少 `fontTools` 时自动通过 `uv` 运行） |
| `./mach dev linux-install [--bin PATH] [--data-dir DIR] [--uninstall]` | 在 Linux 下安装或卸载用户级 `.desktop` 与图标，用于验证 KDE 受限接口 |
| `./mach doctor` | 检查本机 Rust 工具链、已安装 target、Windows ORT 状态与打包依赖 |

## 构建档位（`--flavor`）

| 档位 | Cargo features | 用途 |
|------|----------------|------|
| `portable`（默认） | `desktop,embed-ort` | 完整单二进制，包含桌面界面与 CLI；Windows 64 位内嵌官方纯 CPU 版 ORT 与 VC++ DLL；Linux / Windows 均为纯 CPU，macOS 内置 CoreML |
| `desktop` | Unix 为 `desktop`；Windows 64 位为 `desktop,ort-dynamic`（关闭 `embed-ort`） | 桌面安装包用纯 CPU 二进制；Windows 上由安装目录提供 `onnxruntime.dll` 与 VC++ 运行时，不再向 `%LOCALAPPDATA%` 解压 |
| `cli` | Unix 无默认特性；Windows 64 位启用 `embed-ort` | 精简无头 CLI 二进制，剥离 Slint、截屏与系统桌面依赖，保留 `ocr`、`models` 与本地翻译核心（Linux / Windows 纯 CPU，macOS 内置 CoreML） |

安装包打包命令在支持平台自动启用 GPU 后端：`./mach package deb`（`amd64`）与 `mach.bat package windows`（`x86_64` MSVC）默认启用 `desktop,webgpu` 并随包分发对应 Dawn 运行时库（`arm64` 现阶段保持纯 CPU）；`./mach package macos` 内置 CoreML。

所有 `build`、`check`、`test` 命令均支持用 `--` 将后续参数原样透传给 Cargo，例如：

```bash
./mach test rust -- --test runtime_smoke -- --nocapture
./mach check --clippy --all-targets -- -- -D warnings

# 手动启用 WebGPU OCR 后端（Linux / Windows x64 MSVC）
./mach build --release --no-default-features --features desktop,webgpu
mach.bat build --release --no-default-features --features desktop,webgpu
```

## 目录结构

```text
mach                            # Unix 可执行入口（亦由 mach.bat 调用）
mach.bat                        # Windows CMD/PowerShell 包装脚本
python/
  snapbuild/
    cli.py                      # 顶层命令行注册与分发
    common.py                   # 仓库路径、Cargo.toml 版本读取、子进程封装
    commands/                   # 各子命令实现（build/test/package/fetch/assets/dev/doctor）
  tests/
    test_mach.py                # 构建系统单测（通过 `./mach test mach` 运行）
```
