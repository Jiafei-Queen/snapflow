//! 翻译子系统：语言路由、Opus-MT ONNX 本地推理、段落分组与译画面板布局。

pub mod catalog;
mod decode;
mod local;
#[cfg(feature = "desktop")]
pub mod scene;
pub mod segment;
pub mod store;
#[cfg(feature = "desktop")]
pub mod worker;

pub use catalog::TranslatePair;
pub use local::{Language, LocalTranslator, is_cjk, route};
#[cfg(feature = "desktop")]
pub use scene::{
    OverlayItem, PreparedTranslation, RgbaImage, TranslateGeometry, place_beside,
    translate_geometry,
};
pub use segment::{OcrBlock, RectF, Segment};
#[cfg(feature = "desktop")]
pub use worker::{CropRgba, TranslateJob, TranslateReady, TranslateWorker};

#[derive(Debug, thiserror::Error)]
pub enum TranslateError {
    #[error("failed to read file: {0}")]
    Io(#[from] std::io::Error),

    #[error("failed to parse JSON: {0}")]
    Json(#[from] serde_json::Error),

    #[error("translation model error: {0}")]
    Model(#[from] crate::model::ModelError),

    #[error(
        "translation model is not installed: {0}; install it with `snapflow models install {1}`"
    )]
    NotInstalled(String, String),

    #[error("tokenizer error: {0}")]
    Tokenizer(String),

    #[error("translation inference failed: {0}")]
    Session(#[from] ort::Error),

    #[error("invalid translation model config: {0}")]
    Config(String),

    #[error("unsupported translation backend: {0}; only `local` is supported")]
    UnsupportedBackend(String),

    #[error("failed to initialize inference environment: {0}")]
    Runtime(String),

    #[error("cancelled")]
    Cancelled,
}

impl From<ort::Error<ort::session::builder::SessionBuilder>> for TranslateError {
    fn from(error: ort::Error<ort::session::builder::SessionBuilder>) -> Self {
        Self::Session(error.into())
    }
}
