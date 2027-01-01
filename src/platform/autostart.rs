//! 开机自启：按平台写入登录项或桌面自启文件。
//!
//! 自启命令固定为 `<当前可执行文件> desktop start`，是否打开控制台遵循 `[general] open_console_on_launch`。

use std::io;
#[cfg(unix)]
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(any(target_os = "windows", test))]
const WINDOWS_GUI_LAUNCHER: &str = "snapflow-gui.exe";

/// Windows 安装版将 `snapflow-gui.exe` 与 `snapflow.exe` 放在同一目录。
/// 登录自启优先指向前者，避免启动时闪现临时控制台窗口；便携单二进制无此文件，保持原路径。
#[cfg(any(target_os = "windows", test))]
fn resolve_windows_autostart_exe(exe: &Path) -> PathBuf {
    if let Some(candidate) = exe.parent().map(|dir| dir.join(WINDOWS_GUI_LAUNCHER))
        && candidate.is_file()
    {
        return candidate;
    }
    exe.to_path_buf()
}

#[cfg(unix)]
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, thiserror::Error)]
pub enum AutostartError {
    #[error("launch at login is not implemented on this platform")]
    Unsupported,
    #[error("cannot determine autostart location: {0}")]
    NoLocation(&'static str),
    #[error("failed to update autostart entry: {0}")]
    Io(#[from] io::Error),
    #[error("failed to register autostart entry: {0}")]
    Register(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutostartSupport {
    /// 系统支持应用直接切换登录自启动。
    Managed,
    /// 当前桌面/合成器不读取系统自启动项，需将片段加入桌面配置文件。
    ConfigSnippet { summary: String, snippet: String },
}

pub fn support() -> AutostartSupport {
    platform::support()
}

pub fn is_enabled() -> bool {
    platform::is_enabled()
}

pub fn set_enabled(enabled: bool) -> Result<(), AutostartError> {
    platform::set_enabled(enabled)
}

pub fn entry_path() -> Option<PathBuf> {
    platform::entry_path()
}

/// 在目标文件同目录写入临时文件并原子替换，失败时保留原文件。
#[cfg(unix)]
fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("entry");
    let mut last_error = None;
    for _ in 0..16 {
        let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".{name}.{}.{}.tmp", std::process::id(), nonce));
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                last_error = Some(error);
                continue;
            }
            Err(error) => return Err(error),
        };
        let result = (|| {
            file.write_all(contents)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temp, path)
        })();
        if let Err(error) = result {
            let _ = std::fs::remove_file(&temp);
            return Err(error);
        }
        return Ok(());
    }
    Err(last_error.unwrap_or_else(|| io::Error::other("cannot create temporary autostart file")))
}

#[cfg(target_os = "macos")]
mod platform {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    use super::{AutostartError, write_atomic};

    const LABEL: &str = "com.snapflow.app";
    const PLIST_TEMPLATE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{label}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
        <string>desktop</string>
        <string>start</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#;

    pub fn support() -> super::AutostartSupport {
        super::AutostartSupport::Managed
    }

