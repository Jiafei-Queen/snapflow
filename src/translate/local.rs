//! Opus-MT（Marian）本地 ONNX 翻译后端。
//!
//! 每个语言对一个模型目录，内部包含 encoder.onnx、decoder.onnx 与 tokenizer.json。
//! 解码支持合并式 KV 缓存（`decoder_model_merged_quantized.onnx`）与多段批处理，
//! 并在加载旧版无缓存 `decoder.onnx` 时自动回退到无缓存批量解码。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::{Tensor, TensorRef};
use serde::Deserialize;
use tokenizers::{DecodeOptions, EncodeOptions, Tokenizer};

use crate::model::ModelDir;

use super::TranslateError;
use super::catalog::{self, TranslatePair};
use super::decode::{
    BEAM_SIZE, DecoderKvSpec, beam_decode_batch_kv, beam_decode_legacy, greedy_decode_batch_legacy,
    plan_batches,
};

const MAX_INPUT_TOKENS: usize = 480;
const MAX_DECODE_TOKENS: usize = 320;
/// 合并式 KV 缓存束搜索的每批最大段数（配合 `BEAM_SIZE` 控制解码器总 batch 与峰值内存）。
const MAX_BEAM_BATCH_SIZE: usize = 6;
/// 旧版无缓存贪心解码的每批最大段数。
const MAX_LEGACY_BATCH_SIZE: usize = 12;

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

