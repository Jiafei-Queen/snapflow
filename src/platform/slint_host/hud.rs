//! 基于 Slint `StatusHud` 的 HUD 宿主（macOS / Windows）。

use slint::ComponentHandle;

use crate::app::status;
use crate::capture::LogicalRect;
use crate::platform::contract::{
    HudError, HudHost, HudKind, HudRequest, PresentationKind, WindowError, WindowGeometry,
};
use crate::ui::{StatusHud, StatusKind};

use super::runtime::SlintWindowRuntime;

pub struct SlintHudHost {
    hud: StatusHud,
    runtime: SlintWindowRuntime,
    active_token: Option<u64>,
}

impl SlintHudHost {
    pub fn new() -> Result<Self, HudError> {
        let hud = StatusHud::new().map_err(|error| HudError::failed(error.to_string()))?;
        Ok(Self {
            hud,
            runtime: SlintWindowRuntime::current(),
            active_token: None,
        })
    }
}

impl Drop for SlintHudHost {
    fn drop(&mut self) {
        if self.active_token.take().is_some() {
            let _ = self.hud.hide();
        }
    }
}

impl HudHost for SlintHudHost {
    fn show(&mut self, request: HudRequest) -> Result<(), HudError> {
        if self.active_token.is_some() {
            let _ = self.hud.hide();
            self.active_token = None;
        }
        let geometry = request
            .display_bounds
            .unwrap_or_else(|| WindowGeometry::new(LogicalRect::new(0.0, 0.0, 1440.0, 900.0), 1.0));
        let kind = to_status_kind(request.kind);
        let layout = status::layout(kind, &request.message);
        let (x, y) = status::bottom_center(geometry.bounds, layout.width, layout.height);

        self.hud.set_kind(kind);
        self.hud.set_message(layout.text.into());
        self.hud.set_hud_width(layout.width);
        self.hud.set_hud_height(layout.height);

        let hud_geometry = WindowGeometry::new(
            LogicalRect::new(x, y, f64::from(layout.width), f64::from(layout.height)),
            geometry.scale,
        );
        self.runtime
            .queue_presentation(
                self.hud.window(),
                PresentationKind::Hud,
                Some(hud_geometry),
                |_| {},
            )
            .map_err(window_to_hud_error)?;

        if let Err(error) = self.hud.show() {
            self.runtime.cancel_queued_presentation();
            return Err(HudError::failed(error.to_string()));
        }

        self.runtime.restore_previous_app();
        self.active_token = Some(request.token);
        Ok(())
    }

    fn dismiss(&mut self, token: u64) {
        if self.active_token == Some(token) {
            let _ = self.hud.hide();
            self.active_token = None;
        }
    }
}

fn to_status_kind(kind: HudKind) -> StatusKind {
    match kind {
        HudKind::Success => StatusKind::Success,
        HudKind::Empty => StatusKind::Empty,
        HudKind::Error => StatusKind::Error,
    }
}

fn window_to_hud_error(error: WindowError) -> HudError {
    match error {
        WindowError::Unsupported(message) => HudError::Unsupported(message),
        WindowError::Unavailable(message) => HudError::Unavailable(message),
        WindowError::Denied(message) => HudError::Denied(message),
        WindowError::Cancelled(message) => HudError::Cancelled(message),
        WindowError::Failed(message) => HudError::Failed(message),
    }
}
