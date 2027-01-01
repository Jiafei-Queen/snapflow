# Opus-MT macOS CoreML GPU 评估记录

评估本地 Opus-MT（Marian 74M）通过 ONNX Runtime CoreML EP（`MLProgram` + `CPUAndGPU` / `All` + 静态维度覆盖 + 编译缓存）在 macOS GPU 上加速的可行性。

## 结论

**不采用 CoreML GPU，保持 Opus-MT 在 CPU 上运行。**

- 现用合并式 KV 缓存解码器（`decoder_model_merged_*.onnx`）顶层由单个 `If` 控制流包裹两棵子图，CoreML EP **0% 接管**，100% 回退到 CPU。
- 即使换用无 `If` 的拆分 FP16 模型（`decoder_model_fp16.onnx` + `decoder_with_past_model_fp16.onnx`），每步增长的 `past_decoder_sequence_length` 仍会触发 Apple E5RT `unbounded dimension` 异常，导致图被切成 14 段，30 步解码耗时长达 **3.5–5.0 s**（比 CPU 慢 10–15 倍）。
- 即使假设进一步改写 ONNX 图、为所有动态维度固定静态桶（包括定长 KV cache + causal padding mask），每组静态桶的**首次编译需要 17.5–22.5 s**、**命中磁盘缓存后的温加载仍需 4.2–5.0 s**，且进程 RSS 升至 **1.8–2.4 GB**，仅换来 30 步解码相对 CPU `quantized` 约 80–180 ms（相对 CPU `fp32` 约 35–90 ms）的理论边际收益，完全不划算。

## 测试环境与模型

- 硬件 / 系统：Apple M4 Max（14 核，10P + 4E），macOS 26.6.2
- 运行时：`ort 2.0.0-rc.15`（CoreML EP：`ModelFormat::MLProgram`、`SpecializationStrategy::FastPrediction`、`low_precision_accumulation_on_gpu(true)`、`with_model_cache_dir`）
- CPU 基线：7 线程（`intra_threads = 7`、`inter_threads = 1`、`GraphOptimizationLevel::Level3`）
- 模型来源：`Xenova/opus-mt-en-zh`
  - `quantized`（当前线上）：`encoder_model_quantized.onnx` (50.4 MB) + `decoder_model_merged_quantized.onnx` (57.4 MB)
  - `fp16` 合并版：`encoder_model_fp16.onnx` (100.2 MB) + `decoder_model_merged_fp16.onnx` (112.9 MB)
  - `fp16` 拆分版（无 `If`）：`decoder_model_fp16.onnx` (112.5 MB) + `decoder_with_past_model_fp16.onnx` (106.4 MB)
  - `fp32` 合并版：`encoder_model.onnx` (200.2 MB) + `decoder_model_merged.onnx` (224.9 MB)

## CoreML 算子分区诊断

| 模型 | 图结构特征 | CoreML 接管节点 | CoreML 分区数 | 说明 |
|------|------------|----------------:|--------------:|------|
| `encoder_fp16`（静态维度） | 纯前馈图 | 353 / 354 (99.7%) | 2 | 几乎全图上 GPU |
| `encoder_quantized`（int8） | `DynamicQuantizeLinear` + `MatMulInteger` | 切碎（67 节点回退 CPU） | 多段 | 动态量化算子不适配 CoreML |
| `decoder_merged_fp16` | 50 `Cast` + 1 顶层 `If` | 0 / 51 (0%) | 0 | 子图内全部 2155 节点退回 CPU |
| `decoder_model_fp16`（拆分首步，静态） | 纯前馈图 | 616 / 617 (99.8%) | 2 | 几乎全图上 GPU |
| `decoder_with_past_fp16`（`past_len` 动态） | 变长 KV 输入 | 切碎（31 节点回退 CPU） | 14 | E5RT 报 `unbounded dimension` |
| `decoder_with_past_fp16`（全静态 `past_len=32`） | 全部维度锁定 | 571 / 571 (100%) | 1 | 单分区融合，但无法直接支持变长自回归 |

## Encoder 实测

