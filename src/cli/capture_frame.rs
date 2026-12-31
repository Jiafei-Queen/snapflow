//! 截取单帧与显示信息命令。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use snapflow::capture::{
    CaptureCapabilities, CaptureTarget, CaptureWorker, CapturedFrame, DisplayId, DisplayInfo,
    Frame, LogicalPoint,
};
use snapflow::platform;
use snapflow::platform::contract::{Readiness, SetupRequirement, readiness::describe_requirement};

pub(super) struct CaptureFrameOptions {
    display: Option<CaptureTarget>,
    output: Option<PathBuf>,
    json: bool,
    request_permission: bool,
    list: bool,
}

pub(super) fn parse_capture_frame_options(
    args: impl Iterator<Item = String>,
) -> Result<CaptureFrameOptions, Box<dyn std::error::Error>> {
    let mut options = CaptureFrameOptions {
        display: None,
        output: None,
        json: false,
        request_permission: false,
        list: false,
    };

    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => options.json = true,
            "--request-permission" => options.request_permission = true,
            "--list" => options.list = true,
            "--display" => {
                let value = args.next().ok_or("--display requires a display ID or name")?;
                let target = match value.parse::<u64>() {
                    Ok(id) => CaptureTarget::Display(DisplayId(id)),
                    Err(_) => CaptureTarget::Named(value),
                };
                options.display = Some(target);
            }
            "--output" => {
                let value = args.next().ok_or("--output requires a file path")?;
                options.output = Some(PathBuf::from(value));
            }
            other => return Err(format!("Unknown argument: {other}").into()),
        }
    }
    Ok(options)
}

pub(super) fn cmd_capture_frame(
    options: CaptureFrameOptions,
) -> Result<(), Box<dyn std::error::Error>> {
    if options.list {
        return list_displays();
    }

    if options.request_permission {
        let mut readiness = platform::create_readiness_service();
        match readiness.screen_capture() {
            Readiness::Ready => {}
            Readiness::NeedsSetup(SetupRequirement::ScreenRecordingPermission) => {
                eprintln!(
                    "SnapFlow needs Screen Recording permission to capture the screen and will request system authorization. Allow SnapFlow in the system prompt or in System Settings → Privacy & Security → Screen Recording."
                );
                let _ = readiness.begin_setup(SetupRequirement::ScreenRecordingPermission);
                if !readiness.screen_capture().is_ready() {
                    eprintln!(
                        "Permission is not active yet. After granting it, rerun the command (you may need to restart the terminal or app)."
                    );
                    return Ok(());
                }
            }
            Readiness::NeedsSetup(requirement) => {
                eprintln!("{}", describe_requirement(&requirement));
                readiness.begin_setup(requirement)?;
                if !readiness.screen_capture().is_ready() {
                    return Ok(());
                }
            }
            Readiness::Unavailable(reason) => {
                return Err(format!("Screen capture unavailable: {reason}").into());
            }
        }
    }

    let backend = platform::create_capture_backend()?;
    let mut worker = CaptureWorker::spawn(backend)?;
    let target = options.display.unwrap_or(CaptureTarget::Auto);

    let started = Instant::now();
    let generation = worker.submit(target)?;
    let result = worker.wait_for(generation, Duration::from_secs(10))?;
    let wall = started.elapsed();
    let captured = result.outcome?;
    let frame = &captured.frame;

    if let Some(path) = &options.output {
        save_frame_png(frame, path)?;
    }
    if options.json {
        print_capture_json(&captured, wall, options.output.as_deref())?;
    } else {
        print_capture_text(&captured, wall, options.output.as_deref());
    }
    Ok(())
}

fn list_displays() -> Result<(), Box<dyn std::error::Error>> {
    let mut backend = platform::create_capture_backend()?;
    let capabilities = backend.capabilities();
    let cursor = if capabilities.cursor_target {
        backend.cursor_position()?
    } else {
        None
    };
    let displays = backend.displays()?;

    for line in format_display_list(capabilities, cursor, &displays) {
        println!("{line}");
    }
    Ok(())
}

fn format_display_list(
    capabilities: CaptureCapabilities,
    cursor: Option<LogicalPoint>,
    displays: &[DisplayInfo],
) -> Vec<String> {
    let mut lines = Vec::with_capacity(displays.len() + 1);
    match (capabilities.cursor_target, cursor) {
        (true, Some(cursor)) => lines.push(format!("Cursor: ({:.1}, {:.1})", cursor.x, cursor.y)),
        _ => lines.push("Cursor: 光标位置不可用".to_string()),
    }
    for display in displays {
        let bounds = display.logical_bounds;
        let physical = match display.pixel_size {
            Some((width, height)) => format!("{width}×{height}"),
            None => format!(
                "待采集确定（逻辑 {:.1}×{:.1} / 缩放 {:.3}）",
                bounds.width, bounds.height, display.scale
            ),
        };
        let name_suffix = display
            .name
            .as_deref()
            .map(|name| format!(" [{name}]"))
            .unwrap_or_default();
        lines.push(format!(
            "Display {}{}{}: logical ({:.1}, {:.1}) {:.1}×{:.1}, physical {physical}, scale {:.3}",
            display.id.0,
            name_suffix,
            if display.primary { " (primary)" } else { "" },
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            display.scale
        ));
    }
    lines
}

