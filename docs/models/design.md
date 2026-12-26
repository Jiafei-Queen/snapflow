# 模型下载与管理

SnapFlow 内置官方 PP-OCRv6 三档 ONNX 模型（tiny / small / medium）与本地 Opus-MT 英中互译模型（en-zh / zh-en），OCR 与翻译模型可以在控制台“模型”页或 CLI 统一管理。下载逻辑由 Rust 实现，不再要求运行 Python 脚本。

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

如果设置了环境变量 `SNAPFLOW_MODEL_DIR`，SnapFlow 只加载该目录指向的具体 OCR 模型版本目录，忽略 `[models] active` 与默认模型根目录；此时 OCR 模型的安装、删除与切换会被拒绝，控制台仅展示该覆盖目录的状态。翻译模型根目录可用 `SNAPFLOW_TRANSLATE_MODEL_DIR` 单独覆盖，覆盖期间禁用翻译模型的下载与删除。

模型来源为 HuggingFace 上的 PaddlePaddle 官方仓库（`PP-OCRv6_{tier}_{det,rec}_onnx` 的 `inference.onnx` 与 `inference.yml`）。当前只校验下载后生成的文件哈希，不固定上游官方文件的指纹。

## CLI

```text
snapflow models list [--json]
snapflow models install <model-id> [--force]
snapflow models uninstall <model-id> [--force]
```

模型 id 统一为 `<type>:<name>[:<version>]`，省略版本时使用内置版本：

- OCR：`ocr:pp-ocrv6-tiny:1.0.0`、`ocr:pp-ocrv6-small:1.0.0`、`ocr:pp-ocrv6-medium:1.0.0`（也接受 tier 简写如 `ocr:small`）。
- 翻译：`translate:opus-mt-en-zh:1.0.0`、`translate:opus-mt-zh-en:1.0.0`（也接受语言对简写如 `translate:en-zh`）。

- `list`：同时展示 OCR 与翻译模型，包括模型 id、版本、安装状态、绝对路径和当前 OCR 模型标记；`--json` 输出 `models` 数组，每项带 `type` 与 `id`。若设置了对应的覆盖环境变量，只展示该覆盖目录的状态。
- `install`：下载并校验模型，完成后打印模型的绝对路径。安装 OCR 模型时，若当前配置的模型尚未就绪，会把新安装的模型设为当前模型；已有有效模型时保持当前选择。`--force` 重新下载并覆盖。已存在但校验失败时必须使用 `--force` 重试。
- `uninstall`：删除对应模型目录并打印已删除的绝对路径。删除当前 OCR 模型默认会被拒绝，`--force` 才允许；删除后配置仍指向该名称，需要重新安装或在控制台切换。

## 控制台与首次引导

控制台“模型”页统一管理 OCR 与翻译模型：

- OCR 区域列出 tiny / small / medium 三档的状态、版本、绝对路径与当前模型标记；翻译区域提供目标语言（中文 / English）切换和 en-zh / zh-en 两个翻译模型，目标语言写入 `[translate] target` 并在下一次翻译生效。
- 未安装模型可点击“下载”，下载中在卡片内显示文件与进度；OCR 模型已安装后可“设为当前”，两类模型都可“重新下载”或“删除”。
- 删除需要再次点击“确认删除”；删除当前 OCR 模型后下一次 OCR 需要重新下载其他模型。
- 下载或删除失败会在提示条显示原因并写入诊断页的最近错误。
- “模型文件夹”打开模型根目录（包含各模型版本子目录）。

首次引导的“模型”步骤在模型未就绪时提供“下载模型”按钮，点击后原地展示下载进度；成功后页面与提示条都会显示模型已下载到的绝对路径，主按钮转为“下一步”。下载失败可重试，也可手动把模型放入模型目录后点击“重新检查”。设置 `SNAPFLOW_MODEL_DIR` 时步骤仅提示检查指定目录，不提供下载。

概览页的 OCR 模型卡片展示当前模型状态，并提供“下载模型 / 重新下载模型”“模型文件夹”“模型管理”“重新检查”。下载、切换模型或删除当前模型后，OCR 工作线程会卸载旧会话并在下一次识别时重新加载当前模型，无需重启应用。

## 翻译模型

翻译模型（Opus-MT 英中互译）与 OCR 模型共用 `models/` 根目录，目录名为 `opus-mt-en-zh` / `opus-mt-zh-en`，通过同一组 `snapflow models list/install/uninstall` 与 `translate:<name>:<version>` 模型 id 管理，详见[翻译与译画面板](../translate/design.md)。

## 文档

- 配置项：[模型配置](../config/models.md)
- 界面说明：[控制台](../ui/console.md)
- 翻译模型与译画面板：[翻译与译画面板](../translate/design.md)
