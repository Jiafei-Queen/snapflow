# 通用设置

`config.toml` 的 `[general]` 段由控制台“设置”页读写：

```toml
[general]
open_console_on_launch = true   # 启动时打开控制台；false 时只驻留菜单栏图标
launch_at_login = false         # 登录时启动（snapflow desktop start）
onboarding_completed = false    # 首次引导完成标记
ocr_use_gpu = false             # 试验性：默认启用 GPU 加速 OCR（--force-gpu / --force-cpu 可覆盖）
```

- 缺省值如上，旧配置没有 `[general]` 段或缺少字段仍可加载。
- `ocr_use_gpu` 默认 `false`；设为 `true` 后，桌面常驻、截屏、`ocr` 与 `translate --image` 默认使用 GPU 推理，命令行传入 `--force-cpu` 可临时回退 CPU，传入 `--force-gpu` 可强制启用 GPU（两者互斥）。若当前构建未编译对应 GPU 后端，控制台“设置”页会禁用开启该开关；若配置文件手动设为 `true`，执行 OCR 时将显式报错 `UnsupportedGpu`。
- 控制台保存设置时整份写回 `config.toml`（原子替换临时文件，符号链接配置会写入其真实目标）；手写注释不会保留。
- 配置仍拒绝未知字段与语法错误，非法配置在启动时报错并指出字段。
- 热键项见[热键与配置](hotkeys.md)，模型选择见[模型配置](models.md)。
