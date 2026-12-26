//! 开机自启：按平台写入登录项或桌面自启文件。
//!
//! 自启命令固定为 `<当前可执行文件> run`，即只启动后台常驻与托盘，不弹控制台。

use std::io;
#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::atomic::{AtomicU64, Ordering};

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
        <string>run</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#;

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
    use std::path::PathBuf;

    use super::{AutostartError, write_atomic};

    const DESKTOP_TEMPLATE: &str = "[Desktop Entry]\nType=Application\nName=SnapFlow\nExec=\"{exe}\" run\nTerminal=false\nX-GNOME-Autostart-enabled=true\n";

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
        entry_path().is_some_and(|path| path.is_file())
    }

    pub fn set_enabled(enabled: bool) -> Result<(), AutostartError> {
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
        let contents = DESKTOP_TEMPLATE.replace("{exe}", &exe.to_string_lossy());
        write_atomic(&path, contents.as_bytes())?;
        Ok(())
    }
}

#[cfg(not(unix))]
mod platform {
    use std::path::PathBuf;

    use super::AutostartError;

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

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    #[test]
    fn plist_escapes_xml_special_characters() {
        assert_eq!(super::platform::escape_plist("a&b<c>"), "a&amp;b&lt;c&gt;");
    }
}
