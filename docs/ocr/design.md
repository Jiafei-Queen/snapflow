# OCR 设计

状态：MVP 已实现（2026-11-08）。`snapflow ocr <图片>` 可输出对应文本，单元测试与真实截图验证通过。

## 1. 范围

输入是采集层裁剪后的 BGRA8 图像视图，输出是按阅读顺序排列的文本块。OCR 只做像素到文本的转换，不承担段落合并与翻译。

不负责：

- 段落合并、换行拼接、同行合并（由文本处理层负责）。
- 模型定位、哈希校验、下载（由 `model` 模块负责）。
- 缓存、历史、剪贴板与 UI。

MVP 不做：

- 版面分析（表格、多栏）。
- 方向分类。接口保留，默认不加载模型。
- 词级与字符级坐标。
- 大图分块检测。

## 2. 模型与张量契约

基线是 PP-OCRv6 small 的官方 ONNX 导出：

| 任务 | 模型 | 输入 | 输出 | opset |
|------|------|------|------|-------|
| 检测 | `PP-OCRv6_small_det` | `x` `[N,3,H,W]`，全部动态 | `[N,1,H',W']` | 14 |
| 识别 | `PP-OCRv6_small_rec` | `x` `[N,3,48,W]`，H 固定 48 | `[N,T,18710]` | 11 |

约定：

- 输出张量名官方为 `fetch_name_0`，不同导出批次可能变化。manifest 可以指定；未指定时使用第一个输出，并在运行时校验秩与类别数。
- 检测输出是经过 sigmoid 的概率图，识别输出是经过 softmax 的概率分布，都不是 logits。检测首次推理时校验最大值不超过 1，超出则报错而不是静默二值化。
- 检测输出尺寸不一定等于输入尺寸。框坐标的缩放必须使用概率图的实际宽高，不能用输入尺寸。
- 识别输出类别数 `18710 = 18708 个字符 + blank(0) + 末尾空格`。加载期校验该等式，不匹配直接失败。

模型参数直接取自模型包内的 `inference.yml`，不手工填写：

| 参数 | 检测 | 识别 |
|------|------|------|
| 缩放 | 1/255 | 1/255 |
| mean | `[0.485, 0.456, 0.406]` | `[0.5, 0.5, 0.5]` |
| std | `[0.229, 0.224, 0.225]` | `[0.5, 0.5, 0.5]` |
| 二值化阈值 | 0.2 | — |
| 框置信度阈值 | 0.45 | — |
| unclip 比例 | 1.4 | — |
| 最小边长 | 3 | — |
| 候选上限 | 3000 | — |
| 输入高度 | — | 48 |
| 最小宽度 | — | 320 |
| 最大宽度 | — | 3200 |
| 批大小 | — | 8 |

检测的输入缩放策略是应用侧的选择，不属于模型参数：

- 短边小于 960 时放大到 960；
- 长边放大后超过 1600 时，按长边压回 1600；
- 宽高分别四舍五入到 32 的倍数，最小值 32。

这组值缓解 Retina 屏幕下小字被过度降采样的问题，代价是检测输入最多约 150 万像素。最终数值由基准测试决定。

## 3. 分层与文件结构

```text
src/
  image.rs          # ImageRef：跨模块共享的只读图像视图
  model/mod.rs      # manifest 解析、哈希校验、模型定位
  ocr/
    mod.rs          # 公开类型：Point / TextBlock / OcrStats / OcrOutput
    engine.rs       # 阶段编排、批处理、统计、取消
    params.rs       # manifest 中 OCR 参数的反序列化与校验
    charset.rs      # 字符表与类别映射（CharTable）
    preprocess.rs   # 双线性采样、归一化、CHW 直写
    detect.rs       # 检测会话封装
    db.rs           # 检测后处理：连通域、最小外接矩形、unclip、排序
    crop.rs         # 旋转矩形裁剪与竖排校正
    recognize.rs    # 识别会话封装与分批
    ctc.rs          # CTC 贪心解码
    order.rs        # 阅读顺序
    error.rs
```

依赖方向：

```text
pipeline ──> ocr ──> model ──> ort
              └───> image
capture ──> image
```

`ocr` 不依赖 `capture`。pipeline 用 `capture::Frame` 的字段构造 `ImageRef`，构造过程是零成本的。

## 4. 公开接口

