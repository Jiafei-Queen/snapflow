use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use snapflow::capture::{CaptureTarget, CaptureWorker, CapturedFrame, DisplayId, Frame};
use snapflow::console::ModelStatus;
use snapflow::image::ImageRef;
use snapflow::model::{ModelDir, ModelError, catalog, fetch, store};
use snapflow::ocr::{OcrEngine, OcrEngineOptions, OcrOutput};
use snapflow::platform;

fn main() {
    let process_started = Instant::now();
    if let Err(error) = run(process_started) {
        eprintln!("Error: {error}");
        std::process::exit(1);
    }
}

fn run(process_started: Instant) -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty()
        && (args[0] == "help"
            || args[0] == "--help"
            || args[0] == "-h"
            || args[1..].iter().any(|arg| arg == "--help" || arg == "-h"))
    {
        print_help();
        return Ok(());
    }

    let Some(command) = args.first().map(String::as_str) else {
        return cmd_gui(process_started, false);
    };
    if command == "--force-gpu" {
        let force_gpu = parse_force_gpu(args[1..].iter().cloned(), "snapflow")?;
        return cmd_gui(process_started, force_gpu);
    }
    let rest = args[1..].iter().cloned();
    match command {
        "ocr" => cmd_ocr(parse_options(rest)?),
        "bench-ocr" => cmd_bench(parse_options(rest)?),
        "capture" => cmd_capture(process_started, parse_force_gpu(rest, "capture")?),
        "run" => cmd_run(process_started, parse_force_gpu(rest, "run")?),
        "console" => cmd_console(process_started, parse_force_gpu(rest, "console")?),
        "capture-frame" => cmd_capture_frame(parse_capture_frame_options(rest)?),
        "models" => cmd_models(rest),
        other => Err(format!("Unknown command: {other}; run --help for usage").into()),
    }
}

