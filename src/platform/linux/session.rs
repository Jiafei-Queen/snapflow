//! Linux 会话类型与桌面环境纯函数检测。
//!
//! 仅读取环境变量，不连接 D-Bus、不启动子进程。
//! XWayland 同时存在 `WAYLAND_DISPLAY` 和 `DISPLAY` 时仍属于 Wayland 会话，
//! 不得误判为 X11 会话。

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionKind {
    Wayland,
    X11,
    Unknown,
}

impl SessionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wayland => "wayland",
            Self::X11 => "x11",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for SessionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopEnvironment {
    Kde,
    Gnome,
    Hyprland,
    Sway,
    Other(String),
    Unknown,
}

impl DesktopEnvironment {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Kde => "KDE",
            Self::Gnome => "GNOME",
            Self::Hyprland => "Hyprland",
            Self::Sway => "sway",
            Self::Other(name) => name.as_str(),
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for DesktopEnvironment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 环境变量快照，便于在纯单元测试中构造任意桌面与会话组合。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnvSnapshot {
    pub xdg_session_type: Option<String>,
    pub wayland_display: Option<String>,
    pub display: Option<String>,
    pub xdg_current_desktop: Option<String>,
    pub kde_full_session: Option<String>,
    pub gnome_desktop_session_id: Option<String>,
    pub swaysock: Option<String>,
    pub hyprland_instance_signature: Option<String>,
    pub uwsm_finalize_varnames: Option<String>,
    pub invocation_id: Option<String>,
}

impl EnvSnapshot {
    pub fn from_env() -> Self {
        Self {
            xdg_session_type: env_non_empty("XDG_SESSION_TYPE"),
            wayland_display: env_non_empty("WAYLAND_DISPLAY"),
            display: env_non_empty("DISPLAY"),
            xdg_current_desktop: env_non_empty("XDG_CURRENT_DESKTOP"),
            kde_full_session: env_non_empty("KDE_FULL_SESSION"),
            gnome_desktop_session_id: env_non_empty("GNOME_DESKTOP_SESSION_ID"),
            swaysock: env_non_empty("SWAYSOCK"),
            hyprland_instance_signature: env_non_empty("HYPRLAND_INSTANCE_SIGNATURE"),
            uwsm_finalize_varnames: env_non_empty("UWSM_FINALIZE_VARNAMES"),
            invocation_id: env_non_empty("INVOCATION_ID"),
        }
    }
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinuxSession {
    pub kind: SessionKind,
    pub desktop: DesktopEnvironment,
    pub wayland_display: Option<String>,
    pub x11_display: Option<String>,
    /// 当前会话是否由 UWSM 或 systemd 用户会话管理（用于判断 Hyprland XDG autostart 可用性）。
    pub uwsm_or_systemd: bool,
}

impl LinuxSession {
    pub fn detect() -> Self {
        Self::detect_from(&EnvSnapshot::from_env())
    }

    pub fn detect_from(env: &EnvSnapshot) -> Self {
        let kind = detect_session_kind(env);
        let desktop = detect_desktop(env);
        let uwsm_or_systemd = detect_uwsm_or_systemd(env);
        Self {
            kind,
            desktop,
            wayland_display: non_empty(env.wayland_display.as_deref()),
            x11_display: non_empty(env.display.as_deref()),
            uwsm_or_systemd,
        }
    }

    pub fn is_wayland(&self) -> bool {
        self.kind == SessionKind::Wayland
    }

    pub fn is_x11(&self) -> bool {
        self.kind == SessionKind::X11
    }

    pub fn has_x11_display(&self) -> bool {
        self.x11_display.is_some()
    }

