# 翻译与译画面板

翻译模式（`ocr_to_translate` 热键 / 控制台“OCR 到翻译”）在框选确认后依次完成：

```text
冻结帧选区 → OCR（保留文本块几何 + RGBA 裁剪图）
  → 段落分组 → 本地翻译（Opus-MT ONNX）→ 底图修复 + 译文排版
  → 翻译窗口显示在选区旁
```

实现位于 `src/translate/`，主线程编排在 `src/app/mod.rs`。所有排版几何在裁剪图的**物理像素坐标系**中计算，显示时再乘以 `zoom / display_scale` 换算为窗口逻辑坐标。

## 翻译后端

当前实现本地 Opus-MT（Marian）ONNX 后端，按语言对懒加载：

| 语言对 | 目录名 | 来源仓库 | 文件 |
|--------|--------|----------|------|
| 英 → 中 | `opus-mt-en-zh` | `Xenova/opus-mt-en-zh` | `encoder.onnx`、`decoder.onnx`（合并式 KV 缓存 int8 量化）、`tokenizer.json`、`config.json` |
| 中 → 英 | `opus-mt-zh-en` | `Xenova/opus-mt-zh-en` | 同上 |

- 模型放在与 OCR 模型相同的 `models/` 根目录下：`<models>/opus-mt-en-zh/1.0.0/`；`manifest.json` 记录文件 SHA-256，加载前校验。
- 解码实现位于 `src/translate/decode.rs`，默认使用合并式 KV 缓存解码器（`decoder_model_merged_quantized.onnx`）：首步计算编码器 cross-attention K/V 并在后续步骤零拷贝复用，每步仅前向 1 个新 token。若本地仍是旧版无缓存 `decoder.onnx`，加载时通过输入签名自动检测并回退到无缓存批量贪心解码与单词束搜索回退。
- 多段翻译通过 `LocalTranslator::translate_batch` 按 token 长度升序分批（合并式 KV 缓存束搜索每批上限 6 段、旧版无缓存贪心上限 12 段，且避免极短标签与长段落混批）执行批量编码与解码；合并式 KV 缓存路径统一使用标准批量束搜索（束宽 4，仅前 4 名的 EOS 进入完成队列，结合分枝定界早停与段落完成即时压缩，同段各束零拷贝复用编码器 K/V 与隐藏状态）。
- 英→中模型需要句首目标语言标记 `>>cmn_Hans<<`，输入前会补入对应 token id，否则会漏译第二句或输出残缺。
- 极短词条上偶尔会出现无限重复同一词片而不输出 EOS；检测到尾部连续循环（单 token 至少 4 次、2–3 token 周期至少 3 次）时过滤或截断循环，既避免误杀中文叠词与省略号，又迅速止损。
- tokenizer.json 中的 `Precompiled` 归一化器缺少 charsmap，加载前在内存里替换为等价的 `NFKC`。
- 同一时间只保留一个语言对会话，切换语言对时释放旧会话。

### CPU 推理基准（Apple M4 Max，7 线程）

对比原始串行无缓存贪心、KV 缓存批量贪心与当前 KV 缓存批量束搜索（`beam=4`，`quantized` int8 权重）：

| 场景 | 原始无缓存贪心 | KV 缓存批量贪心 | KV 缓存批量束搜索（当前） |
|------|--------------:|---------------:|-------------------------:|
| `en-zh` 冷加载 + 首句 | 563.9 ms | 394.3 ms | ~495 ms |
| `en-zh` 单词标签（`Comfortable`） | 124.8 ms | 26.0 ms | ~29 ms |
| `en-zh` 短语（`Open SnapFlow settings`） | 58.2 ms | 48.7 ms | ~44 ms |
| `en-zh` 中等句子 | 171.8 ms | 125.1 ms | ~127 ms |
| `en-zh` 长段落（约 60 tokens） | 707.2 ms | 388.0 ms | ~290 ms |
| `en-zh` 12 段截图场景 | 900.7 ms | 144.8 ms | ~381 ms |
| `zh-en` 中等句子 | 361.0 ms | 228.9 ms | ~205 ms |
| `zh-en` 8 段截图场景 | 509.4 ms | 137.3 ms | ~360 ms |

