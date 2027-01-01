# KDE Plasma Wayland 平台实现

本文件描述 SnapFlow 在 KDE Plasma 6 Wayland 会话下的采集、覆盖层、窗口辅助与就绪检查实现，以及真实 Plasma 6 会话中的验证记录。

## 范围与基线

- 目标基线：Plasma 6.x / KWin 6.x / xdg-desktop-portal-kde（实际验证版本见下方记录）。
- 不包含 Plasma 5；不实现 layer-shell 或自定义渲染器，首版覆盖层使用 Slint + winit 的 xdg-toplevel。
- 采集只使用 `org.kde.KWin.ScreenShot2` 原始帧，不使用 spectacle，不使用门户 Screenshot/ScreenCast，不写 PNG 中间文件。
- 当前代码实现不依赖 `primary` 显示器概念；目标显示器按输出名称/光标所在输出解析。

### 真机验证记录

测试环境（2027-01-01，Debian testing，单一 HDMI-A-1 2560×1440 输出）：

- 内核：`7.3.11+deb14-amd64`
- 会话：Wayland / KDE，Plasma `6.7.4`，KWin `6.7.4`，`xdg-desktop-portal-kde 6.7.4-1+b1`，`xdg-desktop-portal 1.22.1+ds-1`
- D-Bus 接口：`org.kde.KWin.ScreenShot2` Version `5`；`GlobalShortcuts` version `2`
- 测试方式：终端启动 `target/debug/snapflow`，使用 `tools/package/linux-install-user.sh --bin ...` 安装用户级桌面文件；UI 驱动使用本机 uinput 测试输入（不属于产品代码）