| 精度与执行模式 | 冷编译 / 温加载 | `B=1, L=16` | `B=1, L=64` | `B=1, L=128` | `B=6, L=64` | 进程 RSS |
|----------------|----------------:|------------:|------------:|-------------:|------------:|---------:|
| `quantized` CPU 7t（线上） | 70.9 ms | 1.88 ms | 3.44 ms | 5.25 ms | 11.06 ms | 133 MB |
| `fp32` CPU 7t | 61.6 ms | 1.70 ms | 3.21 ms | 5.26 ms | 10.78 ms | ~450 MB |
| `fp16` CPU 7t | 44.8 ms | 5.77 ms | 8.61 ms | 11.70 ms | 26.44 ms | 243 MB |
| `fp16` CoreML GPU（动态） | 574 ms | 6.86 ms | 9.83 ms | 13.27 ms | 27.76 ms | 501 MB |
| `fp16` CoreML GPU（静态桶） | 17.5–18.0 s / 4.2 s | 3.32 ms | 3.03 ms | 2.63 ms | 3.05 ms | 1772 MB |
| `fp16` CoreML All（含 ANE 静态） | 21.0–22.5 s / 4.3 s | 3.98 ms | 2.24 ms | 1.65 ms | 3.31 ms | 1780 MB |

线上 `quantized` CPU 编码器仅需 1.9–11.1 ms（占整句翻译耗时不足 5%），静态 CoreML 在大 batch 下最多省下约 8 ms，但单桶冷编译与温加载代价分别高出 250× 与 60×。

## Decoder 实测（30 步自回归）

模拟 `B=4, encL=32`（单句 `beam=4`）与 `B=24, encL=64`（6 句并发 `beam=4`）的 30 步自回归解码：

| 模型与执行模式 | 冷编译 / 温加载 | `B=4, encL=32`（单步） | `B=24, encL=64`（单步） | 进程 RSS |
|----------------|----------------:|-----------------------:|------------------------:|---------:|
| `merged quantized` CPU 7t（线上） | 132 ms | 156.6 ms（5.20 ms） | 326.4 ms（10.75 ms） | ~800 MB |
| `merged fp32` CPU 7t | 234 ms | 108.5 ms（3.57 ms） | 231.5 ms（7.56 ms） | ~1450 MB |
| `merged fp16` CPU 7t | 148 ms | 323.9 ms（10.78 ms） | 709.3 ms（23.25 ms） | 850 MB |
| `merged fp16` CoreML GPU（动态） | 121 ms | 313.4 ms（10.40 ms） | 721.9 ms（23.62 ms） | 868 MB |
| `split fp16` CPU 7t（无 `If`） | 84 + 69 ms | 264.0 ms（8.73 ms） | 625.5 ms（20.41 ms） | 982 MB |
| `split fp16` CoreML GPU（动态） | 3.3 + 3.5 s | 3496 ms（120.0 ms） | 4143 ms（141.2 ms） | 2134 MB |
| `split fp16` CoreML GPU（部分静态，`past_len` 动态） | 23.8 + 23.0 s | 3990 ms（136.5 ms） | 5012 ms（172.2 ms） | 2698 MB |
| `split fp16` CoreML GPU（全静态上界 `pastL=32`） | 21.1 s / 5.0 s | ~73.3 ms（2.44 ms） | ~140.2 ms（4.67 ms） | 2147–2344 MB |
| `split fp16` CoreML All（全静态上界 `pastL=32`） | 26–31 s / 5–28 s | ~80.9 ms（2.70 ms） | ~129.6 ms（4.32 ms） | 1315–2416 MB |

> `ComputeUnits::All`（含 ANE）在部分静态组合下还会触发 `MILCompilerForANE: ANECCompile() FAILED` 并回退。

## 为什么与 OCR 结论相反

- **OCR（适合 CoreML GPU）**：单次大张量卷积前馈，输入尺寸容易收口到极少数静态桶，计算密度高、无循环步骤，静态 CoreML 可稳定取得 2.3–3.8× 端到端提速。
- **Opus-MT（不适合 CoreML GPU）**：模型规模小（`d_model=512`）、CPU 已足够快；自回归解码包含动态增长的 KV cache 与多维 `(batch, enc_len, past_len)` 组合，强行静态分桶会带来组合爆炸、秒级加载和数 GB 内存开销，综合体验劣于 CPU。
