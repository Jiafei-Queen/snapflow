//! 开机自启：按平台写入登录项或桌面自启文件。
//!
//! 自启命令固定为 `<当前可执行文件> run`，即只启动后台常驻与托盘，不弹控制台。

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum AutostartError {
    #[error("launch at login is not implemented on this platform")]
    Unsupported,
    #[error("cannot determine autostart location: {0}")]
    NoLocation(&'static str),
    #[error("failed to update autostart entry: {0}")]
    Io(#[from] std::io::Error),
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

#[cfg(target_os = "macos")]
mod platform {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    use super::AutostartError;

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
            let _ = launchctl(&["bootout", &service_target()]);
            let _ = launchctl(&["bootout", &domain_target(), &path.to_string_lossy()]);
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            return Ok(());
        }

        let exe = std::env::current_exe()?;
        let escaped = escape_plist(&exe.to_string_lossy());
        let contents = PLIST_TEMPLATE
            .replace("{label}", LABEL)
            .replace("{exe}", &escaped);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, contents)?;
        let _ = launchctl(&["bootout", &service_target()]);
        let _ = launchctl(&["bootout", &domain_target(), &path.to_string_lossy()]);
        let status = launchctl(&["bootstrap", &domain_target(), &path.to_string_lossy()]);
        if status.is_err() {
            // plist 已写入，下次登录仍会生效；这里报告注册命令失败。
            let _ = fs::remove_file(&path);
            return Err(AutostartError::Register(
                "launchctl bootstrap failed".into(),
            ));
        }
        Ok(())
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
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use std::fs;
    use std::path::PathBuf;

    use super::AutostartError;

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
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, contents)?;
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

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn plist_escapes_xml_special_characters() {
        assert_eq!(super::platform::escape_plist("a&b<c>"), "a&amp;b&lt;c&gt;");
    }
}
