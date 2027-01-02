//! 平台相关实现入口。

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use crate::capture::{CaptureBackend, CaptureError, PermissionState};
use crate::hotkey::HotkeyBindings;
use crate::platform::contract::{
    AppWindowHost, ClipboardService, HotkeyError, HotkeyEventSink, HotkeyService, HudError,
    HudHost, OverlayError, OverlayEventSink, OverlayHost, ReadinessService, TrayAction, TrayError,
    TrayService,
};

pub mod autostart;
pub mod clipboard;
pub mod contract;
pub mod fatal_alert;
pub mod geometry;
pub mod hotkey_capture;
pub mod hotkeys;
pub mod instance;
pub mod readiness;
pub mod slint_host;
pub mod startup_log;
pub mod tray;
pub mod window;

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(target_os = "macos")]
pub fn preflight_screen_capture() -> PermissionState {
    macos::preflight_screen_capture()
}

#[cfg(target_os = "windows")]
pub fn preflight_screen_capture() -> PermissionState {
    PermissionState::Granted
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn preflight_screen_capture() -> PermissionState {
    PermissionState::NotGranted
}

#[cfg(target_os = "macos")]
pub fn request_screen_capture() -> PermissionState {
    macos::request_screen_capture()
}

#[cfg(target_os = "windows")]
pub fn request_screen_capture() -> PermissionState {
    PermissionState::Granted
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn request_screen_capture() -> PermissionState {
    PermissionState::NotGranted
}

#[cfg(target_os = "macos")]
pub fn create_capture_backend() -> Result<Box<dyn CaptureBackend>, CaptureError> {
    Ok(Box::new(macos::MacosCapture::new()))
}

#[cfg(target_os = "windows")]
pub fn create_capture_backend() -> Result<Box<dyn CaptureBackend>, CaptureError> {
    Ok(Box::new(windows::WindowsCapture::new()))
}

#[cfg(target_os = "linux")]
pub fn create_capture_backend() -> Result<Box<dyn CaptureBackend>, CaptureError> {
    linux::create_capture_backend()
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub fn create_capture_backend() -> Result<Box<dyn CaptureBackend>, CaptureError> {
    Err(CaptureError::Unavailable(
        "capture backend is not implemented on this platform".into(),
    ))
}

pub fn create_overlay_host(sink: OverlayEventSink) -> Result<Box<dyn OverlayHost>, OverlayError> {
    #[cfg(target_os = "linux")]
    {
        use crate::platform::linux::session::{DesktopEnvironment, LinuxSession};
        let session = LinuxSession::detect();
        if session.is_wayland() && session.desktop == DesktopEnvironment::Kde {
            return crate::platform::linux::overlay::create_overlay_host(sink);
        }
    }
    Ok(Box::new(slint_host::SlintOverlayHost::new(sink)?))
}

pub fn create_app_window_host() -> Box<dyn AppWindowHost> {
    Box::new(slint_host::SlintAppWindowHost::new())
}

pub fn create_hud_host() -> Result<Box<dyn HudHost>, HudError> {
    #[cfg(target_os = "linux")]
    {
        use crate::platform::linux::session::{DesktopEnvironment, LinuxSession};
        let session = LinuxSession::detect();
        if session.is_wayland() && session.desktop == DesktopEnvironment::Kde {
            return Ok(Box::new(linux::hud_window::KdeHudHost::new()));
        }
        Ok(Box::new(linux::hud::LinuxNotificationHudHost::new()?))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(Box::new(slint_host::SlintHudHost::new()?))
    }
}

pub fn create_readiness_service() -> Box<dyn ReadinessService> {
    readiness::create_readiness_service()
}

pub fn create_hotkey_service(
    sink: HotkeyEventSink,
    bindings: &HotkeyBindings,
) -> Result<Box<dyn HotkeyService>, HotkeyError> {
    #[cfg(target_os = "linux")]
    {
        linux::hotkeys::create_hotkey_service(sink, bindings)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(Box::new(hotkeys::ManagedHotkeyService::new(
            sink, bindings,
        )?))
    }
}

pub fn create_clipboard_service() -> Box<dyn ClipboardService> {
    create_clipboard_service_for_mode(true)
}

pub fn create_clipboard_service_for_mode(resident: bool) -> Box<dyn ClipboardService> {
    #[cfg(target_os = "linux")]
    {
        if resident {
            Box::new(linux::clipboard::LinuxClipboardService::new_resident())
        } else {
            Box::new(linux::clipboard::LinuxClipboardService::new_oneshot())
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = resident;
        Box::new(clipboard::SystemClipboardService::new())
    }
}

pub fn create_tray_service(
    on_action: impl Fn(TrayAction) + Send + 'static,
) -> Result<Box<dyn TrayService>, TrayError> {
    tray::TrayIcon::install(on_action)
        .map(|icon| Box::new(icon) as Box<dyn TrayService>)
        .map_err(Into::into)
}

/// 在系统文件管理器中打开目录或文件。
pub fn open_path(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(target_os = "windows")]
    let program = "explorer";
    #[cfg(all(unix, not(target_os = "macos")))]
    let program = "xdg-open";

    let status = Command::new(program)
        .arg(path)
        .status()
        .map_err(|error| format!("{error}"))?;
    if status.success() {
        Ok(())
    } else {
        let code: OsString = status
            .code()
            .map_or_else(|| "signal".into(), |c| c.to_string().into());
        Err(format!("{program} exited with {}", code.to_string_lossy()))
    }
}
