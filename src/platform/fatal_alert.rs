//! 桌面致命错误兜底：上下文判定、Panic Hook、日志落盘与平台原生错误弹窗。
//!
//! 仅在桌面启动入口且无交互式终端时弹出原生系统对话框，避免污染 CLI / CI 脚本；
//! 所有平台实现均复用已有依赖，不引入新的外部 crate。

use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::thread::ThreadId;

use crate::platform::startup_log;
use crate::platform::window::{self, ConsoleAttachment};

/// 已向桌面用户展示过原生错误弹窗的退出码；Windows 启动器据此避免重复弹窗。
pub const EXIT_CODE_REPORTED: i32 = 2;

pub const GUI_LAUNCHER_ENV: &str = "SNAPFLOW_GUI_LAUNCHER";
pub const DESKTOP_LAUNCH_ENV: &str = "SNAPFLOW_DESKTOP_LAUNCH";
pub const NO_ERROR_DIALOG_ENV: &str = "SNAPFLOW_NO_ERROR_DIALOG";

// 平台原生弹窗统一使用英文，避免缺少中文字体或编码转换导致乱码。
const ALERT_TITLE_STARTUP: &str = "SnapFlow failed to start";
const ALERT_TITLE_PANIC: &str = "SnapFlow encountered an unexpected error";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DesktopLaunchMode {
    None = 0,
    Start = 1,
    Console = 2,
    Background = 3,
    Capture = 4,
}

impl DesktopLaunchMode {
    fn from_raw(raw: u8) -> Self {
        match raw {
            1 => Self::Start,
            2 => Self::Console,
            3 => Self::Background,
            4 => Self::Capture,
            _ => Self::None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "cli",
            Self::Start => "desktop start",
            Self::Console => "desktop console",
            Self::Background => "desktop background",
            Self::Capture => "desktop capture",
        }
    }
}

static MAIN_THREAD_ID: OnceLock<ThreadId> = OnceLock::new();
static LAUNCH_MODE: AtomicU8 = AtomicU8::new(DesktopLaunchMode::None as u8);
static MAIN_PANIC_HANDLED: AtomicBool = AtomicBool::new(false);
static FATAL_ALERT_ATTEMPTED: AtomicBool = AtomicBool::new(false);
static FATAL_ALERT_SHOWN: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);

pub fn mark_desktop_launch(mode: DesktopLaunchMode) {
    LAUNCH_MODE.store(mode as u8, Ordering::Release);
}

pub fn current_launch_mode() -> DesktopLaunchMode {
    DesktopLaunchMode::from_raw(LAUNCH_MODE.load(Ordering::Acquire))
}

pub fn is_desktop_launch_active() -> bool {
    current_launch_mode() != DesktopLaunchMode::None
}

pub fn fatal_alert_already_shown() -> bool {
    FATAL_ALERT_SHOWN.load(Ordering::Acquire)
}