pub fn is_cjk(ch: char) -> bool {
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

struct LoadedPair {
    pair: TranslatePair,
    encoder: Session,
    decoder: Session,
    kv_spec: Option<DecoderKvSpec>,
    tokenizer: Tokenizer,
    config: ModelConfig,
}

/// 按语言对懒加载模型；同一时间只保留一个语言对会话，降低常驻内存。
pub struct LocalTranslator {
    env: Environment,
    models_root: std::path::PathBuf,
    loaded: Option<LoadedPair>,
    threads: usize,
    verify: bool,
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
            verify: true,
        }
    }

    pub fn with_verify(mut self, verify: bool) -> Self {
        self.verify = verify;
        self
    }

    pub fn loaded_pair(&self) -> Option<TranslatePair> {
        self.loaded.as_ref().map(|loaded| loaded.pair)
    }

    /// 预加载指定语言对的模型；已加载同语言对时直接返回 `Duration::ZERO`。
    pub fn preload(&mut self, pair: TranslatePair) -> Result<Duration, TranslateError> {
        if self
            .loaded
            .as_ref()
            .is_some_and(|loaded| loaded.pair == pair)
        {
            return Ok(Duration::ZERO);
        }
        let started = Instant::now();
        self.ensure_pair(pair)?;
        Ok(started.elapsed())
    }

    pub fn uses_kv_cache(&self) -> bool {
        self.loaded
            .as_ref()
            .is_some_and(|loaded| loaded.kv_spec.is_some())
    }

    /// 翻译一段文本；源语言由调用方指定，`target` 为期望目标语言。
    pub fn translate(
        &mut self,
        text: &str,
        source: Language,
        target: Language,
        cancel: &AtomicBool,
    ) -> Result<String, TranslateError> {
        let mut results = self.translate_batch(&[text], source, target, cancel)?;
        Ok(results.pop().unwrap_or_default())
    }

    /// 批量翻译同语言对的多段文本，按输入长度分批执行编码与解码，保持返回顺序与输入一致。
    pub fn translate_batch(
        &mut self,
        texts: &[&str],
        source: Language,
        target: Language,
        cancel: &AtomicBool,
    ) -> Result<Vec<String>, TranslateError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let pair = if source == target {
            TranslatePair::new(source, target.other())
        } else {
            TranslatePair::new(source, target)
        };

        let mut results = vec![String::new(); texts.len()];
        let mut pending = Vec::new();
        for (orig_index, &raw_text) in texts.iter().enumerate() {
            let trimmed = raw_text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let (protected, saved) = protect_source(trimmed, pair.source);
            if saved.len() == 1 && protected == placeholder(0) {
                results[orig_index] = trimmed.to_string();
                continue;
            }
            pending.push(PendingItem {
                orig_index,
                trimmed,
                protected,
                saved,
            });
        }
        if pending.is_empty() {
            return Ok(results);
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(TranslateError::Cancelled);
        }

        self.ensure_pair(pair)?;
        self.run_pair_batch(pending, &mut results, cancel)?;
        Ok(results)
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
        if self.verify {
            model.verify()?;
        } else {
            model.check_present()?;
        }
        let tokenizer = load_tokenizer(&model.path("tokenizer.json")?)?;
        let config_text = std::fs::read_to_string(model.path("config.json")?)?;
        let config: ModelConfig = serde_json::from_str(&config_text)
            .map_err(|error| TranslateError::Config(error.to_string()))?;
        let encoder = open_session(&self.env, &model.path("encoder.onnx")?, self.threads)?;
        let decoder = open_session(&self.env, &model.path("decoder.onnx")?, self.threads)?;
        let kv_spec = DecoderKvSpec::detect(&decoder);
        let pair_name = pair.code();
        if std::env::var_os("SNAPFLOW_TRANSLATE_DEBUG").is_some() {
            eprintln!(
                "[translate] loaded {pair_name} (kv_cache={}) in {:.0}ms",
                kv_spec.is_some(),
                started.elapsed().as_secs_f64() * 1000.0
            );
        }
        self.loaded = Some(LoadedPair {
            pair,
            encoder,
            decoder,
            kv_spec,
            tokenizer,
            config,
        });
        Ok(())
    }

    fn run_pair_batch(
        &mut self,
        pending: Vec<PendingItem<'_>>,
        results: &mut [String],
        cancel: &AtomicBool,
    ) -> Result<(), TranslateError> {
        let loaded = self.loaded.as_mut().expect("pair was just loaded");
        let debug = std::env::var_os("SNAPFLOW_TRANSLATE_DEBUG").is_some();
        let zh_prefix_id = if loaded.pair.target == Language::Zh {
            loaded.tokenizer.token_to_id(">>cmn_Hans<<").map(i64::from)
        } else {
            None
        };

        let mut tokenized = Vec::with_capacity(pending.len());
        for item in pending {
            if cancel.load(Ordering::Relaxed) {
                return Err(TranslateError::Cancelled);
            }
            let encodings = loaded
                .tokenizer
                .encode(item.protected.as_str(), &EncodeOptions::default())
                .wait()
                .map_err(|error| TranslateError::Tokenizer(error.to_string()))?;
            let encoding = encodings.first().ok_or_else(|| {
                TranslateError::Tokenizer("tokenizer returned no encoding".into())
            })?;
            if debug {
                let pieces: Vec<String> = encoding
                    .ids()
                    .iter()
                    .map(|&id| loaded.tokenizer.id_to_token(id).unwrap_or_default())
                    .collect();
                eprintln!(
                    "[translate] input tokens: {:?} ids={:?} protected={:?}",
                    pieces,
                    encoding.ids(),
                    item.protected
                );
            }
            let mut input_ids: Vec<i64> = encoding.ids().iter().map(|&id| id as i64).collect();
            if let Some(id) = zh_prefix_id {
                input_ids.insert(0, id);
            }
            if input_ids.len() > MAX_INPUT_TOKENS {
                input_ids.truncate(MAX_INPUT_TOKENS);
            }
            if input_ids.is_empty() {
                continue;
            }
            tokenized.push(TokenizedItem { item, input_ids });
        }
        if tokenized.is_empty() {
            return Ok(());
        }

        let lengths: Vec<usize> = tokenized.iter().map(|item| item.input_ids.len()).collect();
        let max_batch_size = if loaded.kv_spec.is_some() {
            MAX_BEAM_BATCH_SIZE
        } else {
            MAX_LEGACY_BATCH_SIZE
        };
        let batches = plan_batches(&lengths, max_batch_size);

        let pad_token_id = loaded.config.pad_token_id;
        let eos_token_id = loaded.config.eos_token_id;
        let start_token_id = loaded.config.decoder_start_token_id;
        let max_pos = loaded.config.max_position_embeddings.saturating_sub(1);

        for batch_indices in batches {
            if cancel.load(Ordering::Relaxed) {
                return Err(TranslateError::Cancelled);
            }
            let batch_size = batch_indices.len();
            let max_enc_len = batch_indices
                .iter()
                .map(|&idx| tokenized[idx].input_ids.len())
                .max()
                .unwrap_or(0);

            let mut enc_input_ids = vec![pad_token_id; batch_size * max_enc_len];
            let mut enc_attention_mask = vec![0i64; batch_size * max_enc_len];
            let mut max_steps = Vec::with_capacity(batch_size);
            for (slot, &idx) in batch_indices.iter().enumerate() {
                let ids = &tokenized[idx].input_ids;
                let row_start = slot * max_enc_len;
                enc_input_ids[row_start..row_start + ids.len()].copy_from_slice(ids);
                enc_attention_mask[row_start..row_start + ids.len()].fill(1);
                let limit = (ids.len().saturating_mul(3).saturating_add(12))
                    .min(MAX_DECODE_TOKENS)
                    .min(max_pos);
                max_steps.push(limit);
            }

            let mut encoder_outputs = {
                let encoder_inputs = ort::inputs![
                    "input_ids" => TensorRef::from_array_view(([batch_size, max_enc_len], enc_input_ids.as_slice()))?,
                    "attention_mask" => TensorRef::from_array_view(([batch_size, max_enc_len], enc_attention_mask.as_slice()))?,
                ];
                loaded.encoder.run(encoder_inputs)?
            };
            let hidden = encoder_outputs.remove("last_hidden_state").ok_or_else(|| {
                TranslateError::Config("encoder output missing last_hidden_state".into())
            })?;
            let (d_model, hidden_copy_for_beam) = {
                let (shape, data) = hidden.try_extract_tensor::<f32>()?;
                let dims: Vec<i64> = shape.iter().copied().collect();
                if dims.len() != 3
                    || dims[0] as usize != batch_size
                    || dims[1] as usize != max_enc_len
                    || dims[2] <= 0
                {
                    return Err(TranslateError::Config(format!(
                        "unexpected encoder output shape: {dims:?}"
                    )));
                }
                let d_model = dims[2] as usize;
                // 合并式 KV 缓存路径已统一使用批量束搜索，仅旧版无缓存贪心路径需要单词束搜索回退。
                let needs_legacy_beam_check = loaded.kv_spec.is_none()
                    && loaded.pair.source == Language::En
                    && batch_indices
                        .iter()
                        .any(|&idx| !tokenized[idx].item.trimmed.chars().any(char::is_whitespace));
                let copy = if needs_legacy_beam_check {
                    Some(data.to_vec())
                } else {
                    None
                };
                (d_model, copy)
            };

            if cancel.load(Ordering::Relaxed) {
                return Err(TranslateError::Cancelled);
            }

            let mut generated_batch = if let Some(kv_spec) = loaded.kv_spec.as_ref() {
                beam_decode_batch_kv(
                    &mut loaded.decoder,
                    kv_spec,
                    hidden,
                    enc_attention_mask,
                    max_enc_len,
                    d_model,
                    start_token_id,
                    eos_token_id,
                    pad_token_id,
                    &max_steps,
                    BEAM_SIZE,
                    cancel,
                )?
            } else {
                greedy_decode_batch_legacy(
                    &mut loaded.decoder,
                    hidden,
                    enc_attention_mask,
                    max_enc_len,
                    d_model,
                    start_token_id,
                    eos_token_id,
                    pad_token_id,
                    &max_steps,
                    cancel,
                )?
            };

            for (slot, &idx) in batch_indices.iter().enumerate() {
                let item = &tokenized[idx];
                let generated = &mut generated_batch[slot];
                // 旧版无缓存贪心路径在单个英文词上偶尔输出并列近义词；检测到多段空格时用束搜索重选。
                if loaded.kv_spec.is_none()
                    && loaded.pair.source == Language::En
                    && !item.item.trimmed.chars().any(char::is_whitespace)
                    && !generated.is_empty()
                {
                    let ids: Vec<u32> = generated.iter().map(|&id| id as u32).collect();
                    let greedy_text = loaded
                        .tokenizer
                        .decode(&ids, &DecodeOptions::default())
                        .map_err(|error| TranslateError::Tokenizer(error.to_string()))?;
                    if greedy_text.split_whitespace().count() > 1
                        && let Some(all_hidden) = hidden_copy_for_beam.as_deref()
                    {
                        let orig_len = item.input_ids.len();
                        let row_offset = slot * max_enc_len * d_model;
                        let item_hidden = Tensor::from_array((
                            [1usize, orig_len, d_model],
                            all_hidden[row_offset..row_offset + orig_len * d_model].to_vec(),
                        ))?
                        .into_dyn();
                        let item_mask = vec![1i64; orig_len];
                        let rescued = beam_decode_legacy(
                            &mut loaded.decoder,
                            &item_hidden,
                            &item_mask,
                            orig_len,
                            d_model,
                            start_token_id,
                            eos_token_id,
                            pad_token_id,
                            max_steps[slot],
                            cancel,
                        )?;
                        if !rescued.is_empty() {
                            *generated = rescued;
                        }
                    }
                }
                if debug {
                    let pieces: Vec<String> = generated
                        .iter()
                        .map(|&id| loaded.tokenizer.id_to_token(id as u32).unwrap_or_default())
                        .collect();
                    eprintln!("[translate] output tokens: {pieces:?}");
                }
                let ids: Vec<u32> = generated.iter().map(|&id| id as u32).collect();
                let decoded = loaded
                    .tokenizer
                    .decode(&ids, &DecodeOptions::default())
                    .map_err(|error| TranslateError::Tokenizer(error.to_string()))?;
                results[item.item.orig_index] =
                    clean_translation(&restore_placeholders(&decoded, &item.item.saved));
            }
        }
        Ok(())
    }
}

