//! 桌面应用生命周期与截屏触发命令：desktop start/console/background/stop/capture。

use std::time::Instant;

use snapflow::app::StopOutcome;
use snapflow::hotkey::HotkeyAction;
use snapflow::ocr::OcrDeviceOverride;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CaptureOptions {
    pub action: HotkeyAction,
    pub display: Option<String>,
    pub ocr_device: OcrDeviceOverride,
}

pub(super) fn parse_ocr_device_override(
    args: impl Iterator<Item = String>,
    command: &str,
) -> Result<OcrDeviceOverride, Box<dyn std::error::Error>> {
    let mut device = OcrDeviceOverride::Config;
    for arg in args {
        match arg.as_str() {
            "--force-gpu" => device.apply(OcrDeviceOverride::ForceGpu)?,
            "--force-cpu" => device.apply(OcrDeviceOverride::ForceCpu)?,
            other => return Err(format!("{command} does not accept arguments: {other}").into()),
        }
    }
    Ok(device)
}

pub(super) fn parse_no_args(
    mut args: impl Iterator<Item = String>,
    command: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(other) = args.next() {
        return Err(format!("{command} does not accept arguments: {other}").into());
    }
    Ok(())
}

pub(super) fn parse_capture_options(
    args: impl Iterator<Item = String>,
) -> Result<CaptureOptions, Box<dyn std::error::Error>> {
    let mut options = CaptureOptions {
        action: HotkeyAction::OcrToClipboard,
        display: None,
        ocr_device: OcrDeviceOverride::Config,
    };
    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        if let Some(value) = arg.strip_prefix("--action=") {
            options.action = parse_action_value(value)?;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--display=") {
            options.display = Some(parse_display_value(value)?);
            continue;
        }
        match arg.as_str() {
            "--force-gpu" => options.ocr_device.apply(OcrDeviceOverride::ForceGpu)?,
            "--force-cpu" => options.ocr_device.apply(OcrDeviceOverride::ForceCpu)?,
            "--action" => {
                let value = args
                    .next()
                    .ok_or("--action requires a value: `clipboard` or `translate`")?;
                options.action = parse_action_value(&value)?;
            }
            "--display" => {
                let value = args
                    .next()
                    .ok_or("--display requires a display name or ID")?;
                options.display = Some(parse_display_value(&value)?);
            }
            other => {
                return Err(format!("desktop capture does not accept arguments: {other}").into());
            }
        }
    }
    Ok(options)
}

fn parse_action_value(value: &str) -> Result<HotkeyAction, Box<dyn std::error::Error>> {
    match value {
        "clipboard" => Ok(HotkeyAction::OcrToClipboard),
        "translate" => Ok(HotkeyAction::OcrToTranslate),
        other => {
            Err(format!("invalid --action `{other}`; expected `clipboard` or `translate`").into())
        }
    }
}

fn parse_display_value(value: &str) -> Result<String, Box<dyn std::error::Error>> {
    if value
        .chars()
        .any(|ch| matches!(ch, '\n' | '\r' | '\t' | '\0'))
    {
        return Err("--display must not contain control characters".into());
    }
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("--display must be a non-empty display name or ID".into());
    }
    Ok(trimmed.to_string())
}

