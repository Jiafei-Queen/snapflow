//! Opus-MT（Marian）本地 ONNX 翻译后端。
//!
//! 每个语言对一个模型目录，内部包含 encoder.onnx、decoder.onnx 与 tokenizer.json。
//! 解码采用贪心搜索且不接 KV 缓存：OCR 文本很短，每一步重跑 decoder 的实现更简单。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::TensorRef;
use serde::Deserialize;
use tokenizers::{DecodeOptions, EncodeOptions, Tokenizer};

use crate::model::ModelDir;

use super::TranslateError;
use super::catalog::{self, TranslatePair};

const MAX_INPUT_TOKENS: usize = 480;
const MAX_DECODE_TOKENS: usize = 320;
/// 贪心在个别短词上会输出“舒服 舒适”这类并列近义词；此时用小束宽搜索重选一个候选。
const BEAM_SIZE: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    En,
    Zh,
}

impl Language {
    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Zh => "zh",
        }
    }

    /// 根据文字中出现的文字系统粗略判断源语言：出现汉字/假名/谚文视为中文。
    pub fn detect(text: &str) -> Self {
        if text.chars().any(is_cjk) {
            Self::Zh
        } else {
            Self::En
        }
    }
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2FA1F
    )
}

/// 选择实际使用的语言对：如果原文已经是目标语言，则自动译为另一种支持的语言。
pub fn route(source_text: &str, target: Language) -> TranslatePair {
    let detected = Language::detect(source_text);
    if detected == target {
        TranslatePair::new(detected, target.other())
    } else {
        TranslatePair::new(detected, target)
    }
}

