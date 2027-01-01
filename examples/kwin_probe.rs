//! Verification helper for inspecting KWin windows and placing the test fixture.
//!
//! This example is a developer verification tool and is not part of the shipped app.

#[cfg(target_os = "linux")]
mod linux_probe {
    use snapflow::platform::linux::kwin::bridge::KWinBridge;
    use snapflow::platform::linux::kwin::script::js_string_literal;
    use std::time::Duration;

    fn run_script(body: String) -> serde_json::Value {
        let bridge = KWinBridge::shared().expect("KWin bridge");
        bridge
            .run_script(body, Duration::from_secs(3))
            .expect("KWin script")
    }

    fn inspect() -> serde_json::Value {
        run_script(
            r#"
var wins = workspace.stackingOrder || [];
var list = [];
for (var i = 0; i < wins.length; i++) {
  var w = wins[i];
  var g = w.frameGeometry;
  list.push({
    id: String(w.internalId),
    pid: Number(w.pid),
    class: String(w.resourceClass || ""),
    caption: String(w.caption || ""),
    captionNormal: String(w.captionNormal || ""),
    active: !!(workspace.activeWindow && String(workspace.activeWindow.internalId) === String(w.internalId)),
    fullScreen: !!w.fullScreen,
    keepAbove: !!w.keepAbove,
    skipTaskbar: !!w.skipTaskbar,
    skipSwitcher: !!w.skipSwitcher,
    minimized: !!w.minimized,
    deleted: !!w.deleted,
    hidden: !!w.hidden,
    readyForPainting: !!w.readyForPainting,
    geometry: g ? {x:Number(g.x),y:Number(g.y),width:Number(g.width),height:Number(g.height)} : null
  });
}
var aw = workspace.activeWindow;
return {
  activeId: aw ? String(aw.internalId) : null,
  activePid: aw ? Number(aw.pid) : null,
  activeClass: aw ? String(aw.resourceClass || "") : null,
  activeCaption: aw ? String(aw.caption || "") : null,
  cursor: workspace.cursorPos ? {x: Number(workspace.cursorPos.x), y: Number(workspace.cursorPos.y)} : null,
  windows: list
};
"#
            .into(),
        )
    }

    fn move_window(pid: u32, title: &str, x: f64, y: f64, width: f64, height: f64) {
        let title = js_string_literal(title);
        let body = format!(
            r#"
var targetPid = {pid};
var targetTitle = {title};
var target = null;
var wins = workspace.stackingOrder || [];
for (var i = 0; i < wins.length; i++) {{
  var w = wins[i];
  if (!w || Number(w.pid) !== targetPid) continue;
  if (String(w.caption || "") !== targetTitle && String(w.captionNormal || "") !== targetTitle) continue;
  target = w;
  break;
}}
if (!target) {{
  return {{ found: false }};
}}
try {{
  target.frameGeometry = {{ x: {x}, y: {y}, width: {width}, height: {height} }};
  workspace.raiseWindow(target);
  workspace.activeWindow = target;
  return {{ found: true, ok: true }};
}} catch (error) {{
  return {{ found: true, ok: false, error: String(error) }};
}}
"#
        );
        let result = run_script(body);
        println!("{}", result);
        if !result
            .get("found")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        {
            std::process::exit(2);
        }
        if !result
            .get("ok")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        {
            std::process::exit(3);
        }
    }

    pub fn run() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        match args.as_slice() {
            [] => println!(
                "{}",
                serde_json::to_string_pretty(&inspect()).expect("serialize inspection")
            ),
            [command, pid, title, x, y, width, height] if command == "move-window" => {
                let pid: u32 = pid.parse().expect("pid");
                let parse_f64 = |value: &str| value.parse::<f64>().expect("number");
                move_window(
                    pid,
                    title,
                    parse_f64(x),
                    parse_f64(y),
                    parse_f64(width),
                    parse_f64(height),
                );
            }
            _ => {
                eprintln!(
                    "usage: kwin_probe [move-window <pid> <title> <x> <y> <width> <height>]"
                );
                std::process::exit(2);
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn main() {
    linux_probe::run();
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("kwin_probe is only supported on Linux");
    std::process::exit(1);
}
