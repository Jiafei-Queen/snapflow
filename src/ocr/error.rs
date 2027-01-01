use crate::model::ModelError;

#[derive(Debug, thiserror::Error)]
pub enum OcrError {
    #[error("failed to read file: {0}")]
    Io(#[from] std::io::Error),

    #[error("model directory error: {0}")]
    Model(#[from] ModelError),

    #[error("failed to load model or run inference: {0}")]
    Session(#[from] ort::Error),

    #[error("invalid manifest field {field}: {detail}")]
    Manifest { field: &'static str, detail: String },

    #[error("{what} shape mismatch: expected {expected}, got {got}")]
    ShapeMismatch {
        what: &'static str,
        expected: String,
        got: String,
    },

    #[error(
        "charset does not match model: output has {output_dim} classes, charset requires {expected} classes"
    )]
    CharsetMismatch { output_dim: usize, expected: usize },

    #[error("detection output is not a probability map, max value {max}")]
    NotProbabilityMap { max: f32 },

    #[error("invalid image: {0}")]
    InvalidImage(String),

    #[error("cancelled")]
    Cancelled,

    #[error("GPU OCR requires macOS CoreML, Windows `directml`, or `webgpu` feature")]
    UnsupportedGpu,
}

impl From<ort::Error<ort::session::builder::SessionBuilder>> for OcrError {
    fn from(error: ort::Error<ort::session::builder::SessionBuilder>) -> Self {
        Self::Session(error.into())
    }
}
