# OCR 模型下载与管理

SnapFlow 内置官方 PP-OCRv6 三档 ONNX 模型（tiny / small / medium），可以在控制台或 CLI 下载、切换和删除。下载逻辑由 Rust 实现，不再要求运行 Python 脚本。

## 目录与默认路径

模型根目录是 `config.toml` 所在目录下的 `models`，例如：

- Linux / macOS：`$XDG_CONFIG_HOME/snapflow/models` 或 `~/.config/snapflow/models`
- Windows：`%APPDATA%\snapflow\models`

每个模型按名称与版本存放：

```text
<models>/pp-ocrv6-small/1.0.0/
  manifest.json
  det.onnx
  rec.onnx
  charset.txt
```

`manifest.json` 记录文件 SHA-256 与检测/识别参数，参数从官方 `inference.yml` 提取（字符字典、后处理阈值、归一化均值方差、识别输入尺寸等）。下载先写入 `models/.staging`，全部文件下载并校验通过后原子替换最终目录；失败不会留下半成品。

当前模型由配置项 `[models] active` 决定，默认 `pp-ocrv6-small`，详见[模型配置](../config/models.md)。应用与 CLI 都只使用当前模型目录。

如果设置了环境变量 `SNAPFLOW_MODEL_DIR`，SnapFlow 只加载该目录指向的具体模型版本目录，忽略 `[models] active` 与默认模型根目录。此时 `snapflow models` 的 `install` / `uninstall` 以及控制台中的下载、删除、切换操作都会被拒绝，控制台仅展示该覆盖目录的状态。

模型来源为 HuggingFace 上的 PaddlePaddle 官方仓库（`PP-OCRv6_{tier}_{det,rec}_onnx` 的 `inference.onnx` 与 `inference.yml`）。当前只校验下载后生成的文件哈希，不固定上游官方文件的指纹。

## CLI

```text
snapflow models list [--json]
snapflow models install <tiny|small|medium> [--force]
snapflow models uninstall <tiny|small|medium> [--force]
```

- `list`：显示模型根目录、三档模型、版本、安装状态、绝对路径和当前模型标记；`--json` 输出结构化信息。若设置了 `SNAPFLOW_MODEL_DIR`，只展示该目录的状态。
- `install`：下载并校验模型，完成后打印模型的绝对路径。若当前配置的模型尚未就绪，会把新安装的模型设为当前模型；已有有效模型时保持当前选择。`--force` 重新下载并覆盖。已存在但校验失败时必须使用 `--force` 重试。
- `uninstall`：删除对应模型目录并打印已删除的绝对路径。删除当前模型默认会被拒绝，`--force` 才允许；删除后配置仍指向该名称，需要重新安装或在控制台切换。

模型名同时支持 tier（`small`）与完整名称（`pp-ocrv6-small`）。

## 控制台与首次引导

控制台侧边栏新增“模型”页：

- 列出 tiny / small / medium 三档的状态、版本、绝对路径与当前模型标记。
- 未安装模型可点击“下载”，下载中在卡片内显示文件与进度；已安装模型可“设为当前”“重新下载”“删除”。
- 删除需要再次点击“确认删除”；删除当前模型后下一次 OCR 需要重新下载其他模型。
- 下载或删除失败会在提示条显示原因并写入诊断页的最近错误。
- “模型文件夹”打开模型根目录（包含各模型版本子目录）。

首次引导的“模型”步骤在模型未就绪时提供“下载模型”按钮，点击后原地展示下载进度；成功后页面与提示条都会显示模型已下载到的绝对路径，主按钮转为“下一步”。下载失败可重试，也可手动把模型放入模型目录后点击“重新检查”。设置 `SNAPFLOW_MODEL_DIR` 时步骤仅提示检查指定目录，不提供下载。

概览页的 OCR 模型卡片展示当前模型状态，并提供“下载模型 / 重新下载模型”“模型文件夹”“模型管理”“重新检查”。下载、切换模型或删除当前模型后，OCR 工作线程会卸载旧会话并在下一次识别时重新加载当前模型，无需重启应用。

## 文档

- 配置项：[模型配置](../config/models.md)
- 界面说明：[控制台](../ui/console.md)