impl Language {
    pub fn other(self) -> Self {
        match self {
            Self::En => Self::Zh,
            Self::Zh => Self::En,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ModelConfig {
    decoder_start_token_id: i64,
    eos_token_id: i64,
    pad_token_id: i64,
    max_position_embeddings: usize,
}

/// 若尾部出现周期为 1..=3 的连续重复，返回周期长度。
fn trailing_repeat_period(tokens: &[i64]) -> Option<usize> {
    for period in 1..=3 {
        if tokens.len() < period * 2 {
            continue;
        }
        let len = tokens.len();
        if tokens[len - period..len] == tokens[len - period * 2..len - period] {
            return Some(period);
        }
    }
    None
}

struct LoadedPair {
    pair: TranslatePair,
    encoder: Session,
    decoder: Session,
    tokenizer: Tokenizer,
    config: ModelConfig,
}

/// 按语言对懒加载模型；同一时间只保留一个语言对会话，降低常驻内存。
pub struct LocalTranslator {
    env: Environment,
    models_root: std::path::PathBuf,
    loaded: Option<LoadedPair>,
    threads: usize,
}

impl LocalTranslator {
    pub fn new(
        env: Environment,
        models_root: impl Into<std::path::PathBuf>,
        threads: usize,
    ) -> Self {
        Self {
            env,
            models_root: models_root.into(),
            loaded: None,
            threads: threads.max(1),
        }
    }

    pub fn loaded_pair(&self) -> Option<TranslatePair> {
        self.loaded.as_ref().map(|loaded| loaded.pair)
    }

    /// 翻译一段文本；源语言由调用方指定，`target` 为期望目标语言。
    pub fn translate(
        &mut self,
        text: &str,
        source: Language,
        target: Language,
        cancel: &AtomicBool,
    ) -> Result<String, TranslateError> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(String::new());
        }
        let pair = if source == target {
            TranslatePair::new(source, target.other())
        } else {
            TranslatePair::new(source, target)
        };
        let (protected, saved) = protect_source(text, pair.source);
        if saved.len() == 1 && protected == placeholder(0) {
            return Ok(text.to_string());
        }
        self.ensure_pair(pair)?;
        self.run_pair(pair, text, cancel)
    }

    fn ensure_pair(&mut self, pair: TranslatePair) -> Result<(), TranslateError> {
        if self
            .loaded
            .as_ref()
            .is_some_and(|loaded| loaded.pair == pair)
        {
            return Ok(());
        }
        self.loaded = None;
        let started = Instant::now();
        let dir = catalog::model_dir(&self.models_root, pair);
        if !dir.join("manifest.json").is_file() {
            return Err(TranslateError::NotInstalled(
                dir.display().to_string(),
                pair.model_id(),
            ));
        }
        let model = ModelDir::open(&dir)?;
        model.verify()?;
        let tokenizer = load_tokenizer(&model.path("tokenizer.json")?)?;
        let config_text = std::fs::read_to_string(model.path("config.json")?)?;
        let config: ModelConfig = serde_json::from_str(&config_text)
            .map_err(|error| TranslateError::Config(error.to_string()))?;
        let encoder = open_session(&self.env, &model.path("encoder.onnx")?, self.threads)?;
        let decoder = open_session(&self.env, &model.path("decoder.onnx")?, self.threads)?;
        let pair_name = pair.code();
        if std::env::var_os("SNAPFLOW_TRANSLATE_DEBUG").is_some() {
            eprintln!(
                "[translate] loaded {pair_name} in {:.0}ms",
                started.elapsed().as_secs_f64() * 1000.0
            );
        }
        self.loaded = Some(LoadedPair {
            pair,
            encoder,
            decoder,
            tokenizer,
            config,
        });
        Ok(())
    }

    fn run_pair(
        &mut self,
        _pair: TranslatePair,
        text: &str,
        cancel: &AtomicBool,
    ) -> Result<String, TranslateError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(TranslateError::Cancelled);
        }
        let loaded = self.loaded.as_mut().expect("pair was just loaded");
        let (protected, saved) = protect_source(text, loaded.pair.source);
        let encodings = loaded
            .tokenizer
            .encode(protected.as_str(), &EncodeOptions::default())
            .wait()
            .map_err(|error| TranslateError::Tokenizer(error.to_string()))?;
        let encoding = encodings
            .first()
            .ok_or_else(|| TranslateError::Tokenizer("tokenizer returned no encoding".into()))?;
        if std::env::var_os("SNAPFLOW_TRANSLATE_DEBUG").is_some() {
            let pieces: Vec<String> = encoding
                .ids()
                .iter()
                .map(|&id| loaded.tokenizer.id_to_token(id).unwrap_or_default())
                .collect();
            eprintln!(
                "[translate] input tokens: {:?} ids={:?} protected={protected:?}",
                pieces,
                encoding.ids()
            );
        }
        let mut input_ids: Vec<i64> = encoding.ids().iter().map(|&id| id as i64).collect();
        if loaded.pair.target == Language::Zh
            && let Some(id) = loaded.tokenizer.token_to_id(">>cmn_Hans<<")
        {
            input_ids.insert(0, i64::from(id));
        }
        if input_ids.len() > MAX_INPUT_TOKENS {
            input_ids.truncate(MAX_INPUT_TOKENS);
        }
        if input_ids.is_empty() {
            return Ok(String::new());
        }
        let seq_len = input_ids.len();

        // 编码器
        let attention_mask = vec![1i64; seq_len];
        let encoder_inputs = ort::inputs![
            "input_ids" => TensorRef::from_array_view(([1usize, seq_len], input_ids.as_slice()))?,
            "attention_mask" => TensorRef::from_array_view(([1usize, seq_len], attention_mask.as_slice()))?,
        ];
        let encoder_outputs = loaded.encoder.run(encoder_inputs)?;
        let hidden = encoder_outputs.get("last_hidden_state").ok_or_else(|| {
            TranslateError::Config("encoder output missing last_hidden_state".into())
        })?;
        let (shape, _) = hidden.try_extract_tensor::<f32>()?;
        let dims: Vec<i64> = shape.iter().copied().collect();
        if dims.len() != 3 || dims[2] <= 0 {
            return Err(TranslateError::Config(format!(
                "unexpected encoder output shape: {dims:?}"
            )));
        }

        if cancel.load(Ordering::Relaxed) {
            return Err(TranslateError::Cancelled);
        }