pub(super) fn cmd_start(
    process_started: Instant,
    ocr_device: OcrDeviceOverride,
) -> Result<(), Box<dyn std::error::Error>> {
    let code = snapflow::app::run_gui(process_started, ocr_device)?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

pub(super) fn cmd_console(
    process_started: Instant,
    ocr_device: OcrDeviceOverride,
) -> Result<(), Box<dyn std::error::Error>> {
    let code = snapflow::app::run_console(process_started, ocr_device)?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

pub(super) fn cmd_background(
    process_started: Instant,
    ocr_device: OcrDeviceOverride,
) -> Result<(), Box<dyn std::error::Error>> {
    let code = snapflow::app::run_resident(process_started, ocr_device)?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

pub(super) fn cmd_stop() -> Result<(), Box<dyn std::error::Error>> {
    match snapflow::app::stop_instance()? {
        StopOutcome::Stopped => println!("SnapFlow stopped."),
        StopOutcome::NotRunning => println!("SnapFlow is not running."),
    }
    Ok(())
}

pub(super) fn cmd_capture(
    process_started: Instant,
    options: CaptureOptions,
) -> Result<(), Box<dyn std::error::Error>> {
    let code = snapflow::app::run_capture_with(
        process_started,
        options.action,
        options.display,
        options.ocr_device,
    )?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn cmd_clipboard_owner(
    args: impl Iterator<Item = String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let options = snapflow::platform::linux::clipboard::parse_owner_options(args)
        .map_err(std::io::Error::other)?;
    snapflow::platform::linux::clipboard::run_clipboard_owner(options)
        .map_err(std::io::Error::other)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_device_flags_are_accepted_by_desktop_launch_commands() {
        assert_eq!(
            parse_ocr_device_override(["--force-gpu".to_string()].into_iter(), "desktop start")
                .unwrap(),
            OcrDeviceOverride::ForceGpu
        );
        assert_eq!(
            parse_ocr_device_override(["--force-cpu".to_string()].into_iter(), "desktop console")
                .unwrap(),
            OcrDeviceOverride::ForceCpu
        );
        assert_eq!(
            parse_ocr_device_override([].into_iter(), "desktop background").unwrap(),
            OcrDeviceOverride::Config
        );
        assert!(
            parse_ocr_device_override(
                ["--force-gpu".to_string(), "--force-cpu".to_string()].into_iter(),
                "desktop start",
            )
            .is_err()
        );
        assert!(parse_no_args([].into_iter(), "desktop stop").is_ok());
        assert!(parse_no_args(["--force-gpu".to_string()].into_iter(), "desktop stop").is_err());
        assert!(parse_no_args(["--force-cpu".to_string()].into_iter(), "desktop stop").is_err());
    }

    #[test]
    fn capture_options_parse_action_display_and_ocr_device_flags() {
        let default = parse_capture_options([].into_iter()).unwrap();
        assert_eq!(
            default,
            CaptureOptions {
                action: HotkeyAction::OcrToClipboard,
                display: None,
                ocr_device: OcrDeviceOverride::Config,
            }
        );

        let full = parse_capture_options(
            [
                "--action".to_string(),
                "translate".to_string(),
                "--display".to_string(),
                "DP-1".to_string(),
                "--force-gpu".to_string(),
            ]
            .into_iter(),
        )
        .unwrap();
        assert_eq!(
            full,
            CaptureOptions {
                action: HotkeyAction::OcrToTranslate,
                display: Some("DP-1".into()),
                ocr_device: OcrDeviceOverride::ForceGpu,
            }
        );

        let cpu = parse_capture_options(["--force-cpu".to_string()].into_iter()).unwrap();
        assert_eq!(cpu.ocr_device, OcrDeviceOverride::ForceCpu);

        assert!(
            parse_capture_options(
                ["--force-gpu".to_string(), "--force-cpu".to_string()].into_iter()
            )
            .is_err()
        );

        let equals = parse_capture_options(
            [
                "--action=clipboard".to_string(),
                "--display=HDMI-A-1".to_string(),
            ]
            .into_iter(),
        )
        .unwrap();
        assert_eq!(equals.action, HotkeyAction::OcrToClipboard);
        assert_eq!(equals.display.as_deref(), Some("HDMI-A-1"));
    }

    #[test]
    fn capture_options_reject_invalid_action_or_display() {
        assert!(
            parse_capture_options(["--action".to_string(), "save".to_string()].into_iter())
                .is_err()
        );
        assert!(
            parse_capture_options(["--display".to_string(), "  ".to_string()].into_iter()).is_err()
        );
        assert!(
            parse_capture_options(["--display".to_string(), "DP-1\n".to_string()].into_iter())
                .is_err()
        );
        assert!(parse_capture_options(["--unknown".to_string()].into_iter()).is_err());
    }
}
