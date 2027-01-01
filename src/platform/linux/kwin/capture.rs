//! KDE Plasma Wayland 采集后端：输出/光标查询与 `ScreenShot2` 原始帧采集。
//!
//! 输出列表优先来自 Wayland `wl_output` + `xdg-output`；仅在协议不可用或信息不完整时
//! 才通过 KWin 脚本的 `workspace.screens` 做兜底。光标查询通过 KWin 桥执行只读脚本。

use serde::Deserialize;

use crate::capture::{
    CaptureBackend, CaptureCapabilities, CaptureError, CaptureTarget, DisplayId, DisplayInfo,
    Frame, LogicalPoint, display_at, display_by_name,
};
use crate::platform::linux::diag;
use crate::platform::linux::kwin::KWinError;
use crate::platform::linux::kwin::bridge::KWinBridge;
use crate::platform::linux::wayland::{self, display_id_from_name};

/// 只读查询全局逻辑光标位置。
const CURSOR_POSITION_SCRIPT: &str = r#"
var pos = workspace.cursorPos;
if (Array.isArray(pos)) {
  return { x: Number(pos[0]), y: Number(pos[1]) };
}
if (pos && typeof pos === "object") {
  return { x: Number(pos.x), y: Number(pos.y) };
}
throw new Error("workspace.cursorPos is unavailable");
"#;

/// 兜底查询 KWin 输出列表；仅在 Wayland 协议输出不可用时调用。
const KWIN_SCREENS_SCRIPT: &str = r#"
var screens = workspace.screens || [];
var out = [];
for (var i = 0; i < screens.length; i++) {
  var screen = screens[i];
  var geometry = screen.geometry;
  if (!geometry) {
    continue;
  }
  out.push({
    name: String(screen.name || ""),
    x: Number(geometry.x),
    y: Number(geometry.y),
    width: Number(geometry.width),
    height: Number(geometry.height),
    scale: Number(screen.devicePixelRatio || screen.scale || 1)
  });
}
return out;
"#;

pub fn kwin_error_to_capture(error: KWinError) -> CaptureError {
    match error {
        KWinError::Unavailable(message) => CaptureError::Unavailable(message),
        KWinError::Unsupported(message) => CaptureError::Unavailable(message),
        KWinError::Denied(message) => CaptureError::Denied(message),
        KWinError::Timeout(message) => {
            diag::log_info("kde", &format!("KWin script timeout: {message}"));
            CaptureError::CaptureTimeout {
                stage: "KWin script callback",
            }
        }
        KWinError::Failed(message) => CaptureError::CaptureFailed {
            display: DisplayId(0),
            message,
        },
    }
}

#[derive(Deserialize)]
struct CursorReply {
    x: f64,
    y: f64,
}

#[derive(Deserialize)]
struct ScreenReply {
    name: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    #[serde(default = "default_scale")]
    scale: f32,
}

fn default_scale() -> f32 {
    1.0
}

pub fn parse_cursor_reply(value: serde_json::Value) -> Result<LogicalPoint, CaptureError> {
    let reply: CursorReply = serde_json::from_value(value)
        .map_err(|error| CaptureError::CaptureFailed {
            display: DisplayId(0),
            message: format!("invalid KWin cursor reply: {error}"),
        })?;
    if !reply.x.is_finite() || !reply.y.is_finite() {
        return Err(CaptureError::CaptureFailed {
            display: DisplayId(0),
            message: "KWin cursor reply contains non-finite coordinates".into(),
        });
    }
    Ok(LogicalPoint::new(reply.x, reply.y))
}

pub fn parse_screens_reply(value: serde_json::Value) -> Result<Vec<DisplayInfo>, CaptureError> {
    let screens: Vec<ScreenReply> =
        serde_json::from_value(value).map_err(|error| CaptureError::CaptureFailed {
            display: DisplayId(0),
            message: format!("invalid KWin screens reply: {error}"),
        })?;
    let mut displays = Vec::with_capacity(screens.len());
    for screen in screens {
        let name = screen.name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        if !screen.x.is_finite()
            || !screen.y.is_finite()
            || !screen.width.is_finite()
            || !screen.height.is_finite()
            || screen.width <= 0.0
            || screen.height <= 0.0
        {
            return Err(CaptureError::CaptureFailed {
                display: display_id_from_name(&name),
                message: format!("KWin screen {name} has invalid geometry"),
            });
        }
        let scale = if screen.scale.is_finite() && screen.scale > 0.0 {
            screen.scale
        } else {
            1.0
        };
        displays.push(DisplayInfo {
            id: display_id_from_name(&name),
            name: Some(name),
            logical_bounds: crate::capture::LogicalRect::new(
                screen.x,
                screen.y,
                screen.width,
                screen.height,
            ),
            pixel_size: None,
            scale,
            primary: false,
        });
    }
    displays.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(displays)
}

/// 光标和输出查询的 KDE 采集后端。
///
/// 持有桥的命令发送端，不直接保存 zbus 对象；采集线程独占此后端。
pub struct KdeCaptureBackend {
    bridge: KWinBridge,
}

impl KdeCaptureBackend {
    pub fn connect() -> Result<Self, CaptureError> {
        let bridge = KWinBridge::shared().map_err(kwin_error_to_capture)?;
        Ok(Self { bridge })
    }

