//! 翻译命令：支持文本（默认）与图片（`--image`），以及文件与 stdin/stdout。

use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};
use snapflow::image::ImageRef;
use snapflow::ocr::{OcrDeviceOverride, OcrEngine, OcrEngineOptions};
use snapflow::translate::segment::{OcrBlock, Segment, group_blocks};
use snapflow::translate::{
    Language, LocalTranslator, TranslatePair, is_cjk, route, store as translate_store,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InputMode {
    Text,
    Image,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SourceLanguage {
    Auto,
    Explicit(Language),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum InputSource {
    Stdin,
    File(PathBuf),
}

impl InputSource {
    fn label(&self) -> String {
        match self {
            Self::Stdin => "-".to_string(),
            Self::File(path) => path.display().to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OutputTarget {
    Stdout,
    File(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Options {
    mode: InputMode,
    from: SourceLanguage,
    to: Option<Language>,
    output: OutputTarget,
    json: bool,
    model: Option<PathBuf>,
    ocr_model: Option<PathBuf>,
    no_verify: bool,
    threads: Option<usize>,
    ocr_device: OcrDeviceOverride,
    inputs: Vec<InputSource>,
}

pub(super) fn parse_options(
    args: impl Iterator<Item = String>,
) -> Result<Options, Box<dyn std::error::Error>> {
    let mut mode: Option<InputMode> = None;
    let mut from = SourceLanguage::Auto;
    let mut to: Option<Language> = None;
    let mut output = OutputTarget::Stdout;
    let mut json = false;
    let mut model = None;
    let mut ocr_model = None;
    let mut no_verify = false;
    let mut threads = None;
    let mut ocr_device = OcrDeviceOverride::Config;
    let mut inputs = Vec::new();
    let mut seen_stdin = false;
    let mut positional_only = false;

    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        if positional_only {
            inputs.push(InputSource::File(PathBuf::from(arg)));
            continue;
        }
        if arg == "--" {
            positional_only = true;
            continue;
        }
        if arg == "-" {
            if seen_stdin {
                return Err("stdin (`-`) can only be specified once".into());
            }
            seen_stdin = true;
            inputs.push(InputSource::Stdin);
            continue;
        }
        if let Some(value) = arg.strip_prefix("--from=") {
            from = parse_source_language(value)?;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--to=") {
            to = Some(parse_target_language(value)?);
            continue;
        }
        if let Some(value) = arg.strip_prefix("--output=") {
            output = parse_output_target(value)?;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--model=") {
            model = Some(parse_non_empty_path("--model", value)?);
            continue;
        }
        if let Some(value) = arg.strip_prefix("--ocr-model=") {
            ocr_model = Some(parse_non_empty_path("--ocr-model", value)?);
            continue;
        }
        if let Some(value) = arg.strip_prefix("--threads=") {
            threads = Some(parse_threads(value)?);
            continue;
        }
        match arg.as_str() {
            "--text" => set_mode(&mut mode, InputMode::Text)?,
            "--image" => set_mode(&mut mode, InputMode::Image)?,
            "--from" => {
                let value = args
                    .next()
                    .ok_or("--from requires a language: `auto`, `zh`, or `en`")?;
                from = parse_source_language(&value)?;
            }
            "--to" => {
                let value = args
                    .next()
                    .ok_or("--to requires a language: `zh` or `en`")?;
                to = Some(parse_target_language(&value)?);
            }
            "-o" | "--output" => {
                let value = args
                    .next()
                    .ok_or("--output requires a file path or `-` for stdout")?;
                output = parse_output_target(&value)?;
            }
            "--json" => json = true,
            "--model" => {
                let value = args.next().ok_or("--model requires a directory argument")?;
                model = Some(parse_non_empty_path("--model", &value)?);
            }
            "--ocr-model" => {
                let value = args
                    .next()
                    .ok_or("--ocr-model requires a directory argument")?;
                ocr_model = Some(parse_non_empty_path("--ocr-model", &value)?);
            }
            "--no-verify" => no_verify = true,
            "--threads" => {
                let value = args.next().ok_or("--threads requires a number")?;
                threads = Some(parse_threads(&value)?);
            }
            "--force-gpu" => ocr_device.apply(OcrDeviceOverride::ForceGpu)?,
            "--force-cpu" => ocr_device.apply(OcrDeviceOverride::ForceCpu)?,
            other if other.starts_with('-') => {
                return Err(format!("Unknown argument: {other}").into());
            }
            other => inputs.push(InputSource::File(PathBuf::from(other))),
        }
    }

    let mode = mode.unwrap_or(InputMode::Text);
    if mode == InputMode::Text {
        if ocr_model.is_some() {
            return Err("--ocr-model can only be used with --image".into());
        }
        match ocr_device {
            OcrDeviceOverride::ForceGpu => {
                return Err("--force-gpu can only be used with --image".into());
            }
            OcrDeviceOverride::ForceCpu => {
                return Err("--force-cpu can only be used with --image".into());
            }
            OcrDeviceOverride::Config => {}
        }
    }
    if let (SourceLanguage::Explicit(src), Some(dst)) = (from, to)
        && src == dst
    {
        return Err(format!(
            "--from and --to must be different languages (both set to `{}`)",
            src.code()
        )
        .into());
    }
    if inputs.is_empty() {
        inputs.push(InputSource::Stdin);
    }

    Ok(Options {
        mode,
        from,
        to,
        output,
        json,
        model,
        ocr_model,
        no_verify,
        threads,
        ocr_device,
        inputs,
    })
}

fn set_mode(
    slot: &mut Option<InputMode>,
    next: InputMode,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(existing) = *slot
        && existing != next
    {
        return Err("--text and --image cannot be used together".into());
    }
    *slot = Some(next);
    Ok(())
}

fn parse_source_language(value: &str) -> Result<SourceLanguage, Box<dyn std::error::Error>> {
    match value.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(SourceLanguage::Auto),
        "zh" => Ok(SourceLanguage::Explicit(Language::Zh)),
        "en" => Ok(SourceLanguage::Explicit(Language::En)),
        other => Err(format!("invalid --from `{other}`; expected `auto`, `zh`, or `en`").into()),
    }
}

fn parse_target_language(value: &str) -> Result<Language, Box<dyn std::error::Error>> {
    match value.trim().to_ascii_lowercase().as_str() {
        "zh" => Ok(Language::Zh),
        "en" => Ok(Language::En),
        other => Err(format!("invalid --to `{other}`; expected `zh` or `en`").into()),
    }
}

fn parse_output_target(value: &str) -> Result<OutputTarget, Box<dyn std::error::Error>> {
    if value.is_empty() {
        return Err("--output requires a non-empty path or `-`".into());
    }
    if value == "-" {
        Ok(OutputTarget::Stdout)
    } else {
        Ok(OutputTarget::File(PathBuf::from(value)))
    }
}

fn parse_non_empty_path(flag: &str, value: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if value.is_empty() {
        return Err(format!("{flag} requires a non-empty directory argument").into());
    }
    Ok(PathBuf::from(value))
}

fn parse_threads(value: &str) -> Result<usize, Box<dyn std::error::Error>> {
    let threads: usize = value.parse()?;
    if threads == 0 {
        return Err("--threads must be greater than 0".into());
    }
    Ok(threads)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TranslationPlan {
    Fixed(TranslatePair),
    IntoTarget(Language),
}

fn plan_translation(
    from: SourceLanguage,
    to: Option<Language>,
    default_target: Language,
    sample_text: &str,
) -> Option<TranslationPlan> {
    match (from, to) {
        (SourceLanguage::Explicit(src), Some(dst)) => {
            Some(TranslationPlan::Fixed(TranslatePair::new(src, dst)))
        }
        (SourceLanguage::Explicit(src), None) => {
            Some(TranslationPlan::Fixed(TranslatePair::new(src, src.other())))
        }
        (SourceLanguage::Auto, Some(dst)) => Some(TranslationPlan::IntoTarget(dst)),
        (SourceLanguage::Auto, None) => {
            if sample_text.trim().is_empty() {
                None
            } else {
                Some(TranslationPlan::Fixed(route(sample_text, default_target)))
            }
        }
    }
}

pub(super) fn cmd_translate(options: Options) -> Result<(), Box<dyn std::error::Error>> {
    let default_target = resolve_default_target(&options)?;
    let models_root = resolve_models_root(&options)?;
    let threads = resolve_threads(options.threads)?;

    let env = snapflow::runtime::shared_environment().map_err(std::io::Error::other)?;
    let mut translator =
        LocalTranslator::new(env.clone(), &models_root, threads).with_verify(!options.no_verify);
    let cancel = AtomicBool::new(false);

    let rendered = match options.mode {
        InputMode::Text => run_text_mode(&options, default_target, &mut translator, &cancel)?,
        InputMode::Image => {
            let mut ocr_engine = open_ocr_engine(&env, &options, threads)?;
            run_image_mode(
                &options,
                default_target,
                &mut ocr_engine,
                &mut translator,
                &cancel,
            )?
        }
    };

    write_output(&options.output, &rendered)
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

fn resolve_default_target(options: &Options) -> Result<Language, Box<dyn std::error::Error>> {
    if let Some(target) = options.to {
        return Ok(target);
    }
    if let SourceLanguage::Explicit(source) = options.from {
        return Ok(source.other());
    }
    match snapflow::config::load() {
        Ok(config) => match config.translate.target.as_str() {
            "zh" => Ok(Language::Zh),
            "en" => Ok(Language::En),
            other => Err(format!(
                "unsupported [translate] target `{other}` in config; expected `zh` or `en`"
            )
            .into()),
        },
        Err(snapflow::config::ConfigError::NoConfigDir) => Ok(Language::Zh),
        Err(error) => Err(error.into()),
    }
}

fn resolve_models_root(options: &Options) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Some(path) = &options.model {
        return Ok(path.clone());
    }
    Ok(translate_store::models_root(Path::new(""))?)
}

fn open_ocr_engine(
    env: &ort::environment::Environment,
    options: &Options,
    threads: usize,
) -> Result<OcrEngine, Box<dyn std::error::Error>> {
    let model_dir = match &options.ocr_model {
        Some(path) => path.clone(),
        None => snapflow::model::store::active_dir_from_environment()?,
    };
    let force_gpu = super::resolve_ocr_use_gpu(options.ocr_device)?;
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

fn run_text_mode(
    options: &Options,
    default_target: Language,
    translator: &mut LocalTranslator,
    cancel: &AtomicBool,
) -> Result<String, Box<dyn std::error::Error>> {
    // 先读取全部输入，避免 `-o` 指向输入文件时被提前截断。
    let mut loaded_inputs = Vec::with_capacity(options.inputs.len());
    for source in &options.inputs {
        let bytes = read_input_bytes(source)?;
        let text = decode_utf8_or_image_hint(bytes, &source.label())?;
        loaded_inputs.push((source.label(), text));
    }

    let mut plain_chunks = Vec::new();
    let mut json_items = Vec::with_capacity(loaded_inputs.len());

    for (label, source_text) in loaded_inputs {
        let outcome = translate_text_document(
            &source_text,
            options.from,
            options.to,
            default_target,
            translator,
            cancel,
        )?;
        if options.json {
            json_items.push(json!({
                "input": label,
                "mode": "text",
                "source": outcome.source_code,
                "target": outcome.target_code,
                "source_text": source_text,
                "translation": outcome.translation,
            }));
        } else if !outcome.translation.is_empty() {
            plain_chunks.push(outcome.translation);
        }
    }

    if options.json {
        format_json_output(json_items)
    } else if plain_chunks.is_empty() {
        Ok(String::new())
    } else {
        Ok(format!("{}\n", plain_chunks.join("\n")))
    }
}

fn run_image_mode(
    options: &Options,
    default_target: Language,
    ocr_engine: &mut OcrEngine,
    translator: &mut LocalTranslator,
    cancel: &AtomicBool,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut loaded_inputs = Vec::with_capacity(options.inputs.len());
    for source in &options.inputs {
        let bytes = read_input_bytes(source)?;
        loaded_inputs.push((source.label(), bytes));
    }

    let mut plain_chunks = Vec::new();
    let mut json_items = Vec::with_capacity(loaded_inputs.len());

    for (label, bytes) in loaded_inputs {
        let (bgra, width, height) = decode_image_bgra(&bytes, &label)?;
        let image = ImageRef::new(&bgra, width, height, ImageRef::bgra_stride(width));
        let ocr_output = ocr_engine.run(image, cancel)?;
        let blocks: Vec<OcrBlock> = ocr_output
            .blocks
            .iter()
            .map(OcrBlock::from_text_block)
            .filter(|block| block.text.chars().any(char::is_alphanumeric))
            .collect();
        let mut segments = group_blocks(&blocks);

        let all_source: String = segments
            .iter()
            .map(|segment| segment.source.as_str())
            .collect::<Vec<_>>()
            .join("\n");

        let (source_code, target_code) = translate_segments(
            &mut segments,
            &all_source,
            options.from,
            options.to,
            default_target,
            translator,
            cancel,
        )?;

        let translation_text = segments
            .iter()
            .filter_map(|segment| segment.translation.as_deref())
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n");

        if options.json {
            let segment_values: Vec<Value> = segments
                .iter()
                .map(|segment| {
                    json!({
                        "source": segment.source,
                        "translation": segment.translation.as_deref().unwrap_or(""),
                        "rect": {
                            "x": segment.rect.x,
                            "y": segment.rect.y,
                            "width": segment.rect.width,
                            "height": segment.rect.height,
                        },
                    })
                })
                .collect();
            json_items.push(json!({
                "input": label,
                "mode": "image",
                "width": ocr_output.width,
                "height": ocr_output.height,
                "source": source_code,
                "target": target_code,
                "source_text": all_source,
                "translation": translation_text,
                "segments": segment_values,
            }));
        } else if !translation_text.is_empty() {
            plain_chunks.push(translation_text);
        }
    }

    if options.json {
        format_json_output(json_items)
    } else if plain_chunks.is_empty() {
        Ok(String::new())
    } else {
        Ok(format!("{}\n", plain_chunks.join("\n")))
    }
}

struct TextOutcome {
    source_code: &'static str,
    target_code: &'static str,
    translation: String,
}

fn translate_text_document(
    source_text: &str,
    from: SourceLanguage,
    to: Option<Language>,
    default_target: Language,
    translator: &mut LocalTranslator,
    cancel: &AtomicBool,
) -> Result<TextOutcome, Box<dyn std::error::Error>> {
    let lines: Vec<&str> = source_text.lines().collect();
    if lines.is_empty() || lines.iter().all(|line| line.trim().is_empty()) {
        let source_code = match from {
            SourceLanguage::Auto => "auto",
            SourceLanguage::Explicit(lang) => lang.code(),
        };
        let target_code = to.unwrap_or(default_target).code();
        return Ok(TextOutcome {
            source_code,
            target_code,
            translation: String::new(),
        });
    }

    let (source_code, target_code, translated_lines) = translate_items(
        &lines,
        source_text,
        from,
        to,
        default_target,
        translator,
        cancel,
    )?;

    Ok(TextOutcome {
        source_code,
        target_code,
        translation: translated_lines.join("\n"),
    })
}

fn translate_segments(
    segments: &mut [Segment],
    all_source: &str,
    from: SourceLanguage,
    to: Option<Language>,
    default_target: Language,
    translator: &mut LocalTranslator,
    cancel: &AtomicBool,
) -> Result<(&'static str, &'static str), Box<dyn std::error::Error>> {
    if segments.is_empty() {
        let source_code = match from {
            SourceLanguage::Auto => "auto",
            SourceLanguage::Explicit(lang) => lang.code(),
        };
        let target_code = to.unwrap_or(default_target).code();
        return Ok((source_code, target_code));
    }

    let sources: Vec<&str> = segments.iter().map(|seg| seg.source.as_str()).collect();
    let (source_code, target_code, translated) = translate_items(
        &sources,
        all_source,
        from,
        to,
        default_target,
        translator,
        cancel,
    )?;

    for (segment, text) in segments.iter_mut().zip(translated) {
        segment.translation = Some(text);
    }
    Ok((source_code, target_code))
}

fn translate_items(
    items: &[&str],
    sample_text: &str,
    from: SourceLanguage,
    to: Option<Language>,
    default_target: Language,
    translator: &mut LocalTranslator,
    cancel: &AtomicBool,
) -> Result<(&'static str, &'static str, Vec<String>), Box<dyn std::error::Error>> {
    let Some(plan) = plan_translation(from, to, default_target, sample_text) else {
        let target_code = to.unwrap_or(default_target).code();
        return Ok((
            "auto",
            target_code,
            items.iter().map(|s| (*s).to_string()).collect(),
        ));
    };

    let mut results: Vec<String> = items.iter().map(|s| (*s).to_string()).collect();
    let (pair, source_code, target_code, pending_indices) = match plan {
        TranslationPlan::Fixed(pair) => {
            let pending: Vec<usize> = items
                .iter()
                .enumerate()
                .filter(|(_, text)| !text.trim().is_empty() && needs_translation(text, pair.target))
                .map(|(index, _)| index)
                .collect();
            (pair, pair.source.code(), pair.target.code(), pending)
        }
        TranslationPlan::IntoTarget(target) => {
            let pair = TranslatePair::new(target.other(), target);
            let pending: Vec<usize> = items
                .iter()
                .enumerate()
                .filter(|(_, text)| {
                    !text.trim().is_empty()
                        && Language::detect(text) != target
                        && needs_translation(text, target)
                })
                .map(|(index, _)| index)
                .collect();
            let source_code = if pending.is_empty() {
                target.code()
            } else {
                pair.source.code()
            };
            (pair, source_code, target.code(), pending)
        }
    };

    if !pending_indices.is_empty() {
        let pending_texts: Vec<&str> = pending_indices.iter().map(|&idx| items[idx]).collect();
        let translated =
            translator.translate_batch(&pending_texts, pair.source, pair.target, cancel)?;
        for (index, text) in pending_indices.into_iter().zip(translated) {
            results[index] = text;
        }
    }

    Ok((source_code, target_code, results))
}

fn needs_translation(text: &str, target: Language) -> bool {
    match target {
        Language::En => !text.is_ascii(),
        Language::Zh => text.chars().any(|ch| ch.is_alphabetic() && !is_cjk(ch)),
    }
}

fn read_input_bytes(source: &InputSource) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    match source {
        InputSource::Stdin => {
            let mut bytes = Vec::new();
            io::stdin().read_to_end(&mut bytes)?;
            Ok(bytes)
        }
        InputSource::File(path) => Ok(fs::read(path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("failed to read {}: {error}", path.display()),
            )
        })?),
    }
}

fn decode_utf8_or_image_hint(
    bytes: Vec<u8>,
    label: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    match String::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(error) => {
            if let Ok(format) = image::guess_format(error.as_bytes()) {
                return Err(format!(
                    "{label}: input looks like a {format:?} image, not UTF-8 text; pass `--image` to OCR and translate images"
                )
                .into());
            }
            Err(format!("{label}: input is not valid UTF-8: {error}").into())
        }
    }
}

fn decode_image_bgra(
    bytes: &[u8],
    label: &str,
) -> Result<(Vec<u8>, u32, u32), Box<dyn std::error::Error>> {
    if bytes.is_empty() {
        return Err(format!("{label}: image input is empty").into());
    }
    let rgba = image::load_from_memory(bytes)
        .map_err(|error| format!("{label}: failed to decode image: {error}"))?
        .to_rgba8();
    let (width, height) = rgba.dimensions();
    let mut bgra = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for pixel in rgba.pixels() {
        bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
    }
    Ok((bgra, width, height))
}

fn format_json_output(mut items: Vec<Value>) -> Result<String, Box<dyn std::error::Error>> {
    let value = if items.len() == 1 {
        items.pop().unwrap()
    } else {
        Value::Array(items)
    };
    Ok(format!("{}\n", serde_json::to_string_pretty(&value)?))
}

fn write_output(target: &OutputTarget, content: &str) -> Result<(), Box<dyn std::error::Error>> {
    match target {
        OutputTarget::Stdout => {
            let mut stdout = io::stdout().lock();
            stdout.write_all(content.as_bytes())?;
            stdout.flush()?;
            Ok(())
        }
        OutputTarget::File(path) => {
            fs::write(path, content).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("failed to write {}: {error}", path.display()),
                )
            })?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Options, Box<dyn std::error::Error>> {
        parse_options(args.iter().map(|arg| (*arg).to_string()))
    }

    #[test]
    fn defaults_to_text_mode_reading_stdin_and_writing_stdout() {
        let opts = parse(&[]).unwrap();
        assert_eq!(opts.mode, InputMode::Text);
        assert_eq!(opts.from, SourceLanguage::Auto);
        assert_eq!(opts.to, None);
        assert_eq!(opts.output, OutputTarget::Stdout);
        assert_eq!(opts.inputs, vec![InputSource::Stdin]);
        assert!(!opts.json);
        assert!(!opts.no_verify);
        assert_eq!(opts.ocr_device, OcrDeviceOverride::Config);
    }

    #[test]
    fn parses_text_and_image_options_including_equals_syntax() {
        let text = parse(&[
            "--text",
            "--from=en",
            "--to=zh",
            "-o",
            "out.txt",
            "--model=/tmp/models",
            "--threads=4",
            "--no-verify",
            "--json",
            "a.txt",
            "-",
        ])
        .unwrap();
        assert_eq!(text.mode, InputMode::Text);
        assert_eq!(text.from, SourceLanguage::Explicit(Language::En));
        assert_eq!(text.to, Some(Language::Zh));
        assert_eq!(text.output, OutputTarget::File(PathBuf::from("out.txt")));
        assert_eq!(text.model, Some(PathBuf::from("/tmp/models")));
        assert_eq!(text.threads, Some(4));
        assert!(text.no_verify);
        assert!(text.json);
        assert_eq!(
            text.inputs,
            vec![
                InputSource::File(PathBuf::from("a.txt")),
                InputSource::Stdin
            ]
        );

        let image = parse(&[
            "--image",
            "--from",
            "auto",
            "--to",
            "en",
            "--ocr-model",
            "/tmp/ocr",
            "--force-gpu",
            "--output=-",
            "shot.png",
        ])
        .unwrap();
        assert_eq!(image.mode, InputMode::Image);
        assert_eq!(image.from, SourceLanguage::Auto);
        assert_eq!(image.to, Some(Language::En));
        assert_eq!(image.ocr_model, Some(PathBuf::from("/tmp/ocr")));
        assert_eq!(image.ocr_device, OcrDeviceOverride::ForceGpu);
        assert_eq!(image.output, OutputTarget::Stdout);
        assert_eq!(
            image.inputs,
            vec![InputSource::File(PathBuf::from("shot.png"))]
        );

        let image_cpu = parse(&["--image", "--force-cpu", "shot.png"]).unwrap();
        assert_eq!(image_cpu.ocr_device, OcrDeviceOverride::ForceCpu);
    }

    #[test]
    fn double_dash_treats_remaining_args_as_file_paths() {
        let opts = parse(&["--", "-weird.txt"]).unwrap();
        assert_eq!(
            opts.inputs,
            vec![InputSource::File(PathBuf::from("-weird.txt"))]
        );
    }

    #[test]
    fn rejects_conflicting_or_invalid_arguments() {
        for bad in [
            &["--text", "--image"][..],
            &["--image", "--text"][..],
            &["--ocr-model", "/tmp/ocr"][..],
            &["--force-gpu"][..],
            &["--force-cpu"][..],
            &["--image", "--force-gpu", "--force-cpu"][..],
            &["--from", "zh", "--to", "zh"][..],
            &["--from", "en", "--to", "en"][..],
            &["--from", "ja"][..],
            &["--to", "auto"][..],
            &["--threads", "0"][..],
            &["-", "-"][..],
            &["--unknown"][..],
        ] {
            assert!(parse(bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn plans_translation_for_auto_and_explicit_language_combinations() {
        // 未指定 --from 和 --to：沿用默认目标并自动反向路由
        assert_eq!(
            plan_translation(SourceLanguage::Auto, None, Language::Zh, "Hello"),
            Some(TranslationPlan::Fixed(TranslatePair::new(
                Language::En,
                Language::Zh
            )))
        );
        assert_eq!(
            plan_translation(SourceLanguage::Auto, None, Language::Zh, "你好"),
            Some(TranslationPlan::Fixed(TranslatePair::new(
                Language::Zh,
                Language::En
            )))
        );
        assert_eq!(
            plan_translation(SourceLanguage::Auto, None, Language::Zh, "   "),
            None
        );

        // 仅指定 --from：自动指向另一种语言
        assert_eq!(
            plan_translation(
                SourceLanguage::Explicit(Language::Zh),
                None,
                Language::Zh,
                "你好"
            ),
            Some(TranslationPlan::Fixed(TranslatePair::new(
                Language::Zh,
                Language::En
            )))
        );

        // 仅指定 --to：保持目标语言，不反向翻转
        assert_eq!(
            plan_translation(
                SourceLanguage::Auto,
                Some(Language::Zh),
                Language::En,
                "你好"
            ),
            Some(TranslationPlan::IntoTarget(Language::Zh))
        );

        // 同时指定 --from 和 --to
        assert_eq!(
            plan_translation(
                SourceLanguage::Explicit(Language::En),
                Some(Language::Zh),
                Language::En,
                "Hello"
            ),
            Some(TranslationPlan::Fixed(TranslatePair::new(
                Language::En,
                Language::Zh
            )))
        );
    }

    #[test]
    fn utf8_decoder_suggests_image_flag_for_image_bytes() {
        let mut png = Vec::new();
        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();

        let err = decode_utf8_or_image_hint(png, "shot.png")
            .unwrap_err()
            .to_string();
        assert!(err.contains("--image"), "unexpected error: {err}");
        assert!(err.contains("Png"), "unexpected error: {err}");

        let bad_utf8 = decode_utf8_or_image_hint(vec![0xff, 0xfe, 0xfd], "-")
            .unwrap_err()
            .to_string();
        assert!(!bad_utf8.contains("--image"));
        assert!(bad_utf8.contains("UTF-8"));
    }

    #[test]
    fn formats_single_and_multiple_json_outputs() {
        let single = format_json_output(vec![json!({"translation": "你好"})]).unwrap();
        let parsed: Value = serde_json::from_str(&single).unwrap();
        assert!(parsed.is_object());

        let multi = format_json_output(vec![
            json!({"translation": "一"}),
            json!({"translation": "二"}),
        ])
        .unwrap();
        let parsed: Value = serde_json::from_str(&multi).unwrap();
        assert!(parsed.is_array());
        assert_eq!(parsed.as_array().unwrap().len(), 2);
    }
}
