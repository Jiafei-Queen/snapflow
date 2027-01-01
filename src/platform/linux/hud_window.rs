//! KDE Plasma Wayland 状态 HUD：Slint `StatusHud` 窗口 + KWin 仅定位自己的窗口。
//!
//! HUD 显示在目标输出底部居中，不激活自身窗口；隐藏时立即销毁窗口，避免进入后续截屏。

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::ComponentHandle;

use crate::app::status;
use crate::platform::contract::{
    APP_ID, HudError, HudHost, HudKind, HudRequest, WindowGeometry, WindowRole,
};
use crate::platform::linux::diag;
use crate::platform::linux::kwin::bridge::KWinBridge;
use crate::platform::linux::kwin::window::{
    HudPlacementRequest, build_active_window_script, build_place_hud_script,
    parse_active_window_reply,
};
use crate::platform::slint_host::SlintWindowRuntime;
use crate::ui::{StatusHud, StatusKind};

const HUD_SCRIPT_TIMEOUT: Duration = Duration::from_millis(1000);
const HUD_PLACEMENT_DELAY: Duration = Duration::from_millis(25);
const HUD_PLACEMENT_RETRY: Duration = Duration::from_millis(15);
const HUD_PLACEMENT_TIMEOUT: Duration = Duration::from_millis(800);

pub struct KdeHudHost {
    hud: Option<StatusHud>,
    placement_cancel: Option<Rc<Cell<bool>>>,
    active_token: Option<u64>,
    bridge: Option<KWinBridge>,
}

impl KdeHudHost {
    pub fn new() -> Self {
        Self {
            hud: None,
            placement_cancel: None,
            active_token: None,
            bridge: None,
        }
    }

    fn bridge(&mut self) -> Option<KWinBridge> {
        if self.bridge.is_none() {
            match KWinBridge::shared() {
                Ok(bridge) => self.bridge = Some(bridge),
                Err(error) => {
                    diag::log_error(
                        "hud",
                        &format!("cannot connect KWin bridge for HUD placement: {error}"),
                    );
                }
            }
        }
        self.bridge.clone()
    }

    fn clear_active(&mut self) {
        if let Some(cancel) = self.placement_cancel.take() {
            cancel.set(true);
        }
        if let Some(hud) = self.hud.take() {
            let _ = hud.hide();
        }
        self.active_token = None;
    }
}

impl Drop for KdeHudHost {
    fn drop(&mut self) {
        self.clear_active();
    }
}

impl HudHost for KdeHudHost {
    fn show(&mut self, request: HudRequest) -> Result<(), HudError> {
        self.clear_active();

        let geometry = request.display_bounds.unwrap_or_else(|| {
            WindowGeometry::new(
                crate::capture::LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
                1.0,
            )
        });
        let kind = to_status_kind(request.kind);
        let layout = status::layout(kind, &request.message);
        let (x, y) = status::bottom_center(geometry.bounds, layout.width, layout.height);
        let hud_geometry = WindowGeometry::new(
            crate::capture::LogicalRect::new(
                x,
                y,
                f64::from(layout.width),
                f64::from(layout.height),
            ),
            geometry.scale,
        );

        let bridge = self.bridge();
        let previous_window_id = bridge.as_ref().and_then(|bridge| {
            let script = build_active_window_script(std::process::id());
            match bridge.run_script(script, HUD_SCRIPT_TIMEOUT) {
                Ok(value) => parse_active_window_reply(&value),
                Err(error) => {
                    diag::log_error(
                        "hud",
                        &format!("cannot query previous active window before HUD: {error}"),
                    );
                    None
                }
            }
        });

        let hud = StatusHud::new().map_err(|error| HudError::failed(error.to_string()))?;
        hud.set_kind(kind);
        hud.set_message(layout.text.into());
        hud.set_hud_width(layout.width);
        hud.set_hud_height(layout.height);
        SlintWindowRuntime::current().set_window_geometry(hud.window(), hud_geometry);
        if let Err(error) = hud.show() {
            let _ = hud.hide();
            return Err(HudError::failed(error.to_string()));
        }

        self.hud = Some(hud);
        self.active_token = Some(request.token);
        SlintWindowRuntime::current().restore_previous_app();

        if let Some(bridge) = bridge {
            let cancel = Rc::new(Cell::new(false));
            self.placement_cancel = Some(cancel.clone());
            let placement = HudPlacementRequest {
                pid: std::process::id(),
                app_id: APP_ID.into(),
                title: WindowRole::Hud.title().into(),
                geometry: hud_geometry.bounds,
                previous_window_id,
            };
            schedule_hud_placement(
                bridge,
                placement,
                cancel,
                Instant::now() + HUD_PLACEMENT_TIMEOUT,
                HUD_PLACEMENT_DELAY,
            );
        }
        Ok(())
    }

    fn dismiss(&mut self, token: u64) {
        if self.active_token == Some(token) {
            self.clear_active();
        }
    }
}

fn schedule_hud_placement(
    bridge: KWinBridge,
    request: HudPlacementRequest,
    cancel: Rc<Cell<bool>>,
    deadline: Instant,
    delay: Duration,
) {
    slint::Timer::single_shot(delay, move || {
        if cancel.get() {
            return;
        }
        let script = build_place_hud_script(&request);
        match bridge.run_script(script, HUD_SCRIPT_TIMEOUT) {
            Ok(value) => {
                let found = value
                    .get("found")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let ok = value
                    .get("ok")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                if found && ok {
                    diag::log_info("hud", "placed KDE status HUD");
                    return;
                }
                if found && !ok {
                    let error = value
                        .get("error")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("KWin failed to place status HUD");
                    diag::log_error("hud", error);
                    return;
                }
            }
            Err(error) => {
                diag::log_error("hud", &format!("KWin HUD placement failed: {error}"));
            }
        }
        if Instant::now() >= deadline {
            diag::log_error("hud", "KWin did not find the SnapFlow Status window");
            return;
        }
        schedule_hud_placement(bridge, request, cancel, deadline, HUD_PLACEMENT_RETRY);
    });
}

fn to_status_kind(kind: HudKind) -> StatusKind {
    match kind {
        HudKind::Success => StatusKind::Success,
        HudKind::Empty => StatusKind::Empty,
        HudKind::Error => StatusKind::Error,
    }
}
