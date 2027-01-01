# 持续集成（GitHub Actions）

工作流位于 `.github/workflows/`，所有构建、测试与打包均通过 [`mach`](mach.md) 完成，本地可用相同命令复现。

## 测试：`ci.yml`

触发：推送到 `main` / `master`，以及所有 Pull Request（同一引用的旧运行会被取消）。

| Job | 运行环境 | 内容 |
|-----|----------|------|
| `test` | ubuntu / macos / windows（x64） | `./mach test all`（Windows 先执行 `fetch ort`） |
| `lint` | ubuntu | `./mach check --fmt` |

真实用例（`ocr-e2e`、`translate-e2e`）依赖模型文件，暂不接入 CI。

## 发布：`release.yml`

触发：推送 `v*` 标签。标签版本（去掉 `v`）必须与 `Cargo.toml` 的 `version` 一致，否则构建失败。

在原生 runner 上构建 5 个目标，不做交叉编译（上游 ONNX Runtime 自 1.24 起已停止发布 macOS x64 预构建二进制，因此 macOS 仅构建 arm64）：

| 目标 | Runner |
|------|--------|
| Windows x64 / arm64 | `windows-latest` / `windows-11-arm` |
| macOS arm64 | `macos-latest` |
| Linux x64 / arm64 | `ubuntu-latest` / `ubuntu-24.04-arm` |

各平台产物：

| 平台 | 桌面包 | 完整单二进制 | 精简 CLI |
|------|--------|--------------|----------|
| Windows | `SnapFlow-<ver>-windows-<arch>-setup.exe` | `...-portable.exe` | `snapflow-cli-*.zip` |
| macOS | `SnapFlow-<ver>-macos-<arch>.zip`（ad-hoc 签名 `.app`） | — | `snapflow-cli-*.tar.gz` |
| Linux | `snapflow_<ver>_<arch>.deb` | `...-portable.tar.gz` | `snapflow-cli-*.tar.gz` |

全部产物与 `SHA256SUMS` 汇总后发布到 GitHub Release。Release 说明由 `.github/release-notes.md`（三种形态的区别与文件对照表）加自动生成的更新日志拼接而成，修改该文件即可自定义。

## 当前限制

- macOS 仅 ad-hoc 签名且未公证，Windows 安装包未签名。
- 发布流程尚未在真实标签上验证，首次发布前建议用测试标签预演。