```rust
/// 采集层契约：BGRA8，按行 stride，行内可能有填充字节。
#[derive(Clone, Copy)]
pub struct ImageRef<'a> {
    pub data: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub stride: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug)]
pub struct TextBlock {
    /// 输入图像坐标系，顺时针，左上角起始。
    pub quad: [Point; 4],
    pub text: String,
    /// CTC 保留帧概率的均值。
    pub score: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct OcrStats {
    /// 检测预处理耗时，已包含在 `det_ms` 内。
    pub pre_ms: f32,
    pub det_ms: f32,
    pub crop_ms: f32,
    pub rec_ms: f32,
    pub detected: usize,
    pub kept: usize,
    pub batches: usize,
}

#[derive(Clone, Debug)]
pub struct OcrOutput {
    pub blocks: Vec<TextBlock>,
    pub width: u32,
    pub height: u32,
    pub stats: OcrStats,
}

impl OcrEngine {
    /// 校验哈希后加载。
    pub fn open(
        env: &ort::environment::Environment,
        root: impl AsRef<Path>,
    ) -> Result<Self, OcrError>;

    /// 校验哈希并指定会话线程数。
    pub fn open_with_threads(
        env: &ort::environment::Environment,
        root: impl AsRef<Path>,
        threads: usize,
    ) -> Result<Self, OcrError>;

    /// 跳过哈希校验，仅确认文件存在。
    pub fn open_unchecked(
        env: &ort::environment::Environment,
        root: impl AsRef<Path>,
    ) -> Result<Self, OcrError>;

    pub fn run(
        &mut self,
        image: ImageRef<'_>,
        cancel: &AtomicBool,
    ) -> Result<OcrOutput, OcrError>;
}
```

`ort` 2.0 的 `Session::run` 需要 `&mut self`，因此 `OcrEngine` 由 OCR 线程独占，不做跨线程共享。空结果返回 `blocks: []`，不是错误。

`open` 读取 `<root>/manifest.json`、校验所有文件哈希后构建会话；`open_unchecked` 适合开发期反复调试模型。`run` 只在阶段边界检查 `cancel`。

另提供 `load` / `load_with_threads`，接受已经打开的 `model::ModelDir`，便于上层复用 manifest 读取与缓存。

## 5. 处理流程

### 5.1 预处理

缩放、归一化、通道拆分一次完成，直接写入 `f32` 的目标平面，不产生中间图像缓冲。

源是 BGRA8，目标平面 0/1/2 分别对应 B/G/R：

```text
dst[c][y][x] = (bilinear(src, (x + 0.5) * sx - 0.5, (y + 0.5) * sy - 0.5, channel[c]) * scale - mean[c]) / std[c]
```

- 双线性采样，越界按 clamp 复制边缘；
- 采样位置使用 `(d + 0.5) * src / dst - 0.5` 的半像素中心约定，与 OpenCV 的 `INTER_LINEAR` 一致；
- 每行按 `stride` 定位起始地址，不假设 `stride == width * 4`；
- 目标缓冲在 `OcrEngine` 内复用，容量不足时才重新分配。

### 5.2 检测输入尺寸

```text
short = min(w, h)
long  = max(w, h)
r = short < 960 ? 960.0 / short : 1.0
if long * r > 1600 { r = 1600.0 / long }
tw = max(32, round(round(w * r) / 32) * 32)
th = max(32, round(round(h * r) / 32) * 32)
```

检测输入与概率图尺寸不同时，回映射始终使用 `原图宽 / 概率图宽`。

### 5.3 检测推理

- 输入张量 `[1,3,th,tw]`，f32；
- 会话串行调用，`intra_threads` 取逻辑核心数的一半，`inter_threads` 为 1；
- 输出在借用期内完成二值化与统计，不整块拷贝到 `Vec`；
- 阶段之间检查取消标志。

### 5.4 检测后处理

顺序与 PaddleOCR 的 `boxes_from_bitmap` 对齐：

