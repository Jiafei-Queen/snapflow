//! 平台能力契约的统一错误分类。
//!
//! 所有平台接口都区分：
//! - `Unsupported`：当前平台或版本不具备该能力
//! - `Unavailable`：依赖的服务、守护进程或宿主未运行
//! - `Denied`：接口存在但被策略或用户拒绝
//! - `Cancelled`：用户在交互流程中主动取消
//! - `Failed`：调用执行失败、超时或返回非法数据

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Unsupported,
    Unavailable,
    Denied,
    Cancelled,
    Failed,
}

macro_rules! define_platform_error {
    ($name:ident, $domain:literal) => {
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub enum $name {
            Unsupported(String),
            Unavailable(String),
            Denied(String),
            Cancelled(String),
            Failed(String),
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match self {
                    Self::Unsupported(message) => write!(f, "{} unsupported: {message}", $domain),
                    Self::Unavailable(message) => write!(f, "{} unavailable: {message}", $domain),
                    Self::Denied(message) => write!(f, "{} denied: {message}", $domain),
                    Self::Cancelled(message) => write!(f, "{} cancelled: {message}", $domain),
                    Self::Failed(message) => write!(f, "{} failed: {message}", $domain),
                }
            }
        }

        impl std::error::Error for $name {}

        impl $name {
            pub fn unsupported(context: impl Into<String>) -> Self {
                Self::Unsupported(context.into())
            }

            pub fn unavailable(context: impl Into<String>) -> Self {
                Self::Unavailable(context.into())
            }

            pub fn denied(context: impl Into<String>) -> Self {
                Self::Denied(context.into())
            }

            pub fn cancelled(context: impl Into<String>) -> Self {
                Self::Cancelled(context.into())
            }

            pub fn failed(context: impl Into<String>) -> Self {
                Self::Failed(context.into())
            }

            pub fn kind(&self) -> ErrorKind {
                match self {
                    Self::Unsupported(_) => ErrorKind::Unsupported,
                    Self::Unavailable(_) => ErrorKind::Unavailable,
                    Self::Denied(_) => ErrorKind::Denied,
                    Self::Cancelled(_) => ErrorKind::Cancelled,
                    Self::Failed(_) => ErrorKind::Failed,
                }
            }

            pub fn message(&self) -> &str {
                match self {
                    Self::Unsupported(message)
                    | Self::Unavailable(message)
                    | Self::Denied(message)
                    | Self::Cancelled(message)
                    | Self::Failed(message) => message,
                }
            }

            pub fn is_cancelled(&self) -> bool {
                matches!(self, Self::Cancelled(_))
            }

            pub fn is_unavailable(&self) -> bool {
                matches!(self, Self::Unavailable(_))
            }
        }
    };
}

define_platform_error!(OverlayError, "overlay");
define_platform_error!(WindowError, "window");
define_platform_error!(HotkeyError, "hotkey");
define_platform_error!(ClipboardError, "clipboard");
define_platform_error!(TrayError, "tray");
define_platform_error!(HudError, "hud");
define_platform_error!(SetupError, "setup");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_variants_preserve_category_and_context() {
        let unsupported = OverlayError::unsupported("layer-shell not available");
        assert_eq!(unsupported.kind(), ErrorKind::Unsupported);
        assert_eq!(unsupported.message(), "layer-shell not available");
        assert!(!unsupported.is_cancelled());

        let unavailable = TrayError::unavailable("StatusNotifierWatcher not running");
        assert_eq!(unavailable.kind(), ErrorKind::Unavailable);
        assert!(unavailable.is_unavailable());

        let denied = SetupError::denied("restricted D-Bus interface rejected");
        assert_eq!(denied.kind(), ErrorKind::Denied);
        assert!(
            denied
                .to_string()
                .contains("restricted D-Bus interface rejected")
        );

        let cancelled = HotkeyError::cancelled("user closed portal dialog");
        assert_eq!(cancelled.kind(), ErrorKind::Cancelled);
        assert!(cancelled.is_cancelled());

        let failed = WindowError::failed("window handle timed out");
        assert_eq!(failed.kind(), ErrorKind::Failed);
        assert_eq!(failed.message(), "window handle timed out");
    }
}
