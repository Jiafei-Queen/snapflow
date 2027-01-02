# 热键与配置

桌面常驻实例（`snapflow desktop start` / `snapflow desktop background`）监听两个全局热键：

- `ocr_to_clipboard`：框选后执行 OCR，把文字写入剪贴板并显示结果 HUD。
- `ocr_to_translate`：框选后执行 OCR 与本地翻译，把译文合成回选区截图并在选区旁边显示翻译窗口；窗口内可切换原文、复制原文或译文、关闭。

默认键位：

```toml
[hotkeys]
ocr_to_clipboard = "Alt+Shift+S"      # macOS 默认 Option+Shift+S
ocr_to_translate = "Alt+Shift+T"      # macOS 默认 Option+Shift+T
```

即 Windows / Linux 上的 `Alt+Shift+S` / `Alt+Shift+T`，以及 macOS 上的 `Option+Shift+S` / `Option+Shift+T`。控制台（概览、设置、首次引导与诊断页）统一按当前平台的常规写法展示，录制新快捷键后也按常规写法写回配置文件。

## 配置文件路径

配置文件为 `snapflow/config.toml`，按以下顺序确定目录：

1. `XDG_CONFIG_HOME` 非空：`$XDG_CONFIG_HOME/snapflow/config.toml`
2. Windows 且未设置 `XDG_CONFIG_HOME`：`%APPDATA%\snapflow\config.toml`
3. 其他情况：`$HOME/.config/snapflow/config.toml`

文件不存在时使用默认键位。TOML 语法错误、未知字段、键位语法错误、两个动作绑定同一个键，或键位被系统/其他应用占用时，桌面常驻实例会在启动时报错退出并指出具体字段或键位。也可以在控制台“设置 → 热键”中录制修改，保存后会立即重新注册并写回同一份配置，无需重启。

## 键位写法

配置文件同时支持**常规写法**和兼容的 **Vim 写法**。每个热键是一个单独的 chord，不支持按键序列。

### 常规写法（推荐）

用 `+` 连接修饰键与基础键（`+` 两侧可带空格，大小写不敏感），例如 `Alt+Shift+S`、`Option+Shift+S`、`Ctrl+Win+S`、`CTRL+SUPER+ALT+T`。

- 修饰键（各平台别名通用，展示时按当前平台习惯规范化）：
  - Control：`Ctrl` / `Control`（Windows、Linux 展示为 `Ctrl`，macOS 展示为 `Control`）
  - Alt / Option：`Alt` / `Option` / `Opt`（Windows、Linux 展示为 `Alt`，macOS 展示为 `Option`）
  - Shift：`Shift`
  - Command / Win / Super：`Command` / `Cmd` / `Win` / `Windows` / `Super`（macOS 展示为 `Command`，Windows 展示为 `Win`，Linux 展示为 `Super`）
- 基础键：字母 `A`–`Z`（不区分大小写）、数字 `0`–`9`，以及命名键 `Space`、`Enter`/`Return`/`CR`、`Esc`/`Escape`、`Tab`、`Backspace`/`BS`、`Delete`/`Del`、`Insert`/`Ins`、`Home`、`End`、`PageUp`/`PgUp`、`PageDown`/`PgDown`/`PgDn`、`Up`/`Down`/`Left`/`Right`、`F1`–`F24`。
- 至少需要一个 Control、Alt/Option 或 Command/Win/Super 修饰键；只带 Shift 或裸键会被拒绝。
- Shift 必须显式写出（字母大小写不隐含 Shift）。

### Vim 写法（兼容）

也兼容尖括号包裹、`-` 分隔的单 chord 写法，例如 `<M-S-s>`、`<C-M-S-s>`：

- 修饰键：`C` = Control，`M` / `A` = Alt/Option，`S` = Shift，`D` = Command/Win/Super。
- 与常规写法解析为同一个键位，例如 `<M-S-s>` 等价于 `Alt+Shift+S` / `Option+Shift+S`。

## 交互

- 按热键后打开冻结帧覆盖窗口；复制模式的提示为“Enter 复制文字”，翻译模式为“Enter 翻译”。
- 拖拽、方向键 1px 微调、Shift+方向键 10px 微调、Esc 取消在两种模式下相同。
- 覆盖窗口或权限卡打开时再次按热键会被忽略；OCR 进行中再次触发会取消旧请求并重新采集。
- 翻译窗口关闭后恢复此前前台应用；桌面常驻实例继续保持监听。
- 翻译窗口的布局、合成与模型说明见[翻译与译画面板](../translate/design.md)。

## 平台

当前采集与窗口实现面向 macOS；全局热键通过 `global-hotkey` 封装，理论覆盖 Windows 与 Linux X11。Wayland 没有通用全局快捷键接口，需要在后续平台阶段接入 KWin 全局快捷键或门户。
