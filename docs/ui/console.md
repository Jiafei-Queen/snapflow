# 控制台

控制台是 SnapFlow 的主界面，同时承担首次使用引导、状态概览、设置与诊断。窗口 920×620，沿用浅瓷底、`#47486F` 主色、0px 圆角与 `YuanSora SC` 字体。

## 入口与生命周期

- `snapflow desktop start`（或无参数且设置 `SNAPFLOW_DESKTOP_LAUNCH=1`）：按 `[general] open_console_on_launch`（默认 `true`）决定打开控制台，还是只驻留菜单栏图标。
- `snapflow desktop console`：已有实例运行时唤醒其控制台；未运行时强制打开控制台启动。
- `snapflow desktop background`：无界面常驻，仍可被 `snapflow desktop console` 或菜单栏图标唤醒。
- `snapflow desktop stop`：通过单实例通道停止运行中的桌面实例。
- `snapflow desktop capture`：通过单实例通道（或一次性模式）触发交互式截屏。
- 关闭控制台窗口只隐藏到后台，热键继续工作；退出需点击菜单栏菜单的“退出 SnapFlow”、控制台左下角的“退出 SnapFlow”或运行 `snapflow desktop stop`。
- 单实例通过平台命令通道：Unix 在用户私有目录（`$XDG_RUNTIME_DIR` 或 `~/.local/run`）中创建并校验归属的 socket，连接时校验对端 UID；Windows 尚未实现。

## 菜单栏 / 托盘图标

各平台统一交互：**左键点击打开控制台，右键点击打开菜单**（macOS 也支持 Control-点击）。菜单项：

- 打开控制台
- OCR 到剪贴板
- OCR 到翻译窗口
- 暂停热键 / 恢复热键
- 退出 SnapFlow

悬停提示为“SnapFlow — 监听中 / 已暂停”。

- **macOS**：使用 `NSStatusItem`，按钮显示 `assets/icons/tray/macos/tray-template@2x.png` 模板图标（18 pt，随菜单栏外观自动反色；解码失败时回退为 `SF` 文本）。不再把菜单直接挂到 status item 上，由按钮 action 区分左键与右键 / Control-点击后调用 `NSMenu.popUpMenuPositioningItem`。
- **Windows**：使用 `Shell_NotifyIconW` 与独立托盘线程，图标从内嵌的 `assets/icons/tray/windows/tray-light.ico` / `tray-dark.ico` 按 `SystemUsesLightTheme` 选择（浅色任务栏用 `tray-dark`，深色任务栏用 `tray-light`），随 DPI 与主题切换更新，Explorer 重启后自动恢复，退出时清理。
- **Linux / 其他平台**：托盘尚未实现；无托盘能力的桌面环境默认应打开控制台并提供 `snapflow desktop console`。

## 页面

### 概览

- 快捷操作：立即 OCR 到剪贴板、立即 OCR 到翻译、暂停/恢复热键。
- 屏幕录制权限：状态、申请权限、打开系统设置、重新检查。
- OCR 模型：展示当前模型状态，提供下载/重新下载、模型管理、打开模型文件夹与重新检查。
- 翻译模型：展示 en-zh / zh-en 翻译模型的就绪状态，提供模型管理与重新检查（未就绪时“模型管理”高亮）。
- 当前热键与最近一次结果（含确认到剪贴板耗时）。

### 模型

顶部页签栏提供两个子视图：

- **模型文件**：统一管理 OCR 模型与翻译模型：上方展示 OCR 模型目录、当前模型与三档内置模型（tiny / small / medium）的状态、版本和绝对路径；下方为翻译区域，提供目标语言切换（中文 / English）与 en-zh / zh-en 两个 Opus-MT 翻译模型的状态、版本和绝对路径。
  - 每项可下载、重新下载或删除；OCR 模型还可设为当前（写入 `[models] active` 并切换 OCR 工作线程的模型会话）。翻译模型不设“当前模型”，两个语言对可同时存在，原文已是目标语言时自动译为另一种（见[翻译配置](../config/translate.md)）。
  - 目标语言按钮选中项以主色实心显示；点击后写入 `[translate] target` 并用于下一次翻译。
  - 下载在后台线程进行并在卡片内显示文件与百分比进度，先进入临时目录、校验哈希后原子替换；失败不会留下半成品，错误显示在提示条与诊断页“最近错误”。
  - 删除需要二次点击“确认删除”；删除当前 OCR 模型会先卸载会话，删除后下一次 OCR 需要重新下载或切换。
  - 设置 `SNAPFLOW_MODEL_DIR` 时只展示该目录并禁用 OCR 模型的下载、删除与切换；设置 `SNAPFLOW_TRANSLATE_MODEL_DIR` 时只展示翻译模型目录并禁用翻译模型的下载与删除。OCR 与翻译模型默认共用 `models/` 根目录。