fn save_frame_png(frame: &Frame, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    frame.validate()?;
    let width = frame.width as usize;
    let height = frame.height as usize;
    let mut rgba = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        let row_start = y * frame.stride;
        let row = &frame.data[row_start..row_start + width * 4];
        for pixel in row.chunks_exact(4) {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }
    image::save_buffer(
        path,
        &rgba,
        frame.width,
        frame.height,
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(())
}

fn print_capture_text(captured: &CapturedFrame, wall: Duration, output: Option<&Path>) {
    let display = &captured.display;
    let frame = &captured.frame;
    let timings = &captured.timings;
    let bounds = display.logical_bounds;
    println!(
        "Display {}{}",
        display.id.0,
        if display.primary { " (primary)" } else { "" }
    );
    println!(
        "  Logical bounds: ({:.1}, {:.1}) {:.1}×{:.1}",
        bounds.x, bounds.y, bounds.width, bounds.height
    );
    match display.pixel_size {
        Some((width, height)) => println!(
            "  Physical size: {}×{}, scale {:.3}",
            width, height, display.scale
        ),
        None => println!("  Physical size: 待采集确定, scale {:.3}", display.scale),
    }
    println!(
        "Frame: {}×{}, stride {}, BGRA8",
        frame.width, frame.height, frame.stride
    );
    println!(
        "Timings: display lookup {:.1}ms, capture {:.1}ms, worker {:.1}ms, command total {:.1}ms",
        timings.display_lookup.as_secs_f64() * 1000.0,
        timings.capture.as_secs_f64() * 1000.0,
        timings.total.as_secs_f64() * 1000.0,
        wall.as_secs_f64() * 1000.0
    );
    if let Some(path) = output {
        println!("Saved: {}", path.display());
    }
}

fn build_capture_json(
    captured: &CapturedFrame,
    wall: Duration,
    output: Option<&Path>,
) -> serde_json::Value {
    let display = &captured.display;
    let frame = &captured.frame;
    let timings = &captured.timings;
    let bounds = display.logical_bounds;
    let pixel_size = display.pixel_size.map(|(w, h)| [w, h]);
    serde_json::json!({
        "display": {
            "id": display.id.0,
            "name": display.name,
            "logical_bounds": {
                "x": bounds.x,
                "y": bounds.y,
                "width": bounds.width,
                "height": bounds.height,
            },
            "pixel_size": pixel_size,
            "scale": display.scale,
            "primary": display.primary,
        },
        "frame": {
            "width": frame.width,
            "height": frame.height,
            "stride": frame.stride,
            "format": "bgra8",
        },
        "timings_ms": {
            "display_lookup": timings.display_lookup.as_secs_f64() * 1000.0,
            "capture": timings.capture.as_secs_f64() * 1000.0,
            "worker_total": timings.total.as_secs_f64() * 1000.0,
            "wall": wall.as_secs_f64() * 1000.0,
        },
        "output": output.map(|path| path.display().to_string()),
    })
}

fn print_capture_json(
    captured: &CapturedFrame,
    wall: Duration,
    output: Option<&Path>,
) -> Result<(), Box<dyn std::error::Error>> {
    let value = build_capture_json(captured, wall, output);
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapflow::capture::{CaptureTimings, LogicalRect, PixelFormat};
    use std::sync::Arc;

    #[test]
    fn list_output_handles_known_and_unknown_pixel_size_and_missing_cursor() {
        let displays = vec![
            DisplayInfo {
                id: DisplayId(1),
                name: Some("DP-1".into()),
                logical_bounds: LogicalRect::new(0.0, 0.0, 1920.0, 1080.0),
                pixel_size: Some((3840, 2160)),
                scale: 2.0,
                primary: true,
            },
            DisplayInfo {
                id: DisplayId(2),
                name: None,
                logical_bounds: LogicalRect::new(1920.0, 0.0, 1280.0, 720.0),
                pixel_size: None,
                scale: 1.5,
                primary: false,
            },
        ];

        let with_cursor = format_display_list(
            CaptureCapabilities {
                cursor_target: true,
                excludes_own_windows: true,
            },
            Some(LogicalPoint::new(100.0, 200.0)),
            &displays,
        );
        assert_eq!(with_cursor[0], "Cursor: (100.0, 200.0)");
        assert!(with_cursor[1].contains("physical 3840×2160"));
        assert!(with_cursor[2].contains("待采集确定"));

        let without_cursor = format_display_list(
            CaptureCapabilities {
                cursor_target: false,
                excludes_own_windows: false,
            },
            None,
            &displays,
        );
        assert!(without_cursor[0].contains("光标位置不可用"));
    }

    #[test]
    fn capture_json_serializes_backfilled_and_unknown_pixel_size() {
        let frame = Arc::new(Frame {
            display: DisplayId(1),
            width: 100,
            height: 50,
            stride: 400,
            format: PixelFormat::Bgra8,
            data: vec![0u8; 20_000].into_boxed_slice(),
            captured_at: Instant::now(),
        });
        let captured_known = CapturedFrame {
            display: DisplayInfo {
                id: DisplayId(1),
                name: Some("DP-1".into()),
                logical_bounds: LogicalRect::new(0.0, 0.0, 100.0, 50.0),
                pixel_size: Some((100, 50)),
                scale: 1.0,
                primary: true,
            },
            frame: frame.clone(),
            timings: CaptureTimings::default(),
        };
        let known_json = build_capture_json(&captured_known, Duration::from_millis(5), None);
        assert_eq!(known_json["display"]["pixel_size"], serde_json::json!([100, 50]));

        let captured_unknown = CapturedFrame {
            display: DisplayInfo {
                pixel_size: None,
                ..captured_known.display.clone()
            },
            frame,
            timings: CaptureTimings::default(),
        };
        let unknown_json = build_capture_json(&captured_unknown, Duration::from_millis(5), None);
        assert!(unknown_json["display"]["pixel_size"].is_null());
    }
}