| 项目 | 状态与结果 |
|---|---|
| Plasma / KWin / xdg-desktop-portal-kde 版本 | 已验证：6.7.4 / 6.7.4 / 6.7.4 |
| `capture-frame --list` 输出名称/逻辑几何/已知物理尺寸/缩放 | 已验证：1.0/1.25/1.5 缩放下列出 `HDMI-A-1`、`DisplayId`、光标逻辑坐标、逻辑几何、缩放；物理尺寸在采集前显示“待采集确定”，采集后回填 2560×1440 |
| `capture-frame` 原始帧与 PNG | 已验证：PNG 2560×1440 RGBA，alpha 恒 255，stride 10240；颜色/文字方向正确；未包含系统光标；无效显示名/ID 返回明确错误 |
| 开发二进制与 `snapflow.desktop` 桌面身份 | 已验证：安装脚本与 `desktop-file-validate` 通过，`--request-permission` 判定 Ready；缺失桌面文件或 `Exec` 不匹配时 readiness 返回 `NeedsSetup(DesktopIntegration)` |
| 终端直接调用 `ScreenShot2` 的拒绝路径 | 安装 `.deb` 后桌面文件使用 `Exec=snapflow` 时 KWin 6.7.4 返回 `NoAuthorized`（KWin 对 `Exec` 首参数做绝对路径 canonical 比较，不解析 `PATH`）；改为 `Exec=/usr/bin/snapflow` 后满足身份检查。禁用该限制仍需按 AppImage/桌面身份策略验证 |
| AppImage 受限接口授权 | 未验证：未构建/运行 AppImage |
| 多显示器与热插拔 | 未验证：测试机只有一个 HDMI-A-1 输出 |
| 125%/150% 分数缩放 | 已验证：125% 时逻辑 2048×1152、scale 1.25、物理 2560×1440；150% 时逻辑 1707×960、scale 1.499707、物理 2560×1440；两种缩放下框选 OCR 三行测试文本均正确写入剪贴板 |
| xdg-toplevel 全屏/焦点/覆盖范围 | 已验证：覆盖窗口逻辑几何分别覆盖 2560×1440、2048×1152、1707×960，`fullScreen`/`keepAbove` 生效，几何包含底部面板区域；`workspace.activeWindow` 为 `SnapFlow Overlay` |
| 覆盖层交互 | 已验证：拖拽、方向键、Shift+方向键、Enter、Esc；Esc 与 Alt+Tab 失焦均取消且不提交 OCR/不覆盖剪贴板；关闭后焦点归还先前窗口 |
| 覆盖层重复呈现 | 已验证：修复后常驻模式连续 10+ 次触发/取消均正常；覆盖层显示期间再次触发不产生第二个覆盖层，保持当前会话 |
| 自身窗口排除 | 已验证：控制台与翻译窗口分别可见时触发采集，`prepare_hide_own_windows` 设置 `skipsCloseAnimation`，隐藏屏障 `visibleCount == 0` 确认（实测约 4–6ms），覆盖层帧中不含自身窗口；隐藏期间探测 `workspace.stackingOrder` 中已不保留 SnapFlow 自身普通窗口；Esc 后按业务状态恢复 |
| GlobalShortcuts 门户 | 已验证：v2；首次绑定出现“全局快捷键权限请求”确认框，接受后 `Alt+Shift+S/T` 生效；重启不重复弹窗并恢复绑定；从终端启动时需要宿主 app id 注册 |
| 门户改键 | 已验证：控制台“在系统设置中配置”打开“快捷键 — 系统设置”；将剪贴板快捷键改为 `Ctrl+Alt+S` 后旧快捷键不再触发、新快捷键立即触发，重启后仍为 `Ctrl+Alt+S` |
| 翻译动作 | 已验证：`Alt+Shift+T` 框选后出现 `SnapFlow Translate` 窗口并成为活动窗口，剪贴板内容保持不变；再次采集时翻译窗口被正确隐藏并在取消后恢复 |
| 剪贴板属主生命周期 | 已验证：常驻实例写剪贴板后空闲仍可读，再次写入替换数据源；无驻留实例时独立属主进程在父进程退出后可读、被其他应用复制后新内容可读；旧的一次性属主进程会驻留到 600s 超时（见已知限制） |
| 托盘 / 自启动 / HUD | 托盘 SNI 属性与 DBusMenu 菜单项（打开控制台、OCR 到剪贴板、OCR 到翻译窗口、暂停/恢复热键、退出）通过 `40-tray.sh` 逐项验证；暂停期间热键不触发、恢复后重新生效，退出释放 SNI 总线名与 KWin 临时目录。控制台设置页开启“登录时启动”生成 `~/.config/autostart/snapflow.desktop`（`Exec=<bin> run`，`desktop-file-validate` 通过）。成功、未识别到文字、采集失败三类 HUD 通过 `50-hud.sh` 验证：KDE 下使用 `SnapFlow Status` Slint 窗口显示在目标输出底部居中，置顶/跳过任务栏与切换器、不抢焦点，成功 HUD 约 3 秒后消失且下一轮采集不会截入 HUD；面板图标的实际鼠标点击弹出菜单仍未人工确认 |
| 自身窗口关闭动画残影 | 已验证：`60-kwin-compat.sh --iterations 5` 在控制台遮挡 fixture 的场景下截图并框选原文，5/5 次 OCR 均读取到被遮挡的 fixture 文本，未出现控制台关闭动画残影（KWin 6.7.4） |
| 锁屏/解锁 | 已验证：`30-lock-resume.sh` 通过（11 pass，2 skip：OCR pending 与不执行挂起）。空闲锁屏时 `capture-frame` 返回非零退出码且不生成文件，错误为“屏幕已锁定，解锁后才能采集”；覆盖层显示中锁屏会取消覆盖层且不提交 OCR，解锁后无残留覆盖层，常驻实例存活并恢复触发 |
| 触发→覆盖可见延迟 | 常驻模式、无自身窗口、debug 构建：capture ready p50 467.8ms / p95 472.9ms（n=10）；Presented p50 530.1ms / p95 534.8ms（n=10） |
| 确认→剪贴板延迟 | 常驻模式、OCR 模型已缓存、debug 构建：p50 490.7ms / p95 497.2ms（n=5，推理约 412–420ms，剪贴板写入约 4ms）；冷启动首次 OCR 含模型加载约 1.4s，总计约 1.9s |

## 模块结构

