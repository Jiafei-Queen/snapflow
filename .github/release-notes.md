## 下载哪个版本？

每个平台提供三种形态，按使用方式选择：

| 形态 | 适合谁 | 包含内容 |
|------|--------|----------|
| **桌面包**（推荐） | 普通用户 | 完整桌面应用：托盘、全局快捷键、截屏、划词 OCR / 翻译，并带 CLI 命令 |
| **完整单二进制（portable）** | 免安装、便携使用 | 与桌面包功能相同的单个可执行文件；Windows 版内嵌 ONNX Runtime 与 VC++ 运行时，首次运行自动释放到 `%LOCALAPPDATA%\SnapFlow\runtime\` |
| **精简 CLI** | 服务器、脚本、无桌面环境 | 仅 `ocr`、`models` 与本地翻译命令，不含界面、截屏与系统桌面依赖，体积最小 |

### 各平台文件

| 平台 | 桌面包 | 完整单二进制 | 精简 CLI |
|------|--------|--------------|----------|
| Windows | `SnapFlow-*-windows-<arch>-setup.exe` | `SnapFlow-*-windows-<arch>-portable.exe` | `snapflow-cli-*-windows-<arch>.zip` |
| macOS（Apple Silicon） | `SnapFlow-*-macos-aarch64.zip`（`.app`） | — | `snapflow-cli-*-macos-aarch64.tar.gz` |
| Linux | `snapflow_*_<arch>.deb` | `snapflow-*-linux-<arch>-portable.tar.gz` | `snapflow-cli-*-linux-<arch>.tar.gz` |

`<arch>`：x64 对应 `x86_64` / `amd64`，arm64 对应 `aarch64` / `arm64`（macOS 仅提供 Apple Silicon 构建）。下载后可用 `SHA256SUMS` 校验。

### 注意

- macOS 应用仅 ad-hoc 签名、未公证，首次打开需在「系统设置 → 隐私与安全性」中放行。
- Windows 安装包未签名，SmartScreen 可能提示风险。
- OCR 与翻译模型不随包分发，首次使用按引导或 `snapflow models install ...` 下载。

---

## 更新内容