> 启用批量束搜索（`beam=4`）后，在保持 108 MB int8 权重与 ~800 MB 峰值 RSS 不变的前提下，消除了 `Cancel → 取消( L)`、漏译分句等典型贪心劣化，英→中评测集与 `fp32 + beam=4` 译文的逐字一致率由 42.9% 提升至 71.4%；单句延迟与贪心持平或更短，多段整图保持在 ~360–380 ms。
> 旧版无缓存 `decoder.onnx` 仍可通过多段批处理获益；重新执行 `snapflow models install translate:opus-mt-<pair>:1.0.0 --force` 可升级至合并式 KV 缓存权重。
> 本地 Opus-MT 保持在 CPU 上执行，不启用 macOS CoreML GPU；完整分区诊断与对比数据见 [CoreML GPU 评估记录](coreml-gpu-evaluation.md)。

### 语言路由与预处理

- 目标语言来自配置 `[translate] target`（默认 `zh`）。
- 源语言按选区全部文本自动判断：出现汉字/假名/谚文视为中文，否则为英文。若原文已是目标语言，则自动译为另一种支持的语言（例如目标 `zh` 但原文是中文时译为英文）。
- 逐段翻译前会保护 ASCII 片段，避免模型误译或产生幻觉：中→英保护所有 ASCII 片段，英→中只保护路径、版本号、驼峰名等技术性 token（占位符 `QX0`、`QX1`…，译后还原；纯技术 token 直接原样保留）。
- 已经属于目标语言的片段（如英→中时的纯英文路径、纯中文段落中的英文词）原样保留；只有符号/图标的 OCR 块不参与翻译，底图与原文像素不动。

## 段落分组

`src/translate/segment.rs` 把阅读顺序的 OCR 文本块合并为段落：纵向相邻、高度相近（0.65–1.55 倍）、垂直间距在块高 -0.25–0.85 倍之间，且有水平重叠或左边缘对齐时视为同一段。段落是翻译与排版的单位；相邻行拼接时中文不加空格、英文加一个空格。

## 底图修复与译文排版

`src/translate/scene.rs` 的 `prepare_scene` 为每个段落选择“原位替换”或“卡片覆盖”：

1. **背景估计**：在文本框外扩 1.5×scale 到 +3×scale 的环带里取逐通道中位数，要求至少 80% 的像素与中位数相差 ≤ 20。纯色或弱渐变背景（常见于 UI）通过；照片、纹理、棋盘格等复杂背景不通过，直接走卡片。
2. **原位替换**：用估计出的背景色填充原文字块区域。可用区域从原文字块向右、向下延伸到相邻空白（遇到非背景像素、其他文本块或裁剪图边界即停止），因此短标签可以借用同行空白放下更长的译文。字号从原文字高的 0.78 倍开始，按宽度折行并逐步缩小，下限为 9pt（逻辑）；仍放不下则退到卡片。文字颜色按背景相对亮度选深墨或浅瓷，保证对比度。
3. **卡片覆盖**：不能原位替换时，在原文位置附近绘制浅瓷底、主色描边的不透明卡片，译文折行并缩小到放下为止（下限 6.75pt），盒子始终尽量覆盖原始文本范围并钳制在裁剪图内。
4. 底图同时保留一份原始裁剪图，用于窗口内“显示原文 / 显示译文”切换。

## 翻译窗口

`ui/translate.slint` 使用实时场景叠加：Slint 显示修复后的底图（`Image`），再按 `items` 以绝对定位的 `Rectangle` + `Text` 绘制译文。窗口尺寸、舞台与图片几何、条目坐标都在 Rust 中算好，Slint 不做布局推断。

