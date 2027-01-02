# 模型配置

`config.toml` 的 `[models]` 段及其子段：

```toml
[models]
active = "pp-ocrv6-small"   # 当前 OCR 模型，默认 pp-ocrv6-small

[models.ocr]
load = "lazy"               # lazy（默认）| eager（常驻启动时后台预加载）
retention = "always"        # always（默认）| idle | immediate
idle_timeout_secs = 300     # retention = "idle" 时生效，正整数秒，默认 300（5 分钟）

[models.translate]
load = "lazy"               # lazy（默认）| eager（按 [translate] target 预加载主方向）
retention = "always"        # always（默认）| idle | immediate
idle_timeout_secs = 300     # retention = "idle" 时生效，正整数秒，默认 300（5 分钟）
```

- `active`：可选值 `pp-ocrv6-tiny`、`pp-ocrv6-small`、`pp-ocrv6-medium`；缺省值与旧配置没有 `[models]` 段时使用 `pp-ocrv6-small`。启动时会校验 `active` 是否属于内置模型目录，未知模型会报错并指出配置路径。
- `[models.ocr]` 与 `[models.translate]`：分别控制 OCR 与本地翻译模型的启动加载与内存释放策略，旧配置省略时自动使用默认值（`lazy` + `always` + `300`）：
  - `load`：
    - `lazy`：首次使用时再加载到内存。
    - `eager`：桌面常驻模式下启动时在后台预加载（翻译模型按 `[translate] target` 预加载对应主方向：`zh` 预加载 `en-zh`，`en` 预加载 `zh-en`）；模型未安装时静默跳过。一次性截屏与 CLI 命令不触发启动预加载。
  - `retention`：
    - `always`：加载后一直常驻内存，直到切换模型、修改设备/线程或手动释放。
    - `idle`：闲置达到 `idle_timeout_secs` 后由工作线程自动释放；期间有新任务会刷新计时。
    - `immediate`：每次推理完成后立即释放推理会话。若同时启用 `eager`，启动时预热一次以加速首次使用，首次推理完成后释放。
  - `idle_timeout_secs`：必须为正整数（`0` 或负数在加载时报错）；切到 `always` 或 `immediate` 时会保留该数值，切回 `idle` 时沿用。
- 模型文件位于 `config.toml` 所在目录的 `models/<name>/<version>/`，下载与切换方式见[模型下载与管理](../models/design.md)。
- 环境变量 `SNAPFLOW_MODEL_DIR` 的优先级高于 `[models] active`，设置后只加载该环境变量指定的具体模型目录，不再使用配置目录下的模型。
- 控制台“模型”页的“设为当前”和 `snapflow models install` 在需要时会更新此配置并整份写回，手写注释不会保留。
- 配置仍拒绝未知字段与语法错误。
