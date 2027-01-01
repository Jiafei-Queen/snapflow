//! 截屏采集契约与采集工作线程。
//!
//! 采集层统一输出 BGRA8 冻结帧；坐标一律以显示器本地物理像素表示选区。

mod convert;
mod fake;
mod worker;

pub use convert::{swizzle_bgra_to_rgba, swizzle_view_bgra_to_rgba};
pub use fake::FakeCapture;
pub use worker::{CaptureResult, CaptureTimings, CaptureWorker, CapturedFrame};

use std::time::Instant;

use crate::image::ImageRef;

/// 平台显示器标识。macOS 侧对应 `CGDirectDisplayID`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DisplayId(pub u64);

/// 全局逻辑坐标点，原点在主显示器左上角，y 轴向下。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LogicalPoint {
    pub x: f64,
    pub y: f64,
}

impl LogicalPoint {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// 全局逻辑坐标矩形，用于定位显示器与覆盖窗口。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LogicalRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl LogicalRect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// 半开区间 `[x, x + width) × [y, y + height)`。
    pub fn contains(&self, point: LogicalPoint) -> bool {
        point.x >= self.x
            && point.x < self.x + self.width
            && point.y >= self.y
            && point.y < self.y + self.height
    }
}

/// 显示器本地物理像素矩形，全部为非负整数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PixelRect {
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    Bgra8,
}

/// 采集目标。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureTarget {
    /// 后端按默认策略选择：优先光标所在显示器，做不到时使用焦点输出。
    Auto,
    Display(DisplayId),
    /// 按输出名称（如 `DP-1`）或数字显示器 ID 解析。
    Named(String),
}

/// 采集后端能力声明。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureCapabilities {
    /// 后端支持按光标位置选屏。
    pub cursor_target: bool,
    /// 采集结果天然排除 SnapFlow 自己的窗口。
    pub excludes_own_windows: bool,
}

/// 显示器元数据。
///
/// `pixel_size` 在枚举阶段已知时为 `Some`，未知时为 `None`；实际采集完成后由
/// `CaptureWorker` 回填为实采帧尺寸。
#[derive(Clone, Debug)]
pub struct DisplayInfo {
    pub id: DisplayId,
    /// 可选的输出名称（如 Linux `DP-1` / `HDMI-A-1`）。
    pub name: Option<String>,
    pub logical_bounds: LogicalRect,
    /// 枚举阶段已知的物理像素尺寸；未知时为 `None`。
    pub pixel_size: Option<(u32, u32)>,
    /// 逻辑尺寸到物理像素的已知缩放提示；不能单独用来推算实际帧尺寸。
    pub scale: f32,
    pub primary: bool,
}

/// 一帧冻结的 BGRA8 截图。
#[derive(Clone, Debug)]
pub struct Frame {
    pub display: DisplayId,
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub format: PixelFormat,
    pub data: Box<[u8]>,
    pub captured_at: Instant,
}

impl Frame {
    /// 校验帧尺寸、步长与缓冲区是否自洽。
    pub fn validate(&self) -> Result<(), CaptureError> {
        if self.width == 0 || self.height == 0 {
            return Err(CaptureError::InvalidFrame(
                "frame width and height must be non-zero".into(),
            ));
        }
        let min_stride = self
            .width
            .checked_mul(4)
            .ok_or_else(|| CaptureError::InvalidFrame("frame width overflow".into()))?
            as usize;
        if self.stride < min_stride {
            return Err(CaptureError::InvalidFrame(format!(
                "stride too small: {} < {min_stride}",
                self.stride
            )));
        }
        let needed = (self.height as usize - 1)
            .checked_mul(self.stride)
            .and_then(|value| value.checked_add(min_stride))
            .ok_or_else(|| CaptureError::InvalidFrame("frame size overflow".into()))?;
        if self.data.len() < needed {
            return Err(CaptureError::InvalidFrame(format!(
                "incomplete pixel buffer: need {needed} bytes, got {}",
                self.data.len()
            )));
        }
        Ok(())
    }

    /// 取子区域视图，不复制数据；`stride` 保持原始帧步长。
    pub fn view(&self, rect: PixelRect) -> Result<ImageRef<'_>, CaptureError> {
        let invalid = || CaptureError::InvalidRegion {
            frame: (self.width, self.height),
            rect,
        };
        if rect.width == 0 || rect.height == 0 {
            return Err(invalid());
        }
        let right = u64::from(rect.x) + u64::from(rect.width);
        let bottom = u64::from(rect.y) + u64::from(rect.height);
        if right > u64::from(self.width) || bottom > u64::from(self.height) {
            return Err(invalid());
        }

