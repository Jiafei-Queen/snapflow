# SnapFlow 架构设计

## 1. 定位与范围

SnapFlow 是桌面截图工具，在完成框选后提供 OCR 与翻译，并允许用户用 Lua 脚本调整处理流程。OCR 始终在本机完成；翻译默认使用本地模型，也可以显式配置为调用 OpenAI 兼容的远程接口。

支持平台：

| 平台 | 最低版本 | 屏幕采集 | 推理后端 | 分发形式 |
|------|----------|----------|----------|----------|
| Linux X11 | 当前主流发行版 | XShm | CPU / CUDA | AppImage、deb |
| Linux Wayland | 支持 ScreenCast 门户的合成器 | xdg-desktop-portal + PipeWire | CPU / CUDA | AppImage、deb |
| macOS | 12.3 | ScreenCaptureKit | CoreML / CPU | 签名并公证的 .app、dmg |
| Windows | 10 1809 | Windows.Graphics.Capture | DirectML / CPU | msi、便携版 zip |

设计优先级依次为：

1. 框选与截图本身的响应速度；
2. 端到端延迟（截图到看到文字/译文）；
3. 空闲时的资源占用；
4. 默认离线可用，远程能力需用户主动开启。

不在 MVP 范围内：版面分析、文档结构化、Linux/macOS/Windows 之外的平台、云端 OCR。

## 2. 总体结构

SnapFlow 是单一 Rust 进程。早期设计中的 Python AI 进程已被移除，OCR 与翻译通过 ONNX Runtime 的 Rust 绑定（`ort`）在主进程内执行。这一决定取消了跨进程 IPC、`/dev/shm` 共享内存、AI 进程守护三部分设计：模型输入由进程内的图像缓冲区填充，输出直接返回给调度层。

代价是模型权重与运行时都计入主进程内存，且推理故障会影响整个应用。后文的内存预算和错误隔离据此调整。

模块划分：

| 模块 | 职责 |
|------|------|
| `app` | 进程生命周期、配置加载、日志、单实例 |
| `platform` | 采集、窗口、快捷键、路径、权限的平台实现 |
| `capture` | 获取屏幕帧，提供区域裁剪与缩放换算 |
| `overlay` | Slint 全屏框选窗口与交互状态机 |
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

    Platform["平台层<br/>Linux / macOS / Windows"] --> Cap
    Cap -->|"Frame"| Pipeline
    Slint -->|"确认区域"| Pipeline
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

```rust
trait CaptureBackend {
    fn capture(&self) -> Result<Frame>;
}

struct Frame {
    width: u32,
    height: u32,
    stride: usize,
    format: PixelFormat,
    data: Vec<u8>,
}
```

- Linux Wayland：xdg-desktop-portal 的 ScreenCast 接口建立 PipeWire 流（`ashpd` + `pipewire`）。首次使用会弹出授权对话框，这是 Wayland 的安全模型决定的，无法绕过。
- Linux X11：XShm，避免额外的 X 往返拷贝。
- macOS：ScreenCaptureKit（`objc2` 绑定）。首次采集触发“屏幕录制”权限申请，授权后通常需要重启应用才生效；权限被拒时在 UI 中给出系统设置入口。
- Windows：Windows.Graphics.Capture（`windows` crate）。无需额外授权，但对被采集窗口有最小化/受保护内容的限制，需处理“帧不可用”的返回。

常驻进程可以让采集流在会话内复用，避免每次截图都重新走门户或权限流程，这是选择常驻而非冷启动的主要原因。

三者的像素格式不同（BGRA、RGBA、10-bit 等），统一在采集层转换为内部约定格式 **BGRA8**（逐行给出 `stride`，不保证紧凑），避免格式判断散落到预处理代码中。

选 BGRA8 而不是 RGBA8，一是三平台的原生输出基本都是它，二是 PaddleOCR 系列模型的训练与推理全程按 BGR 组织通道。OCR 预处理可以直接取 B、G、R 三个分量并跳过 alpha，不需要任何通道重排。

### 3.2 覆盖窗口

Slint 在三平台都有窗口后端，框选窗口使用无边框全屏窗口。建议采用冻结帧方案：截图后把当前屏幕显示在覆盖窗口中，用户在这个静态图像上框选，窗口本身不需要透明。

与“透明窗口加实时桌面”相比，冻结帧在三平台行为一致，不受合成器能力限制，也为后续标注功能留下基础。代价是全屏纹理多占一份显存/内存，以及需要处理多显示器与缩放。

平台注意点：

- macOS 使用 `NSWindow` 级别的全屏窗口，而不是进入系统全屏 Space，否则会触发切屏动画。
- Windows 需要声明 per-monitor DPI aware，并在窗口创建后设置置顶，否则在高分屏上坐标会偏移。
- Linux Wayland 下若合成器支持 layer-shell，可以后续追加透明覆盖模式，但不作为首选路径。

