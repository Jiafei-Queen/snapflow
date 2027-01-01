# TODO

## 控制台

- [x] 控制台窗口：概览、设置、诊断与 6 步首次引导；Slint 视图与纯 Rust 状态分离。
- [x] 单实例命令通道（Unix socket）：`snapflow` / `snapflow console` 唤醒已有实例，`snapflow run` 保持无界面常驻。
- [x] 菜单栏/托盘图标（macOS `NSStatusItem`、Windows `Shell_NotifyIconW`）：左键打开控制台，右键菜单提供打开控制台、快捷动作、暂停/恢复热键、退出。
- [x] 设置：启动打开控制台、登录时启动（macOS LaunchAgent / Linux XDG autostart / Windows 注册表 Run 项）、热键录制修改并立即生效。
- [x] 权限与模型检查、诊断信息复制与脱敏、打开模型/配置文件夹。
- [x] OCR 模型下载、列表、切换与删除（Console 模型页、首次引导下载、`snapflow models list/install/uninstall`）。
- [ ] 历史记录页与缓存管理（等待 `store`）。
- [x] 控制台“模型”页统一管理 OCR 与翻译模型，并提供翻译目标语言切换。
- [ ] 远程 OpenAI 兼容翻译后端、密钥管理与回退。
- [ ] Linux 托盘与 Windows 单实例命名管道。
- [x] 图形化菜单栏图标（`assets/icons/tray/macos` 模板图标）。

## 截屏与覆盖窗口

- [x] `capture`：`Frame` / `DisplayInfo` 契约，`Frame::view` 零拷贝子视图，采集线程与请求代号。
- [x] `FakeCapture` 内存假后端，覆盖采集线程单测。
- [x] `overlay`：纯 Rust 状态机与单测（拖拽、钳制、物理像素微调、Esc/Enter、失焦取消）；CLI 触发路径。
- [x] Slint 单显示器冻结帧覆盖窗口，确认后交冻结帧给 pipeline，剪贴板输出。
- [x] macOS 14+ 采集后端：`SCScreenshotManager` 按需采集、BGRA8 提取与校验、光标所在显示器、权限预检/显式申请、`capture-frame` 验证命令。
- [x] macOS 覆盖窗口：Slint 冻结帧界面、权限说明卡与待授权页、`NSWindow` 层级/首次呈现与焦点、复制结果 HUD。
- [x] macOS 延迟基线：触发→首帧、确认→OCR/剪贴板实测记录于 `docs/ui/design.md`。
- [x] 全局热键：`snapflow run` 常驻监听、Vim 键位配置（XDG/APPDATA）、OCR 到剪贴板与 OCR 到翻译窗口。
- [x] 翻译后端（本地 Opus-MT ONNX、中英双向路由）与翻译窗口译文展示（底图修复 + 叠字、卡片回退、选区旁定位）。
- [x] 统一模型 CLI：`models list/install/uninstall` 同时管理 OCR 与翻译模型，使用 `<type>:<name>:<version>` 模型 id。
- [x] macOS `.app` 组装与图标打包（`./mach package macos`，ad-hoc 签名）。
- [ ] macOS 正式签名、公证与 dmg 分发，让权限稳定归属 SnapFlow 而非宿主终端。
- [ ] macOS 多显示器与分数缩放验收；权限卡打开系统设置后的返回路径优化。
- [ ] KWin Wayland：KWin 脚本查询光标输出 + `ScreenShot2.CaptureScreen`，`.desktop` 权限声明；overlay 先试全屏 toplevel，不可靠则评估 layer-shell；快捷键与端到端闭环。
- [ ] Linux X11：XShm + XRandR、光标所在显示器、置顶覆盖窗口。
- [ ] Windows 核心闭环：GDI BitBlt 采集、per-monitor DPI、置顶覆盖窗口、自身窗口排除、全局热键（代码已完成，待 Windows 真机验收并记录延迟）。
- [x] Windows 桌面分发：Inno Setup 安装包、无控制台启动器 `snapflow-gui.exe`、exe manifest / 图标 / 版本资源，以及安装包同目录 `onnxruntime.dll` 分发（待 Windows 真机验收）。
- [ ] Windows 后续：单实例命名管道、热键录制、代码签名。
- [ ] 其他 Wayland 合成器：ScreenCast 门户 + PipeWire；光标所在显示器与 overlay 方案单独评估。
- [ ] 记录 KWin / X11 / Windows 的“触发→覆盖窗口可见”“确认→剪贴板文本”延迟基线。

## OCR

- [x] PP-OCRv6 small 模型加载、检测、裁剪、批量识别、CTC 解码。
- [x] `snapflow ocr` 与 `bench-ocr` 子命令。
- [x] 字符表提取与模型哈希校验。
- [x] 接入 pipeline 的 OCR 线程与请求代号取消。
- [ ] 优化 OCR 延迟：目标总计 120ms，最低要求 500ms（当前实测 70–232ms）。
- [ ] 自动化 golden 回归：文本全等 + 框 IoU > 0.9。
- [ ] 段落合并（放在文本处理层）。
- [ ] 方向分类与超长文本行切分，按真实样例评估。