        let x = rect.x as usize;
        let y = rect.y as usize;
        let row_bytes = rect.width as usize * 4;
        let offset = y
            .checked_mul(self.stride)
            .and_then(|value| value.checked_add(x * 4))
            .ok_or_else(invalid)?;
        let end = (y + rect.height as usize - 1)
            .checked_mul(self.stride)
            .and_then(|value| value.checked_add(x * 4 + row_bytes))
            .ok_or_else(invalid)?;
        if end > self.data.len() {
            return Err(invalid());
        }
        Ok(ImageRef::new(
            &self.data[offset..end],
            rect.width,
            rect.height,
            self.stride,
        ))
    }
}

/// 屏幕录制权限状态。系统接口不能在预检阶段区分“未决定”与“已拒绝”。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionState {
    Granted,
    NotGranted,
}

impl PermissionState {
    pub fn is_granted(self) -> bool {
        self == Self::Granted
    }
}

/// 采集后端。每个后端由采集线程独占，调用方可阻塞等待。
pub trait CaptureBackend: Send {
    fn capabilities(&self) -> CaptureCapabilities;
    fn resolve_target(&mut self, target: CaptureTarget) -> Result<DisplayInfo, CaptureError>;
    fn displays(&mut self) -> Result<Vec<DisplayInfo>, CaptureError>;
    fn capture(&mut self, display: DisplayId) -> Result<Frame, CaptureError>;

    /// 可选的全局光标位置查询；不支持按光标选屏的后端返回 `Ok(None)`。
    fn cursor_position(&mut self) -> Result<Option<LogicalPoint>, CaptureError> {
        Ok(None)
    }
}

/// 返回包含该逻辑点的显示器；边界按半开区间处理。
pub fn display_at(displays: &[DisplayInfo], point: LogicalPoint) -> Option<&DisplayInfo> {
    displays
        .iter()
        .find(|display| display.logical_bounds.contains(point))
}

