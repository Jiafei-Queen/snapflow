//! 系统托盘服务契约。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    OpenConsole,
    CaptureClipboard,
    CaptureTranslate,
    TogglePause,
    Quit,
}

pub trait TrayService {
    fn set_paused(&mut self, paused: bool);
    fn set_tooltip(&mut self, text: &str);
}
