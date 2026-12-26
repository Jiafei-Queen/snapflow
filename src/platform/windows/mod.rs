//! Windows 平台实现：GDI 采集与原生窗口行为。

mod capture;
mod coords;
pub mod window;

pub use capture::WindowsCapture;
