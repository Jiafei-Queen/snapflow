//! OCR 与基准测试命令。

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use snapflow::image::ImageRef;
use snapflow::ocr::{OcrEngine, OcrEngineOptions, OcrOutput};

pub(super) struct Options {
    model: Option<PathBuf>,
    json: bool,
    no_verify: bool,
    threads: Option<usize>,
    force_gpu: bool,
    rounds: usize,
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

pub(super) fn cmd_bench(options: Options) -> Result<(), Box<dyn std::error::Error>> {
    let env = snapflow::runtime::shared_environment().map_err(std::io::Error::other)?;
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
}
