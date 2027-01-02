//! OCR 命令。

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use snapflow::image::ImageRef;
use snapflow::ocr::{OcrDeviceOverride, OcrEngine, OcrEngineOptions, OcrOutput};

pub(super) struct Options {
    model: Option<PathBuf>,
    json: bool,
    no_verify: bool,
    threads: Option<usize>,
    ocr_device: OcrDeviceOverride,
    files: Vec<PathBuf>,
}

pub(super) fn parse_options(
    args: impl Iterator<Item = String>,
) -> Result<Options, Box<dyn std::error::Error>> {
    let mut options = Options {
        model: None,
        json: false,
        no_verify: false,
        threads: None,
        ocr_device: OcrDeviceOverride::Config,
        files: Vec::new(),
    };

    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        if let Some(value) = arg.strip_prefix("--threads=") {
            options.threads = Some(parse_threads(value)?);
            continue;
        }
        match arg.as_str() {
            "--json" => options.json = true,
            "--no-verify" => options.no_verify = true,
            "--force-gpu" => options.ocr_device.apply(OcrDeviceOverride::ForceGpu)?,
            "--force-cpu" => options.ocr_device.apply(OcrDeviceOverride::ForceCpu)?,
            "--threads" => {
                let value = args.next().ok_or("--threads requires a number")?;
                options.threads = Some(parse_threads(&value)?);
            }
            "--model" => {
                let value = args.next().ok_or("--model requires a directory argument")?;
                options.model = Some(PathBuf::from(value));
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

pub(super) fn cmd_ocr(options: Options) -> Result<(), Box<dyn std::error::Error>> {
    let env = snapflow::runtime::shared_environment().map_err(std::io::Error::other)?;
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

fn parse_threads(value: &str) -> Result<usize, Box<dyn std::error::Error>> {
    let threads: usize = value.parse()?;
    if threads == 0 {
        return Err("--threads must be greater than 0".into());
    }
    Ok(threads)
}

fn resolve_threads(cli_threads: Option<usize>) -> Result<usize, Box<dyn std::error::Error>> {
    if let Some(threads) = cli_threads {
        return Ok(threads);
    }
    match snapflow::config::load() {
        Ok(config) => Ok(config.general.effective_threads()),
        Err(snapflow::config::ConfigError::NoConfigDir) => Ok(snapflow::config::default_threads()),
        Err(error) => Err(error.into()),
    }
}

fn open_engine(
    env: &ort::environment::Environment,
    options: &Options,
) -> Result<OcrEngine, Box<dyn std::error::Error>> {
    let model_dir = match &options.model {
        Some(path) => path.clone(),
        None => snapflow::model::store::active_dir_from_environment()?,
    };
    let force_gpu = super::resolve_ocr_use_gpu(options.ocr_device)?;
    let threads = resolve_threads(options.threads)?;
    let engine = OcrEngine::open_with_options(
        env,
        &model_dir,
        OcrEngineOptions {
            verify: !options.no_verify,
            threads: Some(threads),
            force_gpu,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Options {
        parse_options(args.iter().map(|arg| (*arg).to_string())).expect("failed to parse options")
    }

    #[test]
    fn ocr_device_defaults_to_config() {
        assert_eq!(parse(&["image.png"]).ocr_device, OcrDeviceOverride::Config);
    }

    #[test]
    fn force_gpu_and_force_cpu_flags_override_config_and_conflict() {
        assert_eq!(
            parse(&["image.png", "--force-gpu"]).ocr_device,
            OcrDeviceOverride::ForceGpu
        );
        assert_eq!(
            parse(&["image.png", "--force-cpu"]).ocr_device,
            OcrDeviceOverride::ForceCpu
        );
        assert!(
            parse_options(
                ["image.png", "--force-gpu", "--force-cpu"]
                    .into_iter()
                    .map(String::from)
            )
            .is_err()
        );
    }

    #[test]
    fn threads_flag_accepts_space_and_equals_forms() {
        assert_eq!(parse(&["image.png", "--threads", "4"]).threads, Some(4));
        assert_eq!(parse(&["image.png", "--threads=6"]).threads, Some(6));
        assert!(
            parse_options(
                ["image.png", "--threads", "0"]
                    .into_iter()
                    .map(String::from)
            )
            .is_err()
        );
    }
}