        // 解码器：贪心搜索，每步重跑完整 decoder（不接 KV 缓存）。
        let pad_token_id = loaded.config.pad_token_id;
        let eos_token_id = loaded.config.eos_token_id;
        let start_token_id = loaded.config.decoder_start_token_id;
        let max_steps = (seq_len.saturating_mul(3).saturating_add(12))
            .min(MAX_DECODE_TOKENS)
            .min(loaded.config.max_position_embeddings.saturating_sub(1));
        let mut run_decoder = |decoder_ids: &[i64]| -> Result<Vec<f32>, TranslateError> {
            let decoder_len = decoder_ids.len();
            let outputs = {
                let decoder_inputs = ort::inputs![
                    "encoder_attention_mask" => TensorRef::from_array_view(([1usize, seq_len], attention_mask.as_slice()))?,
                    "input_ids" => TensorRef::from_array_view(([1usize, decoder_len], decoder_ids))?,
                    "encoder_hidden_states" => hidden,
                ];
                loaded.decoder.run(decoder_inputs)?
            };
            let logits = outputs
                .get("logits")
                .ok_or_else(|| TranslateError::Config("decoder output missing logits".into()))?;
            let (shape, data) = logits.try_extract_tensor::<f32>()?;
            let dims: Vec<i64> = shape.iter().copied().collect();
            if dims.len() != 3 || dims[0] != 1 || dims[2] <= 0 {
                return Err(TranslateError::Config(format!(
                    "unexpected decoder output shape: {dims:?}"
                )));
            }
            let vocab = dims[2] as usize;
            let steps = dims[1] as usize;
            Ok(data[(steps - 1) * vocab..steps * vocab].to_vec())
        };
        let mut generated = greedy_decode(
            &mut run_decoder,
            start_token_id,
            eos_token_id,
            pad_token_id,
            max_steps,
            cancel,
        )?;
        // 单个英文词偶尔会被贪心解出 “舒服 舒适” 这类并列近义词；检测到译文被空格拆成多段时，
        // 用 beam search 重选一个候选（不改变普通句子的贪心结果）。
        if loaded.pair.source == Language::En
            && !text.chars().any(char::is_whitespace)
            && !generated.is_empty()
        {
            let ids: Vec<u32> = generated.iter().map(|&id| id as u32).collect();
            let greedy_text = loaded
                .tokenizer
                .decode(&ids, &DecodeOptions::default())
                .map_err(|error| TranslateError::Tokenizer(error.to_string()))?;
            if greedy_text.split_whitespace().count() > 1 {
                let rescued = beam_decode(
                    &mut run_decoder,
                    start_token_id,
                    eos_token_id,
                    pad_token_id,
                    max_steps,
                    cancel,
                )?;
                if !rescued.is_empty() {
                    generated = rescued;
                }
            }
        }
        if std::env::var_os("SNAPFLOW_TRANSLATE_DEBUG").is_some() {
            let pieces: Vec<String> = generated
                .iter()
                .map(|&id| loaded.tokenizer.id_to_token(id as u32).unwrap_or_default())
                .collect();
            eprintln!("[translate] output tokens: {pieces:?}");
        }
        let ids: Vec<u32> = generated.iter().map(|&id| id as u32).collect();
        let text = loaded
            .tokenizer
            .decode(&ids, &DecodeOptions::default())
            .map_err(|error| TranslateError::Tokenizer(error.to_string()))?;
        Ok(clean_translation(&restore_placeholders(&text, &saved)))
    }
}

fn greedy_decode(
    run_decoder: &mut impl FnMut(&[i64]) -> Result<Vec<f32>, TranslateError>,
    start_token_id: i64,
    eos_token_id: i64,
    pad_token_id: i64,
    max_steps: usize,
    cancel: &AtomicBool,
) -> Result<Vec<i64>, TranslateError> {
    let mut decoder_ids = vec![start_token_id];
    let mut generated = Vec::new();
    for _ in 0..max_steps {
        if cancel.load(Ordering::Relaxed) {
            return Err(TranslateError::Cancelled);
        }
        let logits = run_decoder(&decoder_ids)?;
        let mut best_id = 0usize;
        let mut best_score = f32::NEG_INFINITY;
        for (index, &score) in logits.iter().enumerate() {
            if index as i64 == pad_token_id {
                continue;
            }
            if score > best_score {
                best_score = score;
                best_id = index;
            }
        }
        let token = best_id as i64;
        if token == eos_token_id {
            break;
        }
        generated.push(token);
        if let Some(period) = trailing_repeat_period(&generated) {
            let keep = generated.len() - period;
            generated.truncate(keep);
            break;
        }
        decoder_ids.push(token);
    }
    Ok(generated)
}

