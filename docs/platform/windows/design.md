# Windows 适配设计

本文描述 Windows 平台的核心闭环：全局热键触发 → 采集光标所在显示器 → 冻结帧覆盖窗口框选 → OCR → 剪贴板 / 翻译窗口，以及系统托盘与登录自启入口。桌面安装包、GUI 无控制台启动器与 exe 资源已接入（详见 [Windows 安装包与分发](../../distribution/windows.md)）；单实例命名管道与热键录制属于后续阶段，尚未接入。

## 支持范围

- 最低版本：Windows 10 2004（build 19041），64 位。
- 屏幕采集：GDI `BitBlt`（`SRCCOPY | CAPTUREBLT`），输出 BGRA8 冻结帧。
- 坐标：per-monitor DPI aware V2，内部以物理像素为权威坐标。
- 不在范围内：HDR 精确色彩、受保护内容、独占全屏游戏画面。需要这些能力时再在 `CaptureBackend` 后面补 Windows.Graphics.Capture / DXGI 后端。

最低版本选择 2004 是为了让自身窗口使用 `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`：该值让窗口从采集结果中完全消失，而不是像 `WDA_MONITOR` 那样在截图里留一块黑色矩形。代码仍会在前者失败时回退到 `WDA_MONITOR`，以兼容远程桌面或旧系统。

## 采集后端

实现位于 `src/platform/windows/capture.rs`，遵循 `CaptureBackend` 契约，与 macOS 共用采集线程、请求代号、冻结帧与覆盖窗口代码。

### 显示器与光标

- `EnumDisplayMonitors` + `GetMonitorInfoW` 枚举显示器，`DisplayId` 取 `HMONITOR` 数值，`primary` 取 `MONITORINFOF_PRIMARY`。
- `scale = GetDpiForMonitor(MDT_EFFECTIVE_DPI) / 96`，失败按 1.0 处理。
- 进程声明 per-monitor DPI aware V2 后，`rcMonitor`、`GetCursorPos`、`BitBlt` 都使用物理像素。
- `DisplayInfo.pixel_size` 是物理宽高；`logical_bounds` 是按该显示器 `scale` 缩放后的矩形（`origin / scale`、`size / scale`），延续上层 `logical_bounds + scale` 的模型。混合 DPI 下不存在跨显示器的统一逻辑坐标系，因此 `cursor_position` 先在物理坐标里找到光标所在显示器，再按该显示器的 `scale` 换算成逻辑坐标；`display_at` 才能匹配到同一块屏幕。
- 纯换算逻辑集中在 `coords.rs`，不直接调用 Win32，可在任意平台单测。

### 帧抓取

每帧独立创建并释放 GDI 资源（屏幕 DC → 内存 DC → top-down 32bpp DIB 段 → `SelectObject` → `BitBlt`），位图、DC 由 RAII 守卫按逆序释放：

1. 源矩形使用显示器物理 `rcMonitor`，虚拟桌面负坐标可直接传给 `BitBlt`。
2. 先试 `SRCCOPY | CAPTUREBLT` 以包含分层窗口；失败时退回 `SRCCOPY`，仍失败才返回带显示器 ID 与坐标的 `CaptureFailed`。
3. DIB 使用负高度表示 top-down，内存行序与图像一致；32bpp 的 `stride` 固定为 `width * 4`，满足 `Frame::validate`。
4. GDI 位图的 alpha 字节未定义，拷贝进 `Frame` 时统一写为 `0xFF`。Slint 显示路径会原样复制 alpha，不强制不透明时覆盖窗口会出现透明黑块。
5. `BitBlt` 不包含光标；覆盖窗口使用系统绘制的十字光标。

限制：GDI 拿到的是 DWM 合成的 SDR 8-bit 画面，HDR/宽色域屏幕上可能被色调映射或截断；受 DRM 保护的内容、UAC 安全桌面、锁屏与独占全屏/硬件覆盖层窗口可能为黑或缺失。这些不影响屏幕文字识别主链路；后续若需要，可实现同一 trait 的 WGC / DXGI 后端替换。

### DPI 声明

`ensure_per_monitor_dpi_awareness()` 用 `OnceLock` 只调用一次 `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)`。覆盖两条入口：

- `platform::window::prepare_app` 在创建任何窗口之前调用；
- `WindowsCapture::new` 在采集线程首次使用后端时调用。

`build.rs` 与 `crates/win-launcher/build.rs` 在 Windows 构建时通过 `winresource` 嵌入 `assets/windows/snapflow.exe.manifest`，在进程启动阶段权威声明 `PerMonitorV2` DPI 感知、`asInvoker` 与长路径支持。

## 窗口与坐标

### 窗口几何

