//! 平台无关的接口契约：类型、trait 与错误模型。

pub mod capture_target;
pub mod clipboard;
pub mod error;
pub mod hotkey;
pub mod hud;
pub mod overlay;
pub mod readiness;
pub mod tray;
pub mod window;

pub use capture_target::{CaptureCapabilities, CaptureTarget};
pub use clipboard::ClipboardService;
pub use error::{
    ClipboardError, ErrorKind, HotkeyError, HudError, OverlayError, SetupError, TrayError,
    WindowError,
};
pub use hotkey::{
    CapturedHotkey, ExternalHotkeyGuide, HotkeyCaptureGuard, HotkeyDisplayBindings, HotkeyEvent,
    HotkeyEventSink, HotkeyMode, HotkeyService,
};
pub use hud::{HudHost, HudKind, HudRequest, UnavailableHudHost};
pub use overlay::{
    DismissFocus, OverlayEvent, OverlayEventSink, OverlayHost, OverlayPixelFormat, OverlayPixels,
    OverlayRequest, PointerPhase, RgbaDisplayFrame, UnavailableOverlayHost,
};
pub use readiness::{ExtensionState, Readiness, ReadinessService, SetupRequirement};
pub use tray::{TrayAction, TrayService};
pub use window::{
    APP_ID, AppWindowHost, DisplaySnapshot, PresentationKind, WindowGeometry, WindowRole,
};
