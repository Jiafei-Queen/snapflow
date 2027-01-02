//! KWin 窗口辅助脚本：只操作 SnapFlow 自己进程的窗口。
//!
//! 通过 PID + 固定角色标题 + `snapflow` app_id 精确识别目标窗口；不遍历/修改其他应用窗口。
//! 脚本一次执行后由桥线程立即卸载，不在 KWin 中留下全局规则或对象。

use serde::Deserialize;
use serde_json::Value;

use crate::platform::contract::OverlayError;
use crate::platform::linux::kwin::KWinError;
use crate::platform::linux::kwin::script::js_string_literal;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayActivationRequest {
    pub pid: u32,
    pub app_id: String,
    pub title: String,
    pub output_name: Option<String>,
}

/// 生成查询当前活动窗口的脚本（在覆盖层映射前调用）。
///
/// 返回 `windowId` 为触发前活动窗口的 `internalId`；覆盖层自身尚未映射时应为外部应用
/// 或 SnapFlow 之前的普通窗口。
pub fn build_active_window_script(pid: u32) -> String {
    format!(
        r#"
var __snapflowPid = {pid};
var __snapflowActive = workspace.activeWindow;
if (!__snapflowActive) {{
  return {{ windowId: null }};
}}
return {{
  windowId: String(__snapflowActive.internalId),
  pid: Number(__snapflowActive.pid),
  own: Number(__snapflowActive.pid) === __snapflowPid
}};
"#
    )
}

