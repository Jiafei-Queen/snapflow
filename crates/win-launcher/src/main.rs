//! Windows GUI 子系统启动器（`snapflow-gui.exe`）。
//!
//! 以 `windows` 子系统运行并附带 `CREATE_NO_WINDOW` 启动同目录的 `snapflow.exe`，
//! 避免双击图标、开始菜单或登录自启时闪现临时控制台窗口（ConPTY）。

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const DESKTOP_LAUNCH_ENV: &str = "SNAPFLOW_DESKTOP_LAUNCH";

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
    })
}

fn spawn_target(spec: &LaunchSpec) -> Result<(), String> {
    if !spec.target.is_file() {
        return Err(format!(
            "SnapFlow executable was not found next to the launcher:\n{}",
            spec.target.display()
        ));
    }

    let mut command = Command::new(&spec.target);
    command
        .args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    if spec.set_desktop_launch_env {
        command.env(DESKTOP_LAUNCH_ENV, "1");
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Failed to start {}:\n{error}", spec.target.display()))
}

#[cfg(target_os = "windows")]
fn report_error(message: &str) {
    use std::ptr::null_mut;
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    let wide_title: Vec<u16> = "SnapFlow"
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
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn report_error(message: &str) {
    eprintln!("snapflow-gui: {message}");
}

fn run() -> Result<(), String> {
    let launcher_exe = std::env::current_exe()
        .map_err(|error| format!("Failed to locate snapflow-gui executable: {error}"))?;
    let raw_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let spec = build_launch_spec(&launcher_exe, raw_args, TARGET_BINARY_NAME)?;
    spawn_target(&spec)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            report_error(&message);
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
    }

    #[test]
    fn explicit_args_are_forwarded_without_injecting_desktop_launch_env() {
        let launcher = Path::new("/opt/SnapFlow/snapflow-gui.exe");
        let args = vec![OsString::from("desktop"), OsString::from("start")];
        let spec = build_launch_spec(launcher, args.clone(), "snapflow.exe").unwrap();
        assert_eq!(spec.target, PathBuf::from("/opt/SnapFlow/snapflow.exe"));
        assert_eq!(spec.args, args);
        assert!(!spec.set_desktop_launch_env);
    }

    #[test]
    fn spawn_target_reports_missing_sibling_binary() {
        let spec = LaunchSpec {
            target: PathBuf::from("/nonexistent/snapflow-missing/snapflow.exe"),
            args: Vec::new(),
            set_desktop_launch_env: true,
        };
        let err = spawn_target(&spec).unwrap_err();
        assert!(err.contains("was not found"));
    }
}
