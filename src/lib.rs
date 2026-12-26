//! SnapFlow 核心库。
//!
//! 目前提供 OCR 子系统、模型目录管理、macOS 截屏后端与框选覆盖层。

pub mod app;
pub mod capture;
pub mod config;
pub mod console;
pub mod hotkey;
pub mod image;
pub mod model;
pub mod ocr;
pub mod output;
pub mod overlay;
pub mod pipeline;
pub mod platform;
pub mod runtime;
pub mod translate;
pub mod ui;
