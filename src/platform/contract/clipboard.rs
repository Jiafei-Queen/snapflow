//! 剪贴板服务契约：服务生命周期覆盖常驻进程。

use super::error::ClipboardError;

pub trait ClipboardService {
    fn set_text(&mut self, text: String) -> Result<(), ClipboardError>;
}
