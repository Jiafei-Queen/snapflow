# SnapFlow 架构设计

## 1. 定位与范围

SnapFlow 是桌面截图工具，在完成框选后提供 OCR 与翻译，并允许用户用 Lua 脚本调整处理流程。OCR 始终在本机完成；翻译默认使用本地模型，也可以显式配置为调用 OpenAI 兼容的远程接口。

支持平台：

| 平台 | 最低版本 | 屏幕采集 | 推理后端 | 分发形式 |
|------|----------|----------|----------|----------|
| macOS | 14.0 | ScreenCaptureKit（SCScreenshotManager） | CoreML / CPU | 签名并公证的 .app、dmg |
| Linux Wayland | KWin（首发）；其他合成器后续评估 | KWin 脚本 + ScreenShot2 | CPU / WebGPU | `.deb`（当前）；RPM、Arch 包（后续） |
| Linux X11 | 当前主流发行版 | XShm | CPU / WebGPU | `.deb`（当前）；RPM、Arch 包（后续） |
| Windows | 10 2004 | GDI BitBlt（后续可升级 WGC） | CPU / WebGPU（x64 安装包） | Inno Setup、单文件便携版 |

实施顺序为 macOS → KWin Wayland → Linux X11 → Windows。

Linux 当前仅提供 `.deb`；RPM 与 Arch 的 `.pkg.tar.zst` 是后续支持目标，尚未实现。AppImage 暂不计划支持。

设计优先级依次为：

1. 框选与截图本身的响应速度；
2. 端到端延迟（截图到看到文字/译文）；
3. 空闲时的资源占用；
4. 默认离线可用，远程能力需用户主动开启。

不在 MVP 范围内：版面分析、文档结构化、跨显示器框选、其他 Wayland 合成器、Linux/macOS/Windows 之外的平台、云端 OCR。

## 2. 总体结构

SnapFlow 是单一 Rust 进程。早期设计中的 Python AI 进程已被移除，OCR 与翻译通过 ONNX Runtime 的 Rust 绑定（`ort`）在主进程内执行。这一决定取消了跨进程 IPC、`/dev/shm` 共享内存、AI 进程守护三部分设计：模型输入由进程内的图像缓冲区填充，输出直接返回给调度层。

代价是模型权重与运行时都计入主进程内存，且推理故障会影响整个应用。后文的内存预算和错误隔离据此调整。

模块划分：

| 模块 | 职责 |
|------|------|
| `app` | 进程生命周期、配置加载、日志、单实例 |
| `platform` | 采集、窗口、快捷键、路径、权限的平台实现 |
| `capture` | 按需采集光标所在显示器的冻结帧，提供子区域视图与格式换算 |
| `overlay` | Slint 框选视图、纯 Rust 交互状态机与会话生命周期 |
| `pipeline` | 阶段编排、取消、缓存、结果分发 |
| `ocr` | 预处理、文本检测、方向分类（可选）、识别、后处理 |
| `translate` | 本地 ONNX 后端与远程提供商、文本切分与拼接 |
| `script` | Lua 沙箱与钩子调用 |
| `model` | 模型定位、校验、加载与卸载 |
| `store` | 历史记录与缓存持久化 |
| `output` | 剪贴板、结果窗口、文件导出 |

进程内结构：

```mermaid
flowchart TB
    subgraph UI["主线程"]
        Slint["Slint 事件循环<br/>设置窗口 / 框选窗口 / 结果窗口"]
    end

    subgraph Sched["调度"]
        Pipeline["Pipeline<br/>阶段编排 / 取消 / 缓存 / 后端路由"]
        Script["Lua 沙箱"]
        Output["输出<br/>剪贴板 / 历史 / 导出"]
    end

    subgraph CaptureThread["采集线程"]
        Cap["platform::capture"]
    end

    subgraph InferThreads["推理线程"]
        Ocr["OCR 会话（ort）"]
        LocalTrans["本地翻译会话（ort）"]
        RemoteTrans["远程翻译客户端"]
    end

    Platform["平台层<br/>macOS / Linux / Windows"] --> Cap
    Cap -->|"冻结帧（Arc<Frame>）"| Slint
    Slint -->|"选区 + 冻结帧"| Pipeline
    Pipeline --> Ocr
    Pipeline --> LocalTrans
    Pipeline --> RemoteTrans
    Ocr --> Pipeline
    LocalTrans --> Pipeline
    RemoteTrans --> Pipeline
    Pipeline --> Script
    Script --> Output
    Output --> Slint
    Output --> Store[("SQLite<br/>历史与缓存")]
    Platform -.->|"窗口 / 快捷键 / 权限"| Slint
```

## 3. 平台支持

平台差异集中在 `platform` 模块，其余模块只依赖抽象接口，不直接调用系统 API。

### 3.1 屏幕采集

采集采用**按需冻结快照**：每次触发只采集光标所在显示器的一帧，交给覆盖窗口与后续裁剪，不把持续视频流作为模块契约。系统设备、显示器列表、权限状态与 KWin / 门户接口配置可以在后端缓存，但采集流不常驻。

不采用常驻采集流的原因：

- macOS、KDE Wayland 等在共享屏幕期间会显示系统录制指示，常驻流会让截图工具在空闲时也亮着录制状态；
- 常驻流会把自身的覆盖窗口、结果窗口录进后续帧，需要额外的暂停或排除逻辑；
- 空闲时没有持续的显存、内存与唤醒开销。

代价是每次触发的冷启动延迟，按平台实测并记录（见第 13 节）；只有实测证明不可接受时，才在采集层内部预热设备或采集流，不改变上层契约。

```rust
trait CaptureBackend: Send {
    fn displays(&mut self) -> Result<Vec<DisplayInfo>, CaptureError>;
    fn cursor_position(&mut self) -> Result<LogicalPoint, CaptureError>;
    fn capture(&mut self, display: DisplayId) -> Result<Frame, CaptureError>;
}

struct DisplayInfo {
    id: DisplayId,
    /// 全局逻辑坐标，用于找到目标显示器与定位覆盖窗口。
    logical_bounds: LogicalRect,
    /// 该显示器实际采集到的像素尺寸。
    pixel_size: (u32, u32),
    scale: f32,
    primary: bool,
}

struct Frame {
    display: DisplayId,
    width: u32,
    height: u32,
    stride: usize,
    /// 当前固定为 BGRA8。
    format: PixelFormat,
    data: Box<[u8]>,
    captured_at: Instant,
}
```