```text
src/platform/linux/
  session.rs              # 纯环境变量会话识别（已有）
  readiness.rs            # KDE 桌面身份就绪检查
  overlay.rs              # Slint xdg-toplevel 的 KDE 平台适配器
  window.rs               # 窗口激活/隐藏准备/隐藏屏障注册与降级
  kwin/
    bridge.rs             # 独占会话总线连接的串行脚本桥线程
    script.rs             # JS 模板、转义、回调 JSON 解析
    screenshot.rs         # ScreenShot2 D-Bus 调用与元数据解析
    screensaver.rs        # 通过 ScreenSaver.GetActive 检查会话锁屏状态
    capture.rs            # KDE CaptureBackend：输出/光标/ScreenShot2/像素转换
    desktop.rs            # desktop 文件身份与受限接口声明检查
    window.rs             # 仅操作自身窗口的 KWin 脚本模板
  wayland/
    outputs.rs            # wl_output + xdg-output 输出枚举
```

## 运行时选择

- `platform::create_capture_backend` 在 Linux 上按 `LinuxSession::detect()` 路由：
  - KDE + Wayland → `KdeCaptureBackend`（KWin 桥 + Wayland 输出 + ScreenShot2）。
  - 其他 Wayland 或 X11 → 明确返回未实现/尚未支持的 `Unavailable`，不回退到 spectacle 或门户截图。
- `platform::create_overlay_host` 在 KDE + Wayland 下创建带 `KdeOverlayPlatform` 的 `SlintOverlayHost`；其他会话保持默认宿主。
- `prepare_app` 在 KDE + Wayland 下注册 KWin 普通窗口激活器、隐藏前准备钩子和隐藏同步屏障。

## KWin 脚本桥

- 每个进程一个桥线程（`KWinBridge::shared()`，通过弱引用复用）；桥线程独占一个阻塞 zbus 会话连接并导出回调对象。
- 回调总线名：`org.snapflow.kwin.p<pid>`；回调路径 `/org/snapflow/KWinBridge`，接口 `org.snapflow.KWinCallback`。
- 每次查询生成带唯一 tag 的临时 JS 文件，放在 `$XDG_RUNTIME_DIR/snapflow-kwin-p<pid>-<seq>/`（目录 `0700`，脚本 `0600`，无 `XDG_RUNTIME_DIR` 时退回系统临时目录的私有目录）。
- 脚本通过 `loadScript` 加载、`Script<id>.run()` 执行，再以 `callDBus` 回传 `{ok, result|error}`；收到回调或超时后 `unloadScript` 并删除文件。
- `loadScript` 返回 `-1` 时先按插件名 `unloadScript` 再重试一次；仍失败返回明确错误。
- 请求超时后迟到的回调按 tag 丢弃；脚本默认超时为 5 秒（覆盖层自身命令使用更短的 1 秒超时）。
- 最后一个桥句柄释放时向桥线程发送 `Shutdown` 并等待线程退出，线程清理临时脚本目录后再结束，正常退出不残留目录（SIGKILL/SIGTERM 这类强制终止除外）。
- `CaptureWorker` 与 `CaptureService` 在 `close()`/`Drop` 中关闭命令通道并等待对应线程退出；App 在事件循环结束后显式调用 `CaptureService::close()`，保证采集后端与 `KWinBridge` 在 `run()` 返回前完成清理。
- 采集与覆盖层共用同一桥，命令通过通道串行进入桥线程；`CaptureBackend` 只保存桥的命令发送端，不直接持有 zbus 对象。

## 输出枚举与光标

- `wayland::enumerate_outputs()` 每次新建 Wayland 连接重新枚举，不缓存热插拔前的列表。
- 优先使用 `wl_output` + `zxdg_output_manager_v1` 获取输出名称、逻辑位置/尺寸、当前模式、变换与缩放提示；枚举阶段 `DisplayInfo.pixel_size` 为 `None`，由采集结果回填。
- `DisplayId` 使用输出名称的 FNV-1a 64 位散列，跨进程/重启稳定；输出名称原样保留并传给 `ScreenShot2.CaptureScreen`。
- 仅当 Wayland 输出协议不可用或输出为空时，才通过 KWin 脚本 `workspace.screens` 兜底；仍缺名称或几何则返回错误。
- 光标位置通过 KWin 只读脚本 `workspace.cursorPos` 查询；`CaptureTarget::Auto` 用逻辑坐标匹配输出，光标可位于负坐标区域。

