# 通用设置

`config.toml` 的 `[general]` 段由控制台“设置”页读写：

```toml
[general]
open_console_on_launch = true   # 启动时打开控制台；false 时只驻留菜单栏图标
launch_at_login = false         # 登录时启动（snapflow desktop start）
onboarding_completed = false    # 首次引导完成标记
```

- 缺省值如上，旧配置没有 `[general]` 段仍可加载。
- 控制台保存设置时整份写回 `config.toml`（原子替换临时文件，符号链接配置会写入其真实目标）；手写注释不会保留。
- 配置仍拒绝未知字段与语法错误，非法配置在启动时报错并指出字段。
- 热键项见[热键与配置](hotkeys.md)，模型选择见[模型配置](models.md)。
