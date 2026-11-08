use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use snapflow::image::ImageRef;
use snapflow::ocr::{OcrEngine, OcrOutput};

const DEFAULT_MODEL: &str = "models/pp-ocrv6-small/1.0.0";

fn main() {
    if let Err(error) = run() {
        eprintln!("错误: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty()
        || args[0] == "help"
        || args[0] == "--help"
        || args[0] == "-h"
        || args[1..].iter().any(|arg| arg == "--help" || arg == "-h")
    {
        print_help();
        return Ok(());
    }

    let command = &args[0];
    let rest = args[1..].iter().cloned();
    match command.as_str() {
        "ocr" => cmd_ocr(parse_options(rest)?),
        "bench-ocr" => cmd_bench(parse_options(rest)?),
        other => Err(format!("未知命令: {other}，运行 --help 查看用法").into()),
    }
}

struct Options {
    model: PathBuf,
    json: bool,
    no_verify: bool,
    threads: Option<usize>,
    rounds: usize,
    files: Vec<PathBuf>,
}

fn parse_options(
    args: impl Iterator<Item = String>,
) -> Result<Options, Box<dyn std::error::Error>> {
    let mut options = Options {
        model: std::env::var_os("SNAPFLOW_MODEL_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_MODEL)),
        json: false,
        no_verify: false,
        threads: None,
        rounds: 3,
        files: Vec::new(),
    };

    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => options.json = true,
            "--no-verify" => options.no_verify = true,
            "--threads" => {
                let value = args.next().ok_or("--threads 需要一个数字")?;
                let threads: usize = value.parse()?;
                if threads == 0 {
                    return Err("--threads 必须大于 0".into());
                }
                options.threads = Some(threads);
            }
            "--model" => {
                let value = args.next().ok_or("--model 需要一个目录参数")?;
                options.model = PathBuf::from(value);
            }
            "--rounds" => {
                let value = args.next().ok_or("--rounds 需要一个数字")?;
                options.rounds = value.parse()?;
                if options.rounds == 0 {
                    return Err("--rounds 必须大于 0".into());
                }
            }
            other if other.starts_with('-') => {
                return Err(format!("未知参数: {other}").into());
            }
            other => options.files.push(PathBuf::from(other)),
        }
    }
    if options.files.is_empty() {
        return Err("至少需要一个图片路径".into());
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
    let engine = match (options.no_verify, options.threads) {
        (false, None) => OcrEngine::open(env, &options.model)?,
        (false, Some(threads)) => OcrEngine::open_with_threads(env, &options.model, threads)?,
        (true, None) => OcrEngine::open_unchecked(env, &options.model)?,
        (true, Some(threads)) => {
            OcrEngine::open_unchecked_with_threads(env, &options.model, threads)?
        }
    };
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
        "{}: {} 个文本框, pre {:.1}ms / det {:.1}ms / crop {:.1}ms / rec {:.1}ms, {} 批",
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

fn print_help() {
    println!(
        "\
SnapFlow OCR

用法:
  snapflow ocr <图片>... [--model <目录>] [--json] [--no-verify] [--threads N]
  snapflow bench-ocr <图片>... [--model <目录>] [--rounds N] [--no-verify] [--threads N]

模型目录默认取 SNAPFLOW_MODEL_DIR，否则为 {DEFAULT_MODEL}。
用 tools/fetch_ocr_models.py 生成模型目录。"
    );
}