## ScreenShot2 采集

- 通过桥线程的会话总线连接调用 `org.kde.KWin.ScreenShot2.CaptureScreen(output_name, options, pipe_fd)`。
- 选项：`include-cursor=false`、`native-resolution=true`、`hide-caller-windows=false`（自身窗口由 SnapFlow 自己隐藏，避免与延迟恢复竞态）。
- 采集前先启动管道读取线程，再发起调用，避免 KWin 写满管道阻塞；调用返回元数据后校验 `type=="raw"`、宽高、stride、格式与字节数（`stride * height`）。
- 支持的 8 位 SDR QImage 格式映射为 BGRA8，并强制 alpha 为 `0xFF`：
  - `Format_RGB32`(4) / `ARGB32`(5) / `ARGB32_Premultiplied`(6)：按主机端序解释 0xAARRGGBB，保留源 stride 并修正 alpha。
  - `Format_RGBX8888`(16) / `RGBA8888`(17) / `RGBA8888_Premultiplied`(18)：按行重排为 BGRA8。
  - `Format_RGB888`(13) / `Format_BGR888`(29)：按行转换为 BGRA8。
- 10 位、浮点、HDR、未知格式返回 `CaptureError::UnsupportedPixelFormat` 并带检测到的格式编号；不静默降级。
- `CaptureCapabilities`：`cursor_target = true`，`excludes_own_windows = false`（自身窗口隐藏由 App 负责）。
- 错误分类：D-Bus 服务/对象不存在 → `Unavailable`；受限接口拒绝或身份不匹配（含 `NoAuthorized`/`NotAuthorized`/`Unauthorized` 与 detail 中的 not authorized/denied）→ `Denied`，保留原始 D-Bus 错误名/detail 并附带桌面文件提示；方法调用超时（`NoReply`/`TimedOut`/`Timeout` 或 IO `TimedOut`）→ `CaptureTimeout`（`ScreenShot2` 调用标记 `KWin ScreenShot2` 阶段）；数据不一致 → `InvalidFrame`。
- 锁屏检查：KWin 6.7.4 锁屏时 `ScreenShot2.CaptureScreen` 仍成功返回全黑帧而非错误；采集前通过会话总线 `org.freedesktop.ScreenSaver.GetActive` 检查（500ms 超时），锁定时返回 `CaptureError::SessionLocked`（“屏幕已锁定，解锁后才能采集”），查询不可用时记录一次诊断并继续，避免影响正常采集。

## 桌面身份与就绪检查

- 受限接口需要已安装的 `snapflow.desktop` 包含 `X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2`。
- `desktop::check_desktop_identity()` 按 XDG 数据目录顺序查找桌面文件，检查受限接口声明以及 `Exec` 首个参数是否为绝对路径并匹配当前可执行文件（支持引号与反斜杠转义；KWin 不解析 `PATH` 中的裸命令；仅解析 `[Desktop Entry]` 段，忽略 `[Desktop Action ...]` 中的 `Exec`）。
- KDE Wayland 下身份不满足时 `Readiness` 返回 `NeedsSetup(DesktopIntegration)`，控制台/提示引导运行 `tools/package/linux-install-user.sh --bin <snapflow 路径>`。
- AppImage 的真实进程路径通常位于 `/tmp/.mount_*`，与桌面文件 `Exec` 不一致时同样显示需要桌面集成；若真实环境仍被 KWin 拒绝，错误分类为 `Denied` 并提示安装 `.deb` 或用户级桌面集成，不假定“安装桌面文件即可用”。

## 覆盖层

