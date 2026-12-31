//! 进程启动窗口策略与旧有系统设置跳转入口。
//!
//! 覆盖层与普通窗口的呈现、焦点、拖动、光标和焦点归还均已迁至 `OverlayHost`、
//! `AppWindowHost` 与 `HudHost`（共享每线程 `SlintWindowRuntime`）。

use crate::platform::slint_host::{SlintWindowRuntime, runtime::to_legacy_window_error};

#[derive(Debug, thiserror::Error)]
pub enum WindowError {
    #[error("native window management is not implemented on this platform: {0}")]
    Unsupported(&'static str),
    #[error("failed to get native window handle: {0}")]
    Handle(String),
    #[error("native window operation failed: {0}")]
    Native(String),
}

pub fn prepare_app() -> Result<(), WindowError> {
    SlintWindowRuntime::current()
        .prepare_app()
        .map_err(to_legacy_window_error)
}

/// GUI / 常驻启动时释放仅属于当前进程的控制台窗口（Windows）；其他平台无操作。
pub fn detach_owned_console() {
    #[cfg(target_os = "windows")]
    super::windows::window::detach_owned_console();
}

#[cfg(target_os = "macos")]
pub fn open_screen_recording_settings() -> Result<(), WindowError> {
    super::macos::window::open_screen_recording_settings()
}

#[cfg(target_os = "windows")]
pub fn open_screen_recording_settings() -> Result<(), WindowError> {
    super::windows::window::open_screen_recording_settings()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn open_screen_recording_settings() -> Result<(), WindowError> {
    Err(WindowError::Unsupported("open_screen_recording_settings"))
}