应用层以 `DisplayInfo.logical_bounds` 和 `scale` 计算窗口逻辑位置。`platform::window::set_window_geometry` 统一处理摆放：

- macOS 及其他平台维持逻辑坐标 `set_size` / `set_position`。
- Windows 将逻辑坐标乘以目标显示器的 `scale`，用 Slint 的 `PhysicalSize` / `PhysicalPosition` 设置窗口。不能依赖 winit 按窗口当前缩放因子换算逻辑坐标，否则在混合 DPI 显示器上会落到错误位置。

覆盖窗口在 `show()` 之后由呈现回调再次用 `SetWindowPos` 精确对齐物理矩形，抵消 winit 在 `WM_DPICHANGED` 时按建议矩形调整带来的偏差。

### 呈现流程

Slint/winit 的窗口在首次 `show()` 时可能只是登记为待激活，winit 要到下一次事件循环才真正创建 HWND；窗口也必须在事件循环线程上操作。`src/platform/windows/window.rs` 的处理方式：

1. `queue_*_presentation` 保存目标类型、`WindowHandle`（持有窗口适配器引用，窗口创建后可重新查询）、覆盖窗口物理矩形与回调，并记录当前非本进程的前台窗口，避免持有 `slint::Window` 引用。
2. 零延迟定时器触发 `dispatch_pending`；若此时还拿不到 HWND，每 5ms 重试，最多约 500ms。取得 HWND 后按类型配置并执行回调；超时仍执行回调，让上层走正常报错路径。
3. `cancel_queued_presentation` 清除待处理项；令牌号确保旧定时器不会误消费新请求。

所有 Slint 窗口均为不透明表面。Slint/winit 默认请求透明窗口，Windows 会为此启用 DWM blur-behind 合成；因此启动时通过 `with_winit_window_attributes_hook` 显式设置 `with_transparent(false)`，不依赖透明合成路径。

Windows 固定使用 Slint 软件渲染器（`renderer_name("software")`）。FemtoVG/OpenGL 的全屏覆盖窗口在部分物理 GPU/驱动组合上，点击重绘与回车隐藏时会短暂闪黑；虚拟机没有对应的合成/呈现路径，无法复现。软件渲染器经 GDI 表面呈现，点击、拖框与确认均无黑帧，交互性能满足要求；macOS 与 Linux 继续使用 FemtoVG。

各窗口配置：

| 窗口 | 样式与行为 |
|------|------------|
| 覆盖窗口 | `WS_EX_TOOLWINDOW`（移出任务栏 / Alt-Tab），`SetWindowPos(HWND_TOPMOST)` 置顶并精确覆盖目标显示器物理矩形 |
| 权限卡、翻译窗 | `WS_EX_TOOLWINDOW`、置顶、排除出截图 |
| 控制台 | 普通层级（不隐藏也不排除出截图，允许直接框选控制台内容） |
| HUD | `WS_EX_TOOLWINDOW`、`WS_EX_NOACTIVATE | WS_EX_TRANSPARENT`（不抢焦点、点击穿透）、置顶、排除出截图 |

覆盖窗口本身不设置截图排除：发起新采集前旧覆盖窗口已关闭。

### 焦点与交互

- `focus_window` 复刻 `windowctl` 的 `foreground()`：`AttachThreadInput` 附加当前前台线程与目标线程 → `BringWindowToTop` → `SetForegroundWindow`，返回前解除附加。直接调用 `SetForegroundWindow` 会被前台锁间歇性拒绝。
- 失焦取消用 `SetWinEventHook(EVENT_SYSTEM_FOREGROUND, …, WINEVENT_OUTOFCONTEXT)` 监听前台变化：只有在覆盖窗口成为过前台之后，前台切到其他窗口才回调一次。out-of-context 事件投递到安装钩子的 UI 线程，回调保存在线程局部变量中，析构时 `UnhookWinEvent` 并清理。
- 窗口拖动：通过 Slint 的 `WinitWindowAccessor::with_winit_window` 调用 winit `Window::drag_window()`，由 winit 进入系统移动循环并在 `WM_EXITSIZEMOVE` 后补发鼠标释放事件。不能直接 `SendMessageW(WM_NCLBUTTONDOWN, HTCAPTION)`：那样 Slint 收不到指针抬起，拖动区域会一直持有捕获，光标卡在 move 样式，整个窗口只能拖动、按钮无法点击。
- 覆盖窗口声明 `uses_custom_cursor() == false`，只保留系统绘制的 `crosshair` 光标（不全局隐藏系统光标，也不启用 Slint 自绘十字，避免系统光标与自绘光标同时出现）；`restore_cursor` 为空操作。
- 覆盖窗口与 HUD 展示前记录前台窗口；确认或取消后 `restore_previous_app` 尝试把焦点还给该窗口。

## 系统托盘

