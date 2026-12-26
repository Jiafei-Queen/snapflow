//! 应用启动类命令：gui、console、capture、run。

use std::time::Instant;

pub(super) fn parse_force_gpu(
    args: impl Iterator<Item = String>,
    command: &str,
) -> Result<bool, Box<dyn std::error::Error>> {
    let mut force_gpu = false;
    for arg in args {
        match arg.as_str() {
            "--force-gpu" => force_gpu = true,
            other => return Err(format!("{command} does not accept arguments: {other}").into()),
        }
    }
    Ok(force_gpu)
}

pub(super) fn cmd_gui(
    process_started: Instant,
    force_gpu: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let code = snapflow::app::run_gui(process_started, force_gpu)?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

pub(super) fn cmd_console(
    process_started: Instant,
    force_gpu: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let code = snapflow::app::run_console(process_started, force_gpu)?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

pub(super) fn cmd_capture(
    process_started: Instant,
    force_gpu: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let code = snapflow::app::run_capture(process_started, force_gpu)?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

pub(super) fn cmd_run(
    process_started: Instant,
    force_gpu: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let code = snapflow::app::run_resident(process_started, force_gpu)?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn force_gpu_flag_is_accepted_by_app_launch_commands() {
        assert!(parse_force_gpu(["--force-gpu".to_string()].into_iter(), "run").unwrap());
        assert!(!parse_force_gpu([].into_iter(), "run").unwrap());
    }
}