- 一次触发只面向**光标所在显示器**；选区和 OCR 都只属于这一块显示器，不支持跨显示器框选。
- `Frame` 以 `Arc<Frame>` 共享给覆盖窗口与 OCR 线程。确认选区后直接从冻结帧取子视图（`Frame::view(PixelRect) -> ImageRef`，起始偏移加原始 stride，零拷贝），不重新截图；现有 `ImageRef` 已能表示带 stride 的子区域。
- 采集帧不包含光标；光标由系统绘制在覆盖窗口上。
- HDR / 10-bit 屏幕在 MVP 只请求并接受 SDR BGRA8；无法得到该格式时返回明确错误，不做静默颜色转换。
- 本应用自己的译画面板、权限窗与 HUD 排除在后续采集之外（Windows 使用 `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`，覆盖窗口在发起下一次采集前已经关闭）；控制台在截屏期间不隐藏也不排除出截图，保持所见即所得并允许直接截取控制台内容。

平台实现：

- **macOS（最低 14.0，首先实现）**：使用 ScreenCaptureKit 的 `SCScreenshotManager` 按需取单帧（`objc2` 绑定，不实现 `SCStream` 兜底）。CoreGraphics 枚举显示器并判断光标所在显示器。启动时用 `CGPreflightScreenCaptureAccess` 检查权限；首次申请前在 UI 中说明原因，再调用 `CGRequestScreenCaptureAccess`，授权后可能需重启应用，被拒时给出系统设置入口。macOS 15+ 对直接使用 ScreenCaptureKit 而不经过系统选择器的应用还会显示一次系统确认并周期性重新确认；该提示无法通过 `CGPreflightScreenCaptureAccess` 预知或从应用侧关闭。未打包的 CLI 从终端运行时，TCC 身份属于宿主终端，提示也显示终端名称；正式分发需使用带自身 bundle ID 的 `.app`。
- **Linux Wayland（KWin 优先）**：不使用门户选择器。通过 `org.kde.kwin.Scripting` 加载一次性 KWin 脚本，读取 `workspace.cursorPos`、`workspace.screenAt(pos)` 与 `workspace.screens` 的 `name` / `geometry` / `devicePixelRatio`，用 `callDBus` 回调本进程导出的对象返回结果，然后卸载脚本；脚本加载设超时并清理临时文件。随后调用 `org.kde.KWin.ScreenShot2.CaptureScreen(output_name, options, pipe)` 抓取该输出，选项含 `include-cursor: false`、`native-resolution: true`；从管道并发读取原始像素，按返回的 QImage 格式转换为 BGRA8。桌面包的 `.desktop` 必须声明 `X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2`；接口被拒或不可用时报告可操作错误，不回退门户选择器。其他 Wayland 合成器后续单独评估（届时走 ScreenCast 门户 + PipeWire，并持久化单次有效的 `restore_token`）。
- **Linux X11**：XShm 抓取目标显示器矩形，XRandR 枚举输出，`QueryPointer` 判断光标所在显示器；XShm 不可用时退回 `XGetImage`。采集线程使用独立的 X 连接，不跨线程共享。
- **Windows（最低 10 2004）**：首版用 GDI `BitBlt(SRCCOPY | CAPTUREBLT)` 抓取目标显示器物理矩形到 top-down 32bpp DIB，直接产出 BGRA8（alpha 强制 `0xFF`），不包含光标；GDI 返回 SDR 8-bit 合成画面，HDR、受保护内容与独占全屏不在首版范围，后续可替换为 Windows.Graphics.Capture 后端。Win32 枚举显示器并查询光标所在显示器，声明 per-monitor DPI aware V2；混合 DPI 下按光标所在显示器的 `scale` 换算逻辑坐标。自身窗口用 `WDA_EXCLUDEFROMCAPTURE` 排除出截图，失败回退 `WDA_MONITOR`。细节见 `docs/platform/windows/design.md`。

采集线程独占后端，主线程只收发请求与结果。Wayland 的 D-Bus 等异步调用限制在采集线程或对应平台后端内部，不把异步运行时扩散到调度层。

像素格式统一为内部约定 **BGRA8**（逐行给出 `stride`，不保证紧凑）。选 BGRA8 而不是 RGBA8 的原因不变：PaddleOCR 系列模型的训练与推理全程按 BGR 组织通道，OCR 预处理可以直接取 B、G、R 并跳过 alpha。Slint 的 CPU 像素缓冲只接受 RGBA，显示用的 swizzle 在工作线程完成并单独传入（见 3.2）。

### 3.2 覆盖窗口

Slint 在三平台都有窗口后端，框选窗口使用无边框全屏窗口。采用冻结帧方案：把光标所在显示器的冻结帧铺满覆盖窗口，用户在这个静态图像上框选，窗口本身不需要透明。与“透明窗口加实时桌面”相比，冻结帧不受合成器透明/层级能力限制，行为一致，也为后续标注留下基础；代价是显示期间多一份全屏纹理。

模块分工：

- `overlay` 的控制器是纯 Rust 状态机（`Idle → Dragging → Selected`），处理指针、键盘与失焦事件；几何量全部是显示器本地物理像素整数，输出 `Selection { display, rect }`。拖拽方向反转、边界钳制、最小 1 像素、方向键微调（1 物理像素，Shift+方向键 10）、焦点丢失和配置变化取消都在这里完成并有单元测试。
- Slint 只做视图与输入转发：全屏 `Image` 显示冻结帧，选区外由四块半透明遮罩覆盖，再加边框、尺寸标签与后续把手；回调只把事件交给控制器，界面由 `ViewModel` 驱动，不在 `.slint` 中写状态逻辑。
- 坐标换算：Slint 指针坐标是窗口内逻辑坐标，按“窗口逻辑尺寸 → 帧像素尺寸”的比例换算并钳制到帧边界。权威状态始终是物理像素整数，绘制时再换算回逻辑坐标，避免高 DPI / 分数缩放下的取整漂移。逻辑与物理坐标换算统一封装在 `platform::geometry`。
- Slint 的 `SharedPixelBuffer` 没有 BGRA 格式：显示前在工作线程把冻结帧 swizzle 成 RGBA，拷进 `SharedPixelBuffer<Rgba8Pixel>`，主线程只调用 `Image::from_rgba8`；原始 BGRA `Frame` 继续留给 OCR 与导出。不要在 Slint 主线程转换 4K/5K 图。