pub fn main_panic_already_handled() -> bool {
    MAIN_PANIC_HANDLED.load(Ordering::Acquire)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FatalDialogPolicyInput {
    pub is_desktop_launch: bool,
    pub gui_launcher_env: bool,
    pub desktop_launch_env: bool,
    pub console_attachment: ConsoleAttachment,
    pub ci_env: bool,
    pub suppress_dialog_env: bool,
}

/// 判断当前运行上下文是否应当弹出阻塞式平台原生错误弹窗。
pub fn should_show_fatal_dialog(input: FatalDialogPolicyInput) -> bool {
    if input.ci_env || input.suppress_dialog_env || !input.is_desktop_launch {
        return false;
    }
    if input.gui_launcher_env || input.desktop_launch_env {
        return true;
    }
    matches!(
        input.console_attachment,
        ConsoleAttachment::NoConsole | ConsoleAttachment::DetachedOwned
    )
}

fn parse_truthy_env(value: Option<&str>) -> bool {
    matches!(
        value.map(str::trim),
        Some(v) if v == "1" || v.eq_ignore_ascii_case("true")
    )
}

fn env_is_non_empty(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

fn env_is_truthy(name: &str) -> bool {
    parse_truthy_env(std::env::var(name).ok().as_deref())
}

pub fn should_show_desktop_fatal_dialog() -> bool {
    should_show_fatal_dialog(FatalDialogPolicyInput {
        is_desktop_launch: is_desktop_launch_active(),
        gui_launcher_env: env_is_truthy(GUI_LAUNCHER_ENV),
        desktop_launch_env: env_is_truthy(DESKTOP_LAUNCH_ENV),
        console_attachment: window::console_attachment(),
        ci_env: env_is_non_empty("CI"),
        suppress_dialog_env: env_is_truthy(NO_ERROR_DIALOG_ENV),
    })
}

pub fn format_fatal_dialog_body(summary: &str, log_path: Option<&Path>) -> String {
    let trimmed = summary.trim();
    let mut body = String::new();
    if trimmed.is_empty() {
        body.push_str("An unknown error occurred and the application cannot continue.");
    } else {
        body.push_str(trimmed);
    }
    body.push_str(
        "\n\nSuggested action: restart SnapFlow, or run `snapflow desktop start` in a terminal to see the full output.",
    );
    if let Some(path) = log_path {
        body.push_str(&format!("\n\nError log written to:\n{}", path.display()));
    }
    body
}

/// 记录致命错误到 `startup.log`，在无终端桌面启动上下文下弹出一次原生错误弹窗。
///
/// 返回 `true` 表示已成功向用户弹出原生错误框（调用方应以 `EXIT_CODE_REPORTED` 退出）。
pub fn report_fatal_error(kind: &str, detail: &str) -> bool {
    let mode = current_launch_mode().label();
    let log_path = startup_log::append_entry(kind, mode, detail);
    if !should_show_desktop_fatal_dialog() {
        return false;
    }
    if FATAL_ALERT_ATTEMPTED.swap(true, Ordering::AcqRel) {
        return FATAL_ALERT_SHOWN.load(Ordering::Acquire);
    }
    let title = if kind == "panic" {
        ALERT_TITLE_PANIC
    } else {
        ALERT_TITLE_STARTUP
    };
    let body = format_fatal_dialog_body(detail, log_path.as_deref());
    let shown = show_native_alert(title, &body);
    if shown {
        FATAL_ALERT_SHOWN.store(true, Ordering::Release);
    }
    shown
}

/// 记录运行期 UI 展示失败（如控制台窗口无法显示），必要时弹出原生提示。
pub fn report_ui_display_failure(title: &str, detail: &str) -> bool {
    let mode = current_launch_mode().label();
    let log_path = startup_log::append_entry("ui_show_failed", mode, detail);
    if !should_show_desktop_fatal_dialog() {
        return false;
    }
    let body = format_fatal_dialog_body(detail, log_path.as_deref());
    show_native_alert(title, &body)
}

/// 安装进程级 Panic Hook：保留原有 stderr 输出，桌面模式下写入 `startup.log`，
/// 主线程发生 Panic 时立即触发原生弹窗兜底（覆盖 FFI 边界中止路径）。
pub fn install_panic_hook() {
    let _ = MAIN_THREAD_ID.set(std::thread::current().id());
    if PANIC_HOOK_INSTALLED.swap(true, Ordering::AcqRel) {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);

        if !is_desktop_launch_active() {
            return;
        }

        let detail = format_panic_info(info);
        let is_main = MAIN_THREAD_ID
            .get()
            .is_some_and(|main_id| *main_id == std::thread::current().id());
        if is_main {
            MAIN_PANIC_HANDLED.store(true, Ordering::Release);
            let _ = report_fatal_error("panic", &detail);
        } else {
            // 工作线程可能被 `catch_unwind` 接管恢复，这里仅落盘日志，避免误弹致命框。
            let _ = startup_log::append_entry("thread_panic", current_launch_mode().label(), &detail);
        }
    }));
}

pub fn extract_panic_payload(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic".into()
    }
}

fn format_panic_info(info: &std::panic::PanicHookInfo<'_>) -> String {
    let message = if let Some(msg) = info.payload().downcast_ref::<&str>() {
        *msg
    } else if let Some(msg) = info.payload().downcast_ref::<String>() {
        msg.as_str()
    } else {
        "unknown panic"
    };
    let thread = std::thread::current();
    let thread_name = thread.name().unwrap_or("unnamed");
    match info.location() {
        Some(location) => format!(
            "Thread `{thread_name}` panicked at {}:{}:{}: {message}",
            location.file(),
            location.line(),
            location.column()
        ),
        None => format!("Thread `{thread_name}` panicked: {message}"),
    }
}

/// 调用当前平台的原生错误弹窗；成功展示返回 `true`。
pub fn show_native_alert(title: &str, message: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        platform_alert::show(title, message)
    }
    #[cfg(target_os = "macos")]
    {
        platform_alert::show(title, message)
    }
    #[cfg(target_os = "linux")]
    {
        platform_alert::show(title, message)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        eprintln!("{title}: {message}");
        false
    }
}

