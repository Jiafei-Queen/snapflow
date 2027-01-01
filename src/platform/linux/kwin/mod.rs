//! KDE KWin 脚本桥与 Wayland/KDE 桌面集成。
//!
//! 模块划分：
//! - `script`：KWin JS 模板、参数转义与回调解析（纯函数，可单测）
//! - `bridge`：独占会话总线连接的桥线程、临时脚本生命周期与请求超时
//! - `capture`：Wayland 输出/光标查询与 `ScreenShot2` 原始帧采集
//! - `window`：覆盖层/普通 SnapFlow 窗口的定位与激活辅助

pub mod bridge;
pub mod capture;
pub mod desktop;
pub mod screensaver;
pub mod screenshot;
pub mod script;
pub mod window;

use std::fmt;

/// KWin 桥与其他 KDE 集成共用的错误分类。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KWinError {
    /// 会话总线或 KWin 脚本服务不存在。
    Unavailable(String),
    /// 目标 KWin/Plasma 版本缺少所需接口或参数。
    Unsupported(String),
    /// 受限接口或桌面策略拒绝。
    Denied(String),
    /// 脚本或 D-Bus 调用在限定时间内没有完成。
    Timeout(String),
    /// 调用执行失败或返回非法数据。
    Failed(String),
}

impl KWinError {
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable(message.into())
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::Unsupported(message.into())
    }

    pub fn denied(message: impl Into<String>) -> Self {
        Self::Denied(message.into())
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::Timeout(message.into())
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

impl fmt::Display for KWinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(message) => write!(f, "KWin unavailable: {message}"),
            Self::Unsupported(message) => write!(f, "KWin unsupported: {message}"),
            Self::Denied(message) => write!(f, "KWin denied: {message}"),
            Self::Timeout(message) => write!(f, "KWin timeout: {message}"),
            Self::Failed(message) => write!(f, "KWin failed: {message}"),
        }
    }
}

impl std::error::Error for KWinError {}

pub(super) fn is_timeout_io_error(error: &zbus::Error) -> bool {
    matches!(
        error,
        zbus::Error::InputOutput(io_error)
            if io_error.kind() == std::io::ErrorKind::TimedOut
    )
}

pub(super) fn is_timeout_method_name(name: &str) -> bool {
    name.ends_with("NoReply") || name.ends_with("TimedOut") || name.ends_with("Timeout")
}

pub(super) fn is_unavailable_method_name(name: &str) -> bool {
    name.ends_with("ServiceUnknown")
        || name.ends_with("NameHasNoOwner")
        || name.ends_with("UnknownObject")
        || name.ends_with("UnknownInterface")
}

pub(super) fn is_denied_method_error(name: &str, detail: Option<&str>) -> bool {
    let name_matches = name.ends_with("AccessDenied")
        || name.ends_with("AuthFailed")
        || name.ends_with("NoAuthorized")
        || name.ends_with("NotAuthorized")
        || name.ends_with("Unauthorized")
        || name.contains("Denied");
    name_matches
        || detail.is_some_and(|text| {
            let text = text.to_ascii_lowercase();
            text.contains("not authorized")
                || text.contains("unauthorized")
                || text.contains("denied")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_dbus_timeout_denied_and_unavailable_names() {
        assert!(is_timeout_method_name("org.freedesktop.DBus.Error.NoReply"));
        assert!(is_timeout_method_name(
            "org.freedesktop.DBus.Error.TimedOut"
        ));
        assert!(is_timeout_method_name("org.kde.Custom.Timeout"));
        assert!(!is_timeout_method_name("org.kde.Custom.Failed"));

        assert!(is_denied_method_error(
            "org.kde.KWin.ScreenShot2.Error.NoAuthorized",
            None
        ));
        assert!(is_denied_method_error(
            "org.kde.kwin.Screenshot.Error.NoAuthorized",
            None
        ));
        assert!(is_denied_method_error(
            "org.kde.KWin.ScreenShot2.Error.Failed",
            Some("The process is not authorized to take a screenshot")
        ));
        assert!(is_denied_method_error(
            "org.freedesktop.DBus.Error.AccessDenied",
            None
        ));
        assert!(!is_denied_method_error(
            "org.kde.KWin.ScreenShot2.Error.Failed",
            Some("output not found")
        ));

        assert!(is_unavailable_method_name(
            "org.freedesktop.DBus.Error.ServiceUnknown"
        ));
        assert!(is_unavailable_method_name(
            "org.freedesktop.DBus.Error.UnknownObject"
        ));
    }

    #[test]
    fn detects_timed_out_io_errors() {
        let timeout = zbus::Error::InputOutput(std::sync::Arc::new(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "timed out",
        )));
        let broken = zbus::Error::InputOutput(std::sync::Arc::new(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "broken pipe",
        )));
        assert!(is_timeout_io_error(&timeout));
        assert!(!is_timeout_io_error(&broken));
    }
}