交互与平台要点：

- 支持拖拽、键盘微调、像素尺寸提示、Esc 取消、Enter 确认；确认后立即隐藏覆盖窗口，再从冻结帧取子视图交给 pipeline。覆盖窗口显示期间再次触发时，关闭旧窗口、递增请求代号并重新采集。
- 渲染后端使用 Slint 的 winit 后端。macOS 与 Linux 使用 GPU 渲染器（FemtoVG）；Windows 改用软件渲染器，避免 FemtoVG/OpenGL 全屏覆盖层在部分物理 GPU/驱动上重绘或隐藏时闪黑。Wayland layer-shell 外壳仍将软件渲染作为备选路径评估。
- macOS：通过 Slint 的 winit 事件循环 builder 在启动时固定 `Accessory` 策略、禁止自动激活，避免 winit 把未打包进程改回 `Regular` 并抢占前台。`raw-window-handle-06` 取得 `NSWindow` 前，由首次呈现入口拦截 winit 的 `makeKeyAndOrderFront:`，在窗口真正上屏前完成无边框、层级、`canJoinAllSpaces`、`fullScreenAuxiliary` 与目标显示器 frame 配置，再交给 AppKit 显示；不要等 `show()` 后再改属性，否则从其他全屏空间触发会先播放切屏动画。覆盖窗口显示时隐藏系统光标并绘制自绘十字光标（指针位置由 Slint 指针事件更新），隐藏时恢复系统光标。权限卡保持浮动层级但支持拖动（顶部拖动区 + 原生窗口拖动）；HUD 使用 `orderFrontRegardless`、穿透点击、跨所有应用与全屏空间，不激活应用。失焦取消只在窗口真正成为过 key window 后生效，避免呈现阶段的激活过渡被误判为用户切换应用。
- Windows：声明 per-monitor DPI aware，窗口几何按目标显示器的 `scale` 换算成物理像素后设置；覆盖窗口呈现在下一轮事件循环完成，用 `SetWindowPos(HWND_TOPMOST)` 置顶、精确对齐显示器物理矩形并加 `WS_EX_TOOLWINDOW` 移出任务栏/Alt-Tab。焦点用 `AttachThreadInput` + `SetForegroundWindow` 取得，失焦由 `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` 观察；覆盖窗口显示期间不全局隐藏系统光标，禁用 Slint 自绘十字并只保留系统 `crosshair` 光标。HUD 不抢焦点且点击穿透。Windows 的 Slint 后端不使用 OpenGL：FemtoVG 全屏覆盖窗口在部分物理 GPU/驱动上重绘或隐藏时会短暂闪黑，统一改用软件渲染器经 GDI 表面呈现。
- Linux Wayland（KWin）：winit/Slint 后端不支持 layer-shell。先验证无边框全屏 toplevel 在 KWin 多显示器下能稳定落在目标输出并取得焦点；若不可靠，则用 `smithay-client-toolkit` 创建 `zwlr_layer_shell_v1` 的 `overlay` 层表面，锚定目标输出并设键盘交互 `exclusive`，渲染侧评估用 Slint 软件渲染器把同一份视图/`ViewModel` 画进 `wl_shm` 缓冲。控制器与 `ViewModel` 与平台无关，只有窗口/渲染适配不同。其他合成器后续再评估。
- Linux X11：无边框置顶窗口按显示器逻辑边界排布；必要时使用 override-redirect（Slint/winit 未必暴露，作为已知风险在 X11 阶段验证）。

### 3.3 全局快捷键

macOS 等桌面平台使用 `global-hotkey` 注册全局热键；当前实现提供 `snapflow desktop start` / `snapflow desktop background` 常驻进程，加载用户配置后监听两个动作：OCR 到剪贴板与 OCR 到翻译窗口。键位采用 Vim 记法，配置位于 `$XDG_CONFIG_HOME/snapflow/config.toml`（Windows 为 `%APPDATA%\snapflow\config.toml`）。Wayland 没有通用全局快捷键接口：KWin 上优先验证 KGlobalAccel；其他合成器可选 xdg-desktop-portal 的 GlobalShortcuts（依赖桌面环境实现），或者让用户在桌面设置里绑定一条命令。

单实例机制分平台实现：Linux/macOS 使用 Unix socket（按 `$XDG_RUNTIME_DIR` → `~/.local/run/snapflow` → `/tmp/snapflow-{uid}` 顺序回退），Windows 后续规划使用命名管道。命令行的 `snapflow desktop capture` 把请求转给已运行实例。这个通道只传控制命令，不传图像或推理数据，和前面取消的 AI IPC 不是一回事。

常驻桌面启动遵循**可降级启动**原则：配置文件解析/字段异常、全局热键被占用或门户不可用、采集后端不可用、单实例通道异常、HUD/覆盖层宿主初始化失败或托盘不可用等非 UI 致命问题一律降级启动，先弹出启动提示卡片（`StartupNoticeDialog`），用户确认后打开控制台并在顶部横幅与诊断页给出原因与解决提示。`ManagedHotkeyService` 将内部激活状态拆分为 `Active` / `UserPaused` / `RegistrationFailed`，确保启动热键冲突降级后在设置页改键或恢复热键时能重新向系统注册并自动解除降级态。