    pub fn entry_path() -> Option<PathBuf> {
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("LaunchAgents")
                .join(format!("{LABEL}.plist")),
        )
    }

    pub fn is_enabled() -> bool {
        entry_path().is_some_and(|path| path.is_file())
    }

    pub fn set_enabled(enabled: bool) -> Result<(), AutostartError> {
        let path = entry_path().ok_or(AutostartError::NoLocation("HOME"))?;
        if !enabled {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            // 当前进程可能正是该 job 拉起的实例；bootout 自己会终止进程。
            if service_loaded() && service_pid() != Some(std::process::id()) {
                let _ = launchctl(&["bootout", "--wait", &service_target()]);
            }
            return Ok(());
        }

        let exe = std::env::current_exe()?;
        let escaped = escape_plist(&exe.to_string_lossy());
        let contents = PLIST_TEMPLATE
            .replace("{label}", LABEL)
            .replace("{exe}", &escaped);
        let previous = match fs::read(&path) {
            Ok(data) => Some(data),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let was_loaded = service_loaded();
        let loaded_by_self = was_loaded && service_pid() == Some(std::process::id());
        write_atomic(&path, contents.as_bytes())?;
        if loaded_by_self {
            // 不能卸载当前进程所属 job；新 plist 已就位，下次登录生效。
            return Ok(());
        }
        if was_loaded && launchctl(&["bootout", "--wait", &service_target()]).is_err() {
            restore_previous(&path, previous.as_deref(), true);
            return Err(AutostartError::Register("launchctl bootout failed".into()));
        }
        if launchctl(&["bootstrap", &domain_target(), &path.to_string_lossy()]).is_err()
            || !service_loaded()
        {
            if service_loaded() && service_pid() != Some(std::process::id()) {
                let _ = launchctl(&["bootout", "--wait", &service_target()]);
            }
            restore_previous(&path, previous.as_deref(), was_loaded);
            return Err(AutostartError::Register(
                "launchctl bootstrap failed".into(),
            ));
        }
        Ok(())
    }

    fn restore_previous(path: &std::path::Path, previous: Option<&[u8]>, was_loaded: bool) {
        match previous {
            Some(data) => {
                if write_atomic(path, data).is_ok()
                    && was_loaded
                    && service_pid() != Some(std::process::id())
                {
                    let _ = launchctl(&["bootstrap", &domain_target(), &path.to_string_lossy()]);
                }
            }
            None => {
                let _ = fs::remove_file(path);
            }
        }
    }

    fn service_loaded() -> bool {
        launchctl(&["print", &service_target()]).is_ok()
    }

    fn service_pid() -> Option<u32> {
        let output = Command::new("launchctl")
            .args(["print", &service_target()])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        parse_service_pid(&String::from_utf8_lossy(&output.stdout))
    }

    fn parse_service_pid(output: &str) -> Option<u32> {
        output.lines().find_map(|line| {
            let value = line.trim().strip_prefix("pid = ")?;
            value.trim().parse().ok()
        })
    }

    fn domain_target() -> String {
        let uid = unsafe { getuid() };
        format!("gui/{uid}")
    }

    fn service_target() -> String {
        format!("{}/{LABEL}", domain_target())
    }

    unsafe extern "C" {
        fn getuid() -> u32;
    }

    fn launchctl(args: &[&str]) -> Result<(), ()> {
        let status = Command::new("launchctl").args(args).status();
        match status {
            Ok(status) if status.success() => Ok(()),
            _ => Err(()),
        }
    }

    pub(super) fn escape_plist(value: &str) -> String {
        value
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    #[cfg(test)]
    mod tests {
        use super::parse_service_pid;

        #[test]
        fn parses_loaded_service_pid() {
            let output = "gui/501/com.snapflow.app = {\n\tstate = running\n\tpid = 4321\n}\n";
            assert_eq!(parse_service_pid(output), Some(4321));
            assert_eq!(parse_service_pid("gui/501/com.snapflow.app = {\n}\n"), None);
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::{AutostartError, AutostartSupport, write_atomic};
    #[cfg(target_os = "linux")]
    use crate::platform::linux::hotkeys::external::shell_quote_arg;
    #[cfg(target_os = "linux")]
    use crate::platform::linux::session::{DesktopEnvironment, LinuxSession};

    /// 按 FreeDesktop Desktop Entry 规范转义 `Exec` 的单个参数。
    ///
    /// 依次处理：
    /// 1. 含空格或保留字符时用双引号包裹并转义 `"`、`` ` ``、`$`、`\`；
    /// 2. 将字段码 `%` 转义为 `%%`；
    /// 3. 按 `.desktop` 字符串值规则把 `\` 转义为 `\\`。
    pub(super) fn escape_desktop_exec_arg(arg: &str) -> String {
        let needs_quotes = arg.is_empty()
            || arg.chars().any(|ch| {
                matches!(
                    ch,
                    ' ' | '\t'
                        | '\n'
                        | '"'
                        | '\''
                        | '\\'
                        | '>'
                        | '<'
                        | '~'
                        | '|'
                        | '&'
                        | ';'
                        | '$'
                        | '*'
                        | '?'
                        | '#'
                        | '('
                        | ')'
                        | '`'
                )
            });

        let exec_quoted = if needs_quotes {
            let mut quoted = String::with_capacity(arg.len() + 4);
            quoted.push('"');
            for ch in arg.chars() {
                if matches!(ch, '"' | '`' | '$' | '\\') {
                    quoted.push('\\');
                }
                quoted.push(ch);
            }
            quoted.push('"');
            quoted
        } else {
            arg.to_string()
        };

        let percent_escaped = exec_quoted.replace('%', "%%");
        percent_escaped.replace('\\', "\\\\")
    }

    pub(super) fn render_desktop_entry(exe: &Path) -> String {
        let exec_arg = escape_desktop_exec_arg(&exe.to_string_lossy());
        format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Version=1.0\n\
             Name=SnapFlow\n\
             Comment=Local screenshot OCR and translation\n\
             Exec={exec_arg} desktop start\n\
             Icon=snapflow\n\
             Terminal=false\n\
             StartupWMClass=snapflow\n\
             X-GNOME-Autostart-enabled=true\n"
        )
    }

    #[cfg(target_os = "linux")]
    pub(super) fn support_for_session(session: &LinuxSession, exe: &Path) -> AutostartSupport {
        let quoted = shell_quote_arg(&exe.to_string_lossy());
        match session.desktop {
            DesktopEnvironment::Sway => AutostartSupport::ConfigSnippet {
                summary: "sway 不读取 XDG 自启动目录，请将以下配置加入 ~/.config/sway/config："
                    .into(),
                snippet: format!("exec {quoted} desktop start"),
            },
            DesktopEnvironment::Hyprland if !session.uwsm_or_systemd => {
                AutostartSupport::ConfigSnippet {
                    summary: "Hyprland 非 UWSM/systemd 会话不自动执行 XDG 自启动，请将以下配置加入 hyprland.conf："
                        .into(),
                    snippet: format!("exec-once = {quoted} desktop start"),
                }
            }
            _ => AutostartSupport::Managed,
        }
    }

    pub fn support() -> AutostartSupport {
        #[cfg(target_os = "linux")]
        {
            let session = LinuxSession::detect();
            let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("snapflow"));
            support_for_session(&session, &exe)
        }
        #[cfg(not(target_os = "linux"))]
        {
            AutostartSupport::Managed
        }
    }

    pub fn entry_path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join(".config"))
            })?;
        Some(base.join("autostart").join("snapflow.desktop"))
    }

    pub fn is_enabled() -> bool {
        if !matches!(support(), AutostartSupport::Managed) {
            return false;
        }
        entry_path().is_some_and(|path| path.is_file())
    }

    pub fn set_enabled(enabled: bool) -> Result<(), AutostartError> {
        if enabled && !matches!(support(), AutostartSupport::Managed) {
            return Err(AutostartError::Unsupported);
        }
        let path = entry_path().ok_or(AutostartError::NoLocation("XDG_CONFIG_HOME or HOME"))?;
        if !enabled {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            return Ok(());
        }
        let exe = std::env::current_exe()?;
        let contents = render_desktop_entry(&exe);
        write_atomic(&path, contents.as_bytes())?;
        Ok(())
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::io;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE,
        RegCloseKey, RegCreateKeyW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW,
    };

    use super::AutostartError;

    const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE_NAME: &str = "SnapFlow";

    struct RegistryKey(HKEY);

    impl Drop for RegistryKey {
        fn drop(&mut self) {
            // SAFETY: 句柄由 RegOpenKeyExW 或 RegCreateKeyExW 成功返回。
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 构造 Run 值的数据：`"<exe>" desktop start`，含结尾 NUL；路径始终加引号以支持空格与中文。
    pub(super) fn command_line(exe: &Path) -> Vec<u16> {
        let mut command = Vec::new();
        command.push(u16::from(b'"'));
        command.extend(exe.as_os_str().encode_wide());
        command.extend("\" desktop start".encode_utf16());
        command.push(0);
        command
    }

    fn registry_error(operation: &str, status: u32) -> AutostartError {
        let error = io::Error::from_raw_os_error(status as i32);
        AutostartError::Register(format!("{operation} failed: {error}"))
    }

    fn open_key(access: u32) -> Result<Option<RegistryKey>, u32> {
        let subkey = wide(RUN_SUBKEY);
        let mut key = null_mut();
        // SAFETY: 子键为 NUL 结尾的 UTF-16，输出句柄指向栈上有效存储。
        let status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, access, &mut key) };
        match status {
            ERROR_SUCCESS => Ok(Some(RegistryKey(key))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            _ => Err(status),
        }
    }

    pub fn support() -> super::AutostartSupport {
        super::AutostartSupport::Managed
    }

    pub fn entry_path() -> Option<PathBuf> {
        // Windows 自启项保存在注册表 Run 项中，没有对应的文件路径。
        None
    }

    pub fn is_enabled() -> bool {
        let Ok(Some(key)) = open_key(KEY_QUERY_VALUE) else {
            return false;
        };
        let value_name = wide(VALUE_NAME);
        let mut value_type: REG_VALUE_TYPE = 0;
        let mut size = 0u32;
        // SAFETY: key 有效、value_name 为 NUL 结尾 UTF-16，此处只查询类型与大小。
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                value_name.as_ptr(),
                null(),
                &mut value_type,
                null_mut(),
                &mut size,
            )
        };
        status == ERROR_SUCCESS && value_type == REG_SZ && size > 0
    }

    pub fn set_enabled(enabled: bool) -> Result<(), AutostartError> {
        if !enabled {
            return disable();
        }
        let exe = super::resolve_windows_autostart_exe(&std::env::current_exe()?);
        let command = command_line(&exe);
        let subkey = wide(RUN_SUBKEY);
        let value_name = wide(VALUE_NAME);
        let mut key = null_mut();
        // SAFETY: 子键为 NUL 结尾 UTF-16，输出句柄指向栈上有效存储。
        let status = unsafe { RegCreateKeyW(HKEY_CURRENT_USER, subkey.as_ptr(), &mut key) };
        if status != ERROR_SUCCESS {
            return Err(registry_error("RegCreateKeyW", status));
        }
        let key = RegistryKey(key);
        let bytes = (command.len() * size_of::<u16>()) as u32;
        // SAFETY: command 为含结尾 NUL 的 UTF-16 字符串，字节长度与切片一致。
        let status = unsafe {
            RegSetValueExW(
                key.0,
                value_name.as_ptr(),
                0,
                REG_SZ,
                command.as_ptr().cast::<u8>(),
                bytes,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(registry_error("RegSetValueExW", status));
        }
        Ok(())
    }

    fn disable() -> Result<(), AutostartError> {
        let key = match open_key(KEY_SET_VALUE) {
            Ok(Some(key)) => key,
            Ok(None) => return Ok(()),
            Err(status) => return Err(registry_error("RegOpenKeyExW", status)),
        };
        let value_name = wide(VALUE_NAME);
        // SAFETY: key 有效、value_name 为 NUL 结尾 UTF-16。
        let status = unsafe { RegDeleteValueW(key.0, value_name.as_ptr()) };
        match status {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
            _ => Err(registry_error("RegDeleteValueW", status)),
        }
    }
}

