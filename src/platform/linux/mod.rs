//! Linux 共享平台服务与会话适配入口。

use crate::capture::{CaptureBackend, CaptureError};
use crate::platform::linux::session::{DesktopEnvironment, LinuxSession};

pub mod clipboard;
pub mod diag;
pub mod hotkeys;
pub mod hud;
pub mod hud_window;
pub mod kwin;
pub mod overlay;
pub mod readiness;
pub mod session;
pub mod tray;
pub mod wayland;
pub mod window;

/// 判断当前 Linux 会话是否受当前采集实现支持；不支持时返回面向用户的中文说明。
pub fn unsupported_capture_reason(session: &LinuxSession) -> Option<String> {
    if session.is_wayland() {
        match &session.desktop {
            DesktopEnvironment::Kde => None,
            DesktopEnvironment::Other(name) => Some(format!(
                "该 Wayland 合成器尚未支持：{name}（当前已支持：KDE Plasma Wayland）"
            )),
            DesktopEnvironment::Unknown => Some(
                "该 Wayland 合成器尚未支持（当前已支持：KDE Plasma Wayland）".into(),
            ),
            other => Some(format!(
                "{} Wayland 采集尚未实现（当前已支持：KDE Plasma Wayland）",
                other.as_str()
            )),
        }
    } else if session.is_x11() {
        Some("X11 采集后端尚未实现（当前已支持：KDE Plasma Wayland）".into())
    } else {
        Some("未检测到受支持的图形会话（当前已支持：KDE Plasma Wayland）".into())
    }
}

/// 按当前 Linux 图形会话选择采集后端。
///
/// 阶段 2 只实现 KDE Plasma Wayland（KWin 脚本 + `ScreenShot2`）；其他已知桌面
/// 明确报告尚未实现，不自动回退到 spectacle 或门户截图。
pub fn create_capture_backend() -> Result<Box<dyn CaptureBackend>, CaptureError> {
    let session = LinuxSession::detect();
    if let Some(reason) = unsupported_capture_reason(&session) {
        return Err(CaptureError::Unavailable(reason));
    }
    Ok(Box::new(kwin::capture::KdeCaptureBackend::connect()?))
}