- `KdeOverlayPlatform` 实现 `SlintOverlayPlatform`，复用 `SlintOverlayHost` 与固定标题 `SnapFlow Overlay` 的 `ui/overlay.slint`。
- KDE 覆盖层声明 `uses_custom_cursor() == false`，只显示合成器提供的十字光标；其他需要隐藏系统光标的平台（如 macOS）继续使用 Slint 自绘十字，避免 Wayland 下系统光标与滞后一帧的自绘光标同时出现。
- `configure_geometry` 只设置逻辑尺寸（Wayland 上 `set_outer_position` 无效）。
- 由于 Wayland 上 Slint 隐藏窗口会销毁底层 xdg-toplevel，KDE 平台声明每次呈现重建窗口组件；隐藏并释放旧组件后，下一次呈现创建全新的 `Overlay` 与 winit 窗口。若呈现过程中激活/焦点观察失败，`fail_presentation` 隐藏窗口并标记 `needs_recreate`，下一次呈现同样重建组件，避免复用已销毁的顶层窗口。
- `prepare_present` 在覆盖窗口映射前查询并记录当前活动窗口 `internalId`，避免新窗口映射后 `workspace.activeWindow` 已变成覆盖层自身而丢失“触发前活动窗口”；随后延迟 50ms（`Timer::single_shot`）再进入激活步骤，让 winit 在事件循环中创建/映射新窗口。
- `activate_window` 通过宿主 `Timer::single_shot` 异步重试（每次 25ms），不阻塞 Slint/winit 事件循环：
  1. 通过 `WinitWindowAccessor::with_winit_window()` 在 winit 可用 monitor 中按输出名称匹配目标显示器，调用 `set_fullscreen(Some(Fullscreen::Borderless(Some(monitor))))`；窗口对象尚未创建时返回待重试，600ms 后报错；名称暂不可用时降级为无指定 monitor 并记录，由 KWin 脚本校正。
  2. 执行 KWin 脚本，用 PID + `resourceClass == snapflow` + 固定标题精确匹配自身覆盖窗口，设置目标输出逻辑几何（优先 KWin 输出几何，否则用 `xdg-output` 几何）、`fullScreen`、`keepAbove`、跳过任务栏/切换器，并设置 `workspace.activeWindow`；窗口映射有延迟时每次事件循环重试一次“未找到”，1.5 秒后报错。
  3. 脚本返回是否已激活以及触发前活动窗口的 `internalId`（若映射前查询失败则作为兜底）；失败通过 `OverlayEvent::Failed` 上报，不报告 `Presented`。
- 失焦观察使用 winit Wayland 的 `WindowEvent::Focused`；只有覆盖层获得过一次焦点（激活脚本确认或 winit `Focused(true)` / `has_focus()`）后，`Focused(false)` 才报告一次 `FocusLost`。
- `DismissFocus::RestorePrevious` 在关闭时通过 KWin 脚本把焦点还给记录的先前活动窗口（窗口已关闭则忽略）；`KeepCurrent` 不主动改焦点。随后清理 SnapFlow 覆盖窗口的 `keepAbove`/跳过任务栏/切换器状态；所有脚本执行完即卸载，不残留全局规则。
- 关闭/取消/失败后，由 App 现有的 `HiddenWindowTracker` 按业务状态延迟恢复此前可见的普通窗口；再次触发在覆盖层/采集进行期间被忽略，不创建第二个覆盖层。
- 常驻模式在事件循环真正启动后通过 `Timer::single_shot` 重新排空一次 `WakeHandle`，避免初始化阶段被合并的唤醒丢失，导致后续托盘、实例命令或热键事件滞留。
- KDE 状态 HUD 使用 Slint `StatusHud`（标题 `SnapFlow Status`）并显示在目标输出底部居中，不采用系统通知；显示前记录当前活动窗口，映射后由 KWin 脚本设置 `onScreenDisplay`/置顶/跳过任务栏与切换器并归还焦点，隐藏时销毁窗口。开始新一轮采集前会等待 KWin 确认自身窗口不可见，避免 HUD 进入截图。非 KDE Linux 会话仍保留桌面通知回退实现。

## 自身窗口隐藏与普通窗口激活

