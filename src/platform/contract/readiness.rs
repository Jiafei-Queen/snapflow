//! 平台就绪与设置检查契约。

use super::error::SetupError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtensionState {
    NotInstalled,
    Disabled,
    NeedsRelogin,
    VersionMismatch { installed: String, expected: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupRequirement {
    /// macOS 屏幕录制权限流程。
    ScreenRecordingPermission,
    /// KDE 受限 D-Bus 接口所需的桌面文件身份。
    DesktopIntegration { desktop_id: String },
    /// GNOME Shell 扩展状态。
    GnomeExtension { state: ExtensionState },
    /// GlobalShortcuts 门户依赖。
    HotkeyPortal { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    NeedsSetup(SetupRequirement),
    Unavailable(String),
}

impl Readiness {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }
}

pub trait ReadinessService {
    fn screen_capture(&mut self) -> Readiness;
    fn hotkey(&mut self) -> Readiness;
    fn requirements(&mut self) -> Vec<SetupRequirement>;

    /// 执行平台相关的设置流程（请求 macOS 权限、安装/启用扩展、打开设置等）。
    fn begin_setup(&mut self, requirement: SetupRequirement) -> Result<(), SetupError>;
}