框选交互需要支持：拖拽、键盘微调、像素尺寸提示、Esc 取消、Enter 确认、多显示器坐标换算。坐标在内部统一为物理像素，输出时再按目标用途换算。三平台的逻辑坐标与物理坐标换算规则不同，统一封装在 `platform::geometry` 中。

### 3.3 全局快捷键

使用 `global-hotkey` 一类封装可以覆盖 Windows、macOS 和 Linux X11。Wayland 没有通用全局快捷键接口，可选方案是 xdg-desktop-portal 的 GlobalShortcuts（依赖桌面环境实现），或者让用户在桌面设置里绑定一条命令。

单实例机制分平台实现：Linux/macOS 使用 Unix socket，Windows 使用命名管道。命令行的 `snapflow capture` 把请求转给已运行实例。这个通道只传控制命令，不传图像或推理数据，和前面取消的 AI IPC 不是一回事。

### 3.4 剪贴板与文件路径

剪贴板使用 `arboard`，覆盖三平台；Wayland 下需要保持数据源存活，否则进程退出后内容会失效。

配置、数据、日志路径使用 `directories` 解析：Linux 遵循 XDG，macOS 落在 `~/Library/Application Support` 与 `~/Library/Logs`，Windows 落在 `%APPDATA%` 与 `%LOCALAPPDATA%`。代码中不拼接平台特定的路径字符串。

## 4. 线程模型

Slint 的事件循环必须运行在主线程，因此所有耗时工作都放在工作线程，通过 `slint::invoke_from_event_loop` 回到 UI 更新。

调度不使用 tokio。这个应用的并发来自少量长任务（截取、检测、识别、翻译），而不是大量并发连接；用 `std::thread` 加 `crossbeam-channel` 更便于控制线程数和优先级，也避免给 GUI 进程引入异步运行时。HTTP 请求使用阻塞客户端（如 `ureq`），放在专用线程中执行。

线程职责：

- 采集线程：维持平台采集流，收到请求时取最新帧。
- OCR 线程：检测、识别（方向分类可选）顺序执行。
- 本地翻译线程：ONNX 推理。
- 远程翻译线程：网络请求。单独成线程，避免一次慢请求阻塞后续的本地翻译。

`ort::Session` 本身线程安全，但对同一会话并发调用 `run` 会共享 intra-op 线程池，造成超订；因此在会话层面串行执行，把并行度交给 ORT 的 `intra_threads` 配置。默认 `intra_threads` 取物理核心数的一半，避免与 UI 和合成器争抢 CPU。

取消采用递增的请求代号：pipeline 只接受最新代号的结果，旧结果直接丢弃。已进入 ORT 的推理通过 `RunOptions` 的终止标志尽力中断，不能中断时让其自然结束；HTTP 请求同理，通过超时和丢弃结果处理，不保证立即释放连接。

## 5. 截图与框选流程

```mermaid
sequenceDiagram
    participant U as 用户
    participant O as 覆盖窗口
    participant P as Pipeline
    participant C as 采集线程
    participant R as OCR
    participant T as 翻译
    participant X as 输出

    U->>O: 快捷键
    O->>C: 请求当前帧
    C-->>O: Frame
    O->>P: 确认区域
    P->>P: 裁剪并预处理为张量
    P->>R: 图像张量
    R-->>P: 文本块（含坐标与置信度）
    P->>T: 合并后的段落
    T-->>P: 译文
    P->>X: 原文 + 译文
    X-->>U: 结果窗口 / 剪贴板
```

请求代号在每个阶段之间检查，用户再次触发截图时，旧流程在下一个检查点退出。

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

MVP 阶段解码只做贪心搜索，且不接 KV 缓存：每一步都重跑一次 decoder。OCR 结果通常只有几十个 token，这样做的额外开销可以接受，实现也简单得多。等延迟数据出来后再接 `decoder_with_past`，把历史 key/value 缓存起来。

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

ONNX Runtime 通过 `ort` 的 `load-dynamic` 特性在运行时加载动态库，而不是编译期静态链接：

| 平台 | 库文件 | 默认执行提供者 |
|------|--------|----------------|
| Linux | `libonnxruntime.so` | CPU，可选 CUDA |
| macOS | `libonnxruntime.dylib` | CoreML，回退 CPU |
| Windows | `onnxruntime.dll` | DirectML，回退 CPU |

这样应用发布不绑定特定 ORT 版本，也便于用户使用系统自带的运行时；代价是需要在启动时检查库版本并给出可读的错误信息。

OCR MVP 当前使用 `ort` 的 `download-binaries` 与 `copy-dylibs` 默认特性，构建时获取预编译运行时，尚未切换到 `load-dynamic`；发布打包前需要完成这一步，避免安装包与 ORT 版本绑定。

CoreML 与 DirectML 并非在所有模型上都更快，小模型受算子切分和传输开销影响，可能不如纯 CPU。实现阶段需要用同一组样例在三平台分别测量，再决定默认值；配置里只记录实际生效的提供者。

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

配置使用 TOML，路径由 `directories` 解析，设置窗口读取并写回同一份文件，避免出现两套配置源。配置项覆盖快捷键、默认语言对、翻译后端、模型目录、输出行为、缓存上限和线程数。

