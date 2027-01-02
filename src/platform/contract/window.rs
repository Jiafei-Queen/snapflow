//! 普通 Slint 窗口宿主、窗口身份约定与显示器快照契约。

use std::time::Instant;

use crate::capture::{DisplayInfo, LogicalRect};

use super::error::WindowError;

/// 全局应用 ID，用于 Linux XDG / Wayland app_id 与桌面文件匹配。
pub const APP_ID: &str = "snapflow";

/// 各窗口角色的固定标题，避免所有窗口共用同一标题导致合成器无法区分角色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowRole {
    Overlay,
    Console,
    Translate,
    Permission,
    StartupNotice,
    Hud,
}

impl WindowRole {
    pub const fn title(self) -> &'static str {
        match self {
            Self::Overlay => "SnapFlow Overlay",
            Self::Console => "SnapFlow Console",
            Self::Translate => "SnapFlow Translate",
            Self::Permission => "SnapFlow Permission",
            Self::StartupNotice => "SnapFlow Startup Notice",
            Self::Hud => "SnapFlow Status",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentationKind {
    Dialog,
    Console,
    Hud,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowGeometry {
    pub bounds: LogicalRect,
    pub scale: f32,
}

impl WindowGeometry {
    pub const fn new(bounds: LogicalRect, scale: f32) -> Self {
        Self { bounds, scale }
    }
}

#[derive(Clone, Debug)]
pub struct DisplaySnapshot {
    pub displays: Vec<DisplayInfo>,
    pub updated_at: Instant,
}

impl DisplaySnapshot {
    pub fn new(displays: Vec<DisplayInfo>) -> Self {
        Self {
            displays,
            updated_at: Instant::now(),
        }
    }

    pub fn preferred_display(&self) -> Option<&DisplayInfo> {
        self.displays
            .iter()
            .find(|display| display.primary)
            .or_else(|| self.displays.first())
    }
}

pub trait AppWindowHost {
    fn set_geometry(&mut self, window: &slint::Window, geometry: WindowGeometry);

    fn queue_presentation(
        &mut self,
        window: &slint::Window,
        kind: PresentationKind,
        geometry: Option<WindowGeometry>,
        on_presented: Box<dyn FnOnce()>,
    ) -> Result<(), WindowError>;

    fn focus(&mut self, window: &slint::Window) -> Result<(), WindowError>;

    /// 供 HUD 或普通窗口归还焦点。
    fn restore_previous_app(&mut self);

    fn cancel_queued_presentation(&mut self);

    /// 在隐藏自身窗口前调用平台准备钩子（例如让合成器跳过关闭动画）。
    fn prepare_hide_own_windows(&mut self) -> Result<(), WindowError> {
        Ok(())
    }

    /// 当采集后端 `excludes_own_windows == false` 时，在提交抓屏前确认自身窗口隐藏已生效。
    /// macOS / Windows 走系统级排除，默认无操作。
    fn sync_hidden_windows(&mut self) -> Result<(), WindowError> {
        Ok(())
    }

    /// 注入最近一次快捷键/外部触发提供的激活令牌（供 Linux `xdg-activation` 使用）。
    fn set_activation_token(&mut self, _token: Option<String>) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn window_role_titles_are_unique_and_non_empty() {
        let roles = [
            WindowRole::Overlay,
            WindowRole::Console,
            WindowRole::Translate,
            WindowRole::Permission,
            WindowRole::StartupNotice,
            WindowRole::Hud,
        ];
        let titles: HashSet<&str> = roles.iter().map(|role| role.title()).collect();
        assert_eq!(titles.len(), roles.len());
        for title in titles {
            assert!(!title.is_empty());
            assert!(title.starts_with("SnapFlow "));
        }
    }
}