- 布局：顶部 34px 标题栏（标题、状态文字、拖动区）→ 舞台（裁剪图按 `zoom / display_scale` 换算的 1:1 逻辑尺寸；最小窗口宽 460，过窄的裁剪图最高放大 2 倍）→ 底部 58px 操作栏。
- 操作：显示原文 / 显示译文、复制原文、复制译文、关闭（Esc 或按钮）。复制结果在标题栏状态区提示。
- 翻译进行中：窗口立即出现并显示原始裁剪图与“翻译中…”，复制译文禁用；结果到达后替换为修复底图与叠字，译文为空时显示“没有可显示的译文”。
- 位置：优先放在选区右侧，其次左侧、下方、上方，与选区间隔 12px、与显示器边缘间隔 8px；都放不下时选空间最大的一侧，允许窗口部分压住选区。窗口可拖动。
- 新一次触发会取消进行中的翻译并关闭旧窗口；关闭窗口恢复此前前台应用，桌面常驻实例继续监听。

## 命令行入口（`snapflow translate`）

`snapflow translate` 在桌面构建与无头 CLI 构建中均可用，支持文本（默认 `--text`）与图片（`--image`）输入，以及文件与 `stdin`/`stdout`：

```text
snapflow translate [OPTIONS] [INPUT]...
```

- **输入与输出**：位置参数为文件路径，省略或传入 `-` 时从 `stdin` 读取；默认输出译文到 `stdout`，传入 `-o`/`--output <FILE>` 可写入文件（`-` 代表 `stdout`）。`--json` 输出结构化 JSON（单输入为对象，多输入为数组）。
- **模态与防误用**：默认按 UTF-8 文本处理（`--text`），传入 `--image` 时先执行 OCR、段落分组再翻译并输出译文文本（不合成译图）。`--text` 与 `--image` 互斥；`--ocr-model`、`--force-gpu` 与 `--force-cpu` 仅允许配合 `--image` 使用。`--text` 模式下遇到图片二进制头时会在 UTF-8 解码错误中提示改用 `--image`。
- **语言路由（`--from` / `--to`）**：
  - 均省略时：读取配置 `[translate] target`（默认 `zh`），自动检测源语言，若原文已是目标语言则自动译为另一种语言；
  - 仅指定 `--from <zh|en>`：自动译为另一种支持语言；
  - 仅指定 `--to <zh|en>`（或 `--from auto --to <zh|en>`）：只翻译非目标语言的文本行/段落，已是目标语言的内容原样保留；
  - 同时指定 `--from` 与 `--to`：要求两者不同，严格按指定方向翻译。
- **模型路径与校验**：`--model <DIR>` 指定翻译模型根目录（优先级高于 `SNAPFLOW_TRANSLATE_MODEL_DIR` 与配置默认目录）；`--image` 模式下 `--ocr-model <DIR>` 指定 OCR 模型目录；`--no-verify` 跳过模型哈希校验；`--threads <N>` 指定推理线程数。

## 模型管理

```text
snapflow models list [--json]
snapflow models install translate:opus-mt-<pair>:1.0.0 [--force]
snapflow models uninstall translate:opus-mt-<pair>:1.0.0
```

- 翻译模型与 OCR 模型共用 `snapflow models list/install/uninstall`，模型 id 为 `translate:opus-mt-en-zh:1.0.0` / `translate:opus-mt-zh-en:1.0.0`；`list` 同时列出 OCR 与翻译模型。
- 默认安装到配置目录下的 `models/opus-mt-<pair>/1.0.0/`，与 OCR 模型共用根目录；写入前先进入 `models/.staging`，校验通过后原子替换。
- 控制台“模型”页的翻译区域提供同样的模型管理（下载/重新下载/删除，二次点击确认删除，后台下载显示进度），以及目标语言切换（写入 `[translate] target`，下一次翻译生效）。
- 环境变量 `SNAPFLOW_TRANSLATE_MODEL_DIR` 覆盖翻译模型根目录，便于测试或手动放置模型；覆盖时控制台只展示该目录并禁用翻译模型的下载与删除。
- 翻译失败（模型未安装、哈希不匹配、推理错误）会在翻译窗口标题栏显示原因并写入控制台最近错误；模型未安装错误会提示对应的 `snapflow models install translate:<name>:<version>` 命令。

## 配置

见[翻译配置](../config/translate.md)。

## 待办

- 远程 OpenAI 兼容翻译后端及其配置、密钥管理与回退。
- 翻译缓存、历史记录。
- 旋转文本框的贴合渲染、复杂背景的真正底图修复。
