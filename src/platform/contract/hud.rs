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
}
