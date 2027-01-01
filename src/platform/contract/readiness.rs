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

    /// 打开对应要求的系统设置界面（如 macOS 屏幕录制设置）；不支持时返回 `Unsupported`。
    fn open_settings(&mut self, requirement: SetupRequirement) -> Result<(), SetupError> {
        let _ = requirement;
        Err(SetupError::unsupported(
            "system settings page is not available for this requirement",
        ))
    }
}

/// 生成供控制台和提示卡展示的就绪状态文案；Linux 扩展/集成要求不误报成 macOS 权限问题。
pub fn describe_requirement(requirement: &SetupRequirement) -> String {
    match requirement {
        SetupRequirement::ScreenRecordingPermission => {
            "需要允许 SnapFlow 的屏幕录制权限".to_string()
        }
        SetupRequirement::DesktopIntegration { desktop_id } => {
            format!(
                "需要安装桌面集成文件（{desktop_id}）以使用受限截屏接口；AppImage 请改用 .deb 或用户级安装"
            )
        }
        SetupRequirement::GnomeExtension { state } => match state {
            ExtensionState::NotInstalled => "需要安装 SnapFlow GNOME Shell 扩展".to_string(),
            ExtensionState::Disabled => "需要启用 SnapFlow GNOME Shell 扩展".to_string(),
            ExtensionState::NeedsRelogin => {
                "SnapFlow GNOME Shell 扩展已安装，请注销并重新登录后生效".to_string()
            }
            ExtensionState::VersionMismatch {
                installed,
                expected,
            } => {
                format!("SnapFlow GNOME Shell 扩展版本不匹配（当前 {installed}，需要 {expected}）")
            }
        },
        SetupRequirement::HotkeyPortal { reason } => {
            format!("全局快捷键门户未就绪：{reason}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gnome_extension_relogin_is_not_ready_and_describes_action() {
        let readiness = Readiness::NeedsSetup(SetupRequirement::GnomeExtension {
            state: ExtensionState::NeedsRelogin,
        });
        assert!(!readiness.is_ready());
        if let Readiness::NeedsSetup(req) = readiness {
            assert!(describe_requirement(&req).contains("重新登录"));
        }
    }
}
