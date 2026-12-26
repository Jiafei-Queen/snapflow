//! 覆盖窗口的原生行为接口。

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
    #[allow(dead_code)]
    #[cfg(target_os = "macos")]
    inner: super::macos::window::FocusObserver,
}

#[cfg(target_os = "macos")]
pub fn prepare_app() -> Result<(), WindowError> {
    super::macos::window::prepare_app()
}

#[cfg(not(target_os = "macos"))]
pub fn prepare_app() -> Result<(), WindowError> {
    Err(WindowError::Unsupported("prepare_app"))
}

#[cfg(target_os = "macos")]
pub fn queue_overlay_presentation(
    bounds: crate::capture::LogicalRect,
    on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    super::macos::window::queue_overlay_presentation(bounds, on_presented)
}

#[cfg(not(target_os = "macos"))]
pub fn queue_overlay_presentation(
    _bounds: crate::capture::LogicalRect,
    _on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    Err(WindowError::Unsupported("queue_overlay_presentation"))
}

#[cfg(target_os = "macos")]
pub fn queue_dialog_presentation(on_presented: impl FnOnce() + 'static) -> Result<(), WindowError> {
    super::macos::window::queue_dialog_presentation(on_presented)
}

#[cfg(not(target_os = "macos"))]
pub fn queue_dialog_presentation(
    _on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    Err(WindowError::Unsupported("queue_dialog_presentation"))
}

#[cfg(target_os = "macos")]
pub fn queue_console_presentation(
    on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    super::macos::window::queue_console_presentation(on_presented)
}

#[cfg(not(target_os = "macos"))]
pub fn queue_console_presentation(
    _on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn queue_hud_presentation() -> Result<(), WindowError> {
    super::macos::window::queue_hud_presentation()
}

#[cfg(not(target_os = "macos"))]
pub fn queue_hud_presentation() -> Result<(), WindowError> {
    Err(WindowError::Unsupported("queue_hud_presentation"))
}

#[cfg(target_os = "macos")]
pub fn cancel_queued_presentation() {
    super::macos::window::cancel_queued_presentation()
}

#[cfg(not(target_os = "macos"))]
pub fn cancel_queued_presentation() {}

#[cfg(target_os = "macos")]
pub fn focus_window(window: &slint::Window) -> Result<(), WindowError> {
    super::macos::window::focus_window(window)
}

#[cfg(not(target_os = "macos"))]
pub fn focus_window(_window: &slint::Window) -> Result<(), WindowError> {
    Err(WindowError::Unsupported("focus_window"))
}

#[cfg(target_os = "macos")]
pub fn begin_window_drag(window: &slint::Window) -> Result<(), WindowError> {
    super::macos::window::begin_window_drag(window)
}

#[cfg(not(target_os = "macos"))]
pub fn begin_window_drag(_window: &slint::Window) -> Result<(), WindowError> {
    Err(WindowError::Unsupported("begin_window_drag"))
}

#[cfg(target_os = "macos")]
pub fn initial_cursor_position(bounds: crate::capture::LogicalRect) -> Option<(f32, f32)> {
    super::macos::window::initial_cursor_position(bounds)
}

#[cfg(not(target_os = "macos"))]
pub fn initial_cursor_position(_bounds: crate::capture::LogicalRect) -> Option<(f32, f32)> {
    None
}

#[cfg(target_os = "macos")]
pub fn restore_cursor() {
    super::macos::window::restore_cursor()
}

#[cfg(not(target_os = "macos"))]
pub fn restore_cursor() {}

#[cfg(target_os = "macos")]
pub fn observe_focus_loss(
    window: &slint::Window,
    callback: impl Fn() + 'static,
) -> Result<FocusObserver, WindowError> {
    Ok(FocusObserver {
        inner: super::macos::window::observe_focus_loss(window, callback)?,
    })
}

#[cfg(not(target_os = "macos"))]
pub fn observe_focus_loss(
    _window: &slint::Window,
    _callback: impl Fn() + 'static,
) -> Result<FocusObserver, WindowError> {
    Err(WindowError::Unsupported("observe_focus_loss"))
}

#[cfg(target_os = "macos")]
pub fn restore_previous_app() {
    super::macos::window::restore_previous_app();
}

#[cfg(not(target_os = "macos"))]
pub fn restore_previous_app() {}

#[cfg(target_os = "macos")]
pub fn open_screen_recording_settings() -> Result<(), WindowError> {
    super::macos::window::open_screen_recording_settings()
}

#[cfg(not(target_os = "macos"))]
pub fn open_screen_recording_settings() -> Result<(), WindowError> {
    Err(WindowError::Unsupported("open_screen_recording_settings"))
}
