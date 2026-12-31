//! 菜单栏/托盘图标：提供控制台入口、快捷动作、暂停热键与退出。

pub use crate::platform::contract::{TrayAction, TrayService};

use crate::platform::contract::TrayError as ContractTrayError;

#[derive(Debug, thiserror::Error)]
pub enum TrayError {
    #[error("system tray is not implemented on this platform")]
    Unsupported,
    #[error("system tray is unavailable: {0}")]
    Unavailable(String),
    #[error("failed to create system tray item: {0}")]
    Native(String),
}

impl From<TrayError> for ContractTrayError {
    fn from(error: TrayError) -> Self {
        match error {
            TrayError::Unsupported => {
                ContractTrayError::unsupported("system tray is not implemented on this platform")
            }
            TrayError::Unavailable(message) => ContractTrayError::unavailable(message),
            TrayError::Native(message) => ContractTrayError::failed(message),
        }
    }
}

pub struct TrayIcon {
    #[cfg(target_os = "macos")]
    inner: super::macos::tray::MacosTray,
    #[cfg(target_os = "windows")]
    inner: super::windows::tray::WindowsTray,
    #[cfg(target_os = "linux")]
    inner: super::linux::tray::LinuxSniTray,
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    _private: (),
}

impl TrayIcon {
    pub fn install(on_action: impl Fn(TrayAction) + Send + 'static) -> Result<Self, TrayError> {
        #[cfg(target_os = "macos")]
        {
            super::macos::tray::MacosTray::install(on_action).map(|inner| Self { inner })
        }
        #[cfg(target_os = "windows")]
        {
            super::windows::tray::WindowsTray::install(on_action).map(|inner| Self { inner })
        }
        #[cfg(target_os = "linux")]
        {
            super::linux::tray::LinuxSniTray::install(on_action).map(|inner| Self { inner })
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = on_action;
            Err(TrayError::Unsupported)
        }
    }

    pub fn set_paused(&self, paused: bool) {
        #[cfg(target_os = "macos")]
        self.inner.set_paused(paused);
        #[cfg(target_os = "windows")]
        self.inner.set_paused(paused);
        #[cfg(target_os = "linux")]
        self.inner.set_paused(paused);
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        let _ = paused;
    }

    pub fn set_tooltip(&self, text: &str) {
        #[cfg(target_os = "macos")]
        self.inner.set_tooltip(text);
        #[cfg(target_os = "windows")]
        self.inner.set_tooltip(text);
        #[cfg(target_os = "linux")]
        self.inner.set_tooltip(text);
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        let _ = text;
    }
}

impl TrayService for TrayIcon {
    fn set_paused(&mut self, paused: bool) {
        TrayIcon::set_paused(self, paused);
    }

    fn set_tooltip(&mut self, text: &str) {
        TrayIcon::set_tooltip(self, text);
    }
}
