//! Windows 平台实现：GDI 采集、原生窗口行为与系统托盘。

mod capture;
mod coords;
pub mod tray;
pub mod window;

pub use capture::WindowsCapture;
