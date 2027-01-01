//! KDE 受限 D-Bus 接口所需的桌面文件身份检查。
//!
//! KWin 依据调用进程身份查找对应用户桌面文件；桌面文件必须声明
//! `X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2`。
//! 这里只读取本地文件，不连接 D-Bus，便于在就绪检查阶段快速给出可操作提示。

use std::fs;
use std::path::{Path, PathBuf};

pub const DESKTOP_ID: &str = "snapflow.desktop";
pub const APP_ID: &str = "snapflow";
pub const RESTRICTED_INTERFACE: &str = "org.kde.KWin.ScreenShot2";
pub const RESTRICTED_KEY: &str = "X-KDE-DBUS-Restricted-Interfaces";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopIdentityStatus {
    Ready,
    Missing,
    MissingRestrictedInterface,
    ExecMismatch { configured: Option<String> },
    Unreadable(String),
}

impl DesktopIdentityStatus {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }
}

/// 按 XDG 数据目录优先级列出 `snapflow.desktop` 候选路径。
pub fn desktop_file_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".local/share"))
        });
    if let Some(home) = data_home {
        paths.push(home.join("applications").join(DESKTOP_ID));
    }
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    for dir in data_dirs.split(':').filter(|dir| !dir.trim().is_empty()) {
        let candidate = PathBuf::from(dir).join("applications").join(DESKTOP_ID);
        if !paths.contains(&candidate) {
            paths.push(candidate);
        }
    }
    paths
}

/// 检查当前进程与已安装桌面文件的匹配情况。
pub fn check_desktop_identity() -> DesktopIdentityStatus {
    let current_exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => return DesktopIdentityStatus::Unreadable(format!("current_exe: {error}")),
    };
    let Some(path) = desktop_file_paths().into_iter().find(|path| path.is_file()) else {
        return DesktopIdentityStatus::Missing;
    };
    match fs::read_to_string(&path) {
        Ok(contents) => evaluate_desktop_entry(&contents, &current_exe),
        Err(error) => DesktopIdentityStatus::Unreadable(format!("{}: {error}", path.display())),
    }
}

/// 解析桌面文件键值与 `Exec` 首个参数，并与当前可执行文件路径比较。
pub fn evaluate_desktop_entry(contents: &str, current_exe: &Path) -> DesktopIdentityStatus {
    evaluate_desktop_entry_with_path(
        contents,
        current_exe,
        std::env::var_os("PATH").as_deref(),
    )
}

fn evaluate_desktop_entry_with_path(
    contents: &str,
    current_exe: &Path,
    path_env: Option<&std::ffi::OsStr>,
) -> DesktopIdentityStatus {
    let mut exec: Option<String> = None;
    let mut restricted: Option<String> = None;
    let mut in_desktop_entry = false;
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_desktop_entry = line[1..line.len() - 1].trim() == "Desktop Entry";
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "Exec" => exec = Some(value.trim().to_string()),
            RESTRICTED_KEY => restricted = Some(value.trim().to_string()),
            _ => {}
        }
    }

    let Some(restricted) = restricted else {
        return DesktopIdentityStatus::MissingRestrictedInterface;
    };
    if !restricted
        .split(';')
        .any(|item| item.trim() == RESTRICTED_INTERFACE)
    {
        return DesktopIdentityStatus::MissingRestrictedInterface;
    }

    let Some(exec) = exec else {
        return DesktopIdentityStatus::ExecMismatch { configured: None };
    };
    let configured = first_exec_argument(&exec);
    let Some(configured) = configured else {
        return DesktopIdentityStatus::ExecMismatch { configured: None };
    };
    if executable_paths_match(&configured, current_exe, path_env) {
        DesktopIdentityStatus::Ready
    } else {
        DesktopIdentityStatus::ExecMismatch {
            configured: Some(configured),
        }
    }
}

/// 提取 FreeDesktop `Exec` 行的首个参数，支持双引号与反斜杠转义。
pub fn first_exec_argument(exec: &str) -> Option<String> {
    let mut chars = exec.trim_start().chars().peekable();
    let mut argument = String::new();
    let mut in_quotes = false;
    while let Some(ch) = chars.next() {
        match ch {
            '"' if !in_quotes => in_quotes = true,
            '"' if in_quotes => break,
            '\\' if in_quotes => {
                if let Some(next) = chars.next() {
                    argument.push(next);
                }
            }
            '\\' if !in_quotes => {
                if let Some(next) = chars.next() {
                    argument.push(next);
                }
            }
            c if c.is_whitespace() && !in_quotes => break,
            c => argument.push(c),
        }
    }
    if argument.is_empty() {
        None
    } else {
        Some(argument)
    }
}

