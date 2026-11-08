# OCR 设计

状态：设计定稿，尚未实现。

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

- 输出张量名官方为 `fetch_name_0`，不同导出批次可能变化。manifest 可以指定；未指定时按秩和维度自动识别（检测取 4 维且第 2 维为 1，识别取 3 维且末维等于类别数）。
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
  model/            # manifest 解析、哈希校验、模型定位
  ocr/
    mod.rs          # 公开类型与重导出
    engine.rs       # 阶段编排、批处理、统计
    params.rs       # manifest 中 OCR 参数的反序列化与校验
    charset.rs      # 字符表加载与索引映射
    preprocess.rs   # 双线性采样、归一化、CHW 直写
    detect.rs       # 检测会话封装
    db.rs           # 检测后处理：连通域、最小外接矩形、unclip、排序
    crop.rs         # 旋转矩形裁剪
    recognize.rs    # 识别会话封装与分批
    ctc.rs          # CTC 贪心解码
    order.rs        # 阅读顺序
    error.rs
    stats.rs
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
    pub fn load(
        env: &ort::Environment,
        manifest: &model::Manifest,
    ) -> Result<Self, OcrError>;

    pub fn run(
        &mut self,
        image: ImageRef<'_>,
        cancel: &AtomicBool,
    ) -> Result<OcrOutput, OcrError>;
}
```

`ort` 2.0 的 `Session::run` 需要 `&mut self`，因此 `OcrEngine` 由 OCR 线程独占，不做跨线程共享。空结果返回 `blocks: []`，不是错误。

`load` 从 manifest 的 `det` / `rec` 段反序列化参数，创建会话并完成第 6 节的校验；`cls` 为 `null` 时不加载分类模型。

## 5. 处理流程

### 5.1 预处理

缩放、归一化、通道拆分一次完成，直接写入 `f32` 的目标平面，不产生中间图像缓冲。

源是 BGRA8，目标平面 0/1/2 分别对应 B/G/R：

```text
dst[c][y][x] = (bilinear(src, x * sx, y * sy, channel[c]) as f32 * scale - mean[c]) / std[c]
```

- 双线性采样，越界按 clamp 复制边缘；
- `sx = src_width / dst_width`，`sy` 同理，使用实际尺寸而非缩放因子，避免取整漂移；
- 每行按 `stride` 定位起始地址，不假设 `stride == width * 4`；
- 目标缓冲在 `OcrEngine` 内复用，容量不足时才重新分配。

### 5.2 检测输入尺寸

```text
short = min(w, h)
long  = max(w, h)
r = short < 960 ? 960.0 / short : 1.0
if long * r > 1600 { r = 1600.0 / long }
tw = max(32, round(w * r / 32) * 32)
th = max(32, round(h * r / 32) * 32)
```

检测输入与概率图尺寸不同时，回映射始终使用 `原图宽 / 概率图宽`。

### 5.3 检测推理

- 输入张量 `[1,3,th,tw]`，f32；
- 会话串行调用，`intra_threads` 取物理核心数的一半，`inter_threads` 为 1；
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
10. 高宽比不小于 1.5 时交换宽高，作为竖排文字处理。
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
    "input": "x",
    "output": "fetch_name_0",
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
    "input": "x",
    "output": "fetch_name_0",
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
4. 检测输出为 4 维且第 2 维为 1。
5. manifest 中引用的文件存在于模型目录。

任何一项失败都返回可读错误，包含模型名、版本与具体字段，不做静默降级。

## 7. 模型打包

开发期脚本 `tools/fetch_ocr_models.py` 负责生成模型目录，运行时不下载：

1. 从 HuggingFace 下载 `PaddlePaddle/PP-OCRv6_small_det_onnx` 与 `PP-OCRv6_small_rec_onnx` 的 `inference.onnx` 与 `inference.yml`。
2. 从识别模型的 `inference.yml` 解析 `PostProcess.character_dict`，写为 `charset.txt`。
3. 从同一份 yml 解析检测阈值，与预处理器参数一起写入 manifest。
4. 计算所有文件的 SHA-256。
5. 输出到 `models/pp-ocrv6-small/1.0.0/`。

```text
models/pp-ocrv6-small/1.0.0/
  manifest.json
  det.onnx
  rec.onnx
  charset.txt