struct Beam {
    decoder_ids: Vec<i64>,
    generated: Vec<i64>,
    score: f32,
}

fn beam_decode(
    run_decoder: &mut impl FnMut(&[i64]) -> Result<Vec<f32>, TranslateError>,
    start_token_id: i64,
    eos_token_id: i64,
    pad_token_id: i64,
    max_steps: usize,
    cancel: &AtomicBool,
) -> Result<Vec<i64>, TranslateError> {
    let mut beams = vec![Beam {
        decoder_ids: vec![start_token_id],
        generated: Vec::new(),
        score: 0.0,
    }];
    let mut finished: Vec<(f32, Vec<i64>)> = Vec::new();
    for _ in 0..max_steps {
        let mut next = Vec::new();
        for beam in &beams {
            if cancel.load(Ordering::Relaxed) {
                return Err(TranslateError::Cancelled);
            }
            let logits = run_decoder(&beam.decoder_ids)?;
            for (token, logp) in top_log_probs(&logits, pad_token_id, BEAM_SIZE) {
                let score = beam.score + logp;
                if token == eos_token_id {
                    finished.push((score, beam.generated.clone()));
                    continue;
                }
                let mut generated = beam.generated.clone();
                generated.push(token);
                if let Some(period) = trailing_repeat_period(&generated) {
                    let keep = generated.len() - period;
                    generated.truncate(keep);
                    finished.push((score, generated));
                    continue;
                }
                let mut decoder_ids = beam.decoder_ids.clone();
                decoder_ids.push(token);
                next.push(Beam {
                    decoder_ids,
                    generated,
                    score,
                });
            }
        }
        next.sort_by(|left, right| right.score.total_cmp(&left.score));
        next.truncate(BEAM_SIZE);
        beams = next;
        if beams.is_empty() || finished.len() >= BEAM_SIZE {
            break;
        }
    }
    if finished.is_empty() {
        return Ok(beams
            .into_iter()
            .next()
            .map(|beam| beam.generated)
            .unwrap_or_default());
    }
    let best = finished
        .into_iter()
        .max_by(|left, right| {
            let left_score = left.0 / (left.1.len() + 1) as f32;
            let right_score = right.0 / (right.1.len() + 1) as f32;
            left_score.total_cmp(&right_score)
        })
        .map(|(_, generated)| generated)
        .unwrap_or_default();
    Ok(best)
}

fn top_log_probs(logits: &[f32], pad_token_id: i64, count: usize) -> Vec<(i64, f32)> {
    let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sum: f64 = logits
        .iter()
        .map(|&score| f64::from(score - max).exp())
        .sum();
    let normalizer = f64::from(max) + sum.ln();
    let mut best: Vec<(i64, f32)> = Vec::with_capacity(count);
    for (index, &score) in logits.iter().enumerate() {
        if index as i64 == pad_token_id {
            continue;
        }
        let logp = (f64::from(score) - normalizer) as f32;
        if best.len() < count || logp > best.last().map_or(f32::NEG_INFINITY, |item| item.1) {
            let position = best.partition_point(|item| item.1 > logp);
            best.insert(position, (index as i64, logp));
            if best.len() > count {
                best.pop();
            }
        }
    }
    best
}

/// 保护待翻译文本中的 ASCII 片段，避免 Opus-MT 把产品名、路径、版本号误译或产生幻觉。
///
/// - 中文→英文：保护所有 ASCII 连续片段（拉丁词、路径、数字等）。
/// - 英文→中文：只保护看起来不是普通英文单词的片段（含路径分隔符、下划线、
///   数字、驼峰式内部大写、邮箱符号等），普通英文单词仍交给模型翻译。
///
/// 占位符前缀；后接序号组成 `QX0`、`QX1`。该形式比 `X0` 更不容易被模型当成数字或缩写翻译。
const PLACEHOLDER_PREFIX: &str = "QX";

