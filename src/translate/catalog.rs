//! 本地翻译模型目录（Opus-MT 双向英中）。

use std::path::{Path, PathBuf};

use super::Language;

const VERSION: &str = "1.0.0";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TranslatePair {
    pub source: Language,
    pub target: Language,
}

impl TranslatePair {
    pub const fn new(source: Language, target: Language) -> Self {
        Self { source, target }
    }

    /// CLI 与目录名使用的代码，如 `en-zh`。
    pub fn code(self) -> &'static str {
        match (self.source, self.target) {
            (Language::En, Language::Zh) => "en-zh",
            (Language::Zh, Language::En) => "zh-en",
            _ => "en-zh",
        }
    }

    pub fn name(self) -> &'static str {
        match (self.source, self.target) {
            (Language::Zh, Language::En) => "opus-mt-zh-en",
            _ => "opus-mt-en-zh",
        }
    }

    pub fn repo(self) -> &'static str {
        match (self.source, self.target) {
            (Language::Zh, Language::En) => "Xenova/opus-mt-zh-en",
            _ => "Xenova/opus-mt-en-zh",
        }
    }

    /// CLI 与列表展示使用的统一模型 id，如 `translate:opus-mt-zh-en:1.0.0`。
    pub fn model_id(self) -> String {
        format!("translate:{}:{}", self.name(), VERSION)
    }
}

pub const ALL: [TranslatePair; 2] = [
    TranslatePair::new(Language::En, Language::Zh),
    TranslatePair::new(Language::Zh, Language::En),
];

pub fn resolve(input: &str) -> Option<TranslatePair> {
    match input {
        "en-zh" | "en2zh" | "en_zh" => Some(ALL[0]),
        "zh-en" | "zh2en" | "zh_en" => Some(ALL[1]),
        _ => None,
    }
}

pub fn model_dir(root: &Path, pair: TranslatePair) -> PathBuf {
    root.join(pair.name()).join(VERSION)
}

/// 模型仓库内需要下载的文件：远端路径 -> 本地文件名。
pub const FILES: [(&str, &str); 4] = [
    ("onnx/encoder_model_quantized.onnx", "encoder.onnx"),
    ("onnx/decoder_model_merged_quantized.onnx", "decoder.onnx"),
    ("tokenizer.json", "tokenizer.json"),
    ("config.json", "config.json"),
];

pub const VERSION_STR: &str = VERSION;
