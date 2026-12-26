//! OCR 子系统。
//!
//! 输入是 BGRA8 图像视图，输出是按阅读顺序排列的文本块。

mod charset;
mod crop;
mod ctc;
mod db;
mod detect;
mod engine;
mod error;
mod order;
mod params;
mod preprocess;
mod recognize;

pub use charset::{CharTable, Charset};
pub use engine::{OcrEngine, OcrEngineOptions};
pub use error::OcrError;
pub use params::{DetParams, OcrParams, RecParams};

use ort::session::builder::{AutoDevicePolicy, SessionBuilder};

/// 配置推理会话：默认强制 CPU，显式开启时在 macOS 使用 CoreML GPU。
pub(crate) fn configure_session(
    builder: SessionBuilder,
    force_gpu: bool,
) -> Result<SessionBuilder, OcrError> {
    let builder = builder.with_auto_device(AutoDevicePolicy::PreferCPU)?;
    if !force_gpu {
        return Ok(builder);
    }
    #[cfg(target_os = "macos")]
    {
        use ort::ep::coreml::ComputeUnits;
        Ok(builder.with_execution_providers([ort::ep::CoreML::default()
            .with_compute_units(ComputeUnits::CPUAndGPU)
            .build()])?)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(OcrError::UnsupportedGpu)
    }
}

/// 图像坐标系中的点。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn distance(self, other: Point) -> f32 {
        let dx = self.x - other.x;
        let dy = self.y - other.y;
        (dx * dx + dy * dy).sqrt()
    }
}

/// 单个文本块。坐标为输入图像像素坐标，顺时针，左上角起始。
#[derive(Clone, Debug)]
pub struct TextBlock {
    pub quad: [Point; 4],
    pub text: String,
    /// CTC 保留帧概率的均值。
    pub score: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct OcrStats {
    /// 检测预处理耗时，已包含在 `det_ms` 内。
    pub pre_ms: f32,
    /// 检测预处理、推理与后处理的总耗时。
    pub det_ms: f32,
    pub crop_ms: f32,
    pub rec_ms: f32,
    pub detected: usize,
    pub kept: usize,
    pub batches: usize,
}

#[derive(Clone, Debug)]
pub struct OcrOutput {
    pub blocks: Vec<TextBlock>,
    pub width: u32,
    pub height: u32,
    pub stats: OcrStats,
}

/// 对外重导出，pipeline 不需要直接依赖 `crate::image`。
pub use crate::image::ImageRef;