1. `prob > thresh` 二值化。膨胀是可选项，默认关闭。
2. 8 邻域并查集求连通域。不提取内孔轮廓。
3. 对每个连通域的像素点集求最小面积矩形（凸包 + 旋转卡壳）。短边小于 `min_size` 丢弃。
4. 框置信度取**旋转矩形内部**的概率均值：把四个角点栅格化成掩码，在掩码范围内求均值。使用外接矩形会高估置信度。
5. 低于 `box_thresh` 丢弃。
6. unclip：设矩形宽 `w`、高 `h`，`d = w * h * unclip_ratio / (2 * (w + h))`，四边各外扩 `d`。
7. 对外扩后的矩形重新求最小面积矩形，短边小于 `min_size + 2` 再丢一次。
8. 按概率图尺寸缩放到原图，四舍五入取整，坐标裁剪到 `[0, width-1]` 与 `[0, height-1]`。
9. 四角排序为左上、右上、右下、左下：先按 x 分成左右两组，组内按 y 排序。
10. 高宽比不小于 1.5 时视为竖排文字；检测阶段保留原四边形，由裁剪阶段逆时针旋转 90°。
11. 连通域数量超过 `max_candidates` 时按面积保留最大的若干个。

连通域与 `findContours` 的差异在于不返回内孔轮廓。对带孔的字符、粘连字符的行为不会逐像素一致，回归测试用 IoU 容差判断。

### 5.5 裁剪

对排序后的四边形做逆仿射采样：

```text
src = p0 + (u / dst_w) * (p1 - p0) + (v / dst_h) * (p3 - p0)
```

双线性插值，越界 clamp 到边缘，对应参考实现的 `BORDER_REPLICATE`。输出小尺寸 BGR u8 缓冲，供识别使用。这一步在小图上进行，不做额外优化。

### 5.6 识别分批

1. 计算每个裁剪的宽高比，按升序排序，使同批宽度接近。
2. 每批最多 8 条。
3. 批内 `max_ratio = max(320 / 48, 批内最大宽高比)`，目标宽 `W = int(48 * max_ratio)`，封顶 3200。
4. 每条按 `min(ceil(48 * ratio), W)` 缩放到 48 高，归一化后右侧补 0 到 `W`。
5. 推理后按原始索引回填结果。
6. 解码为空的框直接丢弃。

超长文本行在达到 3200 宽度后会被压缩，识别精度下降。第一版接受这个限制，后续按检测框横向切分。

### 5.7 CTC 解码

```text
prev = -1
for t in 0..T:
    idx = argmax(probs[t])
    if idx != blank_index && idx != prev:
        push(charset[idx - chars_offset])
        score_sum += probs[t][idx]
        score_count += 1
    prev = idx
```

空白索引与字符偏移由 manifest 提供，不写死。末尾空格字符由 `append_space` 控制是否加入字符表。

### 5.8 阅读顺序

照搬 PaddleOCR 的近似排序：

1. 按框左上角 y 稳定排序；
2. 相邻 y 差超过 10 像素视为换行，行内按 x 排序；
3. 输出顺序即阅读顺序。

这是行级启发式，多栏排版的段落归并留给文本处理层。

## 6. 模型 manifest

```json
{
  "schema": 1,
  "name": "pp-ocrv6-small",
  "version": "1.0.0",
  "files": {
    "det.onnx": "<sha256>",
    "rec.onnx": "<sha256>",
    "charset.txt": "<sha256>"
  },
  "det": {
    "file": "det.onnx",
    "output": null,
    "limit_side_len": 960,
    "max_side_len": 1600,
    "align": 32,
    "scale": 0.00392156862745098,
    "mean": [0.485, 0.456, 0.406],
    "std": [0.229, 0.224, 0.225],
    "thresh": 0.2,
    "box_thresh": 0.45,
    "unclip_ratio": 1.4,
    "min_size": 3,
    "max_candidates": 3000,
    "dilate": false
  },
  "rec": {
    "file": "rec.onnx",
    "output": null,
    "height": 48,
    "min_width": 320,
    "max_width": 3200,
    "batch": 8,
    "scale": 0.00392156862745098,
    "mean": [0.5, 0.5, 0.5],
    "std": [0.5, 0.5, 0.5],
    "charset": "charset.txt",
    "blank_index": 0,
    "chars_offset": 1,
    "append_space": true
  },
  "cls": null
}
```

加载期校验：

1. 所有 `files` 的哈希与 manifest 记录一致。
2. 识别输入的高度为 48。
3. `输出类别数 == 字符数 + 1 + append_space`，字符数按 Unicode 标量值计。
4. 检测输出为 3 或 4 维；4 维时第 2 维必须为 1。
5. manifest 中引用的文件存在于模型目录。