fn placeholder(index: usize) -> String {
    format!("{PLACEHOLDER_PREFIX}{index}")
}

fn protect_source(text: &str, source: Language) -> (String, Vec<String>) {
    let mut output = String::with_capacity(text.len());
    let mut saved: Vec<String> = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        let ch = text[index..]
            .chars()
            .next()
            .expect("index is on char boundary");
        if ch.is_ascii() && is_token_start(ch) {
            let start = index;
            let mut end = index + ch.len_utf8();
            while end < bytes.len() {
                let next = text[end..].chars().next().expect("char boundary");
                if !(next.is_ascii() && is_token_char(next)) {
                    break;
                }
                end += next.len_utf8();
            }
            let token = &text[start..end];
            let should_protect = match source {
                Language::Zh => true,
                Language::En => looks_technical(token),
            };
            if should_protect {
                let marker = placeholder(saved.len());
                saved.push(token.to_string());
                output.push_str(&marker);
            } else {
                output.push_str(token);
            }
            index = end;
            continue;
        }
        output.push(ch);
        index += ch.len_utf8();
    }
    (output, saved)
}

fn is_token_start(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '/' | '~' | '.' | '_' | '@')
}

fn is_token_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || matches!(
            ch,
            '.' | '_' | '/' | '\\' | '@' | ':' | '-' | '+' | '%' | '~' | '#' | '?'
        )
}

/// 判断 ASCII 片段是否应视为“技术性 token”而不是普通英文单词。
fn looks_technical(token: &str) -> bool {
    // 去掉句末或词首的标点，避免把 "translation."、"you?" 这类普通单词当成技术 token。
    let trimmed = token.trim_matches(|ch: char| {
        matches!(
            ch,
            '.' | ',' | '!' | '?' | ';' | ':' | '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}'
        )
    });
    if trimmed.len() <= 1 {
        return false;
    }
    if trimmed.chars().any(|ch| {
        matches!(ch, '/' | '\\' | '_' | '@' | ':' | '+' | '%' | '~' | '#') || ch.is_ascii_digit()
    }) {
        return true;
    }
    // 内部点号：文件名、域名或版本号（如 file.txt、example.com、1.0.0）。
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.iter().enumerate().any(|(index, &ch)| {
        ch == '.'
            && index > 0
            && index + 1 < chars.len()
            && chars[index - 1].is_ascii_alphanumeric()
            && chars[index + 1].is_ascii_alphanumeric()
    }) {
        return true;
    }
    // 允许全大写缩写（如 API、URL），保护前先排除全大写，避免把“API”之类翻译坏。
    let has_lower = trimmed.chars().any(|ch| ch.is_ascii_lowercase());
    let has_upper = trimmed.chars().any(|ch| ch.is_ascii_uppercase());
    if has_lower && has_upper {
        // 驼峰式：首字母之后还有大写（SnapFlow、OpenAI）。
        let mut chars = trimmed.chars();
        chars.next();
        return chars.any(|ch| ch.is_ascii_uppercase());
    }
    false
}

/// 把译文中的占位符替换回原片段；容忍占位符周围多出的空格。
fn restore_placeholders(text: &str, saved: &[String]) -> String {
    if saved.is_empty() {
        return text.to_string();
    }
    let mut result = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let prefix = PLACEHOLDER_PREFIX.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        let rest = &text[index..];
        if rest.as_bytes().starts_with(prefix) {
            let digits_start = index + prefix.len();
            let mut digits_end = digits_start;
            while digits_end < bytes.len() && bytes[digits_end].is_ascii_digit() {
                digits_end += 1;
            }
            if digits_end > digits_start
                && let Ok(id) = text[digits_start..digits_end].parse::<usize>()
                && let Some(original) = saved.get(id)
                && (digits_end == bytes.len()
                    || !(bytes[digits_end].is_ascii_alphanumeric() || bytes[digits_end] == b'_'))
            {
                result.push_str(original);
                index = digits_end;
                continue;
            }
        }
        let ch = rest.chars().next().expect("char boundary");
        result.push(ch);
        index += ch.len_utf8();
    }
    result
}

