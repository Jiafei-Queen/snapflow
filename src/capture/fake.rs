//! 内存中的假采集后端，用于测试与无权限环境联调。

use std::thread;
use std::time::{Duration, Instant};

use super::{
    CaptureBackend, CaptureCapabilities, CaptureError, CaptureTarget, DisplayId, DisplayInfo,
    Frame, LogicalPoint, PixelFormat, display_at, display_by_name,
};

pub struct FakeCapture {
    displays: Vec<DisplayInfo>,
    cursor: Option<LogicalPoint>,
    capabilities: CaptureCapabilities,
    focused_display: Option<DisplayId>,
    frame_size_override: Option<(u32, u32)>,
    delay: Duration,
}

impl FakeCapture {
    pub fn new(displays: Vec<DisplayInfo>, cursor: LogicalPoint) -> Self {
        Self {
            displays,
            cursor: Some(cursor),
            capabilities: CaptureCapabilities {
                cursor_target: true,
                excludes_own_windows: true,
            },
            focused_display: None,
            frame_size_override: None,
            delay: Duration::ZERO,
        }
    }

    pub fn without_cursor(displays: Vec<DisplayInfo>, focused_display: Option<DisplayId>) -> Self {
        Self {
            displays,
            cursor: None,
            capabilities: CaptureCapabilities {
                cursor_target: false,
                excludes_own_windows: false,
            },
            focused_display,
            frame_size_override: None,
            delay: Duration::ZERO,
        }
    }

    pub fn set_cursor(&mut self, point: LogicalPoint) {
        self.cursor = Some(point);
    }

    pub fn set_capabilities(&mut self, capabilities: CaptureCapabilities) {
        self.capabilities = capabilities;
    }

    pub fn set_frame_size_override(&mut self, size: (u32, u32)) {
        self.frame_size_override = Some(size);
    }

    pub fn set_delay(&mut self, delay: Duration) {
        self.delay = delay;
    }
}

impl CaptureBackend for FakeCapture {
    fn capabilities(&self) -> CaptureCapabilities {
        self.capabilities
    }

    fn resolve_target(&mut self, target: CaptureTarget) -> Result<DisplayInfo, CaptureError> {
        let displays = self.displays()?;
        match target {
            CaptureTarget::Display(id) => displays
                .into_iter()
                .find(|display| display.id == id)
                .ok_or(CaptureError::DisplayNotFound(id)),
            CaptureTarget::Named(name) => display_by_name(&displays, &name)
                .cloned()
                .ok_or(CaptureError::DisplayNameNotFound(name)),
            CaptureTarget::Auto => {
                if self.capabilities.cursor_target {
                    let point = self.cursor.ok_or_else(|| {
                        CaptureError::Unavailable("cursor position unavailable".into())
                    })?;
                    return display_at(&displays, point).cloned().ok_or(
                        CaptureError::CursorOutsideDisplays {
                            x: point.x,
                            y: point.y,
                        },
                    );
                }
                if let Some(focused) = self.focused_display
                    && let Some(display) = displays.iter().find(|display| display.id == focused)
                {
                    return Ok(display.clone());
                }
                displays
                    .iter()
                    .find(|display| display.primary)
                    .or_else(|| displays.first())
                    .cloned()
                    .ok_or_else(|| CaptureError::Unavailable("no displays available".into()))
            }
        }
    }

    fn displays(&mut self) -> Result<Vec<DisplayInfo>, CaptureError> {
        Ok(self.displays.clone())
    }

    fn cursor_position(&mut self) -> Result<Option<LogicalPoint>, CaptureError> {
        if self.capabilities.cursor_target {
            Ok(self.cursor)
        } else {
            Ok(None)
        }
    }

    fn capture(&mut self, display: DisplayId) -> Result<Frame, CaptureError> {
        let info = self
            .displays
            .iter()
            .find(|info| info.id == display)
            .ok_or(CaptureError::DisplayNotFound(display))?;
        if !self.delay.is_zero() {
            thread::sleep(self.delay);
        }

        let (width, height) = self.frame_size_override.or(info.pixel_size).unwrap_or((
            (info.logical_bounds.width * f64::from(info.scale)).round() as u32,
            (info.logical_bounds.height * f64::from(info.scale)).round() as u32,
        ));
        if width == 0 || height == 0 {
            return Err(CaptureError::InvalidFrame(
                "fake display size is zero".into(),
            ));
        }
        let stride = width as usize * 4;
        let len = stride
            .checked_mul(height as usize)
            .ok_or_else(|| CaptureError::InvalidFrame("fake frame size overflow".into()))?;
        let mut data = vec![0u8; len];
        for y in 0..height as usize {
            let row = &mut data[y * stride..(y + 1) * stride];
            for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                pixel.copy_from_slice(&[x as u8, y as u8, 0x5a, 0xff]);
            }
        }

        let frame = Frame {
            display,
            width,
            height,
            stride,
            format: PixelFormat::Bgra8,
            data: data.into_boxed_slice(),
            captured_at: Instant::now(),
        };
        frame.validate()?;
        Ok(frame)
    }
}