任何一项失败都返回可读错误，包含模型名、版本与具体字段，不做静默降级。

## 7. 模型打包与下载

运行期由 `src/model/fetch.rs` 下载并生成模型目录，`snapflow models install ocr:<name>:<version>` 或控制台/首次引导触发：

1. 从 HuggingFace 下载 `PaddlePaddle/PP-OCRv6_{tier}_det_onnx` 与 `PP-OCRv6_{tier}_rec_onnx` 的 `inference.onnx` 与 `inference.yml`。
2. 从识别模型的 `inference.yml` 解析 `PostProcess.character_dict`，写为 `charset.txt`。
3. 从同一份 yml 解析检测阈值，与预处理器参数一起写入 manifest。
4. 计算所有文件的 SHA-256，校验临时目录后原子替换到最终目录。

```text
<config_dir>/models/pp-ocrv6-small/1.0.0/
  manifest.json
  det.onnx
  rec.onnx
  charset.txt
```

默认模型根目录是 `config.toml` 所在目录的 `models`，当前模型由 `[models] active` 选择；`SNAPFLOW_MODEL_DIR` 设置时只加载指定目录。详见[模型下载与管理](../models/design.md)。开发期仍可用 `./mach fetch models` 生成兼容目录用于对照。

字符表必须随模型一起版本化。官方 ONNX 没有 `character` 元数据，不能依赖运行时从模型读取。

解析字符表时按换行切分，只去掉行尾的 `\r`，不要做 trim：v6 字典中存在全角空格等空白项，trim 会破坏索引。字符数按 Unicode 标量值统计，不按字节数。

下载器的标量解析与脚本一致，处理单引号项（如 `''''` 表示单引号），不引入 YAML 依赖。

## 8. 线程、取消与内存

- `OcrEngine` 在 OCR 线程创建并持有，收到任务时调用 `run`，主线程只发送请求和接收结果。
- 会话配置：`intra_threads` 默认取逻辑核心数的一半（M4 Max 上为 7），`inter_threads` 为 1，关闭内存模式优化以适配动态输入尺寸；`open_with_threads` 和 CLI 的 `--threads` 可覆盖。
- 执行提供者默认强制 CPU（`AutoDevicePolicy::PreferCPU`），避免 ORT 默认策略在 macOS 自动注册 CoreML。可通过配置文件 `[general] ocr_use_gpu = true`（或在控制台“设置”页开启试验性开关）默认启用 GPU 推理，命令行传入 `--force-gpu` / `--force-cpu` 可显式覆盖配置（两者互斥）。当最终启用 GPU（`OcrEngineOptions { force_gpu: true, .. }`）时按平台与 Cargo feature 注册对应 GPU EP：

| 平台 | Cargo feature | 执行提供者与会话配置 | 运行时与缓存要求 |
|------|---------------|----------------------|------------------|
| macOS | 内置（无需额外 feature） | CoreML EP（`MLProgram`、`CPUAndGPU`、`FastPrediction`、`AllowLowPrecisionAccumulationOnGPU`）；`with_dimension_override` 固定静态形状（检测 `1600×1600` 左上角 letterbox，识别 `batch=4` 的 `[480, 1024, 2048]` 懒加载分桶，超宽行回退 CPU） | 编译缓存按模型哈希与形状标签隔离在 `$XDG_CACHE_HOME/snapflow/coreml` 或 `~/Library/Caches/snapflow/coreml` |
| Windows | `directml` | DirectML EP（`DeviceFilter::Gpu`、`PerformancePreference::HighPerformance`、`error_on_failure`）；会话强制 `with_parallel_execution(false)` 与 `with_memory_pattern(false)` | 需通过 `ORT_DYLIB_PATH` 或同目录提供 DirectML 版 `onnxruntime.dll`（及 `DirectML.dll`）；与 `webgpu` 同开时优先使用 DirectML |
| Linux / Windows | `webgpu` | WebGPU EP（`PreferredLayout::NHWC`、`error_on_failure`；Linux 指定 `DawnBackendType::Vulkan`，Windows 走 Dawn 默认 D3D12） | Linux 需确保 `libwebgpu_dawn.so` 位于库搜索路径（开发期在 `target/{debug,release}`）及系统 Vulkan 驱动可用；原生支持动态形状 |
| 其他组合 | 未启用对应 feature | 返回 `OcrError::UnsupportedGpu` | 不静默回退到 CPU |
- 实测线程数从 4 到 14 对延迟影响很小（约 2%），瓶颈在单次前向计算本身。
- 取消在第一版只检查阶段边界。单次推理通常在 200ms 内，旧结果由请求代号丢弃。升级路径是把 `Arc<RunOptions>` 交给 pipeline，在推理过程中调用 `terminate()`。
- 预处理、裁剪、识别输入三块缓冲在 `OcrEngine` 内复用，按容量增长，不随任务释放。
- 空闲卸载由 pipeline 触发：丢弃 `OcrEngine` 即释放会话，下次使用时重新加载。重载耗时计入下一次请求，需要单独统计。

