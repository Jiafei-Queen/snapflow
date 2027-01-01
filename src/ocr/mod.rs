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

#[cfg(target_os = "macos")]
use std::path::{Path, PathBuf};

use ort::session::builder::{AutoDevicePolicy, SessionBuilder};

/// CLI 层对 OCR 推理设备的覆盖选项；默认遵循配置文件中的 `[general] ocr_use_gpu`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OcrDeviceOverride {
    #[default]
    Config,
    ForceGpu,
    ForceCpu,
}

impl OcrDeviceOverride {
    /// 记录 CLI 设备覆盖项；同时指定 `--force-gpu` 与 `--force-cpu` 时报错。
    pub fn apply(&mut self, next: Self) -> Result<(), &'static str> {
        match (*self, next) {
            (Self::ForceGpu, Self::ForceCpu) | (Self::ForceCpu, Self::ForceGpu) => {
                Err("--force-gpu and --force-cpu cannot be used together")
            }
            _ => {
                *self = next;
                Ok(())
            }
        }
    }

    /// 结合配置文件默认值解析最终是否启用 GPU 推理。
    pub const fn resolve(self, config_use_gpu: bool) -> bool {
        match self {
            Self::Config => config_use_gpu,
            Self::ForceGpu => true,
            Self::ForceCpu => false,
        }
    }
}

/// 返回当前构建启用的 GPU 推理后端名称；未编译任何 GPU 执行提供者时返回 `None`。
pub const fn gpu_backend_label() -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    {
        Some("CoreML")
    }
    #[cfg(all(target_os = "windows", feature = "directml"))]
    {
        Some("DirectML")
    }
    #[cfg(all(
        not(target_os = "macos"),
        feature = "webgpu",
        not(all(target_os = "windows", feature = "directml"))
    ))]
    {
        Some("WebGPU")
    }
    #[cfg(all(
        not(target_os = "macos"),
        not(feature = "webgpu"),
        not(all(target_os = "windows", feature = "directml"))
    ))]
    {
        None
    }
}

/// 当前构建是否包含可用的 GPU 推理后端。
pub const fn gpu_supported() -> bool {
    gpu_backend_label().is_some()
}

/// 会话级执行配置；macOS 启用 CoreML GPU 时通过静态维度覆盖与编译缓存避免图切分。
#[cfg(target_os = "macos")]
pub(crate) struct CoremlSessionConfig<'a> {
    pub(crate) static_dims: &'a [(&'a str, usize)],
    pub(crate) cache_dir: Option<&'a Path>,
}

/// 配置推理会话：默认强制 CPU；显式开启 GPU 时在 macOS 使用 CoreML `MLProgram`，
/// 在 Windows 启用 `directml` feature 时使用 DirectML EP，在非 macOS 启用 `webgpu` feature 时使用 WebGPU EP。
pub(crate) fn configure_session(
    builder: SessionBuilder,
    force_gpu: bool,
    #[cfg(target_os = "macos")] coreml: Option<CoremlSessionConfig<'_>>,
) -> Result<SessionBuilder, OcrError> {
    if !force_gpu {
        return Ok(builder.with_auto_device(AutoDevicePolicy::PreferCPU)?);
    }
    #[cfg(target_os = "macos")]
    {
        use ort::ep::coreml::{ComputeUnits, ModelFormat, SpecializationStrategy};

        let mut builder = builder.with_auto_device(AutoDevicePolicy::PreferCPU)?;
        let mut ep = ort::ep::CoreML::default()
            .with_model_format(ModelFormat::MLProgram)
            .with_compute_units(ComputeUnits::CPUAndGPU)
            .with_specialization_strategy(SpecializationStrategy::FastPrediction)
            .with_low_precision_accumulation_on_gpu(true);

        if let Some(config) = coreml {
            for &(name, value) in config.static_dims {
                builder = builder.with_dimension_override(name, value as i64)?;
            }
            if let Some(cache_dir) = config.cache_dir {
                ep = ep.with_model_cache_dir(cache_dir.display().to_string());
            }
        }
        Ok(builder.with_execution_providers([ep.build()])?)
    }
    #[cfg(all(target_os = "windows", feature = "directml"))]
    {
        use ort::ep::directml::{DeviceFilter, PerformancePreference};

        let ep = ort::ep::DirectML::default()
            .with_device_filter(DeviceFilter::Gpu)
            .with_performance_preference(PerformancePreference::HighPerformance)
            .build()
            .error_on_failure();
        Ok(builder
            .with_parallel_execution(false)?
            .with_execution_providers([ep])?)
    }
    #[cfg(all(
        not(target_os = "macos"),
        feature = "webgpu",
        not(all(target_os = "windows", feature = "directml"))
    ))]
    {
        let ep = ort::ep::WebGPU::default()
            .with_preferred_layout(ort::ep::webgpu::PreferredLayout::NHWC);
        #[cfg(target_os = "linux")]
        let ep = ep.with_dawn_backend_type(ort::ep::webgpu::DawnBackendType::Vulkan);
        Ok(builder.with_execution_providers([ep.build().error_on_failure()])?)
    }
    #[cfg(all(
        not(target_os = "macos"),
        not(feature = "webgpu"),
        not(all(target_os = "windows", feature = "directml"))
    ))]
    {
        Err(OcrError::UnsupportedGpu)
    }
}

/// 返回 CoreML 编译缓存目录；按模型文件哈希与静态形状隔离，避免同路径多桶冲突。
#[cfg(target_os = "macos")]
pub(crate) fn coreml_cache_dir(file_hash: &str, shape_tag: &str) -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join("Library").join("Caches"))
        })?;
    let hash_prefix: String = file_hash
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .take(16)
        .collect();
    let model_key = if hash_prefix.is_empty() {
        "default"
    } else {
        hash_prefix.as_str()
    };
    Some(
        base.join("snapflow")
            .join("coreml")
            .join(model_key)
            .join(shape_tag),
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_device_override_resolves_and_rejects_conflicts() {
        assert!(!OcrDeviceOverride::Config.resolve(false));
        assert!(OcrDeviceOverride::Config.resolve(true));
        assert!(OcrDeviceOverride::ForceGpu.resolve(false));
        assert!(OcrDeviceOverride::ForceGpu.resolve(true));
        assert!(!OcrDeviceOverride::ForceCpu.resolve(false));
        assert!(!OcrDeviceOverride::ForceCpu.resolve(true));

        let mut value = OcrDeviceOverride::Config;
        value.apply(OcrDeviceOverride::ForceGpu).unwrap();
        value.apply(OcrDeviceOverride::ForceGpu).unwrap();
        assert_eq!(value, OcrDeviceOverride::ForceGpu);
        assert!(value.apply(OcrDeviceOverride::ForceCpu).is_err());

        let mut cpu = OcrDeviceOverride::Config;
        cpu.apply(OcrDeviceOverride::ForceCpu).unwrap();
        assert!(cpu.apply(OcrDeviceOverride::ForceGpu).is_err());
        assert_eq!(gpu_supported(), gpu_backend_label().is_some());
    }
}