struct PendingItem<'a> {
    orig_index: usize,
    trimmed: &'a str,
    protected: String,
    saved: Vec<String>,
}

struct TokenizedItem<'a> {
    item: PendingItem<'a>,
    input_ids: Vec<i64>,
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

    #[test]
    fn beam_decode_kv_produces_valid_translation_when_configured() {
        let Ok(models_root) = std::env::var("SNAPFLOW_TRANSLATE_MODEL_DIR") else {
            return;
        };
        let env = crate::runtime::shared_environment().unwrap();
        let mut translator = LocalTranslator::new(env, &models_root, 2);
        let pair = TranslatePair::new(Language::En, Language::Zh);
        translator.ensure_pair(pair).unwrap();
        let loaded = translator.loaded.as_mut().unwrap();
        let Some(kv_spec) = loaded.kv_spec.as_ref() else {
            return;
        };

        let encodings = loaded
            .tokenizer
            .encode("Comfortable", &EncodeOptions::default())
            .wait()
            .unwrap();
        let mut input_ids: Vec<i64> = encodings[0].ids().iter().map(|&id| id as i64).collect();
        if let Some(id) = loaded.tokenizer.token_to_id(">>cmn_Hans<<") {
            input_ids.insert(0, i64::from(id));
        }
        let seq_len = input_ids.len();
        let mask = vec![1i64; seq_len];
        let mut enc_out = loaded
            .encoder
            .run(ort::inputs![
                "input_ids" => TensorRef::from_array_view(([1usize, seq_len], input_ids.as_slice())).unwrap(),
                "attention_mask" => TensorRef::from_array_view(([1usize, seq_len], mask.as_slice())).unwrap(),
            ])
            .unwrap();
        let hidden = enc_out.remove("last_hidden_state").unwrap();
        let d_model = hidden.try_extract_tensor::<f32>().unwrap().0[2] as usize;
        let cancel = AtomicBool::new(false);

        let mut batch_tokens = beam_decode_batch_kv(
            &mut loaded.decoder,
            kv_spec,
            hidden,
            mask,
            seq_len,
            d_model,
            loaded.config.decoder_start_token_id,
            loaded.config.eos_token_id,
            loaded.config.pad_token_id,
            &[24],
            BEAM_SIZE,
            &cancel,
        )
        .unwrap();
        let tokens = batch_tokens.pop().unwrap();
        let ids: Vec<u32> = tokens.iter().map(|&id| id as u32).collect();
        let text = loaded
            .tokenizer
            .decode(&ids, &DecodeOptions::default())
            .unwrap();
        assert!(
            text.chars().any(|ch| matches!(ch as u32, 0x4E00..=0x9FFF)),
            "expected Chinese beam_decode_kv output, got {text:?}"
        );
    }
}