## 9. 错误与日志

```rust
#[derive(Debug, thiserror::Error)]
pub enum OcrError {
    #[error("读取文件失败: {0}")]
    Io(#[from] std::io::Error),

    #[error("模型目录错误: {0}")]
    Model(#[from] ModelError),

    #[error("模型加载或推理失败: {0}")]
    Session(#[from] ort::Error),

    #[error("manifest 字段 {field} 无效: {detail}")]
    Manifest { field: &'static str, detail: String },

    #[error("{what} 形状不符: 期望 {expected}, 实际 {got}")]
    ShapeMismatch { what: &'static str, expected: String, got: String },

    #[error("字典与模型不匹配: 输出 {output_dim} 类, 字典需要 {expected} 类")]
    CharsetMismatch { output_dim: usize, expected: usize },

    #[error("检测输出不是概率图, 最大值 {max}")]
    NotProbabilityMap { max: f32 },

    #[error("图像无效: {0}")]
    InvalidImage(String),

    #[error("已取消")]
    Cancelled,

    #[error("当前构建不支持 GPU OCR（需 macOS CoreML、Windows `directml` 或 `webgpu` feature）")]
    UnsupportedGpu,
}
```

会话构建阶段的 `ort::Error<SessionBuilder>` 通过单独的 `From` 实现转换为 `Session` 变体，调用方不需要分别处理。

- 每次 `run` 通过 `OcrStats` 返回各阶段耗时、检出与保留框数、批次数；CLI 在 stderr 打印摘要。
- 不记录识别文本内容，避免日志泄露截图内容。
- 接入 pipeline 后，模型相关错误在 UI 层转换为"模型缺失或损坏，请重新安装模型"；推理错误转换为"OCR 失败"，并附日志路径。

## 10. 性能与验收

| 指标 | 目标 | 最低要求（上限） | 实测（M4 Max，7 线程，release，预热后） |
|------|------|------|------|
| OCR 总计 | ≤ 120ms | ≤ 500ms | 70–232ms |
| 检测 | 不单独设硬指标 | — | 59–167ms，随输入像素数增长 |
| 识别 | 不单独设硬指标 | — | 13–74ms（1–5 行） |
| 常驻内存增量 | — | 120MB | 未单独测量 |

120ms 是 OCR 阶段的目标延迟；500ms 是最低要求，即必须不超过此值，超过就视为性能回归。两个数字都只统计 OCR 本身，不含采集、窗口与翻译。检测不再单独沿用 90ms 的旧目标，统一按 OCR 总计考核，避免阶段预算互相挤压。表中 `det` 已包含 `pre`。

实测用例：

| 图像 | 检测输入 | pre | det | rec | 总计 |
|------|----------|-----|-----|-----|------|
| 180×900 竖排 | 320×1600 | 1.5ms | 59ms | 13ms | 70ms |
| 900×260 深色终端 | 1600×462 | 2.1ms | 79ms | 37ms | 114ms |
| 1000×460 中英混排 | 1600×736 | 3.4ms | 133ms | 66ms | 193ms |
| 1200×700 小字 | 1600×928 | 4.4ms | 167ms | 74ms | 232ms |

1.18MP 以上的样例总计 193–232ms，尚未达到 120ms 目标，但全部在 500ms 的最低要求内。当前瓶颈是模型前向计算，线程数从 4 调到 14 只有约 2% 的变化。后续可选：把长边上限降到 1280、默认使用 tiny 档、或对 det 做 int8 量化；在拿到更多屏幕样例前不调整默认值。

GPU 执行提供者实测汇总（`pp-ocrv6-small`，release）：