`src/platform/windows/tray.rs` 使用 `Shell_NotifyIconW` 实现与 macOS 一致的外部行为：

- 托盘图标运行在独立线程的隐藏顶层工具窗口中，自建 `GetMessageW` 消息循环；不与 Slint/winit 事件循环耦合。动作经 `EventSink` 投递回主线程。
- 左键点击打开控制台；右键点击（含键盘上下文菜单）弹出菜单：打开控制台、OCR 到剪贴板、OCR 到翻译窗口、暂停/恢复热键、退出 SnapFlow。
- 图标由 `include_bytes!` 内嵌的 `assets/icons/tray/windows/tray-{light,dark}.ico` 提供，按 `HKCU\...\Themes\Personalize\SystemUsesLightTheme` 选择：浅色任务栏使用 `tray-dark.ico`，深色任务栏使用 `tray-light.ico`。根据 `GetDpiForSystem` + `GetSystemMetricsForDpi(SM_CXSMICON)` 选择最接近的 ICO 帧，`WM_SETTINGCHANGE` 时重新读取主题并更新。
- 使用 `NOTIFYICON_VERSION_4` 回调。`set_paused` 更新菜单“暂停热键 / 恢复热键”标签与悬停提示“SnapFlow — 监听中 / 已暂停”，并通过 `NIM_MODIFY` 刷新 `szTip`。
- 菜单使用 `TrackPopupMenuEx(TPM_RETURNCMD | TPM_RIGHTBUTTON)`，弹出前 `SetForegroundWindow`，关闭后补发 `WM_NULL`，避免点击菜单外区域后菜单残留。
- 监听 `TaskbarCreated` 广播，Explorer 重启后自动重新添加图标。析构时发送 `WM_CLOSE` 并等待托盘线程完成 `NIM_DELETE`、销毁 `HICON`、销毁窗口与注销窗口类后退出，避免幽灵图标。

## 登录时启动

`src/platform/autostart.rs` 在 Windows 上写入当前用户的注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，值名 `SnapFlow`。若当前可执行文件同目录存在 `snapflow-gui.exe`（桌面安装版），数据为 `"<安装目录>\snapflow-gui.exe" desktop start` 以彻底避免控制台闪窗；否则（便携单二进制）为 `"<当前 exe 路径>" desktop start`。路径始终加引号并包含结尾 NUL，支持空格与中文路径，无需管理员权限。

- `set_enabled(true)`：创建/打开 Run 项并写入 `REG_SZ` 值。
- `set_enabled(false)`：打开 Run 项并删除该值；项或值不存在视为成功。
- `is_enabled()`：查询该值是否存在且类型为 `REG_SZ`，不要求路径与当前 exe 一致。
- 注册表调用失败通过 `AutostartError::Register` 返回带 Win32 错误的可读消息，控制台提示并回读实际状态。
- Windows 没有 `entry_path()` 对应的文件路径，返回 `None`。

## 控制台子系统与终端窗口

`snapflow.exe` 保持 Windows console 子系统，保证 `ocr`、`models`、`desktop` 等 CLI 子命令可在终端直接输出并由脚本等待。

- **桌面安装包**：开始菜单、桌面快捷方式与登录自启均指向 `windows` 子系统的 `snapflow-gui.exe`（`crates/win-launcher`），由其以 `CREATE_NO_WINDOW` 启动同目录的 `snapflow.exe` 并注入 `SNAPFLOW_GUI_LAUNCHER=1`，全程不创建控制台窗口；同时保留约 2 秒的早期退出观察窗口以捕获缺 DLL 等硬崩溃。
- **便携单二进制**：GUI / 常驻入口（`desktop start/console/background/capture`）启动时调用 `platform::window::detach_owned_console()`，返回并记录 `ConsoleAttachment`（`NoConsole` / `DetachedOwned` / `SharedConsole`）：

- 用 `GetConsoleProcessList` 判断当前进程是否是该控制台的唯一附加进程。登录自启或资源管理器直接启动时，系统会为 console 子系统程序新建控制台且只有本进程，此时先把 stdout / stderr 重定向到 `NUL`（避免 `FreeConsole` 后 `println!` / `eprintln!` 写失败触发 panic），再调用 `FreeConsole` 关闭控制台窗口或 Windows Terminal 标签页（失败时兜底用 `ShowWindow(GetConsoleWindow(), SW_HIDE)` 隐藏窗口），返回 `DetachedOwned`。
- 从已有终端启动时（shell、`cargo` 等进程也附着在同一控制台），不做任何处理并返回 `SharedConsole`，保留终端输出与交互（致命错误直接输出到终端，不弹原生对话框）。
- 无终端启动（`SNAPFLOW_GUI_LAUNCHER=1`、`NoConsole` 或 `DetachedOwned`）若遇到 Slint/UI 致命错误或主线程 Panic，会写入 `%LOCALAPPDATA%\SnapFlow\Logs\startup.log` 并通过 `MessageBoxW` 提示用户，以退出码 `2` 退出。
- 加载器级失败（如缺少 `webgpu_dawn.dll` 导致 `snapflow.exe` 以 `0xC0000135` 终止）发生在上述代码执行之前，由 `snapflow-gui.exe` 启动器在观察窗口内检测到早期退出后写入同一 `startup.log` 并弹窗。

