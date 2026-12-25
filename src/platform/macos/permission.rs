//! 屏幕录制权限预检与显式申请。
//!
//! 预检不会弹窗；只有 UI 或命令行显式调用 `request_screen_capture` 才会触发系统授权。

use objc2_core_graphics::{CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};

use crate::capture::PermissionState;

pub fn preflight_screen_capture() -> PermissionState {
    if CGPreflightScreenCaptureAccess() {
        PermissionState::Granted
    } else {
        PermissionState::NotGranted
    }
}

pub fn request_screen_capture() -> PermissionState {
    if CGRequestScreenCaptureAccess() {
        PermissionState::Granted
    } else {
        PermissionState::NotGranted
    }
}