| 平台与硬件 | GPU 后端 | 相对 CPU 提速（预热后） | 精度（与 CPU 对比） | 主要开销与说明 |
|------------|----------|-------------------------|---------------------|----------------|
| macOS / Apple M4 Max | CoreML `MLProgram`（静态分桶） | 2.3–3.8×（27–141ms） | — | 首次冷编译产生约 220MB 缓存，单桶热缓存加载约 300–500ms，适合常驻模式 |
| Linux / i5-10400F + RTX 2060 6GB | WebGPU（Dawn Vulkan，`NHWC`） | 3.7–5.9×（7 张真实截图，总计 2,533 框） | 100% 文本全等、框数一致 | 单图冷启动 1.15s（CPU 2.23s）；单图峰值显存 ~1.15GB，多尺寸常驻峰值 ~2.1GB；仅需 12MB `libwebgpu_dawn.so` |
| Windows / DX12 GPU | DirectML（`--features directml`） | 待真机测速 | 待验证 | 跨 NVIDIA / AMD / Intel / ARM64 DX12 GPU；需替换 DirectML 版 `onnxruntime.dll` |

- 预处理实现选型（2026-11-08 实测）：用 `fast_image_resize` 6.1 的 `Interpolation(Bilinear)` 或 `Convolution(Bilinear)` 替换自研融合实现后，所有测试尺寸都更慢。1200×700 为 5.37ms 对 4.69ms，3840×2160 为 8.16ms 对 4.63ms；拆分后，4K 输入仅缩放就需 5.49ms，归一化另需 2.44ms。原因是缩放与归一化被拆成两遍，u8 中间缓冲的读写抵消了 SIMD 收益。三张合成截图的 OCR 文本输出完全一致，张量平均绝对误差约 3–5×10⁻⁴。因此保留融合实现，不引入该依赖。
- 基准数据必须标注图像尺寸与屏幕缩放比例，Retina 与 100% 缩放的数字不可混用。
- 启动时的模型哈希校验约 0.1s，不计入 `run` 的统计。

## 11. 测试

不依赖模型的单测（当前 19 个，`cargo test`）：

- 预处理：固定 BGRA 输入，校验平面顺序、归一化数值、stride 处理。
- 检测后处理：手工构造概率图，校验连通域、最小外接矩形、置信度、unclip 与排序。
- 裁剪：给定四边形与图像，校验输出尺寸、角点采样与竖排旋转。
- CTC：手工 logits，校验去重、blank 跳过、末尾空格与置信度。
- 字典：加载、索引越界、`append_space`、空白项保留。
- 阅读顺序：多行多列的框坐标。
- 检测输入尺寸：短边放大、长边封顶、32 对齐。

端到端回归：

- `tests/ocr_e2e.rs` 在设置 `SNAPFLOW_MODEL_DIR` 与 `SNAPFLOW_OCR_TEST_IMAGE` 时运行；未设置时跳过并打印提示，CI 上不下载模型。
- 正式回归应覆盖：中英混排、深色终端、小字设置面板、竖排/斜排文字各一张；文本要求全等，框要求 IoU > 0.9。
- 本轮已用 ImageMagick 生成的四种样例人工验证，样例图不进入仓库。

## 12. 实施顺序

已完成的顺序与当前状态：

1. `charset` + `ctc` + 单测 —— 完成。
2. `db`（连通域、最小外接矩形、unclip、置信度）+ 单测 —— 完成。
3. `preprocess` + `crop` + 单测 —— 完成。
4. `model` manifest 解析与校验 —— 完成。
5. `detect` / `recognize` 会话封装 —— 完成。
6. `engine` 编排、分批、统计、取消 —— 完成。
7. 基准、回归样例、文档修订 —— 基准完成，自动化回归样例待补。

后续优先级：

1. 在真实截图集上评估检测长边 1280 与 tiny 档，决定是否调整默认参数。
2. 把 OCR 接入 pipeline 的 OCR 线程与请求代号取消机制。
3. 段落合并（换行拼接、同行合并）放到文本处理层实现。
4. 方向分类与超长文本行切分，等真实样例证明有必要再做。

## 13. 限制与风险