## 入口与权限

- Windows 没有屏幕录制权限，`preflight_screen_capture` / `request_screen_capture` 固定返回 `Granted`，权限卡与系统设置跳转不会触发；`open_screen_recording_settings` 为空操作。
- 全局热键继续使用 `global-hotkey`。默认绑定为 `Alt+Shift+S` / `Alt+Shift+T`（macOS 为 `Option+Shift+S` / `Option+Shift+T`），配置支持常规写法与兼容的 Vim 写法。托盘与登录自启已接入，单实例命名管道与热键录制仍待实现，当前通过 `snapflow desktop start` / `snapflow desktop background` 常驻并监听热键触发核心闭环。

## 真机验证清单

编译检查（macOS 主机，先拉取 x64 运行时 DLL）：

```sh
./mach fetch ort --arch x86_64
./mach check --target x86_64-pc-windows-msvc
# 或本机装有 MinGW / LLVM 时做完整类型检查
./mach check --target x86_64-pc-windows-gnullvm
```

`.cargo/config.toml` 为所有 Windows GNU / GNULLVM 目标添加了 `-C target-feature=+crt-static`。这两个工具链默认可能动态链接 `libunwind.dll` 或 `libgcc_s_*.dll`；交互式终端中工具链 bin 目录通常在 `PATH` 里所以能运行，但通过注册表 Run 登录自启时 `PATH` 不包含 MSYS2 / LLVM 目录，会弹出缺少 `libunwind.dll` 的系统错误。静态链接后 exe 只依赖 Windows 系统 DLL；如怀疑仍有运行时依赖，可用 `llvm-readobj --needed-libs` 或 `objdump -p` 检查导入表，不应出现 `libunwind.dll`、`libgcc_s*.dll`、`libwinpthread*.dll`。

Windows 真机（按验收项逐条确认）：

1. `SNAPFLOW_DIAG=1 cargo run -- desktop background`：热键触发的覆盖窗口精确盖满光标所在显示器，盖住任务栏，不出现在任务栏 / Alt-Tab；Esc 取消、拖拽框选、方向键微调、Enter 确认；确认后 OCR 文本进入剪贴板、HUD 出现后焦点回到原窗口。
2. 在混合 DPI 显示器间移动光标分别触发，验证覆盖窗口、HUD、翻译窗位置与选区像素映射，确认覆盖窗口、HUD、翻译窗自身不出现在截图中（`WDA_EXCLUDEFROMCAPTURE`），而控制台保持可见且可被截取。
3. 覆盖窗口显示时点击其他窗口应触发失焦取消。
4. 拖动控制台 / 翻译窗口标题栏后松开鼠标，按钮仍可正常点击，光标不残留 move 样式，窗口不会进入“只能拖动”的状态。
5. 托盘：`cargo run -- desktop background` 后无 `system tray unavailable` 警告；左键托盘图标打开控制台，右键弹出菜单，菜单五项均生效；暂停/恢复热键时菜单标签与悬停提示同步变化；切换系统浅色/深色主题后图标颜色正确且在高 DPI 下清晰；任务管理器重启 Explorer 后图标自动恢复；退出后托盘中不残留图标。
6. 登录时启动：控制台设置页切换“登录时启动”成功且无平台未实现报错；`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 下出现 `SnapFlow` 值且数据为 `"<当前 exe 路径>" desktop start`，再次切换后该值被删除；重新登录 Windows 后按 `[general] open_console_on_launch` 启动并出现托盘图标，不残留终端窗口，也不出现缺少 `libunwind.dll` 等运行时 DLL 的系统错误。
7. 记录“触发 → 覆盖窗口可见”与“确认 → 剪贴板文本”延迟基线，补充到 `docs/ui/design.md`。

## 后续阶段

- 单实例命名管道（`platform/instance.rs`）：让 CLI 命令转发给常驻实例。
- 热键录制（低级键盘钩子或界面录制）。
- Windows 真机验证 Inno Setup 安装包、Authenticode 代码签名与 CI 自动构建。
- CPU / WebGPU（`x86_64` MSVC 安装包 Dawn D3D12）执行提供者评估与延迟基线。
- 仅在真实需求出现时评估 WGC / DXGI 采集后端，替换 HDR、独占全屏等受限场景。
