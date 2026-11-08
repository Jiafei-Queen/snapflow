# SnapFlow

SnapFlow 是桌面截图工具，在框选后提供本机 OCR 与翻译，并允许用 Lua 脚本调整处理流程。

当前仓库已实现 OCR 子系统的最小可用版本：输入一张图片，输出按阅读顺序排列的文本块。

## 快速开始

```bash
# 1. 下载 PP-OCRv6 small 模型并生成 manifest（约 30MB，仅开发期执行）
python3 tools/fetch_ocr_models.py --tier small

# 2. 识别图片
cargo run --release -- ocr screenshot.png

# 3. 输出带坐标和置信度的 JSON
cargo run --release -- ocr screenshot.png --json

# 4. 查看各阶段耗时
cargo run --release -- bench-ocr screenshot.png --rounds 5
```

模型默认从 `models/pp-ocrv6-small/1.0.0/` 加载，也可以用 `--model` 或环境变量 `SNAPFLOW_MODEL_DIR` 指定。

## 文档

- [架构设计](docs/architecture.md)
- [OCR 设计](docs/ocr/design.md)

## 测试

```bash
cargo test
```

端到端测试需要模型与样例图：

```bash
SNAPFLOW_MODEL_DIR=models/pp-ocrv6-small/1.0.0 \
SNAPFLOW_OCR_TEST_IMAGE=/path/to/screenshot.png \
cargo test --test ocr_e2e -- --nocapture
```