```

字符表必须随模型一起版本化。官方 ONNX 没有 `character` 元数据，不能依赖运行时从模型读取。

解析字符表时按换行切分，只去掉行尾的 `\r`，不要做 trim：v6 字典的第一项是全角空格，trim 会直接破坏索引。字符数按 Unicode 标量值统计，不按字节数。

## 8. 线程、取消与内存

- `OcrEngine` 在 OCR 线程创建并持有，收到任务时调用 `run`，主线程只发送请求和接收结果。
- 会话配置：`intra_threads` 默认物理核心数的一半，`inter_threads` 为 1，关闭 CPU 内存池。
- 取消在第一版只检查阶段边界。单次推理通常在 200ms 内，旧结果由请求代号丢弃。升级路径是把 `Arc<RunOptions>` 交给 pipeline，在推理过程中调用 `terminate()`。
- 预处理、裁剪、识别输入三块缓冲在 `OcrEngine` 内复用，按容量增长，不随任务释放。
- 空闲卸载由 pipeline 触发：丢弃 `OcrEngine` 即释放会话，下次使用时重新加载。重载耗时计入下一次请求，需要单独统计。

## 9. 错误与日志

```rust
#[derive(Debug, thiserror::Error)]
pub enum OcrError {
    #[error("模型加载或推理失败: {0}")]
    Session(#[from] ort::Error),

    #[error("manifest 字段 {field} 无效: {detail}")]
    Manifest { field: &'static str, detail: String },

    #[error("{what} 形状不符: 期望 {expected}, 实际 {got}")]
    ShapeMismatch { what: &'static str, expected: String, got: String },

    #[error("字典与模型不匹配: 输出 {output_dim} 类, 字典 {charset_len} 字符")]
    CharsetMismatch { output_dim: usize, charset_len: usize },

    #[error("检测输出不是概率图, 最大值 {max}")]
    NotProbabilityMap { max: f32 },

    #[error("已取消")]
    Cancelled,
}
```

- 每次 `run` 建立一个 tracing span，包含图像尺寸、各阶段耗时、检出与保留框数、批次数。
- 不记录识别文本内容，避免日志泄露截图内容。
- 模型相关错误在 UI 层转换为"模型缺失或损坏，请重新安装模型"；推理错误转换为"OCR 失败"，并附日志路径。

## 10. 性能与验收

| 指标 | 目标 |
|------|------|
| 检测 | ≤ 90ms，150 万像素以内 |
| 识别 | ≤ 180ms，10 行 |
| OCR 总计 | ≤ 250ms |
| 常驻内存增量 | ≤ 120MB |

- 提供 `bench-ocr` 子命令，输入图片目录，输出各阶段耗时分布与峰值内存。
- 基准数据必须标注图像尺寸与屏幕缩放比例，Retina 与 100% 缩放的数字不可混用。
- 首次基准测试的用途是决定默认档位（small 或 tiny）、检测短边与线程数；在此之前不调优 SIMD。

## 11. 测试

不依赖模型的单测：

- 预处理：固定 BGRA 输入，校验平面顺序、归一化数值、stride 处理。
- 检测后处理：手工构造概率图，校验连通域、最小外接矩形、置信度、unclip 与排序。
- 裁剪：给定四边形与图像，校验输出尺寸与角点采样。
- CTC：手工 logits，校验去重、blank 跳过、末尾空格与置信度。
- 字典：加载、索引越界、`append_space`。
- 阅读顺序：多行多列的框坐标。

端到端回归：

- 固定样例：中英混排、深色终端、小字设置面板、竖排/斜排文字各一张。
- 期望结果保存为 JSON，文本要求全等，框要求 IoU > 0.9。
- 模型不在仓库中，测试通过 `SNAPFLOW_MODEL_DIR` 开启；未设置时跳过并打印提示，CI 上不下载模型。
- 样例图由项目自有界面或开源界面截取，不包含个人信息。

## 12. 实施顺序

1. `charset` + `ctc` + 单测。
2. `db`（连通域、最小外接矩形、unclip、置信度）+ 单测。
3. `preprocess` + `crop` + 单测。
4. `model` manifest 解析与校验。
5. `detect` / `recognize` 会话封装，跑通单张图。
6. `engine` 编排、分批、统计、取消。
7. 基准、回归样例、文档修订。

每一步以对应单测通过和一次真实图片的可视化输出为验收标准。

## 13. 限制与风险

- v6 small 的 CPU 延迟尚无实测数据，可能超出预算。
- CoreML 对 RepLKFPN 的大核 depthwise 卷积可能切分较差，macOS 上不一定比 CPU 快。
- 连通域与 `findContours` 在内孔和粘连字符上行为不同，属于有意取舍。
- 超长文本行会被压缩到 3200 宽，精度下降。
- 检测按整图缩放，Retina 全屏区域仍可能出现小字丢失；分块检测未实现。
- 字符表来自模型包的 `inference.yml`，模型改版时需要重新生成并更新 manifest。
- 模型许可与再分发条件需在打包前确认。