历史记录用 SQLite（`rusqlite`），存文本、语言、时间戳、翻译来源和缩略图路径；缩略图以文件形式存放在数据目录的 `history/` 下。数据库迁移用版本号管理，升级时自动执行。

配置文件示例（节选）：

```toml
[general]
hotkey = "Alt+Shift+A"
history = true
cache_limit_mb = 200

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
- 平台相关的失败要分别给出可操作提示：macOS 屏幕录制权限、Wayland 门户服务缺失、Windows 采集帧不可用、ORT 动态库版本不匹配。
- 远程后端的网络错误、认证错误和响应格式错误分开上报，不合并成“翻译失败”。

不引入遥测。

## 13. 性能预算

延迟按常见场景（单屏 2560×1440、中英混排、10 行以内）估算：

| 阶段 | 目标 / 实测 |
|------|------|
| 获取帧 | 5–15ms（流已建立时） |
| 首帧覆盖窗口 | 30ms 内 |
| 区域裁剪与预处理 | 3–10ms |
| 文本检测 | 59–167ms（随检测输入像素数增长） |
| 文本识别（10 行） | 13–74ms（实测 1–5 行） |
| OCR 总计 | 目标 120ms，最低要求 500ms（实测 70–232ms） |
| 本地翻译（贪心解码） | 100–250ms |
| 端到端（本地翻译） | 250–500ms |
| 端到端（远程翻译） | 另计网络往返，通常 300–1500ms |

OCR 目标为总计 120ms，最低要求为 500ms，均只统计 OCR 本身。按 PP-OCRv6 small 在 M4 Max 上预热后的实测，180×900 到 1200×700 的样例总计 70–232ms，全部满足 500ms 的最低要求；1.18MP 以上的检测输入尚未达到 120ms 目标，瓶颈是模型前向计算。检测不再单独沿用 90ms 的旧目标。是否降低长边上限、切 tiny 或 int8，待更多真实截图评估。

远程翻译的延迟取决于端点和网络，不纳入上面的端到端目标，界面需要在等待时给出明确的进行中状态，并允许取消。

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

1. 平台采集差异：macOS 权限申请与授权后重启、Windows 受保护窗口、Wayland 门户实现差异，都需要在真实设备上验证，不能只靠文档推断。
2. Wayland 覆盖窗口与全局快捷键：layer-shell 并非所有合成器都支持，冻结帧方案是对此的规避；快捷键可能退化为桌面环境自带绑定。
3. CoreML / DirectML 的实际收益不确定，需要三平台基准测试后再设默认值。
4. 零拷贝范围：不使用 GPU 执行提供者时，采集缓冲到 CPU 可读内存至少有一次拷贝。此前的“零拷贝”只应理解为不经过 PNG 编解码、不落盘、预处理直接写入张量，不宣称端到端零拷贝。
5. 远程翻译的隐私边界：只发送识别文本，但仍需用户显式开启。不同提供商的数据留存政策不同，设置界面需要写清端点与模型。
6. 中文/日文等语言对的 Opus-MT 译文质量需要实测，必要时按语言对替换模型或建议使用远程后端。
7. OpenAI 兼容接口的实现差异较大，流式输出、结构化输出、鉴权头不能假定全部一致，需要按能力探测和降级。
8. PaddleOCR 与 Opus-MT 的模型许可与再分发条件需要在打包前确认。
9. Lua 是否需要保留：如果实际使用场景不足以支撑维护成本，可以砍掉。
10. 模型随安装包附带还是首次下载，需要结合三平台发布方式统一决定。
11. OCR 目标为总计 120ms、最低要求为 500ms。M4 Max 实测总计 70–232ms，全部满足最低要求；1.18MP 以上的检测输入尚未达到 120ms 目标，需要根据真实截图集决定是否降低长边上限、换 tiny 档或做 int8 量化。

## 15. 实施阶段

1. 骨架：配置、日志、单实例、CI；`platform` 抽象与 Linux 采集后端；冻结帧覆盖窗口；剪贴板输出。
2. OCR：预处理、检测、识别、后处理，附固定样例回归测试。
3. 本地翻译：模型加载、贪心解码、段落合并，按语言对下载。
4. 远程翻译：OpenAI 兼容客户端、密钥存储、错误与回退策略。
5. 平台移植：macOS 与 Windows 的采集、快捷键、权限和打包；三平台基准测试。
6. 可用性：历史记录、缓存、设置界面、错误提示。
7. 扩展与优化：Lua 钩子、量化、KV 缓存、执行提供者选择。

`platform` 抽象从阶段 1 就建立，但 macOS 与 Windows 的实现在阶段 5 集中完成，避免早期在未验证的平台上反复调整核心逻辑。每个阶段结束都应能在至少一个目标平台上完整走通一次“截图 → OCR → 翻译 → 复制”的流程；性能数据在阶段 5 之后统一测量，再决定量化和线程参数。