fn executable_paths_match(
    configured: &str,
    current_exe: &Path,
    path_env: Option<&std::ffi::OsStr>,
) -> bool {
    if configured.contains('/') {
        return paths_match(Path::new(configured), current_exe);
    }
    let Some(path_env) = path_env else {
        return false;
    };
    for directory in std::env::split_paths(path_env) {
        let candidate = if directory.as_os_str().is_empty() {
            PathBuf::from(configured)
        } else {
            directory.join(configured)
        };
        if !is_executable_file(&candidate) {
            continue;
        }
        return paths_match(&candidate, current_exe);
    }
    false
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    match fs::metadata(path) {
        Ok(metadata) => metadata.is_file() && metadata.permissions().mode() & 0o111 != 0,
        Err(_) => false,
    }
}

fn paths_match(configured: &Path, current_exe: &Path) -> bool {
    if configured == current_exe {
        return true;
    }
    match (fs::canonicalize(configured), fs::canonicalize(current_exe)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(exec: &str, restricted: Option<&str>) -> String {
        let mut text = format!("[Desktop Entry]\nType=Application\nExec={exec}\n");
        if let Some(restricted) = restricted {
            text.push_str(&format!("{RESTRICTED_KEY}={restricted}\n"));
        }
        text
    }

    #[test]
    fn accepts_matching_exec_and_restricted_interface() {
        let text = entry(
            "/usr/bin/snapflow --flag",
            Some("org.kde.KWin.ScreenShot2;org.kde.KWin.Other"),
        );
        let status = evaluate_desktop_entry(&text, Path::new("/usr/bin/snapflow"));
        assert_eq!(status, DesktopIdentityStatus::Ready);
    }

    #[test]
    fn handles_quoted_exec_with_spaces() {
        let text = entry(
            "\"/home/me/My Apps/snapflow\" %U",
            Some("org.kde.KWin.ScreenShot2"),
        );
        let status = evaluate_desktop_entry(&text, Path::new("/home/me/My Apps/snapflow"));
        assert_eq!(status, DesktopIdentityStatus::Ready);
    }

    #[test]
    fn reports_missing_interface_or_exec_mismatch() {
        let no_interface = entry("/usr/bin/snapflow", None);
        assert_eq!(
            evaluate_desktop_entry(&no_interface, Path::new("/usr/bin/snapflow")),
            DesktopIdentityStatus::MissingRestrictedInterface
        );

        let wrong_interface = entry("/usr/bin/snapflow", Some("org.example.Other"));
        assert_eq!(
            evaluate_desktop_entry(&wrong_interface, Path::new("/usr/bin/snapflow")),
            DesktopIdentityStatus::MissingRestrictedInterface
        );

        let wrong_exec = entry("/opt/other/snapflow", Some("org.kde.KWin.ScreenShot2"));
        assert!(matches!(
            evaluate_desktop_entry(&wrong_exec, Path::new("/usr/bin/snapflow")),
            DesktopIdentityStatus::ExecMismatch { .. }
        ));

        // AppImage 真实进程路径位于 /tmp/.mount_*，通常与桌面文件 Exec 不匹配。
        let installed = entry("/usr/bin/snapflow", Some("org.kde.KWin.ScreenShot2"));
        assert!(matches!(
            evaluate_desktop_entry(&installed, Path::new("/tmp/.mount_snapflowAbc/snapflow")),
            DesktopIdentityStatus::ExecMismatch { .. }
        ));
    }

    #[test]
    fn exec_argument_parser_handles_quotes_and_escapes() {
        assert_eq!(
            first_exec_argument("\"/home/me/My Apps/snapflow\" --arg").as_deref(),
            Some("/home/me/My Apps/snapflow")
        );
        assert_eq!(
            first_exec_argument("snapflow %u").as_deref(),
            Some("snapflow")
        );
        assert_eq!(first_exec_argument("   "), None);
    }

    #[test]
    fn ignores_exec_from_desktop_action_sections() {
        let mut text = entry(
            "/usr/bin/snapflow",
            Some("org.kde.KWin.ScreenShot2"),
        );
        text.push_str("\n[Desktop Action Capture]\nExec=/opt/other/snapflow --capture\n");
        assert_eq!(
            evaluate_desktop_entry(&text, Path::new("/usr/bin/snapflow")),
            DesktopIdentityStatus::Ready
        );
    }

    #[test]
    fn resolves_bare_exec_name_through_path() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "snapflow-desktop-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("snapflow-test");
        fs::write(&binary, b"#!/bin/sh\n").unwrap();
        let mut permissions = fs::metadata(&binary).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&binary, permissions).unwrap();

        let text = entry("snapflow-test --arg", Some("org.kde.KWin.ScreenShot2"));
        let status = evaluate_desktop_entry_with_path(
            &text,
            &binary,
            Some(dir.as_os_str()),
        );
        assert_eq!(status, DesktopIdentityStatus::Ready);
        let mismatch = evaluate_desktop_entry_with_path(
            &text,
            Path::new("/usr/bin/other"),
            Some(dir.as_os_str()),
        );
        assert!(matches!(mismatch, DesktopIdentityStatus::ExecMismatch { .. }));

        let _ = fs::remove_dir_all(&dir);
    }
}