当 Slint UI 后端初始化失败、控制台/启动卡片窗口无法展示或主线程发生未捕获 Panic 时，桌面启动入口（无交互式终端、经 GUI 启动器拉起或已脱离独立控制台；`CI` 与 `SNAPFLOW_NO_ERROR_DIALOG=1` 下静默禁用）会按平台写入持久化启动日志 `startup.log`（macOS `~/Library/Logs/SnapFlow/startup.log`，Windows `%LOCALAPPDATA%\SnapFlow\Logs\startup.log`，Linux `$XDG_STATE_HOME/snapflow/startup.log` 或 `~/.local/state/snapflow/startup.log`，不可写时回退系统临时目录，单文件上限 256 KiB，不含任何用户隐私内容），并弹出平台原生错误对话框（Windows `MessageBoxW`、macOS `NSAlert` / `osascript`、Linux `kdialog` → `zenity` → `zbus` 通知 → `notify-send`），已向用户弹窗后以约定退出码 `2`（`EXIT_CODE_REPORTED`）退出。Windows 启动器在观察窗口内捕获到的加载器级早期退出（如缺少随包 DLL）由 `snapflow-gui.exe` 负责写入同一 `startup.log` 并弹窗。

### 3.4 剪贴板与文件路径

剪贴板使用 `arboard`，覆盖三平台；Wayland 下需要保持数据源存活，否则进程退出后内容会失效。

配置文件路径按 `XDG_CONFIG_HOME`（非空时优先）→ Windows `%APPDATA%` → 类 Unix `$HOME/.config` 的顺序解析，落在 `snapflow/config.toml`。启动与致命错误日志按上述平台目录落在 `startup.log`。

## 4. 线程模型

Slint 的事件循环必须运行在主线程，因此所有耗时工作都放在工作线程，通过 `slint::invoke_from_event_loop` 回到 UI 更新。

调度不使用 tokio。这个应用的并发来自少量长任务（截取、检测、识别、翻译），而不是大量并发连接；用 `std::thread` 加 `crossbeam-channel` 更便于控制线程数和优先级，也避免给 GUI 进程引入异步运行时。HTTP 请求使用阻塞客户端（如 `ureq`），放在专用线程中执行。

线程职责：

- 主线程：Slint 事件循环、覆盖窗口会话与界面状态更新；不执行采集、图像转换或推理。
- 采集线程：独占 `CaptureBackend`，按请求判断光标所在显示器并采集冻结帧，结果连同 `Arc<Frame>` 交回主线程。
- OCR 线程：检测、识别（方向分类可选）顺序执行。
- 本地翻译线程：ONNX 推理。
- 远程翻译线程：网络请求。单独成线程，避免一次慢请求阻塞后续的本地翻译。

冻结帧转 RGBA 显示缓冲在工作线程完成，主线程只创建 Slint 图像并刷新视图。

`ort::Session` 本身线程安全，但对同一会话并发调用 `run` 会共享 intra-op 线程池，造成超订；因此在会话层面串行执行，把并行度交给 ORT 的 `intra_threads` 配置。默认 `intra_threads` 取物理核心数的一半，避免与 UI 和合成器争抢 CPU。

取消采用递增的请求代号：pipeline 只接受最新代号的结果，旧结果直接丢弃。已进入 ORT 的推理通过 `RunOptions` 的终止标志尽力中断，不能中断时让其自然结束；HTTP 请求同理，通过超时和丢弃结果处理，不保证立即释放连接。

## 5. 截图与框选流程

```mermaid
sequenceDiagram
    participant U as 用户
    participant UI as 主线程（Slint）
    participant C as 采集线程
    participant P as Pipeline
    participant R as OCR
    participant T as 翻译
    participant X as 输出

    U->>UI: 热键 / CLI 触发
    UI->>C: 请求光标所在显示器的冻结帧
    C->>C: 判断光标显示器并采集一帧
    C-->>UI: DisplayInfo + Arc<Frame>
    UI->>UI: 显示冻结帧覆盖窗口（RGBA 已转换）
    U->>UI: 确认选区
    UI->>P: Selection + Arc<Frame>
    P->>P: 取零拷贝子视图并预处理为张量
    P->>R: 子视图 ImageRef
    R-->>P: 文本块（含坐标与置信度）
    P->>T: 合并后的段落
    T-->>P: 译文
    P->>X: 原文 + 译文
    X-->>U: 结果窗口 / 剪贴板
```

请求代号在每个阶段之间检查，用户再次触发截图时，旧流程在下一个检查点退出。确认后立即隐藏覆盖窗口；pipeline 使用确认时携带的冻结帧与选区，不重新采集。真实缓冲区到 OCR 输入是零拷贝子视图；RGBA 显示副本与 BGRA 冻结帧分离。

## 6. OCR

### 6.1 阶段

```text
帧 → 区域裁剪 → 预处理 → 文本检测 → 文本框裁剪
   → 文本识别（分批）→ CTC 解码 → 按几何位置排序
```

检测使用 DBNet 结构，识别使用 SVTR 结构，基线为 PP-OCRv6 small 的官方 ONNX：检测 9.6MB、识别 20.4MB。相比 PP-OCRv5 mobile，参数量不到两倍，但屏幕文字场景的识别率从 57.6% 提升到 79.7%，检测 Hmean 从 75.2% 提升到 84.1%，并且单个识别模型覆盖中英日与拉丁语系，不需要按语言切换识别模型。目标机器性能不足时，可整体换成 6.3MB 的 PP-OCRv6 tiny 档。

方向分类（0°/180°）不进入 MVP：截图里的旋转文字几乎都是 90° 竖排，检测与识别本身就能处理，分类模型只解决上下颠倒这一种低概率情况。接口保留该阶段，默认不加载模型。

识别模型依赖随模型目录分发的字符表：官方 ONNX 不内嵌字典元数据，不能依赖运行时读取。字符表缺失或长度与模型输出维度不匹配时直接报错。

模型仅在首次使用时加载，闲置一段时间后卸载。具体张量契约、阈值和字典规范见 `docs/ocr/design.md`。

三个平台使用同一组模型与同一套前后处理代码。执行提供者按平台选择，未覆盖的算子由 ONNX Runtime 自动回退到 CPU，这一点需要在每个平台上用同一组样例校验数值一致性。

### 6.2 预处理

预处理的性能直接决定端到端延迟，因此缩放、归一化、通道拆分合并为一次遍历，直接把结果写入 ORT 输入张量的内存，不生成中间 `ImageBuffer`。

