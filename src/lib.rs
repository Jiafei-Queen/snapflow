//! SnapFlow 核心库。
//!
//! 提供 OCR、本地翻译与模型管理；启用 `desktop` feature 时额外包含截屏、覆盖层与桌面控制台。

#[cfg(feature = "desktop")]
pub mod app;
#[cfg(feature = "desktop")]
pub mod capture;
pub mod config;
#[cfg(feature = "desktop")]
pub mod console;
#[cfg(feature = "desktop")]
pub mod hotkey;
pub mod image;
pub mod model;
pub mod ocr;
#[cfg(feature = "desktop")]
pub mod overlay;
#[cfg(feature = "desktop")]
pub mod pipeline;
#[cfg(feature = "desktop")]
pub mod platform;
pub mod runtime;
pub mod translate;
#[cfg(feature = "desktop")]
pub mod ui;
