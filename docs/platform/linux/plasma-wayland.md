# KDE Plasma Wayland 平台实现

本文件描述 SnapFlow 在 KDE Plasma 6 Wayland 会话下的采集、覆盖层、窗口辅助与就绪检查实现，以及真机验证时需要填写的记录。

## 范围与基线

- 目标基线：Plasma 6.x / KWin 6.x / xdg-desktop-portal-kde（具体验证版本见下方记录表）。
- 不包含 Plasma 5；不实现 layer-shell 或自定义渲染器，首版覆盖层使用 Slint + winit 的 xdg-toplevel。
- 采集只使用 `org.kde.KWin.ScreenShot2` 原始帧，不使用 spectacle，不使用门户 Screenshot/ScreenCast，不写 PNG 中间文件。
- 当前代码实现不依赖 `primary` 显示器概念；目标显示器按输出名称/光标所在输出解析。

### 真机验证记录

> 当前开发环境没有真实 Plasma 6 Wayland 会话，以下项目尚未执行，不能视为已通过验收；在真实设备上完成后填写结果并更新本节。

| 项目 | 状态 |
|---|---|
| Plasma / KWin / xdg-desktop-portal-kde 版本 | 待验证 |
| `capture-frame --list` 输出名称/逻辑几何/已知物理尺寸/缩放 | 待验证 |
| 开发二进制与 `snapflow.desktop` 桌面身份下 `ScreenShot2` | 待验证 |
| AppImage 受限接口授权 | 待验证（见已知限制） |
| 多显示器与 125%/150% 分数缩放 | 待验证 |
| xdg-toplevel 全屏/焦点/动画实测 | 待验证 |
| GlobalShortcuts 门户绑定、改键、重启恢复 | 待验证 |
| 剪贴板属主生命周期 | 待验证 |
| 触发→覆盖可见、确认→剪贴板 p50/p95 | 待验证 |

## 模块结构

