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
    #[allow(dead_code)]
    #[cfg(target_os = "windows")]
    inner: super::windows::window::FocusObserver,
}

/// 按目标显示器的逻辑坐标与缩放设置窗口几何。
///
/// Windows 使用物理像素定位窗口，避免 winit 按窗口当前（可能是另一块屏幕的）
/// 缩放因子换算跨 DPI 显示器坐标；其他平台保持逻辑坐标语义。
pub fn set_window_geometry(
    window: &slint::Window,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f32,
) {
    #[cfg(target_os = "windows")]
    {
        let scale = f64::from(scale.max(0.5));
        window.set_size(slint::PhysicalSize::new(
            (width * scale).round().max(1.0) as u32,
            (height * scale).round().max(1.0) as u32,
        ));
        window.set_position(slint::PhysicalPosition::new(
            (x * scale).round() as i32,
            (y * scale).round() as i32,
        ));
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = scale;
        window.set_size(slint::LogicalSize::new(width as f32, height as f32));
        window.set_position(slint::LogicalPosition::new(x as f32, y as f32));
    }
}

#[cfg(target_os = "macos")]
pub fn prepare_app() -> Result<(), WindowError> {
    super::macos::window::prepare_app()
}

#[cfg(target_os = "windows")]
pub fn prepare_app() -> Result<(), WindowError> {
    super::windows::window::prepare_app()
}

/// GUI / 常驻启动时释放仅属于当前进程的控制台窗口（Windows）；其他平台无操作。
pub fn detach_owned_console() {
    #[cfg(target_os = "windows")]
    super::windows::window::detach_owned_console();
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn prepare_app() -> Result<(), WindowError> {
    Err(WindowError::Unsupported("prepare_app"))
}

#[cfg(target_os = "macos")]
pub fn queue_overlay_presentation(
    window: &slint::Window,
    bounds: crate::capture::LogicalRect,
    scale: f32,
    on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    super::macos::window::queue_overlay_presentation(window, bounds, scale, on_presented)
}

#[cfg(target_os = "windows")]
pub fn queue_overlay_presentation(
    window: &slint::Window,
    bounds: crate::capture::LogicalRect,
    scale: f32,
    on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    super::windows::window::queue_overlay_presentation(window, bounds, scale, on_presented)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn queue_overlay_presentation(
    _window: &slint::Window,
    _bounds: crate::capture::LogicalRect,
    _scale: f32,
    _on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    Err(WindowError::Unsupported("queue_overlay_presentation"))
}

#[cfg(target_os = "macos")]
pub fn queue_dialog_presentation(
    window: &slint::Window,
    on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    super::macos::window::queue_dialog_presentation(window, on_presented)
}

#[cfg(target_os = "windows")]
pub fn queue_dialog_presentation(
    window: &slint::Window,
    on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    super::windows::window::queue_dialog_presentation(window, on_presented)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn queue_dialog_presentation(
    _window: &slint::Window,
    _on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    Err(WindowError::Unsupported("queue_dialog_presentation"))
}

#[cfg(target_os = "macos")]
pub fn queue_console_presentation(
    window: &slint::Window,
    on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    super::macos::window::queue_console_presentation(window, on_presented)
}

#[cfg(target_os = "windows")]
pub fn queue_console_presentation(
    window: &slint::Window,
    on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    super::windows::window::queue_console_presentation(window, on_presented)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn queue_console_presentation(
    _window: &slint::Window,
    _on_presented: impl FnOnce() + 'static,
) -> Result<(), WindowError> {
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn queue_hud_presentation(window: &slint::Window) -> Result<(), WindowError> {
    super::macos::window::queue_hud_presentation(window)
}

#[cfg(target_os = "windows")]
pub fn queue_hud_presentation(window: &slint::Window) -> Result<(), WindowError> {
    super::windows::window::queue_hud_presentation(window)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn queue_hud_presentation(_window: &slint::Window) -> Result<(), WindowError> {
    Err(WindowError::Unsupported("queue_hud_presentation"))
}

#[cfg(target_os = "macos")]
pub fn cancel_queued_presentation() {
    super::macos::window::cancel_queued_presentation()
}

#[cfg(target_os = "windows")]
pub fn cancel_queued_presentation() {
    super::windows::window::cancel_queued_presentation()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn cancel_queued_presentation() {}

#[cfg(target_os = "macos")]
pub fn focus_window(window: &slint::Window) -> Result<(), WindowError> {
    super::macos::window::focus_window(window)
}

#[cfg(target_os = "windows")]
pub fn focus_window(window: &slint::Window) -> Result<(), WindowError> {
    super::windows::window::focus_window(window)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn focus_window(_window: &slint::Window) -> Result<(), WindowError> {
    Err(WindowError::Unsupported("focus_window"))
}

#[cfg(target_os = "macos")]
pub fn begin_window_drag(window: &slint::Window) -> Result<(), WindowError> {
    super::macos::window::begin_window_drag(window)
}

#[cfg(target_os = "windows")]
pub fn begin_window_drag(window: &slint::Window) -> Result<(), WindowError> {
    super::windows::window::begin_window_drag(window)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn begin_window_drag(_window: &slint::Window) -> Result<(), WindowError> {
    Err(WindowError::Unsupported("begin_window_drag"))
}

#[cfg(target_os = "macos")]
pub fn initial_cursor_position(
    bounds: crate::capture::LogicalRect,
    scale: f32,
) -> Option<(f32, f32)> {
    super::macos::window::initial_cursor_position(bounds, scale)
}

#[cfg(target_os = "windows")]
pub fn initial_cursor_position(
    bounds: crate::capture::LogicalRect,
    scale: f32,
) -> Option<(f32, f32)> {
    super::windows::window::initial_cursor_position(bounds, scale)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn initial_cursor_position(
    _bounds: crate::capture::LogicalRect,
    _scale: f32,
) -> Option<(f32, f32)> {
    None
}

#[cfg(target_os = "macos")]
pub fn restore_cursor() {
    super::macos::window::restore_cursor()
}

#[cfg(target_os = "windows")]
pub fn restore_cursor() {
    super::windows::window::restore_cursor()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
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

#[cfg(target_os = "windows")]
pub fn observe_focus_loss(
    window: &slint::Window,
    callback: impl Fn() + 'static,
) -> Result<FocusObserver, WindowError> {
    Ok(FocusObserver {
        inner: super::windows::window::observe_focus_loss(window, callback)?,
    })
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn observe_focus_loss(
    _window: &slint::Window,
    _callback: impl Fn() + 'static,
) -> Result<FocusObserver, WindowError> {
    Err(WindowError::Unsupported("observe_focus_loss"))
}

#[cfg(target_os = "macos")]
pub fn restore_previous_app() {
    super::macos::window::restore_previous_app()
}

#[cfg(target_os = "windows")]
pub fn restore_previous_app() {
    super::windows::window::restore_previous_app()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn restore_previous_app() {}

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
