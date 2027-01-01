//! Linux 平台就绪与设置检查。
//!
//! KDE Plasma Wayland 下检查受限接口所需的桌面文件身份；其他尚未实现的桌面
//! 返回明确 Unavailable，不复用 macOS 屏幕录制权限语义。

use crate::platform::contract::{Readiness, ReadinessService, SetupError, SetupRequirement};
use crate::platform::linux::kwin::desktop::{self, DesktopIdentityStatus};
use crate::platform::linux::session::{DesktopEnvironment, LinuxSession};

pub fn screen_capture_readiness(
    session: &LinuxSession,
    identity: &DesktopIdentityStatus,
) -> Readiness {
    if session.is_wayland() {
        match &session.desktop {
            DesktopEnvironment::Kde => match identity {
                DesktopIdentityStatus::Ready => Readiness::Ready,
                DesktopIdentityStatus::Missing
                | DesktopIdentityStatus::MissingRestrictedInterface
                | DesktopIdentityStatus::ExecMismatch { .. }
                | DesktopIdentityStatus::Unreadable(_) => Readiness::NeedsSetup(
                    SetupRequirement::DesktopIntegration {
                        desktop_id: desktop::DESKTOP_ID.to_string(),
                    },
                ),
            },
            DesktopEnvironment::Other(name) => Readiness::Unavailable(format!(
                "该 Wayland 合成器尚未支持：{name}（当前已支持：KDE Plasma Wayland）"
            )),
            DesktopEnvironment::Unknown => Readiness::Unavailable(
                "该 Wayland 合成器尚未支持（当前已支持：KDE Plasma Wayland）".into(),
            ),
            other => Readiness::Unavailable(format!(
                "{} Wayland 采集尚未实现（当前已支持：KDE Plasma Wayland）",
                other.as_str()
            )),
        }
    } else if session.is_x11() {
        Readiness::Unavailable("X11 采集后端尚未实现（当前已支持：KDE Plasma Wayland）".into())
    } else {
        Readiness::Unavailable("未检测到受支持的图形会话（当前已支持：KDE Plasma Wayland）".into())
    }
}

struct LinuxReadiness {
    session: LinuxSession,
}

impl LinuxReadiness {
    fn new() -> Self {
        Self {
            session: LinuxSession::detect(),
        }
    }
}

impl ReadinessService for LinuxReadiness {
    fn screen_capture(&mut self) -> Readiness {
        if self.session.is_wayland() && self.session.desktop == DesktopEnvironment::Kde {
            screen_capture_readiness(&self.session, &desktop::check_desktop_identity())
        } else {
            screen_capture_readiness(&self.session, &DesktopIdentityStatus::Missing)
        }
    }

    fn hotkey(&mut self) -> Readiness {
        if self.session.is_wayland() || self.session.is_x11() {
            Readiness::Ready
        } else {
            Readiness::Unavailable(
                "未检测到受支持的图形会话，无法注册全局快捷键".into(),
            )
        }
    }

    fn requirements(&mut self) -> Vec<SetupRequirement> {
        match self.screen_capture() {
            Readiness::NeedsSetup(requirement) => vec![requirement],
            Readiness::Ready | Readiness::Unavailable(_) => Vec::new(),
        }
    }

    fn begin_setup(&mut self, requirement: SetupRequirement) -> Result<(), SetupError> {
        match requirement {
            SetupRequirement::DesktopIntegration { desktop_id } => Err(SetupError::unsupported(
                format!(
                    "请运行 tools/package/linux-install-user.sh --bin <snapflow 可执行文件路径> 安装或更新 {desktop_id}；AppImage 请改用 .deb 安装或用户级安装的非 AppImage 二进制"
                ),
            )),
            other => Err(SetupError::unsupported(format!(
                "不支持在当前 Linux 会话执行此设置流程：{other:?}"
            ))),
        }
    }
}

pub fn create_readiness_service() -> Box<dyn ReadinessService> {
    Box::new(LinuxReadiness::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::linux::session::{EnvSnapshot, LinuxSession};

    fn kde_wayland() -> LinuxSession {
        LinuxSession::detect_from(&EnvSnapshot {
            xdg_session_type: Some("wayland".into()),
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("KDE".into()),
            ..EnvSnapshot::default()
        })
    }

    #[test]
    fn kde_wayland_requires_desktop_integration_when_identity_missing() {
        let session = kde_wayland();
        assert_eq!(
            screen_capture_readiness(&session, &DesktopIdentityStatus::Missing),
            Readiness::NeedsSetup(SetupRequirement::DesktopIntegration {
                desktop_id: desktop::DESKTOP_ID.to_string()
            })
        );
        assert_eq!(
            screen_capture_readiness(&session, &DesktopIdentityStatus::Ready),
            Readiness::Ready
        );
    }

    #[test]
    fn other_wayland_or_x11_report_unsupported_without_macos_permission() {
        let other = LinuxSession::detect_from(&EnvSnapshot {
            xdg_session_type: Some("wayland".into()),
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("COSMIC".into()),
            ..EnvSnapshot::default()
        });
        let readiness = screen_capture_readiness(&other, &DesktopIdentityStatus::Missing);
        assert!(matches!(readiness, Readiness::Unavailable(reason) if reason.contains("尚未支持")));

        let x11 = LinuxSession::detect_from(&EnvSnapshot {
            xdg_session_type: Some("x11".into()),
            display: Some(":0".into()),
            ..EnvSnapshot::default()
        });
        assert!(matches!(
            screen_capture_readiness(&x11, &DesktopIdentityStatus::Missing),
            Readiness::Unavailable(_)
        ));
    }
}
