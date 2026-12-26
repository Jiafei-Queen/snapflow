use serde::Deserialize;
use serde_json::Value;

use super::OcrError;
use crate::model::Manifest;

fn det_file() -> String {
    "det.onnx".to_string()
}

fn rec_file() -> String {
    "rec.onnx".to_string()
}

fn limit_side_len() -> u32 {
    960
}

fn max_side_len() -> u32 {
    1600
}

fn align() -> u32 {
    32
}

fn max_candidates() -> usize {
    3000
}

fn min_width() -> u32 {
    320
}

fn max_width() -> u32 {
    3200
}

fn batch() -> usize {
    8
}

fn blank_index() -> usize {
    0
}

fn chars_offset() -> usize {
    1
}

/// 检测阶段参数。阈值来自模型自带的推理配置。
#[derive(Debug, Clone, Deserialize)]
pub struct DetParams {
    #[serde(default = "det_file")]
    pub file: String,
    /// 输出张量名；缺省时按形状选择。
    #[serde(default)]
    pub output: Option<String>,
    /// 短边目标长度。
    #[serde(default = "limit_side_len")]
    pub limit_side_len: u32,
    /// 长边上限。
    #[serde(default = "max_side_len")]
    pub max_side_len: u32,
    #[serde(default = "align")]
    pub align: u32,
    pub scale: f32,
    pub mean: [f32; 3],
    pub std: [f32; 3],
    pub thresh: f32,
    pub box_thresh: f32,
    pub unclip_ratio: f32,
    pub min_size: f32,
    #[serde(default = "max_candidates")]
    pub max_candidates: usize,
    #[serde(default)]
    pub dilate: bool,
}

/// 识别阶段参数。
#[derive(Debug, Clone, Deserialize)]
pub struct RecParams {
    #[serde(default = "rec_file")]
    pub file: String,
    #[serde(default)]
    pub output: Option<String>,
    pub height: u32,
    #[serde(default = "min_width")]
    pub min_width: u32,
    #[serde(default = "max_width")]
    pub max_width: u32,
    #[serde(default = "batch")]
    pub batch: usize,
    pub scale: f32,
    pub mean: [f32; 3],
    pub std: [f32; 3],
    pub charset: String,
    #[serde(default = "blank_index")]
    pub blank_index: usize,
    #[serde(default = "chars_offset")]
    pub chars_offset: usize,
    pub append_space: bool,
}

/// OCR 在 manifest 中的参数集合。
#[derive(Debug, Clone, Deserialize)]
pub struct OcrParams {
    pub det: DetParams,
    pub rec: RecParams,
    /// MVP 不加载方向分类模型；非空时直接报错，避免静默忽略。
    #[serde(default)]
    pub cls: Option<Value>,
}

impl OcrParams {
    pub fn from_manifest(manifest: &Manifest) -> Result<Self, OcrError> {
        let value = Value::Object(manifest.params.clone());
        let params: OcrParams = serde_json::from_value(value).map_err(|e| OcrError::Manifest {
            field: "params",
            detail: e.to_string(),
        })?;
        params.validate()?;
        Ok(params)
    }

    fn validate(&self) -> Result<(), OcrError> {
        let det = &self.det;
        validate_norm("det", det.scale, &det.mean, &det.std)?;
        if det.limit_side_len == 0 || det.max_side_len == 0 || det.align == 0 {
            return Err(invalid(
                "det",
                "limit_side_len / max_side_len / align must be greater than 0",
            ));
        }
        if det.max_side_len < det.limit_side_len {
            return Err(invalid(
                "det",
                "max_side_len cannot be less than limit_side_len",
            ));
        }
        if !(0.0..1.0).contains(&det.thresh) || !(0.0..1.0).contains(&det.box_thresh) {
            return Err(invalid("det", "thresh / box_thresh must be in (0, 1)"));
        }
        if det.unclip_ratio <= 0.0 || det.min_size <= 0.0 || det.max_candidates == 0 {
            return Err(invalid(
                "det",
                "unclip_ratio / min_size / max_candidates must be greater than 0",
            ));
        }

        let rec = &self.rec;
        validate_norm("rec", rec.scale, &rec.mean, &rec.std)?;
        if rec.height == 0 || rec.min_width == 0 || rec.batch == 0 {
            return Err(invalid(
                "rec",
                "height / min_width / batch must be greater than 0",
            ));
        }
        if rec.max_width < rec.min_width {
            return Err(invalid("rec", "max_width cannot be less than min_width"));
        }
        if rec.charset.is_empty() {
            return Err(invalid("rec", "charset cannot be empty"));
        }

        if self.cls.is_some() {
            return Err(invalid(
                "cls",
                "MVP does not support orientation classification models",
            ));
        }
        Ok(())
    }
}

fn invalid(field: &'static str, detail: &str) -> OcrError {
    OcrError::Manifest {
        field,
        detail: detail.to_string(),
    }
}

fn validate_norm(
    field: &'static str,
    scale: f32,
    mean: &[f32; 3],
    std: &[f32; 3],
) -> Result<(), OcrError> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err(invalid(field, "scale must be a finite positive number"));
    }
    for (index, (mean, std)) in mean.iter().zip(std).enumerate() {
        if !mean.is_finite() || !std.is_finite() || *std == 0.0 {
            return Err(OcrError::Manifest {
                field,
                detail: format!("invalid mean/std entry at index {index}"),
            });
        }
    }
    Ok(())
}