输入是采集层输出的 BGRA8。PaddleOCR 的训练与推理全程按 BGR 顺序组织通道，配置里的 `mean = [0.485, 0.456, 0.406]` 是**按通道位置**作用在 B、G、R 上的，不是 RGB 语义。因此平面 0/1/2 分别取 B/G/R，alpha 直接跳过；归一化为 `(v / 255 - mean[c]) / std[c]`。检测使用上述 mean/std，识别使用 `0.5 / 0.5`。这些常数由模型 manifest 提供，不写在代码里。

缩放使用双线性采样直接写入目标平面，越界按 clamp 复制。目标尺寸的对齐规则同样由 manifest 描述。

### 6.3 后处理

检测后处理完全用 Rust 实现，不引入 `opencv` 或 `imageproc`：8 邻域并查集求连通域、凸包与旋转卡壳求最小面积矩形、矩形四边等距外扩实现 `unclip`、按旋转矩形内的概率均值计算框置信度。与参考实现的主要差异是不再提取内孔轮廓，这一行为需要靠回归样例约束。

阈值必须来自模型自带的推理配置，不能沿用旧版本：PP-OCRv6 的检测阈值为 `thresh 0.2`、`box_thresh 0.45`、`unclip_ratio 1.4`，与 v4/v5 的 `0.3 / 0.6 / 1.5` 不同。

识别后处理是 CTC 贪心解码：逐帧取最大概率索引，去重、跳过 blank，再按字典映射为字符，同时保留保留帧概率的均值作为行置信度。低置信度结果可以标记出来，由 UI 决定是否展示。

### 6.4 版面分析

PP-StructureV3 一类的版面分析不进入 MVP。它对表格、多栏文档有价值，但需要额外模型和更长的处理时间，先作为独立能力评估。

## 7. 翻译

翻译层定义为可替换后端：

```rust
trait TranslationBackend {
    fn translate(
        &self,
        request: &TranslateRequest,
        cancel: &CancelToken,
    ) -> Result<TranslateResponse>;
}

struct TranslateRequest {
    segments: Vec<String>,
    source: Language,
    target: Language,
}
```

`TranslateRequest` 以段落为单位，不逐行调用。后端分为本地与远程两种，由配置或 Lua 钩子选择。

```mermaid
flowchart LR
    Req["翻译请求"] --> Route{"backend"}
    Route -->|"local"| Onnx["Opus-MT ONNX 会话"]
    Route -->|"remote"| Api["OpenAI 兼容接口"]
    Onnx --> Merge["校验 / 拼接 / 缓存"]
    Api --> Merge
    Merge --> Cache[("翻译缓存")]
```

### 7.1 本地模型

默认使用 Opus-MT（Marian 架构）按语言对加载，模型约 7400 万参数。ONNX 版本通常包含 `encoder_model.onnx`、`decoder_model.onnx`、`decoder_with_past_model.onnx` 和 `tokenizer.json`，其中 tokenizer 可以直接交给 `tokenizers` crate，不需要在 Rust 里重新实现 SentencePiece。

当前已实现英中双向（`opus-mt-en-zh` / `opus-mt-zh-en`）：使用 Xenova 仓库的 int8 量化 encoder + decoder（各约 50–60MB）与 `tokenizer.json`，按语言对懒加载、同时只保留一个会话；加载前校验 `manifest.json` 的 SHA-256，可通过 `snapflow models install translate:opus-mt-<pair>:1.0.0` 下载。解码为贪心搜索、不接 KV 缓存：每一步都重跑一次 decoder。OCR 结果通常只有几十个 token，这样做的额外开销可以接受（实测短文本 20–150ms），实现也简单得多。极短词条出现尾部周期重复时截断，ASCII 片段（产品名、路径、版本号）用占位符保护，避免模型误译。段落分组、底图修复与译文排版见 `docs/translate/design.md`。等延迟数据出来后再接 `decoder_with_past`，把历史 key/value 缓存起来；远程 OpenAI 兼容后端（7.2）尚未实现。

备选方案与取舍：

- NLLB-200 distilled 600M：一个模型覆盖多语言，省去按语言对下载，但参数量大一个数量级，加载和推理都更重；适合作为可选后端而非默认。
- CTranslate2：性能好，但不是 ONNX，会引入第二套推理运行时，与“统一 ONNX”的目标冲突。
- 远程接口：见下一节，作为可选后端，而不是替代本地方案。

### 7.2 远程提供商（OpenAI 兼容）

远程后端面向提供 `POST /v1/chat/completions` 的服务，包括 OpenAI 本身、OpenRouter 等托管服务，也包括 vLLM、Ollama、LM Studio 这类可以在本机或内网运行的服务。配置指向自有端点时，数据仍然不出内网。

配置项：

```toml
[translate]
backend = "local"          # local | remote

[translate.remote]
base_url = "https://api.example.com/v1"
model = "gpt-4o-mini"
api_key_ref = "keyring:snapflow/translate"
timeout_ms = 20000
temperature = 0.0
max_retries = 2
fallback_to_local = true
```

协议约定：

- 请求体使用 `messages` 结构，system 消息限定“只输出译文，不解释、不扩写”，user 消息携带带编号的段落。
- 要求返回 JSON 数组并与输入段数一一对应；服务不支持结构化输出时，校验失败则降级为逐段请求，仍失败则报错。
- 只发送 OCR 识别出的文本，不发送截图、坐标或窗口标题。
- `temperature` 默认 0，避免同一文本产生不同译文，影响缓存和对照阅读。

错误处理：

- 401/403 视为配置错误，直接在设置界面提示，不重试。
- 429 与 5xx 做有限次退避重试，仍失败且 `fallback_to_local` 为真时回退到本地模型，并在结果窗口标注译文来源。
- 超时同样按失败处理，不用无限等待换取“成功率”。

密钥不写入配置文件。使用 `keyring` 访问 macOS 钥匙串、Windows 凭据管理器和 Linux Secret Service；环境变量可作为无桌面环境下的后备。日志中不得出现密钥与完整请求头。

缓存键包含提供商、模型名和提示词版本，避免更换模型后命中旧译文。

## 8. 模型管理

