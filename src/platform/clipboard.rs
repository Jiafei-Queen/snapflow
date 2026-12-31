//! 系统剪贴板服务实现（macOS / Windows 及默认平台）。
//!
//! 服务实例由 `App` 持有并覆盖整个常驻进程生命周期，避免写完即释放剪贴板属主。

use crate::platform::contract::{ClipboardError, ClipboardService};

pub struct SystemClipboardService {
    clipboard: Option<arboard::Clipboard>,
}

impl SystemClipboardService {
    pub fn new() -> Self {
        Self { clipboard: None }
    }

    fn ensure_clipboard(&mut self) -> Result<&mut arboard::Clipboard, ClipboardError> {
        if self.clipboard.is_none() {
            let clipboard = arboard::Clipboard::new()
                .map_err(|error| ClipboardError::unavailable(error.to_string()))?;
            self.clipboard = Some(clipboard);
        }
        Ok(self
            .clipboard
            .as_mut()
            .expect("clipboard was just initialized"))
    }
}

impl Default for SystemClipboardService {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardService for SystemClipboardService {
    fn set_text(&mut self, text: String) -> Result<(), ClipboardError> {
        let first_attempt = self
            .ensure_clipboard()?
            .set_text(text.clone())
            .map_err(|error| error.to_string());
        if first_attempt.is_ok() {
            return Ok(());
        }
        // 某些平台上剪贴板句柄可能在系统会话变化后失效，重置后重试一次。
        self.clipboard = None;
        self.ensure_clipboard()?
            .set_text(text)
            .map_err(|error| ClipboardError::failed(error.to_string()))
    }
}
