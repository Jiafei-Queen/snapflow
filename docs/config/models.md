# 模型配置

`config.toml` 的 `[models]` 段：

```toml
[models]
active = "pp-ocrv6-small"   # 当前 OCR 模型，默认 pp-ocrv6-small
```

- 可选值：`pp-ocrv6-tiny`、`pp-ocrv6-small`、`pp-ocrv6-medium`。
- 缺省值与旧配置没有 `[models]` 段时使用 `pp-ocrv6-small`。
- 启动时会校验 `active` 是否属于内置模型目录；未知模型会报错并指出配置路径。
- 模型文件位于 `config.toml` 所在目录的 `models/<name>/<version>/`，下载与切换方式见[OCR 模型下载与管理](../models/design.md)。
- 环境变量 `SNAPFLOW_MODEL_DIR` 的优先级高于 `[models] active`，设置后只加载该环境变量指定的具体模型目录，不再使用配置目录下的模型。
- 控制台“模型”页的“设为当前”和 `snapflow models install` 在需要时会更新此配置项并整份写回，手写注释不会保留。
- 配置仍拒绝未知字段与语法错误。
