# SnapFlow

SnapFlow 是桌面截图工具，在框选后提供本机 OCR 与翻译，并允许用 Lua 脚本调整处理流程。

当前仓库已实现 OCR 子系统、macOS 截屏后端（ScreenCaptureKit `SCScreenshotManager`，macOS 14+）、Windows 截屏后端（GDI BitBlt，Windows 10 2004+，核心闭环待真机验收）、冻结帧框选、OCR 到剪贴板闭环，以及本地英中互译与把译文合成回选区截图的翻译窗口。

## 快速开始

```bash
# 1. 下载 PP-OCRv6 small 模型（默认保存到配置目录下的 models）
cargo run --release -- models install ocr:pp-ocrv6-small:1.0.0

# 2. 识别图片
cargo run --release -- ocr screenshot.png

# 3. 输出带坐标和置信度的 JSON
cargo run --release -- ocr screenshot.png --json

# 4. 查看各阶段耗时
cargo run --release -- bench-ocr screenshot.png --rounds 5

# 5. 查看显示器与光标位置（macOS / Windows）
cargo run --release -- capture-frame --list

# 6. 采集光标所在显示器并保存 PNG（macOS / Windows）
cargo run --release -- capture-frame --output /tmp/snapflow-frame.png

# 7. 框选屏幕文字并复制到剪贴板（macOS / Windows）
cargo run --release -- capture

# 8. 下载本地翻译模型（英→中 / 中→英）
cargo run --release -- models install translate:opus-mt-en-zh:1.0.0
cargo run --release -- models install translate:opus-mt-zh-en:1.0.0

# 9. 常驻监听全局热键：OCR 到剪贴板 / OCR 到翻译窗口
cargo run --release -- run

# 10. 打开控制台（首次使用会进入引导；默认启动行为可在设置中关闭）
cargo run --release
```

`snapflow` 无参数启动会按设置打开控制台（默认打开）；关闭控制台窗口只会隐藏到菜单栏图标，热键继续工作。`snapflow console` 可唤醒已运行实例的控制台，`snapflow run` 保持无界面常驻。控制台包含首次引导、权限与模型检查（OCR 与翻译模型统一在“模型”页管理，并提供翻译目标语言切换）、热键修改、登录启动、诊断与暂停热键；详见[控制台](docs/ui/console.md)。

`capture` 会冻结光标所在显示器；拖拽选区，方向键微调（Shift 为 10 像素），Enter 识别并复制，Esc 取消。

`run` 默认绑定 `<M-S-s>`（OCR 到剪贴板）与 `<M-S-t>`（OCR 到翻译窗口），可在 `$XDG_CONFIG_HOME/snapflow/config.toml`（或 Windows 的 `%APPDATA%\snapflow\config.toml`）中用 Vim 键位写法自定义，详见[热键与配置](docs/config/hotkeys.md)。

翻译窗口把译文合成回选区截图并在选区旁边显示：背景干净的文本原位替换，复杂背景或放不下时改用卡片覆盖；窗口内可切换显示原文、复制原文或译文。默认目标语言为中文（`[translate] target` 可改为 `en`），详见[翻译配置](docs/config/translate.md)与[翻译与译画面板](docs/translate/design.md)。

模型默认从 `$XDG_CONFIG_HOME/snapflow/models/pp-ocrv6-small/1.0.0/`（或 `~/.config/snapflow/models/...`、Windows `%APPDATA%\snapflow\models\...`）加载，也可以在配置中用 `[models] active` 切换 tiny / small / medium，或用 `--model`、环境变量 `SNAPFLOW_MODEL_DIR` 指定具体模型目录。OCR 与翻译模型统一在控制台“模型”页管理，也可以用 `snapflow models list/install/uninstall` 管理，模型 id 形如 `ocr:pp-ocrv6-small:1.0.0` 或 `translate:opus-mt-zh-en:1.0.0`，详见[模型下载与管理](docs/models/design.md)。OCR 默认使用 CPU；macOS 上传入 `--force-gpu` 可切换到 CoreML 执行提供者（当前模型下更慢，详见 [OCR 设计](docs/ocr/design.md)）。

macOS 首次采集需要屏幕录制权限，可显式发起申请：

```bash
cargo run --release -- capture-frame --request-permission
```

授权后重新运行采集命令，必要时重启终端或应用。从终端运行时，权限归属于宿主终端；以 `SnapFlow.app` 启动后归属于 SnapFlow 自身。macOS 15+ 在使用 ScreenCaptureKit 直接采集时仍可能显示系统确认或周期性重新确认，无法由应用侧关闭。

## 打包（macOS）

```bash
tools/package/macos.sh
```

脚本会构建 release 并生成 `dist/SnapFlow.app`（图标、`Info.plist`、ad-hoc 签名）。正式签名与公证步骤见 [macOS 应用打包](docs/distribution/macos.md)。

## 打包（Linux）

当前已支持 Debian 包：

```bash
tools/package/linux-deb.sh
```

脚本会构建 release 并生成 `dist/snapflow_<版本>_<架构>.deb`（二进制、桌面文件、图标与文档）。RPM 与 Arch 的 `pkg.tar.zst` 属于后续支持目标，目前尚未实现；AppImage 暂不计划支持。说明见 [Linux 打包](docs/distribution/linux.md)。

## 文档

- [架构设计](docs/architecture.md)
- [OCR 设计](docs/ocr/design.md)
- [模型下载与管理](docs/models/design.md)
- [控制台](docs/ui/console.md)
- [通用设置](docs/config/general.md)
- [模型配置](docs/config/models.md)
- [热键与配置](docs/config/hotkeys.md)
- [翻译配置](docs/config/translate.md)
- [翻译与译画面板](docs/translate/design.md)
- [界面设计](docs/ui/design.md)
- [图标设计](docs/ui/icon.md)
- [macOS 打包](docs/distribution/macos.md)
- [Linux 打包](docs/distribution/linux.md)
- [Windows 适配设计](docs/platform/windows/design.md)

## 测试

```bash
cargo test
```

端到端测试需要模型与样例图（可先运行 `cargo run --release -- models install ocr:pp-ocrv6-small:1.0.0` 并指定默认模型目录，或手动指定其他已安装模型）：

```bash
SNAPFLOW_MODEL_DIR=models/pp-ocrv6-small/1.0.0 \
SNAPFLOW_OCR_TEST_IMAGE=/path/to/screenshot.png \
cargo test --test ocr_e2e -- --nocapture
```

真实 macOS 采集测试需要屏幕录制权限，默认跳过：

```bash
SNAPFLOW_CAPTURE_TEST=1 cargo test --test macos_capture -- --nocapture
```