```text
src/platform/linux/
  session.rs              # 纯环境变量会话识别（已有）
  readiness.rs            # KDE 桌面身份就绪检查
  overlay.rs              # Slint xdg-toplevel 的 KDE 平台适配器
  window.rs               # 窗口激活/隐藏屏障注册与降级
  kwin/
    bridge.rs             # 独占会话总线连接的串行脚本桥线程
    script.rs             # JS 模板、转义、回调 JSON 解析
    screenshot.rs         # ScreenShot2 D-Bus 调用与元数据解析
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
- `prepare_app` 在 KDE + Wayland 下注册 KWin 普通窗口激活器和隐藏同步屏障。

## KWin 脚本桥

- 每个进程一个桥线程（`KWinBridge::shared()`，通过弱引用复用）；桥线程独占一个阻塞 zbus 会话连接并导出回调对象。
- 回调总线名：`org.snapflow.kwin.p<pid>`；回调路径 `/org/snapflow/KWinBridge`，接口 `org.snapflow.KWinCallback`。
- 每次查询生成带唯一 tag 的临时 JS 文件，放在 `$XDG_RUNTIME_DIR/snapflow-kwin-p<pid>-<seq>/`（目录 `0700`，脚本 `0600`，无 `XDG_RUNTIME_DIR` 时退回系统临时目录的私有目录）。
- 脚本通过 `loadScript` 加载、`Script<id>.run()` 执行，再以 `callDBus` 回传 `{ok, result|error}`；收到回调或超时后 `unloadScript` 并删除文件。
- `loadScript` 返回 `-1` 时先按插件名 `unloadScript` 再重试一次；仍失败返回明确错误。
- 请求超时后迟到的回调按 tag 丢弃；脚本默认超时为 5 秒（覆盖层自身命令使用更短的 1 秒超时）。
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
- 错误分类：D-Bus 服务/对象不存在 → `Unavailable`；受限接口拒绝或身份不匹配 → `Denied`（提示安装桌面文件/身份匹配/会话策略）；脚本或管道超时 → `CaptureTimeout`；数据不一致 → `InvalidFrame`。

## 桌面身份与就绪检查

- 受限接口需要已安装的 `snapflow.desktop` 包含 `X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2`。
- `desktop::check_desktop_identity()` 按 XDG 数据目录顺序查找桌面文件，检查受限接口声明以及 `Exec` 首个参数是否匹配当前可执行文件（支持引号与反斜杠转义）。
- KDE Wayland 下身份不满足时 `Readiness` 返回 `NeedsSetup(DesktopIntegration)`，控制台/提示引导运行 `tools/package/linux-install-user.sh --bin <snapflow 路径>`。
- AppImage 的真实进程路径通常位于 `/tmp/.mount_*`，与桌面文件 `Exec` 不一致时同样显示需要桌面集成；若真实环境仍被 KWin 拒绝，错误分类为 `Denied` 并提示安装 `.deb` 或用户级桌面集成，不假定“安装桌面文件即可用”。

## 覆盖层

- `KdeOverlayPlatform` 实现 `SlintOverlayPlatform`，复用 `SlintOverlayHost` 与固定标题 `SnapFlow Overlay` 的 `ui/overlay.slint`。
- `configure_geometry` 只设置逻辑尺寸（Wayland 上 `set_outer_position` 无效）。
- `activate_window`：
  1. 通过 `WinitWindowAccessor::with_winit_window()` 在 winit 可用 monitor 中按输出名称匹配目标显示器，调用 `set_fullscreen(Some(Fullscreen::Borderless(Some(monitor))))`；名称暂不可用时降级为无指定 monitor 并记录，由 KWin 脚本校正。
  2. 执行 KWin 脚本，用 PID + `resourceClass == snapflow` + 固定标题精确匹配自身覆盖窗口，设置目标输出逻辑几何（优先 KWin 输出几何，否则用 `xdg-output` 几何）、`fullScreen`、`keepAbove`、跳过任务栏/切换器，并设置 `workspace.activeWindow`；窗口映射有延迟时在 1.5 秒内重试“未找到”。
  3. 脚本返回是否已激活以及触发前活动窗口的 `internalId`；失败通过 `OverlayEvent::Failed` 上报，不报告 `Presented`。
- 失焦观察使用 winit Wayland 的 `WindowEvent::Focused`；只有覆盖层获得过一次焦点（激活脚本确认或 winit `Focused(true)`）后，`Focused(false)` 才报告一次 `FocusLost`。
- `DismissFocus::RestorePrevious` 在关闭时通过 KWin 脚本把焦点还给记录的先前活动窗口（窗口已关闭则忽略）；`KeepCurrent` 不主动改焦点。随后清理 SnapFlow 覆盖窗口的 `keepAbove`/跳过任务栏/切换器状态；所有脚本执行完即卸载，不残留全局规则。
- 关闭/取消/失败后，由 App 现有的 `HiddenWindowTracker` 按业务状态延迟恢复此前可见的普通窗口。

## 自身窗口隐藏与普通窗口激活

- Wayland 上 winit `set_visible(false)` 本身无操作；Slint 在 Wayland 上隐藏窗口会销毁底层 xdg-toplevel。`kde_sync_hidden_windows` 在提交采集前通过 KWin 脚本检查 `workspace.stackingOrder` 中是否还存在不可忽略的 SnapFlow 自身窗口（`visibleCount == 0`）。
- 屏障最多等待约 600ms；确认后返回已同步，超时或查询失败返回 `Ok(false)`，保持窗口隐藏到覆盖层会话结束，不阻塞采集也不伪造确认。
- `kde_activate_window` 通过 KWin 桥按 PID + app_id + 固定角色标题激活 SnapFlow 自己的控制台/结果/翻译/对话框窗口；标题取不到或脚本失败时记录诊断并降级为 winit `focus_window()`，不阻断结果展示。

## 已知限制与待验证项

- AppImage 受限接口授权尚未在真实 Plasma 上验证；若 KWin 拒绝，按 `Denied` 错误提示改用 `.deb` 或用户级安装。
- xdg-toplevel 在目标 Plasma 版本上的全屏动画、焦点抢占和延迟尚未实测；只有真实设备实测不达标并记录证据后，才单独评估层壳或自定义渲染器替代方案。
- GlobalShortcuts 门户行为依赖 Plasma 与 xdg-desktop-portal-kde 版本；先用现有门户实现验证首次确认、改键和重启恢复，确认缺口后再评估 KGlobalAccel 备选后端（当前未实现）。
- 剪贴板属主和通知/托盘/自启动使用共享 Linux 服务，尚待在 Plasma 6 会话完成文档中的生命周期验证。
- 当前不支持 HDR/10 位/浮点输出；检测到这类 `QImage::Format` 时明确拒绝。
- 没有全局 `primary` 显示器语义；`DisplayInfo.primary` 在 KDE 后端恒为 `false`。

## 必填真机冒烟步骤

1. `cargo build` 后运行 `tools/package/linux-install-user.sh --bin <snapflow 路径>`，确认 `desktop-file-validate` 通过且桌面文件中包含受限接口声明。
2. 运行：
   ```text
   snapflow capture-frame --list
   snapflow capture-frame --display <id或输出名> --output /tmp/frame.png --json
   ```
   核对每个输出的名称、逻辑几何、已知物理尺寸（未知时显示“待采集确定”）、缩放、光标输出，以及 PNG 尺寸/通道/无光标。
3. 分别对每个输出采集；插拔显示器或切换光标输出后重新触发，确认目标选择正确且 `DisplayId` 稳定。
4. 启动 `snapflow run`，验证覆盖层出现在光标所在输出、拖拽/方向键/Shift+方向键/Enter/Esc、Esc 与失焦不提交 OCR、再次触发丢弃旧会话。
5. 在结果窗/控制台可见时再次截图，确认自身窗口不出现在新帧中，覆盖层关闭后按业务状态恢复。
6. 在 125%/150% 分数缩放与多显示器不同缩放下核对选区和 OCR 文本位置。
7. 验证 GlobalShortcuts 改键与重启恢复、剪贴板属主生命周期，并记录触发→覆盖可见、确认→剪贴板文本的 p50/p95（配合 `SNAPFLOW_DIAG=1`）。
