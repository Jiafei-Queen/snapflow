//! Windows GUI 子系统启动器（`snapflow-gui.exe`）。
//!
//! 以 `windows` 子系统运行并附带 `CREATE_NO_WINDOW` 启动同目录的 `snapflow.exe`，
//! 避免双击图标、开始菜单或登录自启时闪现临时控制台窗口（ConPTY），并在启动初期
//! 保留短观察窗口捕获缺 DLL 等硬崩溃。

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod startup_log;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const DESKTOP_LAUNCH_ENV: &str = "SNAPFLOW_DESKTOP_LAUNCH";
const GUI_LAUNCHER_ENV: &str = "SNAPFLOW_GUI_LAUNCHER";
const NO_ERROR_DIALOG_ENV: &str = "SNAPFLOW_NO_ERROR_DIALOG";

/// `snapflow.exe` 已向用户弹出原生错误框时使用的约定退出码。
const EXIT_CODE_REPORTED: i32 = 2;

const EARLY_EXIT_WATCH_WINDOW: Duration = Duration::from_secs(2);
const EARLY_EXIT_POLL_INTERVAL: Duration = Duration::from_millis(50);

const STATUS_DLL_NOT_FOUND: u32 = 0xC000_0135;
const STATUS_INVALID_IMAGE_FORMAT: u32 = 0xC000_007B;
const STATUS_ACCESS_VIOLATION: u32 = 0xC000_0005;

#[cfg(target_os = "windows")]
const TARGET_BINARY_NAME: &str = "snapflow.exe";
#[cfg(not(target_os = "windows"))]
const TARGET_BINARY_NAME: &str = "snapflow";

/// 启动 `snapflow` 子进程所需的路径、参数与环境开关。
#[derive(Debug, PartialEq, Eq)]
struct LaunchSpec {
    target: PathBuf,
    args: Vec<OsString>,
    set_desktop_launch_env: bool,
    set_gui_launcher_env: bool,
}

fn resolve_target_binary(launcher_exe: &Path, target_name: &str) -> Result<PathBuf, String> {
    let dir = launcher_exe.parent().ok_or_else(|| {
        format!(
            "cannot determine directory of launcher executable: {}",
            launcher_exe.display()
        )
    })?;
    if dir.as_os_str().is_empty() {
        return Ok(PathBuf::from(target_name));
    }
    Ok(dir.join(target_name))
}

fn build_launch_spec(
    launcher_exe: &Path,
    raw_args: Vec<OsString>,
    target_name: &str,
) -> Result<LaunchSpec, String> {
    let target = resolve_target_binary(launcher_exe, target_name)?;
    let set_desktop_launch_env = raw_args.is_empty();
    Ok(LaunchSpec {
        target,
        args: raw_args,
        set_desktop_launch_env,
        set_gui_launcher_env: true,
    })
}

/// 启动失败信息，由 `main` 统一写入 `startup.log` 并向用户弹窗。
///
/// 启动器在 `snapflow.exe` 尚未执行任何代码的加载器级失败（缺 DLL 等）时是唯一
/// 能记录故障的进程，因此日志落盘由启动器负责。
#[derive(Debug, PartialEq, Eq)]
struct LaunchFailure {
    kind: &'static str,
    detail: String,
}

impl LaunchFailure {
    fn launcher_error(detail: impl Into<String>) -> Self {
        Self {
            kind: "launcher_error",
            detail: detail.into(),
        }
    }

    fn early_exit(detail: impl Into<String>) -> Self {
        Self {
            kind: "early_exit",
            detail: detail.into(),
        }
    }
}