模型文件放在应用数据目录下的 `models/<name>/<version>/`，同目录放 `manifest.json`，记录文件列表、SHA-256、输入输出约定和量化类型，以及该任务的前后处理参数（阈值、缩放规则、字典）。不同任务共用同一套 manifest 结构，具体字段由各模块定义，OCR 的规范见 `docs/ocr/design.md`。

识别模型的字符表单独存为 `charset.txt` 并与模型一起校验。PaddleOCR 官方发布的 ONNX 不内嵌字典，不能假设运行时能从模型元数据里读到。

启动时校验哈希，缺失或损坏时给出明确的修复提示。

ONNX Runtime 按平台与分发形态采用不同的链接与加速策略：

| 平台 | 运行时 | 执行提供者 |
|------|--------|------------|
| Linux | 静态 ORT（`amd64` `.deb` 附带 `/usr/lib/snapflow/libwebgpu_dawn.so`） | 默认 CPU；`amd64` `.deb` 内置 WebGPU（Dawn Vulkan）；Portable / CLI / `arm64` 为纯 CPU |
| macOS | 静态 ORT | 默认 CPU；内置 CoreML `MLProgram`（`SnapFlow.app` 与 CLI 均支持） |
| Windows | `x64` 安装包静态 ORT + `webgpu_dawn.dll` / `dxcompiler.dll`；其余动态加载官方 `onnxruntime.dll` | 默认 CPU；`x64` 安装包内置 WebGPU（Dawn D3D12）；Portable / CLI / `arm64` 为纯 CPU |

64 位 Windows（ARM64 / x64）在动态加载模式（`ort-dynamic` / `embed-ort`）下解析顺序为：`ORT_DYLIB_PATH` 环境变量 → 可执行文件同目录或其 `runtime/` 子目录（ARM64 桌面安装包部署形态，直接加载安装目录中的 `onnxruntime.dll` 与 VC++ 运行时，不写入 `%LOCALAPPDATA%`）→ 启用 `embed-ort` feature 时回退到通过 `include_bytes!` 内嵌的官方 ONNX Runtime 1.31.0 与 VC++ 运行时（首次启动解压并校验到 `%LOCALAPPDATA%\SnapFlow\runtime\<bundle sha256>\`）。加载前统一预加载同目录的 VC++ 运行时，再调用 `ort::init_from` 加载 `onnxruntime.dll`。Windows `x86_64` MSVC 安装包则启用 `desktop,webgpu` 走 `pyke.io` 静态链接并随安装目录提供 `webgpu_dawn.dll`、`dxcompiler.dll` 与 VC++ 运行时。Windows GNU / GNULLVM 目标通过 `.cargo/config.toml` 启用 `crt-static`，避免 exe 在登录自启等精简 `PATH` 环境下依赖工具链目录中的 `libunwind.dll` / `libgcc_s`。macOS、Linux 使用 `ort` 的 `download-binaries` 与 `copy-dylibs` 静态链接预编译运行时；32 位 Windows 未内嵌运行时，需要将 `onnxruntime.dll` 放在可执行文件同目录或通过 `ORT_DYLIB_PATH` 指定。

GPU 执行提供者并非在所有场景都优于 CPU：macOS CoreML `MLProgram`（固定静态形状）与 Linux WebGPU（Dawn Vulkan）在常驻预热场景均已实测显著加速，但分别带来首次编译缓存（~220MB）或动态分辨率显存占用（峰值约 1.1–2.1GB）与额外运行时分发成本；Windows x64 WebGPU（Dawn D3D12）待真机测速。因此当前三平台均默认使用 CPU，通过控制台试验性开关（`[general] ocr_use_gpu`）或 `--force-gpu` 显式开启。

模型体积较大，无法随仓库分发，因此需要决定是随安装包附带还是首次运行时下载。若采用下载，必须提供离线安装方式（手动放置模型目录 + 哈希校验），并明确这是安装步骤而非运行依赖。三平台安装包的模型附带策略应保持一致，避免同一版本在不同平台能力不同。

## 9. Pipeline 与缓存

```mermaid
flowchart LR
    A["快捷键"] --> B["采集屏幕帧"]
    B --> C["冻结帧覆盖窗口"]
    C --> D["用户确认区域"]
    D --> E["裁剪与预处理<br/>直接写入张量"]
    E --> F["OCR：检测 / 识别"]
    F --> G["按几何位置合并段落"]
    G --> H{"翻译后端"}
    H -->|"local"| I["Opus-MT ONNX"]
    H -->|"remote"| J["OpenAI 兼容接口"]
    I --> K["Lua 钩子"]
    J --> K
    K --> L["结果窗口 / 剪贴板 / 历史"]
```

缓存分两层：

- OCR 缓存：以区域像素的哈希为键，命中时跳过检测与识别。适合反复截取同一窗口的场景。
- 翻译缓存：以 `(原文, 源语言, 目标语言, 后端标识, 模型版本, 提示词版本)` 为键。本地与远程结果分开存储，不能互相命中。

缓存写入 SQLite，设置总容量上限并按最近使用淘汰。用户可以在设置里关闭历史与缓存；关闭后不写盘。远程后端启用时，缓存中会保存原文与译文，设置界面需要明确提示这一点，并提供单独关闭远程缓存的选项。

同一帧内检测到多个文本区域时，识别阶段按批送入模型，而不是逐框调用，减少会话调度开销。请求积压时丢弃旧请求，只处理最新一次截图，避免用户连续按快捷键后看到一串过期结果。

## 10. Lua 扩展

Lua 通过 `mlua` 嵌入，运行在独立线程，只作为 pipeline 的阶段钩子，不参与逐像素处理。可挂载的点包括 OCR 后处理、翻译后端选择、译文格式化和输出路由。

```lua
function after_ocr(blocks)
    for _, block in ipairs(blocks) do
        block.text = block.text:gsub("%s+$", "")
    end
    return blocks
end

function choose_backend(request)
    if request.target == "ja" then
        return "remote"
    end
    return "local"
