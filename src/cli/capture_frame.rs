//! 截取单帧与显示信息命令。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use snapflow::capture::{CaptureTarget, CaptureWorker, CapturedFrame, DisplayId, Frame};
use snapflow::platform;
use snapflow::platform::contract::{Readiness, SetupRequirement, readiness::describe_requirement};

pub(super) struct CaptureFrameOptions {
    display: Option<DisplayId>,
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
                let value = args.next().ok_or("--display requires a display ID")?;
                options.display = Some(DisplayId(value.parse()?));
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
    let target = match options.display {
        Some(display) => CaptureTarget::Display(display),
        None => CaptureTarget::Cursor,
    };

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
    let cursor = backend.cursor_position()?;
    let displays = backend.displays()?;

    println!("Cursor: ({:.1}, {:.1})", cursor.x, cursor.y);
    for display in displays {
        let bounds = display.logical_bounds;
        println!(
            "Display {}{}: logical ({:.1}, {:.1}) {:.1}×{:.1}, physical {}×{}, scale {:.3}",
            display.id.0,
            if display.primary { " (primary)" } else { "" },
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            display.pixel_size.0,
            display.pixel_size.1,
            display.scale
        );
    }
    Ok(())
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
    println!(
        "  Physical size: {}×{}, scale {:.3}",
        display.pixel_size.0, display.pixel_size.1, display.scale
    );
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

fn print_capture_json(
    captured: &CapturedFrame,
    wall: Duration,
    output: Option<&Path>,
) -> Result<(), Box<dyn std::error::Error>> {
    let display = &captured.display;
    let frame = &captured.frame;
    let timings = &captured.timings;
    let bounds = display.logical_bounds;
    let value = serde_json::json!({
        "display": {
            "id": display.id.0,
            "logical_bounds": {
                "x": bounds.x,
                "y": bounds.y,
                "width": bounds.width,
                "height": bounds.height,
            },
            "pixel_size": [display.pixel_size.0, display.pixel_size.1],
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
    });
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}