/// 按启动参数推断与主程序 `DesktopLaunchMode::label()` 一致的日志模式标签。
fn launch_mode_label(args: &[OsString]) -> &'static str {
    let Some(first) = args.first().and_then(|arg| arg.to_str()) else {
        // 无参数启动由启动器注入 `SNAPFLOW_DESKTOP_LAUNCH=1`，等价于桌面启动。
        return "desktop start";
    };
    match (first, args.get(1).and_then(|arg| arg.to_str())) {
        ("desktop", Some("start")) => "desktop start",
        ("desktop", Some("console")) => "desktop console",
        ("desktop", Some("background")) => "desktop background",
        ("desktop", Some("capture")) => "desktop capture",
        _ => "cli",
    }
}

/// 在错误说明末尾追加实际写入成功的日志路径；写入失败时不提示不存在的路径。
fn format_failure_dialog(detail: &str, log_path: Option<&Path>) -> String {
    let mut message = detail.to_string();
    if let Some(log) = log_path {
        message.push_str(&format!("\n\nStartup log written to:\n{}", log.display()));
    }
    message
}

fn classify_early_exit(code: Option<i32>, target: &Path) -> Option<String> {
    match code {
        Some(0) | Some(EXIT_CODE_REPORTED) => None,
        Some(raw) => {
            let unsigned = raw as u32;
            let headline = match unsigned {
                STATUS_DLL_NOT_FOUND => {
                    "SnapFlow could not start: a required runtime DLL is missing (error code 0xC0000135).\nReinstall SnapFlow, or check that the runtime DLLs in the installation directory are intact.".to_string()
                }
                STATUS_INVALID_IMAGE_FORMAT => {
                    "SnapFlow could not start: the executable or a runtime DLL has an incompatible architecture or is corrupted (error code 0xC000007B).\nReinstall the version that matches your Windows architecture.".to_string()
                }
                STATUS_ACCESS_VIOLATION => {
                    "SnapFlow crashed during startup (access violation 0xC0000005).\nTry restarting your computer or reinstalling SnapFlow.".to_string()
                }
                101 => {
                    "SnapFlow hit an unexpected internal error during startup (exit code 101).\nRun `snapflow desktop start` in a terminal for details.".to_string()
                }
                _ => format!(
                    "SnapFlow exited unexpectedly right after startup (exit code {raw} / 0x{unsigned:08X}).\nRun `snapflow desktop start` in a terminal for detailed output."
                ),
            };
            Some(append_program_path(headline, target))
        }
        None => Some(append_program_path(
            "SnapFlow was terminated unexpectedly by the system.\nRun `snapflow desktop start` in a terminal for detailed output."
                .to_string(),
            target,
        )),
    }
}

fn append_program_path(mut message: String, target: &Path) -> String {
    message.push_str(&format!("\n\nProgram path:\n{}", target.display()));
    message
}

fn observe_early_exit(
    child: &mut Child,
    target: &Path,
    window: Duration,
    poll_interval: Duration,
) -> Result<(), LaunchFailure> {
    let deadline = Instant::now() + window;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if let Some(detail) = classify_early_exit(status.code(), target) {
                    return Err(LaunchFailure::early_exit(detail));
                }
                return Ok(());
            }
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    return Ok(());
                }
                thread::sleep(poll_interval.min(deadline - now));
            }
            Err(_) => return Ok(()),
        }
    }
}

fn spawn_target(spec: &LaunchSpec) -> Result<(), LaunchFailure> {
    if !spec.target.is_file() {
        return Err(LaunchFailure::launcher_error(format!(
            "SnapFlow executable was not found next to the launcher:\n{}",
            spec.target.display()
        )));
    }

    let mut command = Command::new(&spec.target);
    // 保持标准流重定向到空设备，避免启动器在观察窗口结束后退出导致子进程写管道触发 BrokenPipe。
    command
        .args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    if spec.set_desktop_launch_env {
        command.env(DESKTOP_LAUNCH_ENV, "1");
    }
    if spec.set_gui_launcher_env {
        command.env(GUI_LAUNCHER_ENV, "1");
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        suppress_loader_error_dialogs();
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = command.spawn().map_err(|error| {
        LaunchFailure::launcher_error(format!(
            "Failed to start {}:\n{error}",
            spec.target.display()
        ))
    })?;

    observe_early_exit(
        &mut child,
        &spec.target,
        EARLY_EXIT_WATCH_WINDOW,
        EARLY_EXIT_POLL_INTERVAL,
    )
}

#[cfg(target_os = "windows")]
fn suppress_loader_error_dialogs() {
    use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetErrorMode};
    // 抑制 Windows 加载器在缺 DLL 等硬错误时先弹系统英文框；该错误模式由子进程继承，
    // 统一由 snapflow-gui 弹出中文 MessageBoxW。
    // SAFETY: SetErrorMode 为无指针参数的进程级 Win32 API。
    unsafe {
        let previous = SetErrorMode(SEM_FAILCRITICALERRORS);
        SetErrorMode(previous | SEM_FAILCRITICALERRORS);
    }
}

