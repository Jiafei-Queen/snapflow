# TODO

## 截屏与覆盖窗口

- [x] `capture`：`Frame` / `DisplayInfo` 契约，`Frame::view` 零拷贝子视图，采集线程与请求代号。
- [x] `FakeCapture` 内存假后端，覆盖采集线程单测。
- [ ] `overlay`：纯 Rust 状态机与单测（拖拽、钳制、物理像素微调、Esc/Enter、失焦取消）；CLI 触发路径。
- [ ] Slint 单显示器冻结帧覆盖窗口，确认后交冻结帧给 pipeline，剪贴板输出。
- [x] macOS 14+ 采集后端：`SCScreenshotManager` 按需采集、BGRA8 提取与校验、光标所在显示器、权限预检/显式申请、`capture-frame` 验证命令。
- [ ] macOS 覆盖窗口：Slint 冻结帧界面、权限说明 UI、`NSWindow` 层级与焦点。
- [ ] KWin Wayland：KWin 脚本查询光标输出 + `ScreenShot2.CaptureScreen`，`.desktop` 权限声明；overlay 先试全屏 toplevel，不可靠则评估 layer-shell；快捷键与端到端闭环。
- [ ] Linux X11：XShm + XRandR、光标所在显示器、置顶覆盖窗口。
- [ ] Windows：WGC + D3D11 回读、per-monitor DPI、置顶覆盖窗口、排除自身窗口。
- [ ] 其他 Wayland 合成器：ScreenCast 门户 + PipeWire；光标所在显示器与 overlay 方案单独评估。
- [ ] 记录各平台“热键→覆盖窗口可见”“确认→剪贴板文本”延迟基线；实测需要时再评估采集流预热。

## OCR

- [x] PP-OCRv6 small 模型加载、检测、裁剪、批量识别、CTC 解码。
- [x] `snapflow ocr` 与 `bench-ocr` 子命令。
- [x] 字符表提取与模型哈希校验。
- [ ] 接入 pipeline 的 OCR 线程与请求代号取消。
- [ ] 优化 OCR 延迟：目标总计 120ms，最低要求 500ms（当前实测 70–232ms）。
- [ ] 自动化 golden 回归：文本全等 + 框 IoU > 0.9。
- [ ] 段落合并（放在文本处理层）。
- [ ] 方向分类与超长文本行切分，按真实样例评估。