#[cfg(target_os = "windows")]
mod platform_alert {
    use std::ptr::null_mut;

    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
    };

    pub fn show(title: &str, message: &str) -> bool {
        let wide_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let wide_message: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: 两个指针均为有效的 NUL 结尾 UTF-16 缓冲区，父窗口句柄可为空。
        let result = unsafe {
            MessageBoxW(
                null_mut(),
                wide_message.as_ptr(),
                wide_title.as_ptr(),
                MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
            )
        };
        result != 0
    }
}

#[cfg(target_os = "macos")]
mod platform_alert {
    use std::process::{Command, Stdio};

    use objc2_app_kit::{NSAlert, NSAlertStyle, NSApplication, NSApplicationActivationPolicy};
    use objc2_foundation::{MainThreadMarker, NSString};

    pub fn show(title: &str, message: &str) -> bool {
        if let Some(mtm) = MainThreadMarker::new() {
            let app = NSApplication::sharedApplication(mtm);
            if app.activationPolicy() == NSApplicationActivationPolicy::Prohibited {
                app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
            }
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);

            let alert = NSAlert::new(mtm);
            alert.setAlertStyle(NSAlertStyle::Critical);
            alert.setMessageText(&NSString::from_str(title));
            alert.setInformativeText(&NSString::from_str(message));
            alert.addButtonWithTitle(&NSString::from_str("OK"));
            let _ = alert.runModal();
            return true;
        }
        show_via_osascript(title, message)
    }

    fn show_via_osascript(title: &str, message: &str) -> bool {
        let script = r#"on run argv
display alert (item 1 of argv) message (item 2 of argv) as critical buttons {"OK"} default button 1
end run"#;
        Command::new("osascript")
            .arg("-e")
            .arg(script)
            .arg(title)
            .arg(message)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}

#[cfg(any(target_os = "linux", test))]
fn has_linux_graphical_session(
    display: Option<&std::ffi::OsStr>,
    wayland_display: Option<&std::ffi::OsStr>,
) -> bool {
    display.is_some_and(|v| !v.is_empty()) || wayland_display.is_some_and(|v| !v.is_empty())
}

#[cfg(any(target_os = "linux", test))]
fn linux_dialog_command_succeeded(status_code: Option<i32>, stderr: &str) -> bool {
    match status_code {
        Some(0) => true,
        Some(1) => {
            // 用户按 Esc 或点窗口关闭按钮时，kdialog / zenity 通常返回退出码 1；
            // 仅在 stderr 表明无法连接显示服务器或工具初始化失败时才降级到下一个后端。
            let lower = stderr.to_ascii_lowercase();
            let init_failed = [
                "cannot open display",
                "could not connect to display",
                "failed to open display",
                "no display",
                "qt.qpa",
                "cannot initialize",
                "unable to initialize",
                "cannot open connection",
            ]
            .iter()
            .any(|needle| lower.contains(needle));
            !init_failed
        }
        _ => false,
    }
}

#[cfg(target_os = "linux")]
mod platform_alert {
    use std::collections::HashMap;
    use std::process::{Command, Stdio};

    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::Value;

    pub fn show(title: &str, message: &str) -> bool {
        let has_gui = super::has_linux_graphical_session(
            std::env::var_os("DISPLAY").as_deref(),
            std::env::var_os("WAYLAND_DISPLAY").as_deref(),
        );
        if has_gui {
            if try_kdialog(title, message) {
                return true;
            }
            if try_zenity(title, message) {
                return true;
            }
        }
        if try_dbus_notification(title, message) {
            return true;
        }
        try_notify_send(title, message)
    }

    fn try_kdialog(title: &str, message: &str) -> bool {
        Command::new("kdialog")
            .args(["--title", title, "--error", message])
            .stdin(Stdio::null())
            .output()
            .is_ok_and(|output| {
                let stderr = String::from_utf8_lossy(&output.stderr);
                super::linux_dialog_command_succeeded(output.status.code(), &stderr)
            })
    }

    fn try_zenity(title: &str, message: &str) -> bool {
        Command::new("zenity")
            .arg("--error")
            .arg("--no-markup")
            .arg(format!("--title={title}"))
            .arg(format!("--text={message}"))
            .stdin(Stdio::null())
            .output()
            .is_ok_and(|output| {
                let stderr = String::from_utf8_lossy(&output.stderr);
                super::linux_dialog_command_succeeded(output.status.code(), &stderr)
            })
    }