- Wayland 上 winit `set_visible(false)` 本身无操作；Slint 在 Wayland 上隐藏窗口会销毁底层 xdg-toplevel。`prepare_hide_own_windows` 在隐藏前通过 KWin 脚本对 SnapFlow 自己的可见窗口设置 `skipsCloseAnimation = true`，避免关闭动画在紧接着的 ScreenShot2 帧中留下残影；该属性随窗口销毁，不写全局配置。
- 隐藏自身窗口后，App 不立即阻塞查询，而是通过 10ms 事件循环 Timer 让 winit 完成 Wayland 销毁/提交，再调用 `sync_hidden_windows`。
- `kde_sync_hidden_windows` 通过 KWin 脚本检查 `workspace.stackingOrder` 中是否还存在不可忽略的 SnapFlow 自身窗口（`visibleCount == 0`）；屏障最多等待约 600ms，确认后返回已同步，超时或查询失败返回 `Ok(false)`、保持窗口隐藏到覆盖层会话结束并记录诊断。
- `kde_activate_window` 通过 KWin 桥按 PID + app_id + 固定角色标题激活 SnapFlow 自己的控制台/结果/翻译/对话框窗口；标题取不到或脚本失败时记录诊断并降级为 winit `focus_window()`，不阻断结果展示。
- 控制台/权限/翻译窗口的自定义标题栏使用 Slint `WindowMoveArea`，仅在拖动超过阈值后触发 winit `start_window_move`；不在 `TouchArea` 的按下回调里直接调用 `drag_window()`，避免合成器接管移动后 Slint 保留鼠标捕获、光标卡在 move 且整窗只能拖动而按钮无法点击。控制台从隐藏恢复并收到 `WindowPresented(Console)` 后会通过 KWin 重新聚焦。

## 热键门户

- KDE Wayland 使用 `org.freedesktop.portal.GlobalShortcuts`；连接建立后先调用一次 `org.freedesktop.host.portal.Registry.Register("snapflow")`（旧版门户没有该接口或已有 app id 时忽略错误），解决从终端启动时 `CreateSession` 报 `An app id is required` 的问题。
- `ListShortcuts` 返回持久化绑定时先报告有效绑定；KDE 上仍调用 `BindShortcuts` 重新激活 KGlobalAccel 动作（配置未变化时门户立即确认而不重复弹窗），其他门户已有持久化绑定时不主动重绑，避免重复弹窗。在 SnapFlow 控制台点击“在系统设置中配置”调用 `ConfigureShortcuts` 打开 KDE 快捷键设置界面。
- 门户持久保存的绑定优先于 `config.toml` 中的 `preferred_trigger`；修改 `config.toml` 后重启不会覆盖门户里已保存的快捷键，应通过控制台按钮在系统设置中改键。

## 已知限制与待验证项

- 多显示器、不同输出混合缩放、热插拔与负坐标布局尚未在真实多屏设备上验证（本机只有单输出）。
- AppImage 受限接口授权尚未验证；终端直接调用在 KWin 6.7.4 上即使缺少 `.desktop`/`Exec` 不匹配也成功，但就绪检查仍要求桌面身份，且不能假定 AppImage 打包后同样被允许。
- `skipsCloseAnimation` 属性在 KWin 6.7.4 上验证有效；其他 Plasma 6.x 版本需复验（脚本对不存在/不可写属性会跳过并仍执行隐藏屏障，但关闭动画可能使自身窗口残影进入极短时间内的截屏）。
- 覆盖层每次呈现使用 xdg-toplevel 并在 KDE 平台额外等待 50ms 事件循环以创建/映射新窗口；目标版本上尚未做低端 GPU 的逐帧动画/首帧采集，当前实测延迟见上表；只有真实设备显示不达标时才评估 layer-shell 或自定义渲染器。
- 无驻留实例时，一次性剪贴板属主进程在剪贴板被其他应用替换后会释放旧内容源并让新内容可读，但进程本身会驻留到 600s 超时退出；常驻模式不存在该问题。
- GlobalShortcuts 的 host app id 注册依赖 xdg-desktop-portal 的 `org.freedesktop.host.portal.Registry`；较旧门户从终端启动且无 app id 时可能回退到 External 模式（桌面/自启动上下文有 app id 时正常）。
- 当前不支持 HDR/10 位/浮点输出；检测到这类 `QImage::Format` 时明确拒绝。
- 没有全局 `primary` 显示器语义；`DisplayInfo.primary` 在 KDE 后端恒为 `false`。
- 托盘菜单已通过 DBusMenu 协议逐项触发验证；Plasma 面板上的实际鼠标点击弹出菜单仍未人工确认。
- 挂起/恢复（`30-lock-resume.sh --include-suspend`）未在真实挂起场景执行；锁屏/解锁已在本机验证。
- 多显示器/热插拔验证脚本 `20-hotplug.sh` 需要至少两个输出和人工插拔，本机单输出未执行。
- GNOME/Hyprland 的 GlobalShortcuts 重启时是否复用持久化绑定且不弹窗尚未真机验证；当前策略仅在无持久化绑定时自动 `BindShortcuts`，并保留 KDE 的启动重绑行为。

