//! 各平台的就绪检查与设置流程实现。

use crate::platform::contract::ReadinessService;
#[cfg(not(target_os = "linux"))]
use crate::platform::contract::{Readiness, SetupError, SetupRequirement};

#[cfg(target_os = "macos")]
struct MacosReadiness;

#[cfg(target_os = "macos")]
impl ReadinessService for MacosReadiness {
    fn screen_capture(&mut self) -> Readiness {
        if super::macos::preflight_screen_capture().is_granted() {
            Readiness::Ready
        } else {
            Readiness::NeedsSetup(SetupRequirement::ScreenRecordingPermission)
        }
    }

    fn hotkey(&mut self) -> Readiness {
        Readiness::Ready
    }

    fn requirements(&mut self) -> Vec<SetupRequirement> {
        match self.screen_capture() {
            Readiness::NeedsSetup(requirement) => vec![requirement],
            Readiness::Ready | Readiness::Unavailable(_) => Vec::new(),
        }
    }

    fn begin_setup(&mut self, requirement: SetupRequirement) -> Result<(), SetupError> {
        match requirement {
            SetupRequirement::ScreenRecordingPermission => {
                let _ = super::macos::request_screen_capture();
                Ok(())
            }
            other => Err(SetupError::unsupported(format!(
                "unsupported setup requirement on macOS: {other:?}"
            ))),
        }
    }

    fn open_settings(&mut self, requirement: SetupRequirement) -> Result<(), SetupError> {
        match requirement {
            SetupRequirement::ScreenRecordingPermission => {
                super::macos::window::open_screen_recording_settings()
                    .map_err(|error| SetupError::failed(error.to_string()))
            }
            other => Err(SetupError::unsupported(format!(
                "unsupported settings requirement on macOS: {other:?}"
            ))),
        }
    }
}

#[cfg(target_os = "windows")]
struct WindowsReadiness;

#[cfg(target_os = "windows")]
impl ReadinessService for WindowsReadiness {
    fn screen_capture(&mut self) -> Readiness {
        Readiness::Ready
    }

    fn hotkey(&mut self) -> Readiness {
        Readiness::Ready
    }

    fn requirements(&mut self) -> Vec<SetupRequirement> {
        Vec::new()
    }

    fn begin_setup(&mut self, _requirement: SetupRequirement) -> Result<(), SetupError> {
        Ok(())
    }

    fn open_settings(&mut self, _requirement: SetupRequirement) -> Result<(), SetupError> {
        super::windows::window::open_screen_recording_settings()
            .map_err(|error| SetupError::failed(error.to_string()))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
struct FallbackReadiness;

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
impl ReadinessService for FallbackReadiness {
    fn screen_capture(&mut self) -> Readiness {
        Readiness::Unavailable("screen capture backend is not implemented on this platform".into())
    }

    fn hotkey(&mut self) -> Readiness {
        Readiness::Unavailable("global hotkey service is not implemented on this platform".into())
    }

    fn requirements(&mut self) -> Vec<SetupRequirement> {
        Vec::new()
    }

    fn begin_setup(&mut self, _requirement: SetupRequirement) -> Result<(), SetupError> {
        Err(SetupError::unsupported(
            "platform setup is not implemented on this platform",
        ))
    }
}

pub fn create_readiness_service() -> Box<dyn ReadinessService> {
    #[cfg(target_os = "macos")]
    {
        Box::new(MacosReadiness)
    }
    #[cfg(target_os = "windows")]
    {
        Box::new(WindowsReadiness)
    }
    #[cfg(target_os = "linux")]
    {
        crate::platform::linux::readiness::create_readiness_service()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        Box::new(FallbackReadiness)
    }
}

#[cfg(all(test, not(target_os = "linux")))]
mod tests {
    use super::*;

    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    #[test]
    fn non_macos_windows_readiness_is_unavailable_not_macos_permission() {
        let mut service = create_readiness_service();
        assert!(matches!(
            service.screen_capture(),
            Readiness::Unavailable(_)
        ));
        assert!(service.requirements().is_empty());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_readiness_is_always_ready() {
        let mut service = create_readiness_service();
        assert!(service.screen_capture().is_ready());
        assert!(service.hotkey().is_ready());
        assert!(service.requirements().is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_readiness_hotkeys_are_ready() {
        let mut service = create_readiness_service();
        assert!(service.hotkey().is_ready());
    }
}
