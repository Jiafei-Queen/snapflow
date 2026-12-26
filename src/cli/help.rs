//! `--help` 输出。

use super::models::model_tiers;

pub(super) fn print_help() {
    let tiers = model_tiers("|");
    let default_model = snapflow::config::DEFAULT_ACTIVE_MODEL;
    println!(
        "\
SnapFlow

Usage:
  snapflow [--force-gpu]       Start the app and open the console (or stay in the menu bar, per settings)
  snapflow console [--force-gpu]
                               Open the console; starts the app if not running
  snapflow run [--force-gpu]   Run headless and listen for global hotkeys
  snapflow capture [--force-gpu]
  snapflow ocr <image>... [--model <dir>] [--json] [--no-verify] [--threads N] [--force-gpu]
  snapflow bench-ocr <image>... [--model <dir>] [--rounds N] [--no-verify] [--threads N] [--force-gpu]
  snapflow capture-frame [--display <id>] [--output <png>] [--json] [--request-permission]
  snapflow capture-frame --list
  snapflow models list [--json]
  snapflow models install <{tiers}> [--force]
  snapflow models uninstall <{tiers}> [--force]

OCR uses the CPU by default; on macOS, --force-gpu switches to the CoreML execution provider.

`run` listens for global hotkeys configured in $XDG_CONFIG_HOME/snapflow/config.toml
(or %APPDATA%\\snapflow\\config.toml on Windows). Launching without arguments opens
the console according to `[general] open_console_on_launch` (default true).
Models are downloaded to the `models` directory next to the config file; the active
model defaults to {default_model} and can be selected in the console or with
`[models] active`. Set SNAPFLOW_MODEL_DIR to load only that specific model directory."
    );
}
