use crate::model::ModelError;

#[derive(Debug, thiserror::Error)]
pub enum OcrError {
    #[error("读取文件失败: {0}")]
    Io(#[from] std::io::Error),

    #[error("模型目录错误: {0}")]
    Model(#[from] ModelError),

    #[error("模型加载或推理失败: {0}")]
    Session(#[from] ort::Error),

    #[error("manifest 字段 {field} 无效: {detail}")]
    Manifest { field: &'static str, detail: String },

    #[error("{what} 形状不符: 期望 {expected}, 实际 {got}")]
    ShapeMismatch {
        what: &'static str,
        expected: String,
        got: String,
    },

    #[error("字典与模型不匹配: 输出 {output_dim} 类, 字典需要 {expected} 类")]
    CharsetMismatch { output_dim: usize, expected: usize },

    #[error("检测输出不是概率图, 最大值 {max}")]
    NotProbabilityMap { max: f32 },

    #[error("图像无效: {0}")]
    InvalidImage(String),

    #[error("已取消")]
    Cancelled,
}

impl From<ort::Error<ort::session::builder::SessionBuilder>> for OcrError {
    fn from(error: ort::Error<ort::session::builder::SessionBuilder>) -> Self {
        Self::Session(error.into())
    }
}