end
```

沙箱限制：不开放 `io`、`os`、`package`、`debug`；单次调用设置指令数上限和超时；脚本报错只记录日志并跳过该钩子，不中断 pipeline。脚本文件变化后热重载，语法错误在设置界面直接提示。

## 11. 配置与存储

配置使用 TOML，路径按 `$XDG_CONFIG_HOME` / `%APPDATA%` / `$HOME/.config` 下的 `snapflow/config.toml` 解析，设置窗口读取并写回同一份文件，避免出现两套配置源。配置项覆盖快捷键、默认语言对、翻译后端、模型目录、输出行为、缓存上限和线程数；快捷键默认采用按平台习惯的常规写法，同时兼容 Vim 键位写法。

历史记录用 SQLite（`rusqlite`），存文本、语言、时间戳、翻译来源和缩略图路径；缩略图以文件形式存放在数据目录的 `history/` 下。数据库迁移用版本号管理，升级时自动执行。

配置文件示例（节选）：

```toml
[general]
open_console_on_launch = true
launch_at_login = false
onboarding_completed = false

[hotkeys]
ocr_to_clipboard = "Alt+Shift+S"
ocr_to_translate = "Alt+Shift+T"

[ocr]
languages = ["zh", "en"]

[translate]
backend = "local"
source = "auto"
target = "zh"