#[cfg(not(any(unix, target_os = "windows")))]
mod platform {
    use std::path::PathBuf;

    use super::AutostartError;

    pub fn support() -> super::AutostartSupport {
        super::AutostartSupport::Managed
    }

    pub fn entry_path() -> Option<PathBuf> {
        None
    }

    pub fn is_enabled() -> bool {
        false
    }

    pub fn set_enabled(_enabled: bool) -> Result<(), AutostartError> {
        Err(AutostartError::Unsupported)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::write_atomic;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("snapflow-autostart-{name}-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn atomic_write_replaces_file_without_leaving_temps() {
        let dir = temp_dir("atomic");
        let path = dir.join("entry.plist");
        fs::write(&path, b"old").unwrap();
        write_atomic(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("entry.plist")]);
        fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::AutostartSupport;
    use super::platform::{escape_desktop_exec_arg, render_desktop_entry, support_for_session};
    use crate::platform::linux::session::{EnvSnapshot, LinuxSession};
    use std::path::Path;

    #[test]
    fn desktop_exec_escapes_spaces_quotes_backslashes_dollars_and_percent() {
        assert_eq!(
            escape_desktop_exec_arg("/usr/bin/snapflow"),
            "/usr/bin/snapflow"
        );
        assert_eq!(
            escape_desktop_exec_arg("/opt/My Apps/snapflow"),
            "\"/opt/My Apps/snapflow\""
        );
        assert_eq!(
            escape_desktop_exec_arg(r#"/tmp/a"b\c$d%e/snapflow"#),
            r#""/tmp/a\\"b\\\\c\\$d%%e/snapflow""#
        );
        let desktop = render_desktop_entry(Path::new("/opt/My Apps/snapflow"));
        assert!(desktop.contains("Exec=\"/opt/My Apps/snapflow\" desktop start\n"));
        assert!(desktop.contains("Icon=snapflow\n"));
        assert!(desktop.contains("StartupWMClass=snapflow\n"));
        assert!(desktop.contains("Terminal=false\n"));
    }

    #[test]
    fn autostart_support_matches_desktop_session_capabilities() {
        let exe = Path::new("/opt/My Apps/snapflow");

        let kde = LinuxSession::detect_from(&EnvSnapshot {
            xdg_session_type: Some("wayland".into()),
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("KDE".into()),
            ..EnvSnapshot::default()
        });
        assert_eq!(support_for_session(&kde, exe), AutostartSupport::Managed);

        let hypr_uwsm = LinuxSession::detect_from(&EnvSnapshot {
            xdg_session_type: Some("wayland".into()),
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("Hyprland".into()),
            uwsm_finalize_varnames: Some("WAYLAND_DISPLAY".into()),
            ..EnvSnapshot::default()
        });
        assert_eq!(
            support_for_session(&hypr_uwsm, exe),
            AutostartSupport::Managed
        );

        let hypr_raw = LinuxSession::detect_from(&EnvSnapshot {
            xdg_session_type: Some("wayland".into()),
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("Hyprland".into()),
            ..EnvSnapshot::default()
        });
        match support_for_session(&hypr_raw, exe) {
            AutostartSupport::ConfigSnippet { snippet, .. } => {
                assert_eq!(snippet, "exec-once = '/opt/My Apps/snapflow' desktop start");
            }
            AutostartSupport::Managed => panic!("raw Hyprland must not fake XDG autostart"),
        }

        let sway = LinuxSession::detect_from(&EnvSnapshot {
            xdg_session_type: Some("wayland".into()),
            wayland_display: Some("wayland-0".into()),
            swaysock: Some("/run/user/1000/sway.sock".into()),
            ..EnvSnapshot::default()
        });
        match support_for_session(&sway, exe) {
            AutostartSupport::ConfigSnippet { snippet, .. } => {
                assert_eq!(snippet, "exec '/opt/My Apps/snapflow' desktop start");
            }
            AutostartSupport::Managed => panic!("sway must not fake XDG autostart"),
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    #[test]
    fn plist_escapes_xml_special_characters() {
        assert_eq!(super::platform::escape_plist("a&b<c>"), "a&amp;b&lt;c&gt;");
    }
}

#[cfg(test)]
mod windows_autostart_resolution_tests {
    use super::resolve_windows_autostart_exe;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("snapflow-autostart-{name}-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn keeps_original_exe_for_portable_layout_without_gui_wrapper() {
        let dir = temp_dir("win-portable");
        let exe = dir.join("snapflow.exe");
        fs::write(&exe, b"").unwrap();
        assert_eq!(resolve_windows_autostart_exe(&exe), exe);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn prefers_sibling_gui_wrapper_for_installed_layout() {
        let dir = temp_dir("win-installed");
        let exe = dir.join("snapflow.exe");
        let gui = dir.join("snapflow-gui.exe");
        fs::write(&exe, b"").unwrap();
        fs::write(&gui, b"").unwrap();
        assert_eq!(resolve_windows_autostart_exe(&exe), gui);
        fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(all(test, target_os = "windows"))]
mod windows_tests {
    #[test]
    fn command_line_quotes_executable_and_appends_desktop_start() {
        let command = super::platform::command_line(std::path::Path::new(
            r"C:\Program Files\SnapFlow\snapflow.exe",
        ));
        assert_eq!(command.last(), Some(&0));
        let text = String::from_utf16(&command[..command.len() - 1]).unwrap();
        assert_eq!(
            text,
            r#""C:\Program Files\SnapFlow\snapflow.exe" desktop start"#
        );
    }
}
