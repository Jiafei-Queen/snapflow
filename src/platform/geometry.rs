//! 窗口逻辑坐标与显示器本地物理像素之间的换算。

use crate::capture::{LogicalPoint, LogicalRect, PixelRect};

/// 显示器本地物理像素坐标。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelPoint {
    pub x: u32,
    pub y: u32,
}

impl PixelPoint {
    pub const fn new(x: u32, y: u32) -> Self {
        Self { x, y }
    }
}

/// 把窗口内逻辑坐标换算为帧像素索引，越界钳制到帧内。
pub fn logical_to_pixel(
    point: LogicalPoint,
    window_logical: (f64, f64),
    frame_size: (u32, u32),
) -> PixelPoint {
    let (win_w, win_h) = window_logical;
    let (frame_w, frame_h) = frame_size;
    if win_w <= 0.0
        || win_h <= 0.0
        || !win_w.is_finite()
        || !win_h.is_finite()
        || frame_w == 0
        || frame_h == 0
    {
        return PixelPoint::new(0, 0);
    }
    let x = scale_clamped(point.x, frame_w, win_w);
    let y = scale_clamped(point.y, frame_h, win_h);
    PixelPoint::new(x, y)
}

fn scale_clamped(value: f64, frame: u32, window: f64) -> u32 {
    let scaled = value * f64::from(frame) / window;
    if scaled.is_nan() {
        return 0;
    }
    scaled.floor().clamp(0.0, f64::from(frame - 1)) as u32
}

/// 把物理像素选区换算为窗口逻辑矩形，用于绘制遮罩、边框与读数。
pub fn pixel_rect_to_logical(
    rect: PixelRect,
    window_logical: (f64, f64),
    frame_size: (u32, u32),
) -> LogicalRect {
    let (win_w, win_h) = window_logical;
    let (frame_w, frame_h) = frame_size;
    if win_w <= 0.0
        || win_h <= 0.0
        || !win_w.is_finite()
        || !win_h.is_finite()
        || frame_w == 0
        || frame_h == 0
    {
        return LogicalRect::new(0.0, 0.0, 0.0, 0.0);
    }
    let sx = win_w / f64::from(frame_w);
    let sy = win_h / f64::from(frame_h);
    LogicalRect::new(
        f64::from(rect.x) * sx,
        f64::from(rect.y) * sy,
        f64::from(rect.width) * sx,
        f64::from(rect.height) * sy,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: (u32, u32) = (2000, 1200);

    #[test]
    fn maps_and_clamps_points_at_integer_scale() {
        let window = (1000.0, 600.0);
        assert_eq!(
            logical_to_pixel(LogicalPoint::new(10.0, 20.0), window, FRAME),
            PixelPoint::new(20, 40)
        );
        assert_eq!(
            logical_to_pixel(LogicalPoint::new(10.9, 20.9), window, FRAME),
            PixelPoint::new(21, 41)
        );
        assert_eq!(
            logical_to_pixel(LogicalPoint::new(-5.0, -0.1), window, FRAME),
            PixelPoint::new(0, 0)
        );
        assert_eq!(
            logical_to_pixel(LogicalPoint::new(1000.0, 600.0), window, FRAME),
            PixelPoint::new(1999, 1199)
        );
        assert_eq!(
            logical_to_pixel(LogicalPoint::new(f64::INFINITY, 1.0), window, FRAME),
            PixelPoint::new(1999, 2)
        );
    }

    #[test]
    fn maps_points_at_fractional_scale() {
        let window = (1333.0, 800.0);
        let frame = (2000, 1200);
        assert_eq!(
            logical_to_pixel(LogicalPoint::new(0.0, 0.0), window, frame),
            PixelPoint::new(0, 0)
        );
        assert_eq!(
            logical_to_pixel(LogicalPoint::new(666.4, 400.0), window, frame),
            PixelPoint::new(999, 600)
        );
    }

    #[test]
    fn converts_rectangles_both_ways_within_rounding() {
        let window = (1000.0, 600.0);
        let rect = PixelRect::new(2, 4, 20, 10);
        let logical = pixel_rect_to_logical(rect, window, FRAME);
        assert!((logical.x - 1.0).abs() < 1e-9);
        assert!((logical.y - 2.0).abs() < 1e-9);
        assert!((logical.width - 10.0).abs() < 1e-9);
        assert!((logical.height - 5.0).abs() < 1e-9);

        let start = logical_to_pixel(LogicalPoint::new(logical.x, logical.y), window, FRAME);
        assert_eq!(start, PixelPoint::new(2, 4));
        let end = logical_to_pixel(
            LogicalPoint::new(
                logical.x + logical.width - 1e-6,
                logical.y + logical.height - 1e-6,
            ),
            window,
            FRAME,
        );
        assert_eq!(end, PixelPoint::new(21, 13));
    }

    #[test]
    fn degenerate_inputs_stay_in_bounds() {
        assert_eq!(
            logical_to_pixel(LogicalPoint::new(f64::NAN, 1.0), (1000.0, 600.0), FRAME),
            PixelPoint::new(0, 2)
        );
        assert_eq!(
            logical_to_pixel(LogicalPoint::new(1.0, 1.0), (0.0, 600.0), FRAME),
            PixelPoint::new(0, 0)
        );
        assert_eq!(
            pixel_rect_to_logical(PixelRect::new(0, 0, 1, 1), (1000.0, 600.0), (0, 0)),
            LogicalRect::new(0.0, 0.0, 0.0, 0.0)
        );
    }
}