- v6 small 在 1.18–1.49MP 的检测输入上总计 193–232ms，未达到 120ms 目标，但仍在 500ms 的最低要求内；需要实测决定是否降低长边上限或默认切到 tiny。
- CoreML 的加速前提是 `MLProgram` + 静态输入形状：未定界动态输入会导致 Apple E5RT 拒绝并回退，实测慢于 CPU；固定静态维度并分桶后，检测/识别均可完整落入单分区（`det` 242/242、`rec` 287/287），M4 Max 预热后 `pp-ocrv6-small` 相对 CPU 提速 2.3–3.8 倍（27–141ms）。代价是首次冷编译与磁盘缓存开销（约 220MB 缓存、单桶热缓存加载约 300–500ms），更适合常驻模式而非一次性单图 CLI，因此当前仍以 CPU 为默认，macOS 通过 `--force-gpu` 启用。
- Linux WebGPU（`--features webgpu` + `--force-gpu`，Dawn Vulkan 后端）跨 Intel / AMD / NVIDIA 通用，仅需 12MB 的 `libwebgpu_dawn.so` 与系统自带 Vulkan 驱动，原生支持动态形状；在 i5-10400F + RTX 2060 6GB 上实测 `pp-ocrv6-small` 预热后相对 CPU 总提速 3.7–5.9 倍，单图冷启动 1.15s，7 张真实截图（2,533 框）识别文本与 CPU 100% 一致，多尺寸常驻峰值显存约 2.1GB。
- Windows DirectML（`--features directml` + `--force-gpu`）面向任意 DX12 显卡（NVIDIA / AMD / Intel / ARM64），运行期需通过 `ORT_DYLIB_PATH` 或同目录替换 DirectML 版 `onnxruntime.dll`（及 `DirectML.dll`），默认内嵌的纯 CPU 版 `onnxruntime.dll` 会显式报错。
- 连通域与 `findContours` 在内孔和粘连字符上行为不同，属于有意取舍。
- 超长文本行会被压缩到 3200 宽，精度下降。
- 检测按整图缩放，Retina 全屏区域仍可能出现小字丢失；分块检测未实现。
- 裁剪使用双线性插值，PaddleOCR 参考实现使用 `INTER_CUBIC` 的透视变换；边缘细笔画可能有轻微差异。
- 字符表来自模型包的 `inference.yml`，模型改版时需要重新生成并更新 manifest。
- 模型许可与再分发条件需在打包前确认。

## 14. 使用方式

```bash
# 下载模型（默认保存到配置目录下的 models）
cargo run --release -- models install ocr:pp-ocrv6-small:1.0.0

# 输出文本
cargo run --release -- ocr screenshot.png

# 输出带坐标与置信度的 JSON
cargo run --release -- ocr screenshot.png --json

# macOS 使用 CoreML MLProgram GPU（默认 CPU；预热后常驻场景更快，首次加载会构建编译缓存）
cargo run --release -- ocr screenshot.png --force-gpu

# Windows 使用 DirectML GPU（PowerShell 示例；需提供 DirectML 版 onnxruntime.dll 与 DirectML.dll）
$env:ORT_DYLIB_PATH = "C:\path\to\directml\onnxruntime.dll"
cargo run --release --features directml -- ocr screenshot.png --force-gpu

# Linux 使用 WebGPU（Dawn Vulkan，跨 Intel/AMD/NVIDIA；需确保 libwebgpu_dawn.so 在库搜索路径）
cargo build --release --features webgpu
LD_LIBRARY_PATH=target/release ./target/release/snapflow ocr screenshot.png --force-gpu

# Windows 使用 WebGPU（Dawn D3D12）
cargo run --release --features webgpu -- ocr screenshot.png --force-gpu

# 配置中已开启 [general] ocr_use_gpu = true 时，临时强制回退 CPU
cargo run --release -- ocr screenshot.png --force-cpu
```

模型目录默认是 `config.toml` 所在目录下的 `models/<name>/<version>/`，当前模型由 `[models] active` 决定（默认 `pp-ocrv6-small`）；设置 `SNAPFLOW_MODEL_DIR` 时只加载该环境变量指定的具体模型目录。`--model` 可显式指定某一模型目录。`--no-verify` 跳过启动时的 SHA-256 校验，适合开发期反复替换模型。`--force-gpu` 与 `--force-cpu` 互斥，均可用于 `ocr`、`translate --image` 与 `desktop start/console/background/capture`，优先级高于 `[general] ocr_use_gpu`。

输入图片由 CLI 转为 BGRA8 后交给 `ImageRef`；接入截图流程时直接使用采集缓冲，不需要这层转换。
