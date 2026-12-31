//! 采集目标与后端能力声明契约。

use crate::capture::DisplayId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureTarget {
    /// 后端按默认策略选择：优先光标所在显示器，做不到时使用焦点输出。
    Auto,
    Display(DisplayId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureCapabilities {
    /// 后端支持按光标位置选屏。
    pub cursor_target: bool,
    /// 采集结果天然排除 SnapFlow 自己的窗口。
    pub excludes_own_windows: bool,
}
