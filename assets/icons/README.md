# SnapFlow 图标资源

本目录存放应用图标与托盘图标的 SVG 母版和已生成产物。所有二进制产物均提交入库，构建与打包不依赖图标生成工具。

## 配色

| 变体 | 底板 | 符号 | 用途 |
|------|------|------|------|
| light | 浅瓷 `#F6F4F5` | 深靛 `#47486F` | 默认 App 图标、浅色任务栏托盘符号（`tray-light`） |
| dark | 深靛 `#47486F` | 浅瓷 `#F6F4F5` | 备选 App 图标、深色任务栏托盘符号（`tray-dark`） |

## 目录

| 路径 | 说明 |
|------|------|
| `src/snapflow-light.svg`、`src/snapflow-dark.svg` | App 图标母版（1024×1024） |
| `src/snapflow-tray-template.svg` | 托盘模板母版：透明底、纯黑符号，无底板 |
| `src/snapflow-tray-light.svg`、`src/snapflow-tray-dark.svg` | 彩色托盘母版：透明底、浅色/深色符号 |
| `app/macos/SnapFlow.icns` | macOS 默认 App 图标（浅色，16–1024） |
| `app/macos/SnapFlow-dark.icns` | macOS 备选 App 图标（深色） |
| `app/windows/snapflow.ico`、`snapflow-dark.ico` | Windows 多分辨率图标（16–256） |
| `app/linux/<size>.png` | Linux hicolor 主题用图标（浅色，16–512） |
| `tray/macos/tray-template.png`、`tray-template@2x.png` | macOS 模板图标（18 px / 36 px），由 AppKit 随菜单栏外观自动反色 |
| `tray/windows/tray-light.ico`、`tray-dark.ico` | Windows 托盘图标（16/20/24/32/48/64），按系统浅色/深色主题选择 |
| `tray/linux/{light,dark,symbolic}/<size>.png` | Linux 托盘图标（16–64）；`symbolic` 为单色模板 |

托盘母版去掉了 App 图标的圆角底板，并将上下两段 S 沿切口法线各外移 18 单位（画布坐标），让切口在 16–18 px 下仍清晰可见。

## 各平台用法

- **macOS**：`tools/package/macos.sh` 将 `app/macos/SnapFlow.icns` 安装为 `Contents/Resources/AppIcon.icns`；托盘使用 `tray/macos/tray-template@2x.png`，显示尺寸 18 pt 并设为 template image。
- **Windows**：App 图标供 exe 资源嵌入；托盘按 `SystemUsesLightTheme` 在 `tray-light.ico`（深色任务栏）与 `tray-dark.ico`（浅色任务栏）之间选择。
- **Linux**：App 图标安装到 hicolor 主题对应尺寸目录；托盘按桌面主题选用彩色或 `snapflow-symbolic` 单色图标。

## 重新生成

母版变更后在 macOS 上运行：

```bash
tools/icons/generate-icons.sh
```

依赖 `rsvg-convert`（librsvg）、ImageMagick（`magick`）和 `iconutil`（仅 macOS 提供 `.icns` 生成）。脚本会重建本目录下 `app/` 与 `tray/` 的全部产物，输出目录可用 `--out` 覆盖。

设计理念见[图标设计](../../docs/ui/icon.md)。