fn parse_truthy_env(value: Option<&str>) -> bool {
    matches!(
        value.map(str::trim),
        Some(v) if v == "1" || v.eq_ignore_ascii_case("true")
    )
}

fn dialogs_suppressed() -> bool {
    let ci = std::env::var_os("CI").is_some_and(|v| !v.is_empty());
    let opt_out = parse_truthy_env(std::env::var(NO_ERROR_DIALOG_ENV).ok().as_deref());
    ci || opt_out
}

#[cfg(target_os = "windows")]
fn report_error(message: &str) {
    if dialogs_suppressed() {
        eprintln!("snapflow-gui: {message}");
        return;
    }
    use std::ptr::null_mut;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
    };

    let wide_title: Vec<u16> = "SnapFlow failed to start"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let wide_msg: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: 两个指针均指向含 NUL 结尾的 UTF-16 缓冲区，窗口句柄可为空。
    unsafe {
        MessageBoxW(
            null_mut(),
            wide_msg.as_ptr(),
            wide_title.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn report_error(message: &str) {
    let _ = dialogs_suppressed();
    eprintln!("snapflow-gui: {message}");
}

/// 写入启动日志并弹出（或按环境变量静默）启动失败提示。
///
/// 即使 `CI` / `SNAPFLOW_NO_ERROR_DIALOG` 抑制了弹窗也会写日志，与主程序
/// `fatal_alert::report_fatal_error` 的行为保持一致。
fn report_failure(failure: &LaunchFailure, mode: &str) {
    let log_path = startup_log::append_entry(failure.kind, mode, &failure.detail);
    let message = format_failure_dialog(&failure.detail, log_path.as_deref());
    report_error(&message);
}

fn run() -> Result<(), LaunchFailure> {
    let launcher_exe = std::env::current_exe().map_err(|error| {
        LaunchFailure::launcher_error(format!("Failed to locate snapflow-gui executable: {error}"))
    })?;
    let raw_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let spec = build_launch_spec(&launcher_exe, raw_args, TARGET_BINARY_NAME)
        .map_err(LaunchFailure::launcher_error)?;
    spawn_target(&spec)
}

fn main() -> ExitCode {
    let raw_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let mode = launch_mode_label(&raw_args);
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            report_failure(&failure, mode);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_args_launches_sibling_binary_with_desktop_launch_env() {
        let launcher = Path::new("/opt/SnapFlow/snapflow-gui.exe");
        let spec = build_launch_spec(launcher, Vec::new(), "snapflow.exe").unwrap();
        assert_eq!(spec.target, PathBuf::from("/opt/SnapFlow/snapflow.exe"));
        assert!(spec.args.is_empty());
        assert!(spec.set_desktop_launch_env);
        assert!(spec.set_gui_launcher_env);
    }

    #[test]
    fn explicit_args_are_forwarded_without_injecting_desktop_launch_env() {
        let launcher = Path::new("/opt/SnapFlow/snapflow-gui.exe");
        let args = vec![OsString::from("desktop"), OsString::from("start")];
        let spec = build_launch_spec(launcher, args.clone(), "snapflow.exe").unwrap();
        assert_eq!(spec.target, PathBuf::from("/opt/SnapFlow/snapflow.exe"));
        assert_eq!(spec.args, args);
        assert!(!spec.set_desktop_launch_env);
        assert!(spec.set_gui_launcher_env);
    }

    #[test]
    fn spawn_target_reports_missing_sibling_binary() {
        let spec = LaunchSpec {
            target: PathBuf::from("/nonexistent/snapflow-missing/snapflow.exe"),
            args: Vec::new(),
            set_desktop_launch_env: true,
            set_gui_launcher_env: true,
        };
        let err = spawn_target(&spec).unwrap_err();
        assert_eq!(err.kind, "launcher_error");
        assert!(err.detail.contains("was not found"));
    }

    #[test]
    fn classify_early_exit_ignores_clean_and_reported_exits_and_explains_crashes() {
        let target = Path::new(r"C:\Program Files\SnapFlow\snapflow.exe");

        assert!(classify_early_exit(Some(0), target).is_none());
        assert!(classify_early_exit(Some(EXIT_CODE_REPORTED), target).is_none());

        let dll = classify_early_exit(Some(STATUS_DLL_NOT_FOUND as i32), target)
            .expect("missing DLL should report");
        assert!(dll.contains("0xC0000135"));
        assert!(dll.contains("DLL"));
        assert!(dll.contains(r"C:\Program Files\SnapFlow\snapflow.exe"));
        assert!(!dll.contains("startup.log"));

        let bad_img = classify_early_exit(Some(STATUS_INVALID_IMAGE_FORMAT as i32), target)
            .expect("invalid image format should report");
        assert!(bad_img.contains("0xC000007B"));

        let av = classify_early_exit(Some(STATUS_ACCESS_VIOLATION as i32), target)
            .expect("access violation should report");
        assert!(av.contains("0xC0000005"));

        let panic = classify_early_exit(Some(101), target).expect("panic exit code should report");
        assert!(panic.contains("101"));

        let generic =
            classify_early_exit(Some(1), target).expect("unexpected exit 1 should report");
        assert!(generic.contains("exit code 1"));
    }

    #[test]
    fn failure_dialog_only_mentions_log_path_when_written() {
        let detail = "missing DLL";
        let log = Path::new(r"C:\Users\t\AppData\Local\SnapFlow\Logs\startup.log");

        let with_log = format_failure_dialog(detail, Some(log));
        assert!(with_log.contains("missing DLL"));
        assert!(with_log.contains("Startup log written to"));
        assert!(with_log.contains(r"C:\Users\t\AppData\Local\SnapFlow\Logs\startup.log"));

        let without_log = format_failure_dialog(detail, None);
        assert_eq!(without_log, detail);
        assert!(!without_log.contains("startup.log"));
    }

    #[test]
    fn launch_mode_label_matches_main_desktop_modes() {
        let args = |items: &[&str]| items.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(launch_mode_label(&args(&[])), "desktop start");
        assert_eq!(
            launch_mode_label(&args(&["desktop", "start"])),
            "desktop start"
        );
        assert_eq!(
            launch_mode_label(&args(&["desktop", "console"])),
            "desktop console"
        );
        assert_eq!(
            launch_mode_label(&args(&["desktop", "background"])),
            "desktop background"
        );
        assert_eq!(
            launch_mode_label(&args(&["desktop", "capture"])),
            "desktop capture"
        );
        assert_eq!(launch_mode_label(&args(&["ocr"])), "cli");
    }

    #[test]
    fn parse_truthy_env_is_case_insensitive() {
        assert!(parse_truthy_env(Some("1")));
        assert!(parse_truthy_env(Some(" true ")));
        assert!(parse_truthy_env(Some("TrUe")));
        assert!(!parse_truthy_env(Some("0")));
        assert!(!parse_truthy_env(Some("false")));
        assert!(!parse_truthy_env(None));
    }
}
