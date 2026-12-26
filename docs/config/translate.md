# 翻译配置

`config.toml` 的 `[translate]` 段：

```toml
[translate]
backend = "local"   # 当前仅支持 local（Opus-MT ONNX）
source = "auto"     # 当前仅支持 auto（按选区文字自动判断中/英）
target = "zh"       # zh | en
```

- `backend`：翻译后端。当前仅支持 `local`；其他值会让 `snapflow run` 在启动时报错并指出字段。
- `source`：源语言。当前固定为 `auto`：包含汉字/假名/谚文的选区判为中文，否则判为英文；当原文已是 `target` 时自动译为另一种支持语言。
- `target`：期望目标语言，支持 `zh` 与 `en`，默认 `zh`。
- 未知字段与非法取值会被拒绝，报错会指出 `[translate]` 字段。

翻译模型位于配置目录下的 `models/opus-mt-<pair>/1.0.0/`，可用 `snapflow models install translate:opus-mt-en-zh:1.0.0` / `translate:opus-mt-zh-en:1.0.0` 下载，也可以在控制台“模型”页切换目标语言并管理模型；用 `SNAPFLOW_TRANSLATE_MODEL_DIR` 可指定翻译模型根目录。实现说明见[翻译与译画面板](../translate/design.md)。