/// 按输出名称精确匹配显示器；若未命中且 `query` 可解析为数字 ID，则按 `DisplayId` 匹配。
pub fn display_by_name<'a>(displays: &'a [DisplayInfo], query: &str) -> Option<&'a DisplayInfo> {
    if let Some(display) = displays
        .iter()
        .find(|display| display.name.as_deref() == Some(query))
    {
        return Some(display);
    }
    let numeric: u64 = query.parse().ok()?;
    displays
        .iter()
        .find(|display| display.id == DisplayId(numeric))
}

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error(
        "Screen Recording permission not granted: allow SnapFlow in System Settings → Privacy & Security → Screen Recording, then you may need to restart the app"
    )]
    PermissionNotGranted,

    #[error(
        "Screen Recording permission denied: allow SnapFlow in System Settings → Privacy & Security → Screen Recording, then you may need to restart the app"
    )]
    PermissionDenied,

    #[error("display not found: {0:?}")]
    DisplayNotFound(DisplayId),

    #[error("display not found: {0}")]
    DisplayNameNotFound(String),

    #[error("cursor is not on any display: ({x:.1}, {y:.1})")]
    CursorOutsideDisplays { x: f64, y: f64 },

    #[error("failed to get shareable content: {0}")]
    ShareableContentFailed(String),

    #[error("failed to capture display {display:?}: {message}")]
    CaptureFailed { display: DisplayId, message: String },

    #[error("capture timed out: {stage}")]
    CaptureTimeout { stage: &'static str },

    #[error("unsupported pixel format: {0}")]
    UnsupportedPixelFormat(String),

    #[error("captured size mismatch: expected {expected:?}, got {actual:?}")]
    UnexpectedFrameSize {
        expected: (u32, u32),
        actual: (u32, u32),
    },

    #[error("invalid frame data: {0}")]
    InvalidFrame(String),

    #[error("invalid region: region {rect:?} in frame {frame:?}")]
    InvalidRegion { frame: (u32, u32), rect: PixelRect },

    #[error("capture permission denied: {0}")]
    Denied(String),

    #[error("capture backend unavailable: {0}")]
    Unavailable(String),

    #[error("屏幕已锁定，解锁后才能采集")]
    SessionLocked,

    #[error("capture backend exited unexpectedly: {0}")]
    BackendPanicked(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn display(id: u64, x: f64, y: f64, width: f64, height: f64) -> DisplayInfo {
        DisplayInfo {
            id: DisplayId(id),
            name: Some(format!("DP-{id}")),
            logical_bounds: LogicalRect::new(x, y, width, height),
            pixel_size: Some(((width * 2.0) as u32, (height * 2.0) as u32)),
            scale: 2.0,
            primary: id == 1,
        }
    }

    fn frame(width: u32, height: u32, stride: usize) -> Frame {
        let mut data = vec![0u8; stride * height as usize];
        for y in 0..height as usize {
            for x in 0..width as usize {
                let index = y * stride + x * 4;
                data[index] = x as u8;
                data[index + 1] = y as u8;
                data[index + 2] = 0x5a;
                data[index + 3] = 0xff;
            }
        }
        Frame {
            display: DisplayId(7),
            width,
            height,
            stride,
            format: PixelFormat::Bgra8,
            data: data.into_boxed_slice(),
            captured_at: Instant::now(),
        }
    }

    #[test]
    fn display_at_handles_negative_origins_and_half_open_edges() {
        let displays = [
            display(1, 0.0, 0.0, 100.0, 80.0),
            display(2, -120.0, 10.0, 120.0, 80.0),
        ];

        assert_eq!(
            display_at(&displays, LogicalPoint::new(-0.1, 10.0))
                .unwrap()
                .id,
            DisplayId(2)
        );
        assert_eq!(
            display_at(&displays, LogicalPoint::new(-120.0, 10.0))
                .unwrap()
                .id,
            DisplayId(2)
        );
        // 两屏共享边界属于右侧显示器。
        assert_eq!(
            display_at(&displays, LogicalPoint::new(0.0, 10.0))
                .unwrap()
                .id,
            DisplayId(1)
        );
        // 右下边界是半开区间，不属于任何显示器。
        assert!(display_at(&displays, LogicalPoint::new(100.0, 10.0)).is_none());
        assert!(display_at(&displays, LogicalPoint::new(0.0, 90.0)).is_none());
    }

    #[test]
    fn frame_view_is_zero_copy_and_preserves_stride() {
        let frame = frame(4, 3, 20);
        let view = frame.view(PixelRect::new(1, 1, 2, 2)).unwrap();

        assert_eq!((view.width, view.height, view.stride), (2, 2, 20));
        assert_eq!(view.row(0), &[1, 1, 0x5a, 0xff, 2, 1, 0x5a, 0xff]);
        assert_eq!(view.row(1), &[1, 2, 0x5a, 0xff, 2, 2, 0x5a, 0xff]);
        let expected_offset = 20 + 4;
        let test_data = frame.data[expected_offset..].as_ptr();
        assert_eq!(view.data.as_ptr(), test_data);
    }

    #[test]
    fn frame_view_rejects_empty_or_out_of_bounds_regions() {
        let frame = frame(4, 3, 20);

        assert!(matches!(
            frame.view(PixelRect::new(0, 0, 0, 1)),
            Err(CaptureError::InvalidRegion { .. })
        ));
        assert!(matches!(
            frame.view(PixelRect::new(3, 0, 2, 1)),
            Err(CaptureError::InvalidRegion { .. })
        ));
        assert!(matches!(
            frame.view(PixelRect::new(0, 2, 1, 2)),
            Err(CaptureError::InvalidRegion { .. })
        ));
        assert!(matches!(
            frame.view(PixelRect::new(u32::MAX, 0, 1, 1)),
            Err(CaptureError::InvalidRegion { .. })
        ));
        assert!(frame.view(PixelRect::new(0, 0, 4, 3)).is_ok());
        assert!(frame.validate().is_ok());
    }

    #[test]
    fn frame_validate_rejects_bad_stride_and_short_data() {
        let mut bad = frame(4, 3, 20);
        bad.stride = 12;
        assert!(matches!(bad.validate(), Err(CaptureError::InvalidFrame(_))));

        let mut short = frame(4, 3, 20);
        let needed = 2 * 20 + 4 * 4;
        short.data = short.data[..needed - 1].into();
        assert!(matches!(
            short.validate(),
            Err(CaptureError::InvalidFrame(_))
        ));
    }
}