    pub fn summary(&self) -> String {
        format!("{} / {}", self.kind, self.desktop)
    }
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToString::to_string)
}

fn detect_session_kind(env: &EnvSnapshot) -> SessionKind {
    if let Some(session_type) = non_empty(env.xdg_session_type.as_deref()) {
        match session_type.to_ascii_lowercase().as_str() {
            "x11" => return SessionKind::X11,
            "wayland" => return SessionKind::Wayland,
            _ => {}
        }
    }
    if non_empty(env.wayland_display.as_deref()).is_some() {
        SessionKind::Wayland
    } else if non_empty(env.display.as_deref()).is_some() {
        SessionKind::X11
    } else {
        SessionKind::Unknown
    }
}

fn detect_desktop(env: &EnvSnapshot) -> DesktopEnvironment {
    if let Some(raw) = non_empty(env.xdg_current_desktop.as_deref()) {
        for token in raw.split(':').map(str::trim).filter(|t| !t.is_empty()) {
            let lower = token.to_ascii_lowercase();
            if lower == "kde" || lower == "plasma" || lower.contains("kde") {
                return DesktopEnvironment::Kde;
            }
            if lower == "gnome" || lower.contains("gnome") {
                return DesktopEnvironment::Gnome;
            }
            if lower == "hyprland" {
                return DesktopEnvironment::Hyprland;
            }
            if lower == "sway" {
                return DesktopEnvironment::Sway;
            }
        }
    }
    if non_empty(env.hyprland_instance_signature.as_deref()).is_some() {
        return DesktopEnvironment::Hyprland;
    }
    if non_empty(env.swaysock.as_deref()).is_some() {
        return DesktopEnvironment::Sway;
    }
    if non_empty(env.kde_full_session.as_deref())
        .is_some_and(|value| value.eq_ignore_ascii_case("true") || value == "1")
    {
        return DesktopEnvironment::Kde;
    }
    if non_empty(env.gnome_desktop_session_id.as_deref()).is_some() {
        return DesktopEnvironment::Gnome;
    }
    match non_empty(env.xdg_current_desktop.as_deref()) {
        Some(raw) => DesktopEnvironment::Other(raw),
        None => DesktopEnvironment::Unknown,
    }
}

fn detect_uwsm_or_systemd(env: &EnvSnapshot) -> bool {
    if non_empty(env.uwsm_finalize_varnames.as_deref()).is_some() {
        return true;
    }
    if non_empty(env.invocation_id.as_deref()).is_some() {
        return true;
    }
    non_empty(env.xdg_current_desktop.as_deref()).is_some_and(|raw| {
        raw.split(':')
            .any(|token| token.trim().eq_ignore_ascii_case("uwsm"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xwayland_with_both_display_and_wayland_display_is_wayland() {
        let env = EnvSnapshot {
            xdg_session_type: Some("wayland".into()),
            wayland_display: Some("wayland-0".into()),
            display: Some(":0".into()),
            xdg_current_desktop: Some("KDE".into()),
            ..EnvSnapshot::default()
        };
        let session = LinuxSession::detect_from(&env);
        assert_eq!(session.kind, SessionKind::Wayland);
        assert_eq!(session.desktop, DesktopEnvironment::Kde);
        assert!(session.is_wayland());
        assert!(!session.is_x11());
        assert!(session.has_x11_display());
    }

    #[test]
    fn explicit_x11_session_type_overrides_wayland_display() {
        let env = EnvSnapshot {
            xdg_session_type: Some("x11".into()),
            wayland_display: Some("wayland-0".into()),
            display: Some(":0".into()),
            xdg_current_desktop: Some("XFCE".into()),
            ..EnvSnapshot::default()
        };
        let session = LinuxSession::detect_from(&env);
        assert_eq!(session.kind, SessionKind::X11);
        assert_eq!(session.desktop, DesktopEnvironment::Other("XFCE".into()));
        assert!(session.is_x11());
        assert!(!session.is_wayland());
    }

    #[test]
    fn detects_gnome_ubuntu_colon_list_and_xwayland_presence() {
        let env = EnvSnapshot {
            wayland_display: Some("wayland-0".into()),
            display: Some(":1".into()),
            xdg_current_desktop: Some("ubuntu:GNOME".into()),
            ..EnvSnapshot::default()
        };
        let session = LinuxSession::detect_from(&env);
        assert_eq!(session.kind, SessionKind::Wayland);
        assert_eq!(session.desktop, DesktopEnvironment::Gnome);
        assert!(session.has_x11_display());
    }

    #[test]
    fn detects_hyprland_and_sway_from_compositor_env_fallbacks() {
        let hypr = LinuxSession::detect_from(&EnvSnapshot {
            wayland_display: Some("wayland-1".into()),
            hyprland_instance_signature: Some("abc123".into()),
            ..EnvSnapshot::default()
        });
        assert_eq!(hypr.kind, SessionKind::Wayland);
        assert_eq!(hypr.desktop, DesktopEnvironment::Hyprland);
        assert!(!hypr.uwsm_or_systemd);

        let hypr_uwsm = LinuxSession::detect_from(&EnvSnapshot {
            wayland_display: Some("wayland-1".into()),
            xdg_current_desktop: Some("Hyprland".into()),
            uwsm_finalize_varnames: Some("WAYLAND_DISPLAY".into()),
            ..EnvSnapshot::default()
        });
        assert!(hypr_uwsm.uwsm_or_systemd);

        let sway = LinuxSession::detect_from(&EnvSnapshot {
            wayland_display: Some("wayland-1".into()),
            swaysock: Some("/run/user/1000/sway-ipc.sock".into()),
            ..EnvSnapshot::default()
        });
        assert_eq!(sway.kind, SessionKind::Wayland);
        assert_eq!(sway.desktop, DesktopEnvironment::Sway);
    }

    #[test]
    fn detects_kde_full_session_and_unknown_headless_env() {
        let kde = LinuxSession::detect_from(&EnvSnapshot {
            wayland_display: Some("wayland-0".into()),
            kde_full_session: Some("true".into()),
            ..EnvSnapshot::default()
        });
        assert_eq!(kde.desktop, DesktopEnvironment::Kde);

        let empty = LinuxSession::detect_from(&EnvSnapshot::default());
        assert_eq!(empty.kind, SessionKind::Unknown);
        assert_eq!(empty.desktop, DesktopEnvironment::Unknown);
    }
}
