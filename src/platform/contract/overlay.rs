//! 覆盖层宿主契约：冻结帧呈现、视觉更新、焦点策略与输入事件。

use std::sync::Arc;

use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::capture::{CaptureError, DisplayInfo, Frame, LogicalPoint, swizzle_bgra_to_rgba};
use crate::overlay::state::OverlayKey;
use crate::overlay::visual::OverlayVisual;

use super::error::OverlayError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayPixelFormat {
    Rgba8,
}

/// 供覆盖层直接显示的 RGBA8 帧缓冲。
///
/// 在后台采集线程完成 BGRA → RGBA 转换；主线程交给 Slint 时通过共享缓冲引用零拷贝构造图像。
#[derive(Clone)]
pub struct RgbaDisplayFrame {
    buffer: SharedPixelBuffer<Rgba8Pixel>,
}

impl std::fmt::Debug for RgbaDisplayFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RgbaDisplayFrame")
            .field("width", &self.width())
            .field("height", &self.height())
            .finish()
    }
}

impl RgbaDisplayFrame {
    pub fn from_bgra_frame(frame: &Frame) -> Result<Self, CaptureError> {
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(frame.width, frame.height);
        swizzle_bgra_to_rgba(frame, buffer.make_mut_bytes())?;
        Ok(Self { buffer })
    }

    pub fn from_rgba_bytes(width: u32, height: u32, rgba: &[u8]) -> Result<Self, OverlayError> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| OverlayError::failed("overlay frame dimensions overflow"))?;
        if rgba.len() != expected {
            return Err(OverlayError::failed(format!(
                "invalid RGBA buffer length: expected {expected} bytes, got {}",
                rgba.len()
            )));
        }
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
        buffer.make_mut_bytes().copy_from_slice(rgba);
        Ok(Self { buffer })
    }

    pub fn width(&self) -> u32 {
        self.buffer.width()
    }

    pub fn height(&self) -> u32 {
        self.buffer.height()
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.buffer.as_bytes()
    }

    pub(crate) fn to_slint_buffer(&self) -> SharedPixelBuffer<Rgba8Pixel> {
        self.buffer.clone()
    }
}

#[derive(Clone, Debug)]
pub enum OverlayPixels {
    Rgba(Arc<RgbaDisplayFrame>),
}

impl OverlayPixels {
    pub fn format(&self) -> OverlayPixelFormat {
        match self {
            Self::Rgba(_) => OverlayPixelFormat::Rgba8,
        }
    }
}

#[derive(Clone, Debug)]
pub struct OverlayRequest {
    pub generation: u64,
    pub display: DisplayInfo,
    /// 按宿主声明的首选格式准备好；OCR 使用的原始 Frame 仍由 App 持有。
    pub pixels: OverlayPixels,
    /// 首帧就应显示的场景，避免先显示空白画面再等 update。
    pub initial_visual: OverlayVisual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DismissFocus {
    /// 把焦点还给覆盖层出现前的应用；用于 OCR 到剪贴板和取消。
    RestorePrevious,
    /// 保持当前焦点；用于把结果交给翻译窗口等场景。
    KeepCurrent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerPhase {
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Clone, Debug, PartialEq)]
pub enum OverlayEvent {
    /// 首帧已上屏（包括 Slint 首次 AfterRendering）且激活尝试完成。
    Presented {
        generation: u64,
    },
    Pointer {
        generation: u64,
        phase: PointerPhase,
        position: LogicalPoint,
    },
    Key {
        generation: u64,
        key: OverlayKey,
        shift: bool,
    },
    FocusLost {
        generation: u64,
    },
    Failed {
        generation: u64,
        error: OverlayError,
    },
}

pub type OverlayEventSink = Arc<dyn Fn(OverlayEvent) + Send + Sync + 'static>;

pub trait OverlayHost {
    fn preferred_pixels(&self) -> OverlayPixelFormat;

    /// 非阻塞。新请求使旧 generation 失效。
    fn present(&mut self, request: OverlayRequest) -> Result<(), OverlayError>;

    /// 只更新显示场景；选区状态仍在 App 的 OverlayState 中。
    fn update(&mut self, generation: u64, visual: &OverlayVisual);

    /// 关闭并声明焦点处理策略。
    fn dismiss(&mut self, generation: u64, focus: DismissFocus);
}

/// 覆盖层宿主初始化失败时的降级占位实现。
pub struct UnavailableOverlayHost {
    reason: String,
}

impl UnavailableOverlayHost {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl OverlayHost for UnavailableOverlayHost {
    fn preferred_pixels(&self) -> OverlayPixelFormat {
        OverlayPixelFormat::Rgba8
    }

    fn present(&mut self, _request: OverlayRequest) -> Result<(), OverlayError> {
        Err(OverlayError::unavailable(self.reason.clone()))
    }

    fn update(&mut self, _generation: u64, _visual: &OverlayVisual) {}

    fn dismiss(&mut self, _generation: u64, _focus: DismissFocus) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{DisplayId, PixelFormat};
    use std::time::Instant;

    #[test]
    fn rgba_display_frame_converts_bgra_frame_and_exposes_bytes() {
        let frame = Frame {
            display: DisplayId(1),
            width: 2,
            height: 1,
            stride: 8,
            format: PixelFormat::Bgra8,
            data: vec![0x10, 0x20, 0x30, 0xff, 0x40, 0x50, 0x60, 0x80].into_boxed_slice(),
            captured_at: Instant::now(),
        };
        let rgba = RgbaDisplayFrame::from_bgra_frame(&frame).unwrap();
        assert_eq!((rgba.width(), rgba.height()), (2, 1));
        assert_eq!(
            rgba.as_bytes(),
            &[0x30, 0x20, 0x10, 0xff, 0x60, 0x50, 0x40, 0x80]
        );
        assert_eq!(rgba.to_slint_buffer().as_bytes(), rgba.as_bytes());
        let pixels = OverlayPixels::Rgba(Arc::new(rgba));
        assert_eq!(pixels.format(), OverlayPixelFormat::Rgba8);
    }

    #[test]
    fn rgba_display_frame_rejects_mismatched_byte_length() {
        let err = RgbaDisplayFrame::from_rgba_bytes(2, 2, &[0u8; 8]).unwrap_err();
        assert_eq!(err.kind(), super::super::error::ErrorKind::Failed);
    }
}