    fn try_dbus_notification(title: &str, message: &str) -> bool {
        let Ok(conn) = Connection::session() else {
            return false;
        };
        let Ok(proxy) = Proxy::new(
            &conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        ) else {
            return false;
        };
        let actions: Vec<&str> = Vec::new();
        let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
        hints.insert("urgency", Value::U8(2));
        hints.insert("desktop-entry", Value::from("snapflow"));
        proxy
            .call_method(
                "Notify",
                &(
                    "SnapFlow",
                    0u32,
                    "dialog-error",
                    title,
                    message,
                    actions,
                    hints,
                    0i32,
                ),
            )
            .is_ok()
    }

    fn try_notify_send(title: &str, message: &str) -> bool {
        Command::new("notify-send")
            .args(["-u", "critical", "-a", "SnapFlow", "--", title, message])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_input() -> FatalDialogPolicyInput {
        FatalDialogPolicyInput {
            is_desktop_launch: true,
            gui_launcher_env: false,
            desktop_launch_env: false,
            console_attachment: ConsoleAttachment::SharedConsole,
            ci_env: false,
            suppress_dialog_env: false,
        }
    }

    #[test]
    fn fatal_dialog_policy_matrix_blocks_cli_ci_and_shared_terminals() {
        // 交互式终端中直接运行 `snapflow desktop start`：不弹窗。
        assert!(!should_show_fatal_dialog(base_input()));

        // 非桌面子命令（如 ocr / models / desktop stop）：即便无终端也不弹窗。
        assert!(!should_show_fatal_dialog(FatalDialogPolicyInput {
            is_desktop_launch: false,
            gui_launcher_env: true,
            console_attachment: ConsoleAttachment::NoConsole,
            ..base_input()
        }));

        // CI 或显式禁用环境变量：永远不弹窗。
        assert!(!should_show_fatal_dialog(FatalDialogPolicyInput {
            gui_launcher_env: true,
            ci_env: true,
            ..base_input()
        }));
        assert!(!should_show_fatal_dialog(FatalDialogPolicyInput {
            desktop_launch_env: true,
            suppress_dialog_env: true,
            ..base_input()
        }));

        // 桌面启动器、.desktop / .app 无控制台或已脱离独立控制台：弹窗。
        assert!(should_show_fatal_dialog(FatalDialogPolicyInput {
            gui_launcher_env: true,
            ..base_input()
        }));
        assert!(should_show_fatal_dialog(FatalDialogPolicyInput {
            desktop_launch_env: true,
            ..base_input()
        }));
        assert!(should_show_fatal_dialog(FatalDialogPolicyInput {
            console_attachment: ConsoleAttachment::DetachedOwned,
            ..base_input()
        }));
        assert!(should_show_fatal_dialog(FatalDialogPolicyInput {
            console_attachment: ConsoleAttachment::NoConsole,
            ..base_input()
        }));
    }

    #[test]
    fn formats_dialog_body_with_and_without_log_path() {
        let with_log = format_fatal_dialog_body(
            "Slint backend init failed",
            Some(Path::new("/tmp/startup.log")),
        );
        assert!(with_log.contains("Slint backend init failed"));
        assert!(with_log.contains("/tmp/startup.log"));
        assert!(with_log.contains("snapflow desktop start"));

        let without_log = format_fatal_dialog_body("  ", None);
        assert!(without_log.contains("unknown error"));
        assert!(!without_log.contains("Error log written"));
    }

    #[test]
    fn linux_graphical_session_and_dialog_exit_classification() {
        use std::ffi::OsStr;

        assert!(!has_linux_graphical_session(None, None));
        assert!(!has_linux_graphical_session(
            Some(OsStr::new("")),
            Some(OsStr::new(""))
        ));
        assert!(has_linux_graphical_session(Some(OsStr::new(":0")), None));
        assert!(has_linux_graphical_session(
            None,
            Some(OsStr::new("wayland-0"))
        ));

        assert!(linux_dialog_command_succeeded(Some(0), ""));
        // Esc / 点击关闭窗口返回 1（无显示错误）视为已展示，不应再弹第二个窗口。
        assert!(linux_dialog_command_succeeded(Some(1), ""));
        assert!(linux_dialog_command_succeeded(
            Some(1),
            "Gtk-Message: 12:00:00: Failed to load module \"canberra-gtk-module\""
        ));
        // 缺少显示服务器 / 初始化失败时返回 1 应降级到下一个后端。
        assert!(!linux_dialog_command_succeeded(
            Some(1),
            "(zenity:123): Gtk-WARNING **: cannot open display: :0"
        ));
        assert!(!linux_dialog_command_succeeded(
            Some(1),
            "qt.qpa.xcb: could not connect to display"
        ));
        assert!(!linux_dialog_command_succeeded(Some(127), ""));
        assert!(!linux_dialog_command_succeeded(None, ""));
    }
}
