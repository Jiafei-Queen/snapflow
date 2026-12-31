//! 命令行入口与子命令分发。

mod capture_frame;
mod help;
mod launch;
mod models;
mod ocr;

use std::time::Instant;

pub(crate) fn run(process_started: Instant) -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty()
        && (args[0] == "help"
            || args[0] == "--help"
            || args[0] == "-h"
            || args[1..].iter().any(|arg| arg == "--help" || arg == "-h"))
    {
        help::print_help();
        return Ok(());
    }

    let Some(command) = args.first().map(String::as_str) else {
        return launch::cmd_gui(process_started, false);
    };
    if command == "--force-gpu" {
        let force_gpu = launch::parse_force_gpu(args[1..].iter().cloned(), "snapflow")?;
        return launch::cmd_gui(process_started, force_gpu);
    }
    let rest = args[1..].iter().cloned();
    match command {
        "ocr" => ocr::cmd_ocr(ocr::parse_options(rest)?),
        "bench-ocr" => ocr::cmd_bench(ocr::parse_options(rest)?),
        "capture" => {
            launch::cmd_capture(process_started, launch::parse_capture_options(rest)?)
        }
        "run" => launch::cmd_run(process_started, launch::parse_force_gpu(rest, "run")?),
        "console" => {
            launch::cmd_console(process_started, launch::parse_force_gpu(rest, "console")?)
        }
        "capture-frame" => {
            capture_frame::cmd_capture_frame(capture_frame::parse_capture_frame_options(rest)?)
        }
        "models" => models::cmd_models(rest),
        #[cfg(target_os = "linux")]
        "clipboard-owner" => launch::cmd_clipboard_owner(rest),
        other => Err(format!("Unknown command: {other}; run --help for usage").into()),
    }
}
