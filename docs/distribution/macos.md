# macOS 应用打包

`./mach package macos` 将 release 二进制和图标组装为 `dist/SnapFlow.app`。命令只依赖 macOS 自带的 `codesign`、`plutil`、Python 3 和 Cargo，产物不需要预先安装图标生成工具。

## 用法

```bash
# 构建 release 并组装 ad-hoc 签名的 .app
./mach package macos

# 复用已有的 target/release/snapflow
./mach package macos --no-build

# 指定输出目录
./mach package macos --out /tmp/snapflow-dist

# 使用 Developer ID 正式签名（hardened runtime + timestamp）
SNAPFLOW_SIGN_IDENTITY="Developer ID Application: ..." ./mach package macos
```

`--identity IDENTITY` 与 `SNAPFLOW_SIGN_IDENTITY` 等价；`--build-number` 或 `SNAPFLOW_BUILD_NUMBER` 可覆盖 `CFBundleVersion`（默认与包版本一致）。

## 产物结构

```
SnapFlow.app/
  Contents/
    Info.plist
    MacOS/snapflow
    Resources/AppIcon.icns
```

`Info.plist` 中的关键字段：

| 字段 | 值 | 说明 |
|------|----|------|
| `CFBundleIdentifier` | `org.jiafeiown.snapflow` | TCC 权限、配置与单实例归属的稳定标识，不随构建变化 |
| `CFBundleExecutable` | `snapflow` | 与 Cargo 二进制名一致 |
| `CFBundleIconFile` | `AppIcon` | 对应 `Resources/AppIcon.icns`（默认浅色版） |
| `LSUIElement` | `true` | 菜单栏常驻、不显示 Dock 图标，与控制台运行时使用的 `Accessory` 策略一致 |
| `LSEnvironment` | `SNAPFLOW_DESKTOP_LAUNCH=1` | 双击 `.app` 无参数启动时触发 `desktop start`；传入任意参数时忽略 |
| `LSMinimumSystemVersion` | `14.0` | 与 ScreenCaptureKit 后端要求一致 |
| `CFBundleShortVersionString` / `CFBundleVersion` | `0.1.0` | 从 `Cargo.toml` 的 `[package] version` 读取 |

深色 App 图标作为备选保存在 `assets/icons/app/macos/SnapFlow-dark.icns`，当前不写入 bundle；如需切换为默认，可替换脚本拷贝的图标文件。

## 签名与公证

- 默认执行 ad-hoc 签名（`codesign --force --sign -`），用于本地验证。
- ad-hoc 签名每次重新构建都会改变 cdhash，macOS 可能要求重新授予屏幕录制权限；设置 `SNAPFLOW_SIGN_IDENTITY` 后使用固定身份签名可保持权限稳定。
- 传入身份时脚本启用 hardened runtime 与安全时间戳，可直接用于公证；公证提交流程尚未写入脚本，需手动执行：

```bash
xcrun notarytool submit dist/SnapFlow.app.zip \
  --keychain-profile <profile> --wait
xcrun stapler staple dist/SnapFlow.app
```

## 屏幕录制权限

从终端直接运行二进制时，屏幕录制权限归属于宿主终端；以 `SnapFlow.app` 启动后权限归属于 SnapFlow 本身。首次采集前仍需授权，授权后按提示重启应用；macOS 15+ 使用 ScreenCaptureKit 时仍可能出现系统周期确认，无法由应用侧关闭。

## 图标资源

App 图标与托盘图标母版的来源、配色和重新生成方式见 [图标资源](../../assets/icons/README.md)，设计说明见[图标设计](../ui/icon.md)。macOS 托盘使用 `assets/icons/tray/macos/tray-template@2x.png` 作为 18 pt template image，由 AppKit 随菜单栏浅色/深色外观自动反色。
