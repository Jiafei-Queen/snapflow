//! 内存中的假采集后端，用于测试与无权限环境联调。

use std::thread;
use std::time::{Duration, Instant};

use super::{
    CaptureBackend, CaptureError, DisplayId, DisplayInfo, Frame, LogicalPoint, PixelFormat,
};

pub struct FakeCapture {
    displays: Vec<DisplayInfo>,
    cursor: LogicalPoint,
    delay: Duration,
}

impl FakeCapture {
    pub fn new(displays: Vec<DisplayInfo>, cursor: LogicalPoint) -> Self {
        Self {
            displays,
            cursor,
            delay: Duration::ZERO,
        }
    }

    pub fn set_cursor(&mut self, point: LogicalPoint) {
        self.cursor = point;
    }

    pub fn set_delay(&mut self, delay: Duration) {
        self.delay = delay;
    }
}

impl CaptureBackend for FakeCapture {
    fn displays(&mut self) -> Result<Vec<DisplayInfo>, CaptureError> {
        Ok(self.displays.clone())
    }

    fn cursor_position(&mut self) -> Result<LogicalPoint, CaptureError> {
        Ok(self.cursor)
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

        let (width, height) = info.pixel_size;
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
