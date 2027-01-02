//! 持久化启动与致命错误日志（`startup.log`）。
//!
//! 仅记录时间、版本、系统环境、启动模式与错误/Panic 信息，不记录截图、OCR 原文、
//! 译文或剪贴板等用户隐私内容；单文件严格限制在 256 KiB 以内。

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_LOG_BYTES: usize = 256 * 1024;

#[derive(Default)]
struct EnvSnapshot {
    home: Option<OsString>,
    xdg_state_home: Option<OsString>,
    local_app_data: Option<OsString>,
    app_data: Option<OsString>,
}

impl EnvSnapshot {
    fn from_process() -> Self {
        Self {
            home: non_empty_env("HOME"),
            xdg_state_home: non_empty_env("XDG_STATE_HOME"),
            local_app_data: non_empty_env("LOCALAPPDATA"),
            app_data: non_empty_env("APPDATA"),
        }
    }
}

fn non_empty_env(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

fn push_unique(paths: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !paths.contains(&candidate) {
        paths.push(candidate);
    }
}

fn resolve_candidate_paths_for(os: &str, env: &EnvSnapshot, temp_dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    match os {
        "macos" => {
            if let Some(home) = env.home.as_deref() {
                push_unique(
                    &mut paths,
                    PathBuf::from(home)
                        .join("Library")
                        .join("Logs")
                        .join("SnapFlow")
                        .join("startup.log"),
                );
            }
        }
        "windows" => {
            if let Some(local) = env.local_app_data.as_deref() {
                push_unique(
                    &mut paths,
                    PathBuf::from(local)
                        .join("SnapFlow")
                        .join("Logs")
                        .join("startup.log"),
                );
            }
            if let Some(roaming) = env.app_data.as_deref() {
                push_unique(
                    &mut paths,
                    PathBuf::from(roaming)
                        .join("SnapFlow")
                        .join("Logs")
                        .join("startup.log"),
                );
            }
        }
        _ => {
            if let Some(state_home) = env.xdg_state_home.as_deref() {
                let dir = PathBuf::from(state_home);
                if dir.is_absolute() {
                    push_unique(&mut paths, dir.join("snapflow").join("startup.log"));
                }
            }
            if let Some(home) = env.home.as_deref() {
                push_unique(
                    &mut paths,
                    PathBuf::from(home)
                        .join(".local")
                        .join("state")
                        .join("snapflow")
                        .join("startup.log"),
                );
            }
        }
    }
    push_unique(&mut paths, temp_dir.join("snapflow-startup.log"));
    paths
}

pub fn candidate_log_paths() -> Vec<PathBuf> {
    let env = EnvSnapshot::from_process();
    let temp = std::env::temp_dir();
    resolve_candidate_paths_for(std::env::consts::OS, &env, &temp)
}

pub fn preferred_log_path() -> PathBuf {
    candidate_log_paths()
        .into_iter()
        .next()
        .unwrap_or_else(|| std::env::temp_dir().join("snapflow-startup.log"))
}

/// 追加一条启动或致命错误记录；主路径不可写时自动回退到临时目录。
pub fn append_entry(kind: &str, mode: &str, message: &str) -> Option<PathBuf> {
    let entry = format_entry(SystemTime::now(), kind, mode, message);
    for path in candidate_log_paths() {
        if append_to_path(&path, &entry, MAX_LOG_BYTES).is_ok() {
            return Some(path);
        }
    }
    None
}

fn format_entry(now: SystemTime, kind: &str, mode: &str, message: &str) -> String {
    let timestamp = format_utc_timestamp(now);
    let sanitized = message.trim_end();
    format!(
        "[{timestamp}] [{kind}] v{} ({}/{}) mode={mode}\n{sanitized}\n---\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

fn append_to_path(path: &Path, entry: &str, max_bytes: usize) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let entry_bytes = entry.as_bytes();
    let existing_len = fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    if existing_len.saturating_add(entry_bytes.len() as u64) <= max_bytes as u64 {
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        file.write_all(entry_bytes)?;
        return file.flush();
    }

    let existing = fs::read(path).unwrap_or_default();
    let truncated = trim_for_append(&existing, entry_bytes, max_bytes);
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)?;
    file.write_all(&truncated)?;
    file.flush()
}

/// 合并已有内容与新条目并截断到 `max_bytes` 以内，尽量保留最新完整行。
fn trim_for_append(existing: &[u8], entry: &[u8], max_bytes: usize) -> Vec<u8> {
    if max_bytes == 0 {
        return Vec::new();
    }
    if entry.len() >= max_bytes {
        let start = ceil_utf8_boundary(entry, entry.len() - max_bytes);
        return entry[start..].to_vec();
    }

    let budget_for_existing = max_bytes - entry.len();
    let kept_existing = if existing.len() <= budget_for_existing {
        existing
    } else {
        let raw_start = existing.len() - budget_for_existing;
        let boundary = ceil_utf8_boundary(existing, raw_start);
        // 尽量从下一个换行后开始保留，避免出现半截行。
        match existing[boundary..].iter().position(|&b| b == b'\n') {
            Some(offset) if boundary + offset + 1 < existing.len() => {
                &existing[boundary + offset + 1..]
            }
            _ => &existing[boundary..],
        }
    };

    let mut out = Vec::with_capacity(kept_existing.len() + entry.len());
    out.extend_from_slice(kept_existing);
    out.extend_from_slice(entry);
    out
}

fn ceil_utf8_boundary(bytes: &[u8], mut index: usize) -> usize {
    if index >= bytes.len() {
        return bytes.len();
    }
    // 向后跳过 UTF-8 续字节（0b10xx_xxxx），对齐到下一个字符起始字节。
    while index < bytes.len() && (bytes[index] & 0b1100_0000) == 0b1000_0000 {
        index += 1;
    }
    index
}

/// 将 `SystemTime` 格式化为 UTC ISO-8601 字符串，不引入额外时间库。
fn format_utc_timestamp(now: SystemTime) -> String {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Howard Hinnant 的无分支格里高利历换算（1970-01-01 = 0）。
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_log_path(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir()
            .join(format!("snapflow-log-test-{name}-{nonce}"))
            .join("startup.log")
    }

    #[test]
    fn resolves_platform_log_paths_with_temp_fallback() {
        let temp = Path::new("/tmp");

        let mac = resolve_candidate_paths_for(
            "macos",
            &EnvSnapshot {
                home: Some(OsString::from("/Users/tester")),
                ..Default::default()
            },
            temp,
        );
        assert_eq!(
            mac,
            vec![
                PathBuf::from("/Users/tester/Library/Logs/SnapFlow/startup.log"),
                PathBuf::from("/tmp/snapflow-startup.log"),
            ]
        );

        let win = resolve_candidate_paths_for(
            "windows",
            &EnvSnapshot {
                local_app_data: Some(OsString::from(r"C:\Users\t\AppData\Local")),
                app_data: Some(OsString::from(r"C:\Users\t\AppData\Roaming")),
                ..Default::default()
            },
            temp,
        );
        assert_eq!(
            win,
            vec![
                PathBuf::from(r"C:\Users\t\AppData\Local")
                    .join("SnapFlow")
                    .join("Logs")
                    .join("startup.log"),
                PathBuf::from(r"C:\Users\t\AppData\Roaming")
                    .join("SnapFlow")
                    .join("Logs")
                    .join("startup.log"),
                PathBuf::from("/tmp/snapflow-startup.log"),
            ]
        );

        // 用宿主平台认定为绝对路径的写法，保证该用例在 Windows 上同样可运行。
        let xdg_state_home = if cfg!(windows) {
            r"C:\state"
        } else {
            "/var/tmp/state"
        };
        let linux = resolve_candidate_paths_for(
            "linux",
            &EnvSnapshot {
                xdg_state_home: Some(OsString::from(xdg_state_home)),
                home: Some(OsString::from("/home/tester")),
                ..Default::default()
            },
            temp,
        );
        assert_eq!(
            linux,
            vec![
                PathBuf::from(xdg_state_home)
                    .join("snapflow")
                    .join("startup.log"),
                PathBuf::from("/home/tester")
                    .join(".local")
                    .join("state")
                    .join("snapflow")
                    .join("startup.log"),
                temp.join("snapflow-startup.log"),
            ]
        );

        // 相对路径的 XDG_STATE_HOME 按 XDG 规范忽略。
        let linux_relative = resolve_candidate_paths_for(
            "linux",
            &EnvSnapshot {
                xdg_state_home: Some(OsString::from("relative/state")),
                home: Some(OsString::from("/home/tester")),
                ..Default::default()
            },
            temp,
        );
        assert_eq!(
            linux_relative,
            vec![
                PathBuf::from("/home/tester/.local/state/snapflow/startup.log"),
                PathBuf::from("/tmp/snapflow-startup.log"),
            ]
        );
    }

    #[test]
    fn appends_and_truncates_at_max_size_preserving_utf8_and_latest_entry() {
        let path = temp_log_path("truncate");
        let cap = 256;
        for index in 0..20 {
            let entry = format!("line-{index:02}: 中文错误信息测试内容\n");
            append_to_path(&path, &entry, cap).unwrap();
        }
        let content = fs::read_to_string(&path).unwrap();
        let _ = fs::remove_dir_all(path.parent().unwrap());

        assert!(content.len() <= cap);
        assert!(content.contains("line-19: 中文错误信息测试内容"));
        assert!(!content.contains("line-00:"));
    }

    #[test]
    fn formats_known_utc_timestamps() {
        assert_eq!(format_utc_timestamp(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        let t = UNIX_EPOCH + std::time::Duration::from_secs(1_704_067_200 + 3_661);
        assert_eq!(format_utc_timestamp(t), "2024-01-01T01:01:01Z");
    }
}