/// Xenova 发布的 tokenizer.json 使用 `Precompiled` 归一化器但 charsmap 为空，
/// 直接加载会报错；在内存里替换为等价的 NFKC 归一化后再交给 tokenizers。
fn load_tokenizer(path: &Path) -> Result<Tokenizer, TranslateError> {
    let text = std::fs::read_to_string(path)?;
    let mut value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| TranslateError::Tokenizer(error.to_string()))?;
    let empty_precompiled = value
        .get("normalizer")
        .and_then(|normalizer| normalizer.get("type"))
        .and_then(|kind| kind.as_str())
        .is_some_and(|kind| kind == "Precompiled")
        && value
            .get("normalizer")
            .and_then(|normalizer| normalizer.get("precompiled_charsmap"))
            .is_none_or(serde_json::Value::is_null);
    if empty_precompiled {
        value["normalizer"] = serde_json::json!({ "type": "NFKC" });
    }
    let patched = serde_json::to_string(&value)
        .map_err(|error| TranslateError::Tokenizer(error.to_string()))?;
    tokenizers::from_str(&patched).map_err(|error| TranslateError::Tokenizer(error.to_string()))
}

fn open_session(env: &Environment, path: &Path, threads: usize) -> Result<Session, TranslateError> {
    // 翻译模型默认使用 CPU，避免 CoreML 对小模型的算子切分开销。
    let mut builder = Session::builder(env)?
        .with_optimization_level(GraphOptimizationLevel::Level3)?
        .with_intra_threads(threads)?
        .with_inter_threads(1)?
        .with_memory_pattern(false)?;
    Ok(builder.commit_from_file(path)?)
}

fn clean_translation(text: &str) -> String {
    text.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_chinese_and_english() {
        assert_eq!(Language::detect("Hello world"), Language::En);
        assert_eq!(Language::detect("设置"), Language::Zh);
        assert_eq!(Language::detect("こんにちは"), Language::Zh);
    }

    #[test]
    fn protects_ascii_tokens_in_chinese_source() {
        let (protected, saved) = protect_source("退出 SnapFlow 并打开 /Users/a/b", Language::Zh);
        assert_eq!(protected, "退出 QX0 并打开 QX1");
        assert_eq!(saved, ["SnapFlow", "/Users/a/b"]);
        assert_eq!(
            restore_placeholders("Exit QX0 and open QX1", &saved),
            "Exit SnapFlow and open /Users/a/b"
        );
    }

    #[test]
    fn protects_only_technical_tokens_in_english_source() {
        let (protected, saved) = protect_source("Open SnapFlow settings", Language::En);
        assert_eq!(protected, "Open QX0 settings");
        assert_eq!(saved, ["SnapFlow"]);
        let (protected, saved) = protect_source("Save file", Language::En);
        assert_eq!(protected, "Save file");
        assert!(saved.is_empty());
        let (protected, saved) = protect_source("PP-OCRv6 Tiny", Language::En);
        assert_eq!(protected, "QX0 Tiny");
        assert_eq!(saved, ["PP-OCRv6"]);
        // 句末标点不应把普通英文单词变成技术 token。
        let (protected, saved) = protect_source(
            "An open-source extension for web page translation. Minimal by design. How are you?",
            Language::En,
        );
        assert_eq!(
            protected,
            "An open-source extension for web page translation. Minimal by design. How are you?"
        );
        assert!(saved.is_empty());
        let (protected, saved) = protect_source("Edit config.toml and run v1.2.3", Language::En);
        assert_eq!(protected, "Edit QX0 and run QX1");
        assert_eq!(saved, ["config.toml", "v1.2.3"]);
    }

    #[test]
    fn leaves_unknown_placeholders_untouched() {
        assert_eq!(
            restore_placeholders("QX9 and QX0!", &["SnapFlow".to_string()]),
            "QX9 and SnapFlow!"
        );
    }

    #[test]
    fn routes_to_other_language_when_source_matches_target() {
        assert_eq!(
            route("Hello", Language::Zh),
            TranslatePair::new(Language::En, Language::Zh)
        );
        assert_eq!(
            route("你好", Language::Zh),
            TranslatePair::new(Language::Zh, Language::En)
        );
    }
}
