//! macOS 截屏实现：CoreGraphics 枚举显示器，ScreenCaptureKit 按需取冻结帧。

mod capture;
mod permission;
mod pixels;
pub mod tray;
pub mod window;

pub use capture::MacosCapture;
pub use permission::{preflight_screen_capture, request_screen_capture};
