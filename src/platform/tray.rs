//! 菜单栏/托盘图标：提供控制台入口、快捷动作、暂停热键与退出。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    OpenConsole,
    CaptureClipboard,
    CaptureTranslate,
    TogglePause,
    Quit,
}

#[derive(Debug, thiserror::Error)]
pub enum TrayError {
    #[error("system tray is not implemented on this platform")]
    Unsupported,
    #[error("failed to create system tray item: {0}")]
    Native(String),
}

pub struct TrayIcon {
    #[cfg(target_os = "macos")]
    inner: super::macos::tray::MacosTray,
    #[cfg(target_os = "windows")]
    inner: super::windows::tray::WindowsTray,
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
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
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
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
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let _ = paused;
    }

    pub fn set_tooltip(&self, text: &str) {
        #[cfg(target_os = "macos")]
        self.inner.set_tooltip(text);
        #[cfg(target_os = "windows")]
        self.inner.set_tooltip(text);
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let _ = text;
    }
}
