//! 全局热键服务契约：托管/外部模式、暂停恢复、录键与异步事件。

use std::sync::Arc;

use crate::hotkey::{HotkeyAction, HotkeyBindings};

use super::error::HotkeyError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyMode {
    /// SnapFlow 能直接注册并接收按键事件。
    Managed,
    /// 绑定由桌面环境/合成器配置管理，SnapFlow 只提供命令。
    External,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedHotkey {
    pub token: String,
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub meta: bool,
}

/// 录键会话守卫；释放时自动停止原始按键捕获。
pub struct HotkeyCaptureGuard {
    on_drop: Option<Box<dyn FnOnce()>>,
}

impl HotkeyCaptureGuard {
    pub fn new(on_drop: impl FnOnce() + 'static) -> Self {
        Self {
            on_drop: Some(Box::new(on_drop)),
        }
    }

    pub fn noop() -> Self {
        Self { on_drop: None }
    }
}

impl Drop for HotkeyCaptureGuard {
    fn drop(&mut self) {
        if let Some(cleanup) = self.on_drop.take() {
            cleanup();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HotkeyEvent {
    Pressed(HotkeyAction),
    Applied { effective: HotkeyBindings },
    Failed { error: HotkeyError },
}

pub type HotkeyEventSink = Arc<dyn Fn(HotkeyEvent) + Send + Sync + 'static>;

pub trait HotkeyService {
    fn mode(&self) -> HotkeyMode;

    /// Managed：提交期望键位，可能立即或异步生效。
    /// External：只保存期望值用于显示，不会注册系统热键。
    fn request_bindings(&mut self, desired: &HotkeyBindings) -> Result<(), HotkeyError>;

    /// Managed 且系统提供配置界面时打开它；其余情况返回明确错误。
    fn configure(&mut self) -> Result<(), HotkeyError>;

    /// 暂停/恢复监听；External 模式由桌面配置管理，通常返回 Unsupported。
    fn pause_supported(&self) -> bool;
    fn set_paused(&mut self, paused: bool) -> Result<(), HotkeyError>;

    /// 录键时捕获下一次按键；External 或无录制能力时返回 Unsupported。
    fn capture_supported(&self) -> bool;
    fn begin_capture(
        &mut self,
        action: HotkeyAction,
        on_key: Box<dyn Fn(CapturedHotkey) + Send + 'static>,
    ) -> Result<HotkeyCaptureGuard, HotkeyError>;
}