[translate.remote]
base_url = "https://api.example.com/v1"
model = "gpt-4o-mini"
api_key_ref = "keyring:snapflow/translate"
timeout_ms = 20000
```

## 12. 错误处理与日志

- 库内错误用 `thiserror` 定义具体类型，跨模块边界返回 `Result`；只有 UI 边界做用户可读的转换。
- 日志使用 `tracing` + `tracing-subscriber`，输出到平台日志目录，按大小轮转，默认保留最近若干份。
- 工作线程的 panic 在任务边界捕获，转成错误结果返回；不允许 panic 穿透到 Slint 事件循环。
- 平台相关的失败要分别给出可操作提示：macOS 屏幕录制权限及授权后重启、KWin `ScreenShot2` 或脚本接口被拒或不可用、其他 Wayland 合成器缺少可用门户服务、Wayland 门户被用户取消（按取消处理，不弹错误）、Windows 采集帧不可用、ORT 动态库版本不匹配。
- 远程后端的网络错误、认证错误和响应格式错误分开上报，不合并成“翻译失败”。

不引入遥测。

## 13. 性能预算

延迟按常见场景（单屏 2560×1440、中英混排、10 行以内）估算。采集采用按需冷快照，不再预设“获取帧 5–15ms / 首帧 30ms”这类目标；**热键→覆盖窗口可见**与**确认→剪贴板文本**两个延迟在各平台实测后记录，作为回归基线。

| 阶段 | 目标 / 实测 |
|------|------|
| 按需采集冻结帧 | 冷启动，无统一目标；分平台记录 p50 / p95 |
| 覆盖窗口首帧（拿到帧后） | 无统一目标；记录实测 |
| 区域裁剪与预处理 | 3–10ms |
| 文本检测 | 59–167ms（随检测输入像素数增长） |
| 文本识别（10 行） | 13–74ms（实测 1–5 行） |
| OCR 总计 | 目标 120ms，最低要求 500ms（实测 70–232ms） |
| 本地翻译（贪心解码） | 100–250ms |
| 端到端（本地翻译） | OCR 与翻译部分 250–500ms；按需采集延迟另计，实测后更新 |
| 端到端（远程翻译） | 另计网络往返，通常 300–1500ms |

macOS 实测基线（macOS 26.6.2，Apple Silicon，单显示器 1728×1117 逻辑 / 3456×2234 物理，release 构建，冷启动）：

| 指标 | 实测 |
|------|------|
| 进程启动 → 首帧呈现 | 约 312–317ms |
| 触发 → 采集就绪 | 约 92–95ms（采集约 88–90ms，BGRA→RGBA 约 4ms） |
| 触发 → 覆盖窗口首帧 | 约 223–229ms |
| 确认 → OCR 完成（首次含模型加载） | 约 1.1s（模型加载约 0.68s，推理约 0.4s；随选区与模型冷热波动） |
| 确认 → 剪贴板 | 约 1.1s（模型已加载后随推理耗时变化） |

HUD 停留时间：成功约 3s，未识别到文字约 2.4s，错误约 4s。`SNAPFLOW_DIAG=1` 会在 stderr 输出上述分段耗时。

按需采集的冷启动延迟受平台、合成器、权限流程和 KWin 脚本往返影响很大；只有各平台实测显示热键→覆盖窗口的延迟不可接受时，才评估在采集层内部预热设备或采集流，并单独权衡系统录制指示器与自身窗口排除问题。

OCR 目标为总计 120ms，最低要求为 500ms，均只统计 OCR 本身。按 PP-OCRv6 small 在 M4 Max 上预热后的实测，180×900 到 1200×700 的样例总计 70–232ms，全部满足 500ms 的最低要求；1.18MP 以上的检测输入尚未达到 120ms 目标，瓶颈是模型前向计算。检测不再单独沿用 90ms 的旧目标。是否降低长边上限、切 tiny 或 int8，待更多真实截图评估。

远程翻译的延迟取决于端点和网络，不纳入上面的端到端目标，界面需要在等待时给出明确的进行中状态，并允许取消。

冻结帧只在覆盖窗口显示与后续处理期间持有当前显示器的一份 `Arc<Frame>`（BGRA8），Slint 显示用的 RGBA 缓冲是工作线程生成的临时拷贝，会话结束后释放；例如 4K 帧一份约 33MB，两份合计约 66MB，不计入下面的空闲内存。

内存（常驻，模型懒加载）：

| 状态 | 估算 |
|------|------|
| 空载（Slint + ORT 运行时） | 50–80MB |
| OCR 模型已加载 | +70–120MB |
| 翻译模型已加载（fp32） | +300–400MB |
| 翻译模型已加载（int8） | +100–180MB |

OCR 的估值包含 30MB 权重、会话开销与一次检测推理的激活，实际峰值随检测输入尺寸变化。

原设计中的 “Idle ~30MB” 在模型进入主进程后不再成立，应以上表为准。可以通过关闭 ORT 的内存模式优化（`with_memory_pattern(false)`）、限制线程数和空闲卸载模型来压低常驻占用，代价是少量重复分配和重载延迟。

macOS 的 Retina 屏幕与 Windows 的高 DPI 会让实际像素量翻倍，预处理和检测耗时相应增加，基准数据必须标注屏幕缩放比例。

## 14. 风险与待定问题

1. 平台采集差异：macOS 权限申请与授权后重启、Windows 受保护窗口与 HDR 帧格式、KWin 脚本/ScreenShot2 的版本与权限差异、其他 Wayland 合成器的门户实现，都需要在真实设备上验证，不能只靠文档推断。
2. KWin 覆盖窗口与全局快捷键：KWin 支持 wlr-layer-shell v5，但 Slint/winit 不暴露 layer-shell；无边框全屏 toplevel 在多显示器下的落点与焦点需要 spike，失败则走 layer-shell 外壳并评估软件渲染或自建渲染路径。其他合成器后续评估；快捷键可能退化为桌面环境自带绑定。
3. Windows x64 WebGPU（Dawn D3D12）的真机收益与显存占用待实测；Linux `arm64` `.deb` 的 WebGPU 需待 `ort` 发布基于 ORT `1.32.0` 的新版本后开启。
4. 零拷贝范围：不使用 GPU 执行提供者时，采集缓冲到 CPU 可读内存至少有一次拷贝。此前的“零拷贝”只应理解为不经过 PNG 编解码、不落盘、预处理直接写入张量，不宣称端到端零拷贝。
5. 远程翻译的隐私边界：只发送识别文本，但仍需用户显式开启。不同提供商的数据留存政策不同，设置界面需要写清端点与模型。
6. 中文/日文等语言对的 Opus-MT 译文质量需要实测，必要时按语言对替换模型或建议使用远程后端。
7. OpenAI 兼容接口的实现差异较大，流式输出、结构化输出、鉴权头不能假定全部一致，需要按能力探测和降级。
8. PaddleOCR 与 Opus-MT 的模型许可与再分发条件需要在打包前确认。
9. Lua 是否需要保留：如果实际使用场景不足以支撑维护成本，可以砍掉。
10. 模型随安装包附带还是首次下载，需要结合三平台发布方式统一决定。
11. OCR 目标为总计 120ms、最低要求为 500ms。M4 Max 实测总计 70–232ms，全部满足最低要求；1.18MP 以上的检测输入尚未达到 120ms 目标，需要根据真实截图集决定是否降低长边上限、换 tiny 档或做 int8 量化。
12. KWin 专属路径依赖脚本 API（`workspace.cursorPos`、`workspace.screenAt`、`workspace.screens`）与 `ScreenShot2.CaptureScreen` 的权限配置和输出名映射。脚本一次性加载/回调会引入额外延迟，接口被拒时没有门户选择器兜底，只能给出可操作错误；脚本超时、临时文件清理与 KWin 版本差异需要覆盖测试。
13. 按需冷快照延迟已有 macOS 实测基线（见第 13 节）；KWin 的首帧延迟仍待实测，若影响体验，是否引入采集流预热需结合系统录制指示器与自身窗口排除重新评估。
14. Slint 显示缓冲只有 RGBA，冻结帧显示需要一份 BGRA→RGBA 拷贝；高分屏下两份全屏帧带来数千万字节的临时内存与一次内存带宽开销，转换耗时应按平台标记在基准中。
15. macOS 15+ 的 ScreenCaptureKit“绕过系统窗口选择器”确认提示不能从应用侧关闭；保留直接采集就必须接受该系统提示，正式分发依赖 `.app` 身份让提示正确归属于 SnapFlow。

## 15. 实施阶段

当前 OCR 子系统已完成（见 `docs/ocr/design.md`）。后续按下列顺序推进截屏与覆盖窗口：

1. 契约与骨架：`capture` 的 `Frame` / `DisplayInfo` / `CaptureBackend`、`Frame::view`、采集线程与请求代号；`overlay` 纯 Rust 状态机与单测、`FakeCapture`、CLI 触发路径与剪贴板输出。
2. macOS 闭环（已完成基础版本）：ScreenCaptureKit `SCScreenshotManager` 按需采集光标所在显示器，权限检查与提示；冻结帧覆盖窗口（Slint 视图 + `raw-window-handle-06` 调整 `NSWindow`）；走通“触发 → 采集 → 框选 → OCR → 文本进剪贴板”，记录延迟基线。多显示器/分数缩放验收与正式 `.app` 分发留到打包阶段。
3. KWin Wayland：KWin 脚本查询光标输出 + `ScreenShot2.CaptureScreen` 采集，`.desktop` 权限声明；覆盖窗口先试无边框全屏 toplevel，不可靠则做 layer-shell 外壳；接入快捷键，走通端到端闭环。其他 Wayland 合成器放到可用性阶段之后评估。
4. Linux X11：XShm + XRandR 按显示器采集与光标所在显示器判断，置顶覆盖窗口，接入快捷键并走通端到端。
5. Windows（核心闭环已验证，继续补齐常驻集成）：GDI BitBlt 按显示器采集、per-monitor DPI、置顶覆盖窗口与排除自身窗口，接入全局热键、系统托盘与登录自启并走通端到端。单实例命名管道、热键录制与打包继续推进；HDR / 独占全屏需要时再评估 WGC 后端。
6. 翻译与可用性（进行中）：本地 Opus-MT 翻译、把译文合成回选区截图的翻译窗口已完成；远程翻译、历史、缓存、控制台翻译设置界面与模型下载管理待做。
7. 扩展与优化：其他 Wayland 合成器、多显示器同时覆盖的评估、常驻采集流 / 预热（仅在延迟实测需要时）、窗口选择、放大镜、Lua 钩子、量化、KV 缓存、执行提供者选择与三平台打包基准。

平台实施顺序为 macOS → KWin Wayland → Linux X11 → Windows。每个平台阶段结束都应能在该平台完整走通一次“截图 → 框选 → OCR → 文本进剪贴板”的流程，并记录热键→覆盖窗口可见、确认→剪贴板文本两个延迟；性能数据出来后再决定是否调整 OCR 参数与采集预热策略。
