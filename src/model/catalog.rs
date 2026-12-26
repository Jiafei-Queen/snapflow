//! 内置的官方 OCR 模型目录。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelSpec {
    pub tier: &'static str,
    pub name: &'static str,
    pub version: &'static str,
    pub title: &'static str,
    pub det_repo: &'static str,
    pub rec_repo: &'static str,
}

pub const ALL: [ModelSpec; 3] = [
    ModelSpec {
        tier: "tiny",
        name: "pp-ocrv6-tiny",
        version: "1.0.0",
        title: "PP-OCRv6 Tiny",
        det_repo: "PP-OCRv6_tiny_det_onnx",
        rec_repo: "PP-OCRv6_tiny_rec_onnx",
    },
    ModelSpec {
        tier: "small",
        name: "pp-ocrv6-small",
        version: "1.0.0",
        title: "PP-OCRv6 Small",
        det_repo: "PP-OCRv6_small_det_onnx",
        rec_repo: "PP-OCRv6_small_rec_onnx",
    },
    ModelSpec {
        tier: "medium",
        name: "pp-ocrv6-medium",
        version: "1.0.0",
        title: "PP-OCRv6 Medium",
        det_repo: "PP-OCRv6_medium_det_onnx",
        rec_repo: "PP-OCRv6_medium_rec_onnx",
    },
];

impl ModelSpec {
    /// CLI 与列表展示使用的统一模型 id，如 `ocr:pp-ocrv6-small:1.0.0`。
    pub fn model_id(&self) -> String {
        format!("ocr:{}:{}", self.name, self.version)
    }
}

/// 接受 tier（如 `small`）或完整模型名（如 `pp-ocrv6-small`）。
pub fn resolve(input: &str) -> Option<&'static ModelSpec> {
    ALL.iter()
        .find(|spec| spec.tier == input || spec.name == input)
}

pub fn by_name(name: &str) -> Option<&'static ModelSpec> {
    ALL.iter().find(|spec| spec.name == name)
}