    fn query_kwin_screens(&self) -> Result<Vec<DisplayInfo>, CaptureError> {
        let value = self
            .bridge
            .query(KWIN_SCREENS_SCRIPT)
            .map_err(kwin_error_to_capture)?;
        parse_screens_reply(value)
    }

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, CaptureError> {
        match wayland::enumerate_outputs() {
            Ok(outputs) if !outputs.is_empty() => Ok(outputs
                .iter()
                .map(wayland::WaylandOutput::to_display_info)
                .collect()),
            Ok(_) => {
                diag::log_info("kde", "Wayland output enumeration was empty; falling back to KWin screens");
                self.query_kwin_screens()
            }
            Err(error) => {
                diag::log_info(
                    "kde",
                    &format!("Wayland output enumeration unavailable ({error}); falling back to KWin screens"),
                );
                self.query_kwin_screens()
            }
        }
    }
}

impl CaptureBackend for KdeCaptureBackend {
    fn capabilities(&self) -> CaptureCapabilities {
        CaptureCapabilities {
            cursor_target: true,
            // KWin 没有可依赖的按应用排除自己的稳定接口；首版由 App 隐藏/恢复自身普通窗口。
            excludes_own_windows: false,
        }
    }

    fn resolve_target(&mut self, target: CaptureTarget) -> Result<DisplayInfo, CaptureError> {
        let displays = self.list_displays()?;
        match target {
            CaptureTarget::Display(id) => displays
                .iter()
                .find(|display| display.id == id)
                .cloned()
                .ok_or(CaptureError::DisplayNotFound(id)),
            CaptureTarget::Named(name) => display_by_name(&displays, &name)
                .cloned()
                .ok_or(CaptureError::DisplayNameNotFound(name)),
            CaptureTarget::Auto => {
                let cursor = self
                    .cursor_position()?
                    .ok_or_else(|| CaptureError::Unavailable("cursor position unavailable".into()))?;
                display_at(&displays, cursor)
                    .cloned()
                    .ok_or(CaptureError::CursorOutsideDisplays {
                        x: cursor.x,
                        y: cursor.y,
                    })
            }
        }
    }

    fn displays(&mut self) -> Result<Vec<DisplayInfo>, CaptureError> {
        self.list_displays()
    }

    fn cursor_position(&mut self) -> Result<Option<LogicalPoint>, CaptureError> {
        let value = self
            .bridge
            .query(CURSOR_POSITION_SCRIPT)
            .map_err(kwin_error_to_capture)?;
        parse_cursor_reply(value).map(Some)
    }

    fn capture(&mut self, _display: DisplayId) -> Result<Frame, CaptureError> {
        Err(CaptureError::Unavailable(
            "KDE ScreenShot2 capture is not wired in this build".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::LogicalRect;

    #[test]
    fn cursor_reply_requires_finite_coordinates() {
        assert_eq!(
            parse_cursor_reply(serde_json::json!({"x": -12.5, "y": 33.25})).unwrap(),
            LogicalPoint::new(-12.5, 33.25)
        );
        assert!(parse_cursor_reply(serde_json::json!({"x": "bad", "y": 1})).is_err());
        assert!(parse_cursor_reply(serde_json::json!(null)).is_err());
    }

    #[test]
    fn screens_reply_builds_stable_display_info_without_pixel_size() {
        let displays = parse_screens_reply(serde_json::json!([
            {"name": "DP-1", "x": 0, "y": 0, "width": 2560, "height": 1440, "scale": 1.5},
            {"name": "", "x": 0, "y": 0, "width": 10, "height": 10, "scale": 1},
            {"name": "HDMI-A-1", "x": -1920, "y": 100, "width": 1920, "height": 1080, "scale": 1}
        ]))
        .unwrap();
        assert_eq!(displays.len(), 2);
        assert_eq!(displays[0].name.as_deref(), Some("DP-1"));
        assert_eq!(displays[0].id, display_id_from_name("DP-1"));
        assert_eq!(
            displays[0].logical_bounds,
            LogicalRect::new(0.0, 0.0, 2560.0, 1440.0)
        );
        assert_eq!(displays[0].pixel_size, None);
        assert_eq!(displays[0].scale, 1.5);
        assert_eq!(displays[1].name.as_deref(), Some("HDMI-A-1"));
        assert_eq!(
            displays[1].logical_bounds,
            LogicalRect::new(-1920.0, 100.0, 1920.0, 1080.0)
        );
    }

    #[test]
    fn screens_reply_rejects_non_positive_geometry() {
        let error = parse_screens_reply(serde_json::json!([
            {"name": "DP-1", "x": 0, "y": 0, "width": 0, "height": 1080, "scale": 1}
        ]))
        .unwrap_err();
        assert!(matches!(error, CaptureError::CaptureFailed { .. }));
    }

    #[test]
    fn kwin_errors_map_to_capture_error_categories() {
        assert!(matches!(
            kwin_error_to_capture(KWinError::unavailable("no bus")),
            CaptureError::Unavailable(_)
        ));
        assert!(matches!(
            kwin_error_to_capture(KWinError::denied("denied")),
            CaptureError::Denied(_)
        ));
        assert!(matches!(
            kwin_error_to_capture(KWinError::timeout("slow")),
            CaptureError::CaptureTimeout { .. }
        ));
    }
}
