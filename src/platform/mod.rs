//! 平台相关实现入口。

use crate::capture::{CaptureBackend, CaptureError, PermissionState};

pub mod geometry;
pub mod window;

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub fn preflight_screen_capture() -> PermissionState {
    macos::preflight_screen_capture()
}

#[cfg(not(target_os = "macos"))]
pub fn preflight_screen_capture() -> PermissionState {
    PermissionState::NotGranted
}

#[cfg(target_os = "macos")]
pub fn request_screen_capture() -> PermissionState {
    macos::request_screen_capture()
}

#[cfg(not(target_os = "macos"))]
pub fn request_screen_capture() -> PermissionState {
    PermissionState::NotGranted
}

#[cfg(target_os = "macos")]
pub fn create_capture_backend() -> Result<Box<dyn CaptureBackend>, CaptureError> {
    Ok(Box::new(macos::MacosCapture::new()))
}

#[cfg(not(target_os = "macos"))]
pub fn create_capture_backend() -> Result<Box<dyn CaptureBackend>, CaptureError> {
    Err(CaptureError::Unavailable("当前平台尚未实现截屏后端".into()))
}