- **加载与释放**：按 OCR 与本地翻译两张独立卡片管理模型生命周期（对应 `[models.ocr]` 与 `[models.translate]`，见[模型配置](../config/models.md)）：
  - 顶部状态徽标实时显示工作线程驻留状态（未加载 / 加载中 / 已加载 / 加载失败），右侧提供单一上下文操作（未加载时为“立即预加载”，已加载时为“释放内存”）。
  - **启动时预加载**：滑动开关控制 `lazy` / `eager`；常驻模式启动时后台预加载当前 OCR 模型或主方向翻译模型，未安装时静默跳过。
  - **释放策略**：单选组切换“一直常驻 / 空闲后释放 / 用完即释放”。选择“空闲后释放”时展开刻度滑块（30 秒至 2 小时）与可编辑数值输入框（支持分钟/秒切换），修改后立即写回配置并通知工作线程生效。

### 设置

- 启动时打开控制台（写入 `[general] open_console_on_launch`）。
- 登录时启动：macOS 写入 `~/Library/LaunchAgents/com.snapflow.app.plist` 并调用 `launchctl bootstrap`；Linux 写入 XDG autostart 文件；Windows 写入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的 `SnapFlow` 值。自启命令统一为 `"<exe>" desktop start`，是否打开控制台遵循 `[general] open_console_on_launch`。
- 推理线程数：对应 CLI 的 `--threads`，同时作用于 OCR 与本地翻译线程（写入 `[general] threads`）；支持切换为“自动”（逻辑核心数的一半，至少 1）或通过 `-`/`+` 调整具体线程数。修改后立即写回配置并通知 OCR 与翻译工作线程重建会话，下次识别与翻译生效。
- 试验性 — 使用 GPU 加速 OCR（写入 `[general] ocr_use_gpu`，默认关闭）：切换后立即通知 OCR 工作线程释放旧会话并在下一次识别生效（若本次启动传入 `--force-gpu` / `--force-cpu`，配置仍会保存但当前会话保持命令行覆盖）。当二进制未编译 GPU 后端时，该开关处于禁用状态并提示所需后端（若配置文件已为 `true`，仍允许点击关闭）。
- 热键：点击“修改”后按下新组合键；Esc 取消。录制期间临时暂停全局热键以避免当前组合触发截图，完成或取消后恢复。macOS 使用本地 NSEvent 监视器按物理键码读取，避免 Option 组合被转换为特殊字符；其他平台由界面按键事件兜底，仅支持字母、数字与功能键。保存后立即重新注册并写回 `config.toml`；键位冲突、被占用或保存失败会保留原键位并提示。

### 诊断

- 展示版本、系统、配置路径、权限、OCR 模型目录与状态、OCR 推理设备、OCR 加载/释放策略、翻译目标语言、翻译模型目录与状态（en-zh / zh-en 各自的状态与版本）、翻译加载/释放策略、推理线程数、热键、登录启动状态与最近错误。
- 复制脱敏诊断信息（不含密钥、截图和识别文本）。
- 打开模型/配置文件夹、重新检查、重新运行引导。

## 首次引导

未完成时启动打开控制台会进入 6 步引导：欢迎、屏幕权限、OCR 模型、确认热键、试一次截图、完成。完成标记写入 `[general] onboarding_completed`；窗口右上角“跳过引导”和诊断页“重新运行引导”始终可用。

- 引导可从左下角“上一步”返回当前步骤的上一页；点击上方进度条中已完成的步骤段可直接回到对应步骤（当前步骤及之后的段不可点击）。
- 向导模型步骤与诊断页展示的模型目录统一解析为绝对路径；默认模型目录是 `config.toml` 所在目录下的 `models`，实际模型由 `[models] active` 决定，`SNAPFLOW_MODEL_DIR` 设置时只加载该目录。
- 模型步骤未就绪时点击“下载模型”会在原地显示下载进度；完成后页面和提示条显示模型下载到的绝对路径，主按钮切换为“下一步”。下载失败可重试或手动放入模型后重新检查；`SNAPFLOW_MODEL_DIR` 覆盖时只提供重新检查。
- 从侧边栏离开引导也会结束本次引导并写入完成标记，之后仍可从诊断页“重新运行引导”。

“试一次截图”会隐藏控制台并走真实框选流程；OCR 成功复制后自动回到完成步骤。权限步骤在首次申请后会把主按钮切为“重新检查”，并在已授权时进入下一步。

## 配置

见 [通用设置](../config/general.md)、[模型配置](../config/models.md)与[翻译配置](../config/translate.md)。模型下载与管理细节见[模型下载与管理](../models/design.md)，翻译与译画面板细节见[翻译与译画面板](../translate/design.md)。