## 验证脚本

`tools/verify/plasma-wayland/` 提供可重复的真机验证脚本与说明（见该目录 `README.md`）。脚本使用真实桌面会话、uinput 输入、KWin 窗口探针和 D-Bus 探针，不进入 release 包；产物写入该目录下被忽略的 `artifacts/`。

- `10-display-mapping.sh`：输出枚举、逐输出采集、无效显示名、光标输出选择、覆盖层几何、分数缩放下的 OCR 选区映射（本机 2560×1440 / 1.0 通过）。
- `40-tray.sh`：SNI 属性、DBusMenu 菜单项、暂停/恢复热键、覆盖层期间动作、退出清理（本机通过）。
- `50-hud.sh`：成功、未识别到文字、采集失败三类底部居中状态 HUD、焦点不抢占、成功 HUD 持续约 3 秒且开始新采集前已隐藏（本机通过）。
- `60-kwin-compat.sh`：控制台遮挡 fixture 后截图 OCR，检测关闭动画残影与 `prepare_hide` 诊断（本机 5 次迭代通过）。
- `90-regression.sh`：真实热键触发、OCR 到剪贴板、翻译窗口、延迟日志收集（本机通过）。
- `30-lock-resume.sh`：交互式锁屏/解锁验证；支持从 SSH/远程 shell 通过 logind 定位图形 Wayland 会话。本机真实会话通过（11 pass，2 skip：OCR pending、未执行挂起）。
- `20-hotplug.sh` 为交互式多输出脚本，需要至少两个输出和人工插拔，本机单输出按环境返回 SKIP。

## 真机冒烟步骤（复验用）

1. `cargo build` 后运行 `tools/package/linux-install-user.sh --bin <snapflow 路径>`，确认 `desktop-file-validate` 通过且桌面文件中包含受限接口声明。
2. 运行：
   ```text
   snapflow capture-frame --list
   snapflow capture-frame --display <id或输出名> --output /tmp/frame.png --json
   ```
   核对每个输出的名称、逻辑几何、已知物理尺寸（未知时显示“待采集确定”）、缩放、光标输出，以及 PNG 尺寸/通道/无光标。
3. 分别对每个输出采集；插拔显示器或切换光标输出后重新触发，确认目标选择正确且 `DisplayId` 稳定。
4. 启动 `snapflow run`，验证覆盖层出现在光标所在输出、拖拽/方向键/Shift+方向键/Enter/Esc、Esc 与失焦不提交 OCR；覆盖层显示时重复触发不应产生第二个覆盖层。
5. 在控制台/翻译窗口可见时再次截图，确认自身窗口不进入覆盖层帧，覆盖层关闭后按业务状态恢复。
6. 在 125%/150% 分数缩放与多显示器不同缩放下核对选区和 OCR 文本位置。
7. 在控制台“在系统设置中配置”验证 GlobalShortcuts 改键与重启恢复，检查剪贴板属主生命周期，并记录触发→覆盖可见、确认→剪贴板文本的 p50/p95（配合 `SNAPFLOW_DIAG=1`）。
