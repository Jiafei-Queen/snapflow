//! 状态提示 HUD 宿主契约。

use super::error::HudError;
use super::window::WindowGeometry;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudKind {
    Success,
    Empty,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HudRequest {
    pub token: u64,
    pub kind: HudKind,
    pub message: String,
    pub display_bounds: Option<WindowGeometry>,
}

pub trait HudHost {
    fn show(&mut self, request: HudRequest) -> Result<(), HudError>;
    fn dismiss(&mut self, token: u64);

    /// 应用侧展示计时到期后调用。桌面通知等由系统管理寿命的宿主可保持通知显示，
    /// 显式关闭（替换或开始新采集）仍通过 `dismiss` 立即生效。
    fn dismiss_on_timeout(&mut self, token: u64) {
        self.dismiss(token);
    }
}

/// 状态提示宿主初始化失败时的降级占位实现。
pub struct UnavailableHudHost {
    reason: String,
}

impl UnavailableHudHost {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl HudHost for UnavailableHudHost {
    fn show(&mut self, _request: HudRequest) -> Result<(), HudError> {
        Err(HudError::unavailable(self.reason.clone()))
    }

    fn dismiss(&mut self, _token: u64) {}
}