/// 解析活动窗口脚本结果；空值视为没有可恢复的先前窗口。
pub fn parse_active_window_reply(value: &Value) -> Option<String> {
    value
        .get("windowId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(ToString::to_string)
}

#[derive(Clone, Debug, PartialEq)]
pub struct HudPlacementRequest {
    pub pid: u32,
    pub app_id: String,
    pub title: String,
    pub geometry: crate::capture::LogicalRect,
    pub previous_window_id: Option<String>,
}

/// 生成定位 SnapFlow 状态 HUD 并归还焦点的脚本。
///
/// HUD 使用 OSD/置顶层且跳过任务栏/切换器；映射后把焦点还给触发前窗口，避免抢焦点。
pub fn build_place_hud_script(request: &HudPlacementRequest) -> String {
    let pid = request.pid;
    let app_id = js_string_literal(&request.app_id.to_ascii_lowercase());
    let title = js_string_literal(&request.title);
    let x = request.geometry.x;
    let y = request.geometry.y;
    let width = request.geometry.width;
    let height = request.geometry.height;
    let previous_id = request
        .previous_window_id
        .as_deref()
        .map(js_string_literal)
        .unwrap_or_else(|| "null".into());
    format!(
        r#"
var __snapflowPid = {pid};
var __snapflowAppId = {app_id};
var __snapflowTitle = {title};
var __snapflowPreviousId = {previous_id};
function __snapflowMatches(window) {{
  if (!window || Number(window.pid) !== __snapflowPid) return false;
  var caption = String(window.caption || "");
  var captionNormal = String(window.captionNormal || "");
  if (caption !== __snapflowTitle && captionNormal !== __snapflowTitle) return false;
  return String(window.resourceClass || "").toLowerCase() === __snapflowAppId;
}}
var __snapflowWindows = workspace.stackingOrder || [];
var __snapflowTarget = null;
for (var i = __snapflowWindows.length - 1; i >= 0; i--) {{
  if (__snapflowMatches(__snapflowWindows[i])) {{
    __snapflowTarget = __snapflowWindows[i];
    break;
  }}
}}
if (!__snapflowTarget) {{
  return {{ found: false }};
}}
var __snapflowPrevious = null;
if (__snapflowPreviousId !== null) {{
  for (var j = 0; j < __snapflowWindows.length; j++) {{
    if (String(__snapflowWindows[j].internalId) === __snapflowPreviousId) {{
      __snapflowPrevious = __snapflowWindows[j];
      break;
    }}
  }}
}}
try {{
  try {{ __snapflowTarget.noBorder = true; }} catch (innerError) {{}}
  try {{ __snapflowTarget.onScreenDisplay = true; }} catch (innerError) {{}}
  __snapflowTarget.keepAbove = true;
  __snapflowTarget.skipTaskbar = true;
  __snapflowTarget.skipPager = true;
  __snapflowTarget.skipSwitcher = true;
  __snapflowTarget.frameGeometry = {{ x: {x}, y: {y}, width: {width}, height: {height} }};
  workspace.raiseWindow(__snapflowTarget);
}} catch (error) {{
  return {{ found: true, ok: false, error: String(error) }};
}}
var __snapflowRestored = false;
if (__snapflowPrevious
    && String(__snapflowPrevious.internalId) !== String(__snapflowTarget.internalId)) {{
  try {{
    workspace.activeWindow = __snapflowPrevious;
    __snapflowRestored = true;
  }} catch (error) {{}}
}}
return {{ found: true, ok: true, restored: __snapflowRestored }};
"#
    )
}

/// 生成定位、全屏/置顶并激活 SnapFlow 覆盖窗口的 JS body。
///
/// `x`/`y`/`width`/`height` 来自 Wayland 逻辑几何，作为 KWin 输出匹配失败时的几何兜底。
pub fn build_activate_overlay_script(
    request: &OverlayActivationRequest,
    logical_bounds: crate::capture::LogicalRect,
) -> String {
    let pid = request.pid;
    let app_id = js_string_literal(&request.app_id.to_ascii_lowercase());
    let title = js_string_literal(&request.title);
    let output_name = request
        .output_name
        .as_deref()
        .map(js_string_literal)
        .unwrap_or_else(|| "null".into());
    let x = logical_bounds.x;
    let y = logical_bounds.y;
    let width = logical_bounds.width;
    let height = logical_bounds.height;
    format!(
        r#"
var __snapflowPid = {pid};
var __snapflowAppId = {app_id};
var __snapflowTitle = {title};
var __snapflowOutputName = {output_name};
function __snapflowMatches(window) {{
  if (!window || Number(window.pid) !== __snapflowPid) return false;
  var caption = String(window.caption || "");
  var captionNormal = String(window.captionNormal || "");
  if (caption !== __snapflowTitle && captionNormal !== __snapflowTitle) return false;
  return String(window.resourceClass || "").toLowerCase() === __snapflowAppId;
}}
var __snapflowWindows = workspace.stackingOrder || [];
var __snapflowTarget = null;
for (var i = __snapflowWindows.length - 1; i >= 0; i--) {{
  if (__snapflowMatches(__snapflowWindows[i])) {{
    __snapflowTarget = __snapflowWindows[i];
    break;
  }}
}}
if (!__snapflowTarget) {{
  return {{ found: false }};
}}
var __snapflowPrevious = workspace.activeWindow;
var __snapflowPreviousId = null;
if (__snapflowPrevious && Number(__snapflowPrevious.pid) !== __snapflowPid) {{
  __snapflowPreviousId = String(__snapflowPrevious.internalId);
}}
var __snapflowOutput = null;
if (__snapflowOutputName !== null) {{
  var __snapflowScreens = workspace.screens || [];
  for (var j = 0; j < __snapflowScreens.length; j++) {{
    if (String(__snapflowScreens[j].name || "") === __snapflowOutputName) {{
      __snapflowOutput = __snapflowScreens[j];
      break;
    }}
  }}
}}
var __snapflowGeometry = {{ x: {x}, y: {y}, width: {width}, height: {height} }};
if (__snapflowOutput && __snapflowOutput.geometry) {{
  var __snapflowOutputGeometry = __snapflowOutput.geometry;
  __snapflowGeometry = {{
    x: Number(__snapflowOutputGeometry.x),
    y: Number(__snapflowOutputGeometry.y),
    width: Number(__snapflowOutputGeometry.width),
    height: Number(__snapflowOutputGeometry.height)
  }};
}}
try {{
  __snapflowTarget.frameGeometry = __snapflowGeometry;
  __snapflowTarget.fullScreen = true;
  __snapflowTarget.keepAbove = true;
  __snapflowTarget.skipTaskbar = true;
  __snapflowTarget.skipPager = true;
  __snapflowTarget.skipSwitcher = true;
  workspace.raiseWindow(__snapflowTarget);
  workspace.activeWindow = __snapflowTarget;
}} catch (error) {{
  return {{ found: true, ok: false, error: String(error) }};
}}
var __snapflowIsActive = false;
if (workspace.activeWindow && String(workspace.activeWindow.internalId) === String(__snapflowTarget.internalId)) {{
  __snapflowIsActive = true;
}}
return {{
  found: true,
  ok: true,
  previousWindowId: __snapflowPreviousId,
  active: __snapflowIsActive,
  windowId: String(__snapflowTarget.internalId)
}};
"#
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayActivationReply {
    pub found: bool,
    pub ok: bool,
    pub previous_window_id: Option<String>,
    pub active: bool,
    pub window_id: Option<String>,
    pub error: Option<String>,
}

pub fn parse_activation_reply(value: Value) -> Result<OverlayActivationReply, OverlayError> {
    let raw: RawActivation = serde_json::from_value(value).map_err(|error| {
        OverlayError::failed(format!("invalid KWin overlay activation reply: {error}"))
    })?;
    Ok(OverlayActivationReply {
        found: raw.found,
        ok: raw.ok,
        previous_window_id: raw.previous_window_id,
        active: raw.active,
        window_id: raw.window_id,
        error: raw.error,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawActivation {
    found: bool,
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    previous_window_id: Option<String>,
    #[serde(default)]
    active: bool,
    #[serde(default)]
    window_id: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// 生成把焦点还给此前活动窗口的脚本；窗口已关闭时返回 `restored: false`。
pub fn build_restore_focus_script(previous_window_id: &str) -> String {
    let previous = js_string_literal(previous_window_id);
    format!(
        r#"
var __snapflowPreviousId = {previous};
var __snapflowPrevious = null;
var __snapflowWindows = workspace.stackingOrder || [];
for (var i = 0; i < __snapflowWindows.length; i++) {{
  if (String(__snapflowWindows[i].internalId) === __snapflowPreviousId) {{
    __snapflowPrevious = __snapflowWindows[i];
    break;
  }}
}}
if (!__snapflowPrevious) {{
  return {{ restored: false, reason: "closed" }};
}}
try {{
  workspace.activeWindow = __snapflowPrevious;
  return {{ restored: true }};
}} catch (error) {{
  return {{ restored: false, reason: String(error) }};
}}
"#
    )
}

/// 生成激活 SnapFlow 普通窗口（控制台/结果/翻译/对话框）的脚本。
pub fn build_activate_window_script(pid: u32, app_id: &str, title: &str) -> String {
    let app_id = js_string_literal(&app_id.to_ascii_lowercase());
    let title = js_string_literal(title);
    format!(
        r#"
var __snapflowPid = {pid};
var __snapflowAppId = {app_id};
var __snapflowTitle = {title};
var __snapflowWindows = workspace.stackingOrder || [];
var __snapflowTarget = null;
for (var i = __snapflowWindows.length - 1; i >= 0; i--) {{
  var window = __snapflowWindows[i];
  if (!window || Number(window.pid) !== __snapflowPid) continue;
  var caption = String(window.caption || "");
  var captionNormal = String(window.captionNormal || "");
  if (caption !== __snapflowTitle && captionNormal !== __snapflowTitle) continue;
  if (String(window.resourceClass || "").toLowerCase() !== __snapflowAppId) continue;
  __snapflowTarget = window;
  break;
}}
if (!__snapflowTarget) {{
  return {{ found: false }};
}}
try {{
  if (__snapflowTarget.minimized) {{
    __snapflowTarget.minimized = false;
  }}
  workspace.raiseWindow(__snapflowTarget);
  workspace.activeWindow = __snapflowTarget;
  return {{ found: true, ok: true }};
}} catch (error) {{
  return {{ found: true, ok: false, error: String(error) }};
}}
"#
    )
}

/// 通过 KWin 桥激活一个已知角色的 SnapFlow 自己的普通窗口。
pub fn activate_own_window(pid: u32, title: &str) -> Result<(), KWinError> {
    use crate::platform::contract::APP_ID;
    use crate::platform::linux::kwin::bridge::KWinBridge;
    let bridge = KWinBridge::shared()?;
    let script = build_activate_window_script(pid, APP_ID, title);
    let value = bridge.run_script(script, std::time::Duration::from_millis(1000))?;
    let reply =
        parse_activation_reply(value).map_err(|error| KWinError::failed(error.to_string()))?;
    if !reply.found {
        return Err(KWinError::failed(format!(
            "SnapFlow window '{title}' was not found by KWin"
        )));
    }
    if !reply.ok {
        return Err(KWinError::failed(reply.error.unwrap_or_else(|| {
            "KWin failed to activate SnapFlow window".into()
        })));
    }
    Ok(())
}

/// 生成隐藏前准备脚本：仅对 SnapFlow 自己的临时可见窗口跳过关闭动画（控制台保持可见，不参与隐藏）。
pub fn build_prepare_hide_script(pid: u32, app_id: &str) -> String {
    let app_id = js_string_literal(&app_id.to_ascii_lowercase());
    let console_title =
        js_string_literal(crate::platform::contract::window::WindowRole::Console.title());
    format!(
        r#"
var __snapflowPid = {pid};
var __snapflowAppId = {app_id};
var __snapflowConsoleTitle = {console_title};
var __snapflowPrepared = 0;
var __snapflowWindows = workspace.stackingOrder || [];
for (var i = 0; i < __snapflowWindows.length; i++) {{
  var window = __snapflowWindows[i];
  if (!window || Number(window.pid) !== __snapflowPid) continue;
  if (String(window.resourceClass || "").toLowerCase() !== __snapflowAppId) continue;
  var caption = String(window.caption || "");
  var captionNormal = String(window.captionNormal || "");
  if (caption === __snapflowConsoleTitle || captionNormal === __snapflowConsoleTitle) continue;
  if (window.deleted || window.minimized || window.hidden) continue;
  try {{
    window.skipsCloseAnimation = true;
    __snapflowPrepared++;
  }} catch (error) {{
  }}
}}
return {{ prepared: __snapflowPrepared }};
"#
    )
}

/// 生成检查 SnapFlow 需隐藏的自身窗口（不含控制台）是否仍对 KWin 可见的脚本。
pub fn build_hidden_windows_check_script(pid: u32, app_id: &str) -> String {
    let app_id = js_string_literal(&app_id.to_ascii_lowercase());
    let console_title =
        js_string_literal(crate::platform::contract::window::WindowRole::Console.title());
    format!(
        r#"
var __snapflowPid = {pid};
var __snapflowAppId = {app_id};
var __snapflowConsoleTitle = {console_title};
var __snapflowVisible = [];
var __snapflowWindows = workspace.stackingOrder || [];
for (var i = 0; i < __snapflowWindows.length; i++) {{
  var window = __snapflowWindows[i];
  if (!window || Number(window.pid) !== __snapflowPid) continue;
  if (String(window.resourceClass || "").toLowerCase() !== __snapflowAppId) continue;
  var caption = String(window.caption || "");
  var captionNormal = String(window.captionNormal || "");
  if (caption === __snapflowConsoleTitle || captionNormal === __snapflowConsoleTitle) continue;
  if (window.deleted || window.minimized) continue;
  __snapflowVisible.push(caption);
}}
return {{ visibleCount: __snapflowVisible.length, captions: __snapflowVisible }};
"#
    )
}

/// 解析隐藏屏障脚本结果：`visibleCount == 0` 表示 KWin 已没有可见的自身窗口。
pub fn hidden_windows_confirmed(value: &Value) -> bool {
    value
        .get("visibleCount")
        .and_then(Value::as_u64)
        .is_some_and(|count| count == 0)
}

/// 关闭覆盖层后清理 SnapFlow 自己窗口的临时 KWin 状态（若窗口仍可查到）。
pub fn build_cleanup_overlay_script(pid: u32, title: &str, app_id: &str) -> String {
    let title = js_string_literal(title);
    let app_id = js_string_literal(&app_id.to_ascii_lowercase());
    format!(
        r#"
var __snapflowPid = {pid};
var __snapflowAppId = {app_id};
var __snapflowTitle = {title};
var __snapflowWindows = workspace.stackingOrder || [];
var __snapflowCleaned = false;
for (var i = 0; i < __snapflowWindows.length; i++) {{
  var window = __snapflowWindows[i];
  if (!window || Number(window.pid) !== __snapflowPid) continue;
  var caption = String(window.caption || "");
  var captionNormal = String(window.captionNormal || "");
  if (caption !== __snapflowTitle && captionNormal !== __snapflowTitle) continue;
  if (String(window.resourceClass || "").toLowerCase() !== __snapflowAppId) continue;
  try {{
    window.keepAbove = false;
    window.skipTaskbar = false;
    window.skipPager = false;
    window.skipSwitcher = false;
    __snapflowCleaned = true;
  }} catch (error) {{
  }}
}}
return {{ cleaned: __snapflowCleaned }};
"#
    )
}

pub fn kwin_error_to_overlay(error: KWinError) -> OverlayError {
    match error {
        KWinError::Unavailable(message) => OverlayError::unavailable(message),
        KWinError::Unsupported(message) => OverlayError::unsupported(message),
        KWinError::Denied(message) => OverlayError::denied(message),
        KWinError::Timeout(message) | KWinError::Failed(message) => OverlayError::failed(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::LogicalRect;

    fn request() -> OverlayActivationRequest {
        OverlayActivationRequest {
            pid: 4242,
            app_id: "snapflow".into(),
            title: "SnapFlow Overlay".into(),
            output_name: Some("DP-1".into()),
        }
    }

    #[test]
    fn activation_script_matches_only_own_pid_app_id_and_title() {
        let script = build_activate_overlay_script(
            &request(),
            LogicalRect::new(-100.0, 20.0, 2560.0, 1440.0),
        );
        assert!(script.contains("var __snapflowPid = 4242;"));
        assert!(script.contains("var __snapflowAppId = \"snapflow\";"));
        assert!(script.contains("var __snapflowTitle = \"SnapFlow Overlay\";"));
        assert!(script.contains("var __snapflowOutputName = \"DP-1\";"));
        assert!(script.contains("Number(window.pid) !== __snapflowPid"));
        assert!(script.contains("window.resourceClass"));
        assert!(script.contains("window.caption"));
        assert!(script.contains("-100"));
        assert!(script.contains("workspace.activeWindow = __snapflowTarget"));
        assert!(!script.contains("windowList"));
    }

    #[test]
    fn activation_script_escapes_title_and_avoids_output_lookup_without_name() {
        let mut req = request();
        req.output_name = None;
        req.title = "Snap\"Flow\nOverlay".into();
        let script = build_activate_overlay_script(&req, LogicalRect::new(0.0, 0.0, 10.0, 10.0));
        assert!(script.contains("var __snapflowOutputName = null;"));
        assert!(script.contains("\\\"Flow\\nOverlay"));
        assert!(script.contains("workspace.raiseWindow(__snapflowTarget)"));
    }

    #[test]
    fn activation_reply_parses_found_active_previous_and_errors() {
        let reply = parse_activation_reply(serde_json::json!({
            "found": true,
            "ok": true,
            "previousWindowId": "uuid-1",
            "active": true,
            "windowId": "overlay-1"
        }))
        .unwrap();
        assert!(reply.found && reply.ok && reply.active);
        assert_eq!(reply.previous_window_id.as_deref(), Some("uuid-1"));

        let not_found = parse_activation_reply(serde_json::json!({"found": false})).unwrap();
        assert!(!not_found.found);
        assert!(!not_found.active);

        assert!(parse_activation_reply(serde_json::json!({"ok": true})).is_err());
    }

    #[test]
    fn restore_script_restores_previous_window_or_reports_closed() {
        let script = build_restore_focus_script("uuid-123");
        assert!(script.contains("var __snapflowPreviousId = \"uuid-123\";"));
        assert!(!script.contains("__snapflowPid"));
        assert!(script.contains("return { restored: false, reason: \"closed\" };"));
        assert!(script.contains("workspace.activeWindow = __snapflowPrevious"));
    }

    #[test]
    fn cleanup_script_targets_only_own_overlay_and_restores_flags() {
        let script = build_cleanup_overlay_script(7, "SnapFlow Overlay", "snapflow");
        assert!(script.contains("window.keepAbove = false;"));
        assert!(script.contains("window.skipSwitcher = false;"));
        assert!(script.contains("Number(window.pid) !== __snapflowPid"));
    }
    #[test]
    fn hud_script_matches_own_window_places_bottom_and_restores_focus() {
        let script = build_place_hud_script(&HudPlacementRequest {
            pid: 88,
            app_id: "SnapFlow".into(),
            title: "SnapFlow Status".into(),
            geometry: LogicalRect::new(100.0, 1200.0, 280.0, 44.0),
            previous_window_id: Some("uuid-prev".into()),
        });
        assert!(script.contains("var __snapflowPid = 88;"));
        assert!(script.contains("var __snapflowAppId = \"snapflow\";"));
        assert!(script.contains("var __snapflowTitle = \"SnapFlow Status\";"));
        assert!(script.contains("var __snapflowPreviousId = \"uuid-prev\";"));
        assert!(script.contains("x: 100, y: 1200, width: 280, height: 44"));
        assert!(script.contains("__snapflowTarget.onScreenDisplay = true;"));
        assert!(script.contains("__snapflowTarget.keepAbove = true;"));
        assert!(script.contains("__snapflowTarget.skipTaskbar = true;"));
        assert!(script.contains("workspace.activeWindow = __snapflowPrevious;"));
        assert!(!script.contains("workspace.activeWindow = __snapflowTarget;"));
    }

    #[test]
    fn active_window_script_parses_id_and_ignores_blank_values() {
        let script = build_active_window_script(77);
        assert!(script.contains("var __snapflowPid = 77;"));
        assert!(script.contains("workspace.activeWindow"));
        assert_eq!(
            parse_active_window_reply(&serde_json::json!({"windowId": "{abc}", "pid": 123})),
            Some("{abc}".into())
        );
        assert_eq!(
            parse_active_window_reply(&serde_json::json!({"windowId": null})),
            None
        );
        assert_eq!(
            parse_active_window_reply(&serde_json::json!({"windowId": "  "})),
            None
        );
        assert_eq!(parse_active_window_reply(&serde_json::json!({})), None);
    }

    #[test]
    fn activate_window_script_matches_own_role_and_restores_minimized() {
        let script = build_activate_window_script(99, "snapflow", "SnapFlow Translate");
        assert!(script.contains("var __snapflowPid = 99;"));
        assert!(script.contains("var __snapflowTitle = \"SnapFlow Translate\";"));
        assert!(script.contains("Number(window.pid) !== __snapflowPid"));
        assert!(script.contains("window.resourceClass"));
        assert!(script.contains("__snapflowTarget.minimized = false"));
        assert!(script.contains("workspace.activeWindow = __snapflowTarget"));
    }
    #[test]
    fn prepare_hide_script_targets_only_own_visible_windows() {
        let script = build_prepare_hide_script(31, "snapflow");
        assert!(script.contains("var __snapflowPid = 31;"));
        assert!(script.contains("var __snapflowConsoleTitle = \"SnapFlow Console\";"));
        assert!(script.contains("window.skipsCloseAnimation = true"));
        assert!(script.contains("window.deleted || window.minimized || window.hidden"));
        assert!(script.contains("return { prepared: __snapflowPrepared };"));
    }

    #[test]
    fn hidden_windows_check_reports_only_visible_own_windows() {
        let script = build_hidden_windows_check_script(12, "snapflow");
        assert!(script.contains("var __snapflowPid = 12;"));
        assert!(script.contains("var __snapflowConsoleTitle = \"SnapFlow Console\";"));
        assert!(script.contains("Number(window.pid) !== __snapflowPid"));
        assert!(script.contains("window.deleted || window.minimized"));
        assert!(script.contains("visibleCount: __snapflowVisible.length"));
        assert!(hidden_windows_confirmed(
            &serde_json::json!({"visibleCount": 0})
        ));
        assert!(!hidden_windows_confirmed(
            &serde_json::json!({"visibleCount": 1})
        ));
        assert!(!hidden_windows_confirmed(&serde_json::json!({})));
    }
}
