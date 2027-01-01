//! Linux 全局快捷键后端选择与工厂。

pub mod external;
pub mod portal;

use std::path::PathBuf;

use crate::hotkey::HotkeyBindings;
use crate::platform::contract::{HotkeyError, HotkeyEventSink, HotkeyService};
use crate::platform::hotkeys::ManagedHotkeyService;
use crate::platform::linux::diag;
use crate::platform::linux::session::{DesktopEnvironment, LinuxSession, SessionKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxHotkeyStrategy {
    /// X11 会话：使用 `global-hotkey`（XGrabKey）。
    X11GlobalHotkey,
    /// KDE / GNOME / Hyprland Wayland：优先 GlobalShortcuts 门户，不可用时按桌面回退。
    WaylandPortal,
    /// sway 或无门户支持的合成器：直接使用 External 模式配置片段。
    ExternalOnly,
}

pub fn choose_hotkey_strategy(session: &LinuxSession) -> LinuxHotkeyStrategy {
    match session.kind {
        SessionKind::X11 => LinuxHotkeyStrategy::X11GlobalHotkey,
        SessionKind::Wayland => match session.desktop {
            DesktopEnvironment::Kde | DesktopEnvironment::Gnome | DesktopEnvironment::Hyprland => {
                LinuxHotkeyStrategy::WaylandPortal
            }
            DesktopEnvironment::Sway
            | DesktopEnvironment::Other(_)
            | DesktopEnvironment::Unknown => LinuxHotkeyStrategy::ExternalOnly,
        },
        SessionKind::Unknown => LinuxHotkeyStrategy::ExternalOnly,
    }
}

pub fn create_hotkey_service(
    sink: HotkeyEventSink,
    bindings: &HotkeyBindings,
) -> Result<Box<dyn HotkeyService>, HotkeyError> {
    let session = LinuxSession::detect();
    let strategy = choose_hotkey_strategy(&session);
    diag::log_info(
        "hotkeys",
        &format!("session={}, strategy={strategy:?}", session.summary()),
    );

    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("snapflow"));
    match strategy {
        LinuxHotkeyStrategy::X11GlobalHotkey => {
            Ok(Box::new(ManagedHotkeyService::new(sink, bindings)?))
        }
        LinuxHotkeyStrategy::WaylandPortal => {
            match portal::PortalHotkeyService::connect(sink.clone(), bindings, &session.desktop) {
                Ok(service) => Ok(Box::new(service)),
                Err(error)
                    if error.is_unavailable()
                        || error.kind() == crate::platform::contract::ErrorKind::Unsupported =>
                {
                    diag::log_error(
                        "portal",
                        &format!(
                            "GlobalShortcuts unavailable ({error}); falling back to External mode"
                        ),
                    );
                    let reason = match session.desktop {
                        DesktopEnvironment::Hyprland => Some(
                            "未检测到可用的 xdg-desktop-portal-hyprland GlobalShortcuts 服务，已切换为外部快捷键模式。".to_string(),
                        ),
                        DesktopEnvironment::Kde => Some(
                            "未检测到可用的 xdg-desktop-portal-kde GlobalShortcuts 服务，暂以命令绑定模式运行。".to_string(),
                        ),
                        DesktopEnvironment::Gnome => Some(
                            "未检测到可用的 xdg-desktop-portal-gnome GlobalShortcuts 服务（或需 GNOME 扩展），暂以命令绑定模式运行。".to_string(),
                        ),
                        _ => None,
                    };
                    Ok(Box::new(external::ExternalHotkeyService::new(
                        session.desktop,
                        exe,
                        bindings,
                        reason,
                        sink,
                    )))
                }
                Err(error) => Err(error),
            }
        }
        LinuxHotkeyStrategy::ExternalOnly => Ok(Box::new(external::ExternalHotkeyService::new(
            session.desktop,
            exe,
            bindings,
            None,
            sink,
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::linux::session::EnvSnapshot;

    #[test]
    fn selects_hotkey_strategy_per_session_matrix() {
        let x11 = LinuxSession::detect_from(&EnvSnapshot {
            xdg_session_type: Some("x11".into()),
            display: Some(":0".into()),
            ..EnvSnapshot::default()
        });
        assert_eq!(
            choose_hotkey_strategy(&x11),
            LinuxHotkeyStrategy::X11GlobalHotkey
        );

        for desktop in ["KDE", "GNOME", "Hyprland"] {
            let wayland = LinuxSession::detect_from(&EnvSnapshot {
                xdg_session_type: Some("wayland".into()),
                wayland_display: Some("wayland-0".into()),
                display: Some(":1".into()),
                xdg_current_desktop: Some(desktop.into()),
                ..EnvSnapshot::default()
            });
            assert_eq!(
                choose_hotkey_strategy(&wayland),
                LinuxHotkeyStrategy::WaylandPortal,
                "unexpected strategy for {desktop}"
            );
        }

        let sway = LinuxSession::detect_from(&EnvSnapshot {
            xdg_session_type: Some("wayland".into()),
            wayland_display: Some("wayland-0".into()),
            swaysock: Some("/run/user/1000/sway.sock".into()),
            ..EnvSnapshot::default()
        });
        assert_eq!(
            choose_hotkey_strategy(&sway),
            LinuxHotkeyStrategy::ExternalOnly
        );
    }
}