fn parse_force_gpu(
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

fn cmd_gui(process_started: Instant, force_gpu: bool) -> Result<(), Box<dyn std::error::Error>> {
    let code = snapflow::app::run_gui(process_started, force_gpu)?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

fn cmd_console(
    process_started: Instant,
    force_gpu: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let code = snapflow::app::run_console(process_started, force_gpu)?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

fn cmd_capture(
    process_started: Instant,
    force_gpu: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let code = snapflow::app::run_capture(process_started, force_gpu)?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

fn cmd_run(process_started: Instant, force_gpu: bool) -> Result<(), Box<dyn std::error::Error>> {
    let code = snapflow::app::run_resident(process_started, force_gpu)?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

struct Options {
    model: Option<PathBuf>,
    json: bool,
    no_verify: bool,
    threads: Option<usize>,
    force_gpu: bool,
    rounds: usize,
    files: Vec<PathBuf>,
}

fn parse_options(
    args: impl Iterator<Item = String>,
) -> Result<Options, Box<dyn std::error::Error>> {
    let mut options = Options {
        model: None,
        json: false,
        no_verify: false,
        threads: None,
        force_gpu: false,
        rounds: 3,
        files: Vec::new(),
    };

    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => options.json = true,
            "--no-verify" => options.no_verify = true,
            "--force-gpu" => options.force_gpu = true,
            "--threads" => {
                let value = args.next().ok_or("--threads requires a number")?;
                let threads: usize = value.parse()?;
                if threads == 0 {
                    return Err("--threads must be greater than 0".into());
                }
                options.threads = Some(threads);
            }
            "--model" => {
                let value = args.next().ok_or("--model requires a directory argument")?;
                options.model = Some(PathBuf::from(value));
            }
            "--rounds" => {
                let value = args.next().ok_or("--rounds requires a number")?;
                options.rounds = value.parse()?;
                if options.rounds == 0 {
                    return Err("--rounds must be greater than 0".into());
                }
            }
            other if other.starts_with('-') => {
                return Err(format!("Unknown argument: {other}").into());
            }
            other => options.files.push(PathBuf::from(other)),
        }
    }
    if options.files.is_empty() {
        return Err("At least one image path is required".into());
    }
    Ok(options)
}

fn cmd_ocr(options: Options) -> Result<(), Box<dyn std::error::Error>> {
    let env = ort::environment::init().with_name("snapflow").build()?;
    let mut engine = open_engine(&env, &options)?;
    let cancel = AtomicBool::new(false);

    for path in &options.files {
        let (data, width, height) = load_image(path)?;
        let image = ImageRef::new(&data, width, height, ImageRef::bgra_stride(width));
        let output = engine.run(image, &cancel)?;
        if options.json {
            print_json(path, &output)?;
        } else {
            print_text(path, &output);
        }
    }
    Ok(())
}

fn cmd_bench(options: Options) -> Result<(), Box<dyn std::error::Error>> {
    let env = ort::environment::init().with_name("snapflow").build()?;
    let mut engine = open_engine(&env, &options)?;
    let cancel = AtomicBool::new(false);

    for path in &options.files {
        let (data, width, height) = load_image(path)?;
        let image = ImageRef::new(&data, width, height, ImageRef::bgra_stride(width));

        // 预热，避免把首次分配算进统计。
        let _ = engine.run(image, &cancel)?;

        let mut totals = Vec::with_capacity(options.rounds);
        let (mut pre, mut det, mut crop, mut rec) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        let mut blocks = 0usize;
        for _ in 0..options.rounds {
            let started = Instant::now();
            let output = engine.run(image, &cancel)?;
            totals.push(started.elapsed().as_secs_f32() * 1000.0);
            pre += output.stats.pre_ms;
            det += output.stats.det_ms;
            crop += output.stats.crop_ms;
            rec += output.stats.rec_ms;
            blocks = output.blocks.len();
        }
        totals.sort_by(f32::total_cmp);
        let rounds = options.rounds as f32;
        println!("{} ({}x{})", path.display(), width, height);
        println!(
            "  total ms: min {:.1}  p50 {:.1}  p90 {:.1}",
            totals[0],
            percentile(&totals, 0.5),
            percentile(&totals, 0.9)
        );
        println!(
            "  pre {:.1}ms  det {:.1}ms  crop {:.1}ms  rec {:.1}ms  blocks {}",
            pre / rounds,
            det / rounds,
            crop / rounds,
            rec / rounds,
            blocks
        );
    }
    Ok(())
}

fn percentile(sorted: &[f32], ratio: f32) -> f32 {
    let index = ((sorted.len() - 1) as f32 * ratio).round() as usize;
    sorted[index]
}

fn open_engine(
    env: &ort::environment::Environment,
    options: &Options,
) -> Result<OcrEngine, Box<dyn std::error::Error>> {
    let model_dir = match &options.model {
        Some(path) => path.clone(),
        None => snapflow::pipeline::default_model_dir()?,
    };
    let engine = OcrEngine::open_with_options(
        env,
        &model_dir,
        OcrEngineOptions {
            verify: !options.no_verify,
            threads: options.threads,
            force_gpu: options.force_gpu,
        },
    )?;
    Ok(engine)
}

fn load_image(path: &Path) -> Result<(Vec<u8>, u32, u32), Box<dyn std::error::Error>> {
    let rgba = image::open(path)?.to_rgba8();
    let (width, height) = rgba.dimensions();
    let mut bgra = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for pixel in rgba.pixels() {
        bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
    }
    Ok((bgra, width, height))
}

fn print_text(path: &Path, output: &OcrOutput) {
    eprintln!(
        "{}: {} text boxes, pre {:.1}ms / det {:.1}ms / crop {:.1}ms / rec {:.1}ms, {} batches",
        path.display(),
        output.blocks.len(),
        output.stats.pre_ms,
        output.stats.det_ms,
        output.stats.crop_ms,
        output.stats.rec_ms,
        output.stats.batches
    );
    for block in &output.blocks {
        println!("{}", block.text);
    }
}

fn print_json(path: &Path, output: &OcrOutput) -> Result<(), Box<dyn std::error::Error>> {
    let blocks: Vec<serde_json::Value> = output
        .blocks
        .iter()
        .map(|block| {
            serde_json::json!({
                "text": block.text,
                "score": block.score,
                "quad": block.quad.iter().map(|p| [p.x, p.y]).collect::<Vec<_>>(),
            })
        })
        .collect();
    let value = serde_json::json!({
        "image": path.display().to_string(),
        "width": output.width,
        "height": output.height,
        "stats": {
            "pre_ms": output.stats.pre_ms,
            "det_ms": output.stats.det_ms,
            "crop_ms": output.stats.crop_ms,
            "rec_ms": output.stats.rec_ms,
            "detected": output.stats.detected,
            "kept": output.stats.kept,
            "batches": output.stats.batches,
        },
        "blocks": blocks,
    });
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}

struct CaptureFrameOptions {
    display: Option<DisplayId>,
    output: Option<PathBuf>,
    json: bool,
    request_permission: bool,
    list: bool,
}

fn parse_capture_frame_options(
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

fn cmd_capture_frame(options: CaptureFrameOptions) -> Result<(), Box<dyn std::error::Error>> {
    if options.list {
        return list_displays();
    }

    if options.request_permission && !platform::preflight_screen_capture().is_granted() {
        eprintln!(
            "SnapFlow needs Screen Recording permission to capture the screen and will request system authorization. Allow SnapFlow in the system prompt or in System Settings → Privacy & Security → Screen Recording."
        );
        let state = platform::request_screen_capture();
        if !state.is_granted() {
            eprintln!(
                "Permission is not active yet. After granting it, rerun the command (you may need to restart the terminal or app)."
            );
            return Ok(());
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

fn cmd_models(args: impl Iterator<Item = String>) -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = args.collect();
    let Some(subcommand) = args.first() else {
        return Err("models requires a subcommand: list, install, or uninstall".into());
    };
    let rest = &args[1..];
    match subcommand.as_str() {
        "list" => models_list(rest),
        "install" => models_install(rest),
        "uninstall" => models_uninstall(rest),
        other => Err(format!(
            "Unknown models subcommand: {other}; run --help for usage"
        )
        .into()),
    }
}

fn models_list(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            other => return Err(format!("models list does not accept argument: {other}").into()),
        }
    }
    let config_path = snapflow::config::config_path()?;
    let config = snapflow::config::load_from(&config_path)?;
    let inventory = store::inventory(&config, &config_path)?;
    let mut entries = Vec::new();
    if inventory.overridden {
        let path = inventory.active_path.clone();
        let installed = path.is_dir();
        let status = ModelStatus::inspect(&path);
        let (name, version) = ModelDir::open(&path)
            .map(|model| {
                (
                    model.manifest().name.clone(),
                    model.manifest().version.clone(),
                )
            })
            .unwrap_or_else(|_| (inventory.active_name.clone(), "1.0.0".into()));
        let tier = catalog::by_name(&name).map(|spec| spec.tier).unwrap_or("");
        if json {
            entries.push(serde_json::json!({
                "tier": tier,
                "name": name,
                "version": version,
                "path": path.display().to_string(),
                "installed": installed,
                "active": true,
                "status": status.summary_en(),
            }));
        } else {
            println!(
                "Set by SNAPFLOW_MODEL_DIR; only this directory is loaded: {}",
                path.display()
            );
            println!(
                "* {name} {version}  {}  {}",
                status.summary_en(),
                path.display()
            );
        }
        if json {
            let value = serde_json::json!({
                "root": inventory.root.display().to_string(),
                "overridden": true,
                "active": inventory.active_name,
                "models": entries,
            });
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        return Ok(());
    }

    if !json {
        println!("Models directory: {}", inventory.root.display());
    }
    for slot in &inventory.slots {
        let path = &slot.path;
        let installed = slot.installed;
        let status = if installed {
            ModelStatus::inspect(path).summary_en()
        } else {
            "not installed".to_string()
        };
        if json {
            entries.push(serde_json::json!({
                "tier": slot.spec.tier,
                "name": slot.spec.name,
                "version": slot.spec.version,
                "path": path.display().to_string(),
                "installed": installed,
                "active": slot.active,
                "status": status,
            }));
        } else {
            let marker = if slot.active { "*" } else { " " };
            println!(
                "{marker} {:<16} {:<7} {}  {}",
                slot.spec.name,
                slot.spec.version,
                status,
                path.display()
            );
        }
    }
    if json {
        let value = serde_json::json!({
            "root": inventory.root.display().to_string(),
            "overridden": false,
            "active": inventory.active_name,
            "models": entries,
        });
        println!("{}", serde_json::to_string_pretty(&value)?);
    }
    Ok(())
}

fn parse_model_operation(
    args: &[String],
    command: &str,
) -> Result<(String, bool), Box<dyn std::error::Error>> {
    let mut force = false;
    let mut target = None;
    for arg in args {
        match arg.as_str() {
            "--force" => force = true,
            other if other.starts_with('-') => {
                return Err(format!("Unknown argument for models {command}: {other}").into());
            }
            other => {
                if target.is_some() {
                    return Err(format!("models {command} accepts one model name").into());
                }
                target = Some(other.to_string());
            }
        }
    }
    let target = target.ok_or_else(|| format!("models {command} requires a model name"))?;
    Ok((target, force))
}

fn model_tiers(separator: &str) -> String {
    catalog::ALL
        .iter()
        .map(|spec| spec.tier)
        .collect::<Vec<_>>()
        .join(separator)
}

fn models_install(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (target, force) = parse_model_operation(args, "install")?;
    let spec = catalog::resolve(&target).ok_or_else(|| {
        format!(
            "Unknown model: {target}; available: {}",
            model_tiers(", ")
        )
    })?;
    if store::override_dir().is_some() {
        return Err(
            "SNAPFLOW_MODEL_DIR is set; unset it to manage models with `snapflow models`".into(),
        );
    }
    let config_path = snapflow::config::config_path()?;
    let mut config = snapflow::config::load_from(&config_path)?;
    let root = store::models_root(&config_path)?;
    let active_path = store::active_dir(&config, &config_path)?;
    let active_ready = ModelStatus::inspect(&active_path).is_ready();

    let last_file = std::cell::RefCell::new(String::new());
    let last_bucket = std::cell::Cell::new(u64::MAX);
    let outcome = store::install(spec, &root, force, |progress| {
        let percent_bucket = match progress.total {
            Some(total) if total > 0 => {
                progress.downloaded.saturating_mul(20) / total
            }
            _ => 0,
        };
        let changed = *last_file.borrow() != progress.file
            || last_bucket.get() != percent_bucket
            || progress.downloaded == 0
            || progress.total == Some(progress.downloaded);
        if changed {
            *last_file.borrow_mut() = progress.file.clone();
            last_bucket.set(percent_bucket);
            let detail = match progress.total {
                Some(total) if total > 0 => format!(
                    "{}% ({}/{})",
                    (progress.downloaded.saturating_mul(100) / total).min(100),
                    snapflow::console::format_bytes(progress.downloaded),
                    snapflow::console::format_bytes(total)
                ),
                _ => snapflow::console::format_bytes(progress.downloaded),
            };
            eprint!("\r  Downloading {}: {}   ", progress.file, detail);
        }
    });
    let printed_progress = !last_file.borrow().is_empty();
    if printed_progress {
        eprintln!();
    }
    let outcome = outcome?;
    let path = outcome.path().to_path_buf();
    match &outcome {
        fetch::InstallOutcome::Installed(_) => println!("Model downloaded to: {}", path.display()),
        fetch::InstallOutcome::AlreadyInstalled(_) => {
            println!(
                "Model already installed, skipping download: {}",
                path.display()
            )
        }
    }

    if !active_ready && config.models.active != spec.name {
        let previous = config.models.active.clone();
        config.models.active = spec.name.to_string();
        match snapflow::config::save_to(&config_path, &config) {
            Ok(()) => println!("Set as active model: {}", spec.name),
            Err(error) => {
                config.models.active = previous;
                eprintln!(
                    "Warning: model installed, but failed to save active model setting: {error}"
                );
            }
        }
    }
    Ok(())
}

fn models_uninstall(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (target, force) = parse_model_operation(args, "uninstall")?;
    let spec = catalog::resolve(&target).ok_or_else(|| {
        format!(
            "Unknown model: {target}; available: {}",
            model_tiers(", ")
        )
    })?;
    if store::override_dir().is_some() {
        return Err(
            "SNAPFLOW_MODEL_DIR is set; unset it to manage models with `snapflow models`".into(),
        );
    }
    let config_path = snapflow::config::config_path()?;
    let config = snapflow::config::load_from(&config_path)?;
    let root = store::models_root(&config_path)?;
    let active_path = store::active_dir(&config, &config_path)?;
    let removed = match store::uninstall(spec, &root, force, &active_path) {
        Ok(path) => path,
        Err(ModelError::ActiveModel(name)) => {
            return Err(format!(
                "Cannot remove active model {name}: switch to another model first, or use --force"
            )
            .into());
        }
        Err(error) => return Err(error.into()),
    };
    println!("Removed model: {}", removed.display());
    if config.models.active == spec.name {
        println!(
            "The active model still points to {}; reinstall it before using it in the console",
            spec.name
        );
    }
    Ok(())
}

fn print_help() {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Options {
        parse_options(args.iter().map(|arg| (*arg).to_string())).expect("failed to parse options")
    }

    #[test]
    fn force_gpu_defaults_to_false() {
        assert!(!parse(&["image.png"]).force_gpu);
    }

    #[test]
    fn force_gpu_flag_enables_coreml_backend() {
        assert!(parse(&["image.png", "--force-gpu"]).force_gpu);
    }

    #[test]
    fn force_gpu_flag_is_accepted_by_app_launch_commands() {
        assert!(parse_force_gpu(["--force-gpu".to_string()].into_iter(), "run").unwrap());
        assert!(!parse_force_gpu([].into_iter(), "run").unwrap());
    }

    #[test]
    fn model_operation_parsing_accepts_force_and_rejects_bad_input() {
        let (target, force) =
            parse_model_operation(&["small".to_string(), "--force".to_string()], "install")
                .unwrap();
        assert_eq!(target, "small");
        assert!(force);
        let (target, force) =
            parse_model_operation(&["pp-ocrv6-tiny".to_string()], "uninstall").unwrap();
        assert_eq!(target, "pp-ocrv6-tiny");
        assert!(!force);
        assert!(parse_model_operation(&[], "install").is_err());
        assert!(
            parse_model_operation(&["small".to_string(), "--bad".to_string()], "install").is_err()
        );
        assert!(
            parse_model_operation(&["small".to_string(), "tiny".to_string()], "install").is_err()
        );
    }
}
