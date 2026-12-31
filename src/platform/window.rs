//! 覆盖窗口与普通窗口的原生行为兼容入口。
//!
//! 内部统一委托给每线程共享的 `SlintWindowRuntime`，保证阶段 1A 过渡期间
//! `OverlayHost` 与既有普通窗口调用共用同一份待呈现队列和前台应用状态。

use crate::capture::LogicalRect;
use crate::platform::contract::{PresentationKind, WindowGeometry};
use crate::platform::slint_host::{
    FocusGuard, SlintWindowRuntime, runtime::to_legacy_window_error,
};

#[derive(Debug, thiserror::Error)]
pub enum WindowError {
    #[error("native window management is not implemented on this platform: {0}")]
    Unsupported(&'static str),
    #[error("failed to get native window handle: {0}")]
    Handle(String),
    #[error("native window operation failed: {0}")]
    Native(String),
}

pub struct FocusObserver {
    _guard: FocusGuard,
}

/// 按目标显示器的逻辑坐标与缩放设置窗口几何。
pub fn set_window_geometry(
    window: &slint::Window,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f32,
) {
    SlintWindowRuntime::current().set_window_geometry(
        window,
        WindowGeometry::new(LogicalRect::new(x, y, width, height), scale),
    );
}

pub fn prepare_app() -> Result<(), WindowError> {
    SlintWindowRuntime::current()
        .prepare_app()
        .map_err(to_legacy_window_error)
}

/// GUI / 常驻启动时释放仅属于当前进程的控制台窗口（Windows）；其他平台无操作。
pub fn detach_owned_console() {
    #[cfg(target_os = "windows")]
    super::windows::window::detach_owned_console();
}

pub fn queue_overlay_presentation(
    window: &slint::Window,
    bounds: LogicalRect,
    scale: f32,
    on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    SlintWindowRuntime::current()
        .queue_overlay_presentation(window, bounds, scale, move |_| on_presented())
        .map_err(to_legacy_window_error)
}

pub fn queue_dialog_presentation(
    window: &slint::Window,
    on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    SlintWindowRuntime::current()
        .queue_presentation(window, PresentationKind::Dialog, None, move |_| {
            on_presented()
        })
        .map_err(to_legacy_window_error)
}

pub fn queue_console_presentation(
    window: &slint::Window,
    on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    SlintWindowRuntime::current()
        .queue_presentation(window, PresentationKind::Console, None, move |_| {
            on_presented()
        })
        .map_err(to_legacy_window_error)
}

pub fn queue_hud_presentation(window: &slint::Window) -> Result<(), WindowError> {
    SlintWindowRuntime::current()
        .queue_presentation(window, PresentationKind::Hud, None, |_| {})
        .map_err(to_legacy_window_error)
}

pub fn cancel_queued_presentation() {
    SlintWindowRuntime::current().cancel_queued_presentation();
}

pub fn focus_window(window: &slint::Window) -> Result<(), WindowError> {
    SlintWindowRuntime::current()
        .focus_window(window)
        .map_err(to_legacy_window_error)
}

pub fn begin_window_drag(window: &slint::Window) -> Result<(), WindowError> {
    SlintWindowRuntime::current()
        .begin_window_drag(window)
        .map_err(to_legacy_window_error)
}

pub fn initial_cursor_position(bounds: LogicalRect, scale: f32) -> Option<(f32, f32)> {
    SlintWindowRuntime::current().initial_cursor_position(bounds, scale)
}

pub fn restore_cursor() {
    SlintWindowRuntime::current().restore_cursor();
}

pub fn observe_focus_loss(
    window: &slint::Window,
    callback: impl Fn() + 'static,
) -> Result<FocusObserver, WindowError> {
    let guard = SlintWindowRuntime::current()
        .observe_focus_loss(window, callback)
        .map_err(to_legacy_window_error)?;
    Ok(FocusObserver { _guard: guard })
}

pub fn restore_previous_app() {
    SlintWindowRuntime::current().restore_previous_app();
}

#[cfg(target_os = "macos")]
pub fn open_screen_recording_settings() -> Result<(), WindowError> {
    super::macos::window::open_screen_recording_settings()
}

#[cfg(target_os = "windows")]
pub fn open_screen_recording_settings() -> Result<(), WindowError> {
    super::windows::window::open_screen_recording_settings()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn open_screen_recording_settings() -> Result<(), WindowError> {
    Err(WindowError::Unsupported("open_screen_recording_settings"))
}
