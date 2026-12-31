//! Slint 覆盖层与普通窗口的共享呈现运行时及通用宿主。

pub mod runtime;

pub use runtime::{FocusGuard, SlintWindowRuntime};
