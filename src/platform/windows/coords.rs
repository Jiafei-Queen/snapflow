//! Windows 显示器物理像素与全局逻辑坐标之间的换算。
//!
//! Windows 在 per-monitor DPI aware V2 下所有 Win32 坐标（显示器矩形、光标、
//! 窗口矩形）都是物理像素。应用层沿用 `DisplayInfo.logical_bounds + scale`
//! 的模型，因此每个显示器各自维护一套以自身 DPI 缩放后的逻辑坐标系。
//! 这里集中放置不依赖 Win32 的纯计算，便于在非 Windows 主机上单测。

use std::sync::OnceLock;

use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};

use crate::capture::{LogicalPoint, LogicalRect};

/// 单个显示器的物理像素几何与 DPI 缩放比例。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MonitorGeometry {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f32,
}

impl MonitorGeometry {
    /// 半开区间判断物理点是否落在该显示器内。
    pub(crate) fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left
            && x < self.left.saturating_add(self.width)
            && y >= self.top
            && y < self.top.saturating_add(self.height)
    }

    /// 按显示器 DPI 缩放后的全局逻辑矩形。
    pub(crate) fn logical_bounds(&self) -> LogicalRect {
        let scale = f64::from(self.scale.max(0.5));
        LogicalRect::new(
            f64::from(self.left) / scale,
            f64::from(self.top) / scale,
            f64::from(self.width) / scale,
            f64::from(self.height) / scale,
        )
    }
}

/// 把物理光标位置换算为包含它的显示器逻辑坐标。
///
/// 混合 DPI 下不存在跨显示器的统一逻辑坐标系，先用物理坐标找到目标显示器再按该显示器
/// 的 scale 换算；目标显示器解析本身直接按物理矩形匹配，不依赖换算后的逻辑坐标反查。
pub(crate) fn cursor_logical_point(
    monitors: &[MonitorGeometry],
    x: i32,
    y: i32,
) -> Option<LogicalPoint> {
    let monitor = monitors.iter().find(|m| m.contains(x, y))?;
    let scale = f64::from(monitor.scale.max(0.5));
    Some(LogicalPoint::new(
        f64::from(x) / scale,
        f64::from(y) / scale,
    ))
}

/// 覆盖窗口内初始光标位置，单位为 Slint 窗口逻辑像素。
pub(crate) fn local_cursor_position(bounds: LogicalRect, scale: f32, x: i32, y: i32) -> (f32, f32) {
    let scale = f64::from(scale.max(0.5));
    (
        (f64::from(x) / scale - bounds.x) as f32,
        (f64::from(y) / scale - bounds.y) as f32,
    )
}

/// 声明进程为 per-monitor DPI aware V2。必须在创建任何窗口之前调用且只生效一次。
///
/// 打包后的可执行文件还会在 manifest 里声明同样的设置，这里是源码运行和
/// 单元测试路径的兜底；重复调用返回失败但不影响已经生效的上下文。
pub(crate) fn ensure_per_monitor_dpi_awareness() {
    static INITIALIZED: OnceLock<bool> = OnceLock::new();
    let _ = INITIALIZED.get_or_init(|| unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) != 0
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(left: i32, top: i32, width: i32, height: i32, scale: f32) -> MonitorGeometry {
        MonitorGeometry {
            left,
            top,
            width,
            height,
            scale,
        }
    }

    #[test]
    fn logical_bounds_scale_per_monitor() {
        let primary = monitor(0, 0, 2560, 1440, 1.25).logical_bounds();
        assert_eq!(primary.x, 0.0);
        assert_eq!(primary.width, 2048.0);
        assert_eq!(primary.height, 1152.0);

        let left = monitor(-1920, -180, 1920, 1080, 1.5).logical_bounds();
        assert_eq!(left.x, -1280.0);
        assert_eq!(left.y, -120.0);
        assert_eq!(left.width, 1280.0);
        assert_eq!(left.height, 720.0);
    }

    #[test]
    fn cursor_uses_containing_monitor_scale_with_negative_origins() {
        let monitors = [
            monitor(0, 0, 2560, 1440, 1.25),
            monitor(-1920, -180, 1920, 1080, 1.5),
        ];
        let cursor = cursor_logical_point(&monitors, -960, 0).unwrap();
        assert_eq!(cursor.x, -640.0);
        assert_eq!(cursor.y, 0.0);

        // 显示器右下边界是半开区间，不属于任何显示器。
        assert!(cursor_logical_point(&monitors, 2560, 0).is_none());
        assert!(cursor_logical_point(&monitors, 0, 1440).is_none());
        // 两块显示器共享边界时，半开区间归属先包含该点的那一块。
        let boundary = cursor_logical_point(&monitors, 0, 0).unwrap();
        assert_eq!(boundary.x, 0.0);
    }

    #[test]
    fn local_cursor_is_relative_to_display_origin() {
        let bounds = monitor(-1920, -180, 1920, 1080, 1.5).logical_bounds();
        let (x, y) = local_cursor_position(bounds, 1.5, -1440, 180);
        assert!((x - 320.0).abs() < 0.001);
        assert!((y - 240.0).abs() < 0.001);
    }
}
