//! 控制台的纯 Rust 状态与文本生成：模型检查、诊断信息、热键捕获解析。

use std::path::Path;

use crate::hotkey::{KeyChord, parse_chord};
use crate::model::{ModelDir, ModelError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsolePage {
    Overview,
    Settings,
    Diagnostics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnboardingStep {
    Welcome,
    Permission,
    Model,
    Hotkeys,
    TryIt,
    Done,
}

impl OnboardingStep {
    pub const TOTAL: usize = 6;

    pub fn index(self) -> usize {
        match self {
            Self::Welcome => 1,
            Self::Permission => 2,
            Self::Model => 3,
            Self::Hotkeys => 4,
            Self::TryIt => 5,
            Self::Done => 6,
        }
    }

    pub fn next(self) -> Option<Self> {
        match self {
            Self::Welcome => Some(Self::Permission),
            Self::Permission => Some(Self::Model),
            Self::Model => Some(Self::Hotkeys),
            Self::Hotkeys => Some(Self::TryIt),
            Self::TryIt => Some(Self::Done),
            Self::Done => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelStatus {
    Ready { name: String, version: String },
    Missing(String),
    Incomplete(String),
    Corrupt(String),
}

impl ModelStatus {
    pub fn inspect(dir: &Path) -> Self {
        let model = match ModelDir::open(dir) {
            Ok(model) => model,
            Err(ModelError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                return Self::Missing("找不到 manifest.json".into());
            }
            Err(error) => return Self::Corrupt(error.to_string()),
        };
        if let Err(error) = model.check_present() {
            return Self::Incomplete(error.to_string());
        }
        if let Err(error) = model.verify() {
            return Self::Corrupt(error.to_string());
        }
        let manifest = model.manifest();
        Self::Ready {
            name: manifest.name.clone(),
            version: manifest.version.clone(),
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    pub fn summary(&self) -> String {
        match self {
            Self::Ready { name, version } => format!("已就绪（{name} {version}）"),
            Self::Missing(message) => format!("未安装：{message}"),
            Self::Incomplete(message) => format!("文件不完整：{message}"),
            Self::Corrupt(message) => format!("校验失败：{message}"),
        }
    }
}

pub struct DiagnosticsInfo<'a> {
    pub version: &'a str,
    pub os: &'a str,
    pub config_path: &'a str,
    pub config_note: &'a str,
    pub permission: &'a str,
    pub model_path: &'a str,
    pub model_status: &'a str,
    pub hotkeys: &'a str,
    pub hotkeys_paused: bool,
    pub launch_at_login: bool,
    pub last_error: Option<&'a str>,
}

pub fn diagnostics_text(info: &DiagnosticsInfo<'_>) -> String {
    let mut lines = vec![
        format!("SnapFlow {}", info.version),
        format!("系统：{}", info.os),
        format!("配置：{}{}", info.config_path, info.config_note),
        format!("屏幕录制权限：{}", info.permission),
        format!("模型目录：{}", info.model_path),
        format!("模型状态：{}", info.model_status),
        format!(
            "热键：{}（{}）",
            info.hotkeys,
            if info.hotkeys_paused {
                "已暂停"
            } else {
                "监听中"
            }
        ),
        format!(
            "登录时启动：{}",
            if info.launch_at_login {
                "开启"
            } else {
                "关闭"
            }
        ),
    ];
    if let Some(error) = info.last_error {
        let trimmed: String = error.chars().take(400).collect();
        lines.push(format!("最近错误：{trimmed}"));
    }
    lines.join("\n")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyCaptureError {
    UnsupportedKey,
    MissingModifier,
    Invalid,
}

impl std::fmt::Display for KeyCaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedKey => {
                f.write_str("不支持该按键，请使用字母、数字或功能键")
            }
            Self::MissingModifier => {
                f.write_str("快捷键至少需要 Ctrl、Option 或 Command 修饰键")
            }
            Self::Invalid => f.write_str("无法识别该快捷键"),
        }
    }
}

/// 把 Slint 键事件转换为 SnapFlow 键位。
///
/// Slint 在 macOS 上把 Cmd 报为 `ctrl`、Control 报为 `meta`；这里统一成
/// SnapFlow 语义：Ctrl → control，Command/Win → command。
pub fn chord_from_key_event(
    token: &str,
    alt: bool,
    slint_ctrl: bool,
    shift: bool,
    slint_meta: bool,
    macos: bool,
) -> Result<KeyChord, KeyCaptureError> {
    let (control, command) = if macos {
        (slint_meta, slint_ctrl)
    } else {
        (slint_ctrl, slint_meta)
    };
    if !(control || alt || command) {
        return Err(KeyCaptureError::MissingModifier);
    }
    let key = normalize_key_token(token).ok_or(KeyCaptureError::UnsupportedKey)?;
    let mut notation = String::from("<");
    if control {
        notation.push_str("C-");
    }
    if alt {
        notation.push_str("M-");
    }
    if shift {
        notation.push_str("S-");
    }
    if command {
        notation.push_str("D-");
    }
    notation.push_str(&key);
    notation.push('>');
    parse_chord(&notation).map_err(|_| KeyCaptureError::Invalid)
}

fn normalize_key_token(token: &str) -> Option<String> {
    if token.chars().count() == 1 {
        let ch = token.chars().next()?;
        if ch.is_ascii_alphanumeric() {
            return Some(ch.to_ascii_lowercase().to_string());
        }
        return None;
    }
    let lower = token.to_ascii_lowercase();
    let normalized = match lower.as_str() {
        "space" | "cr" | "enter" | "esc" | "escape" | "tab" | "bs" | "backspace"
        | "del" | "delete" | "ins" | "insert" | "home" | "end" | "pageup" | "pagedown"
        | "up" | "down" | "left" | "right" => lower,
        other if other.starts_with('f') => {
            let number: u8 = other[1..].parse().ok()?;
            if (1..=24).contains(&number) {
                format!("F{number}")
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("snapflow-console-{name}-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn hex_sha256(data: &[u8]) -> String {
        Sha256::digest(data)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    #[test]
    fn onboarding_steps_advance_and_count() {
        assert_eq!(OnboardingStep::Welcome.index(), 1);
        assert_eq!(OnboardingStep::Done.index(), OnboardingStep::TOTAL);
        assert_eq!(OnboardingStep::Welcome.next(), Some(OnboardingStep::Permission));
        assert_eq!(OnboardingStep::TryIt.next(), Some(OnboardingStep::Done));
        assert_eq!(OnboardingStep::Done.next(), None);
    }

    #[test]
    fn missing_model_dir_is_reported_missing() {
        let dir = temp_dir("missing");
        let status = ModelStatus::inspect(&dir.join("absent"));
        assert!(matches!(status, ModelStatus::Missing(_)));
        assert!(!status.is_ready());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn model_status_distinguishes_ready_incomplete_and_corrupt() {
        let dir = temp_dir("model");
        let model_file = b"weights";
        let manifest = format!(
            r#"{{"schema":1,"name":"fake-ocr","version":"1.0.0","files":{{"weights.bin":"{}"}}}}"#,
            hex_sha256(model_file)
        );
        fs::write(dir.join("manifest.json"), &manifest).unwrap();
        assert!(matches!(
            ModelStatus::inspect(&dir),
            ModelStatus::Incomplete(_)
        ));

        fs::write(dir.join("weights.bin"), b"tampered").unwrap();
        assert!(matches!(
            ModelStatus::inspect(&dir),
            ModelStatus::Corrupt(_)
        ));

        fs::write(dir.join("weights.bin"), model_file).unwrap();
        let ready = ModelStatus::inspect(&dir);
        assert_eq!(
            ready,
            ModelStatus::Ready {
                name: "fake-ocr".into(),
                version: "1.0.0".into()
            }
        );
        assert!(ready.summary().contains("fake-ocr 1.0.0"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn diagnostics_include_sanitized_context() {
        let text = diagnostics_text(&DiagnosticsInfo {
            version: "0.1.0",
            os: "macOS 14",
            config_path: "/tmp/config.toml",
            config_note: "（已加载）",
            permission: "已授权",
            model_path: "/tmp/model",
            model_status: "已就绪（pp-ocrv6 1.0.0）",
            hotkeys: "OCR 到剪贴板 <M-S-s>；OCR 到翻译窗口 <M-S-t>",
            hotkeys_paused: false,
            launch_at_login: true,
            last_error: Some("识别失败"),
        });
        assert!(text.contains("SnapFlow 0.1.0"));
        assert!(text.contains("热键：OCR 到剪贴板 <M-S-s>；OCR 到翻译窗口 <M-S-t>（监听中）"));
        assert!(text.contains("登录时启动：开启"));
        assert!(text.contains("最近错误：识别失败"));
    }

    #[test]
    fn hotkey_capture_maps_macos_command_and_control() {
        let chord = chord_from_key_event("s", true, true, true, false, true).unwrap();
        assert_eq!(chord.to_string(), "<M-S-D-s>");

        let chord = chord_from_key_event("s", false, false, false, true, true).unwrap();
        assert_eq!(chord.to_string(), "<C-s>");

        let chord = chord_from_key_event("7", false, true, false, false, false).unwrap();
        assert_eq!(chord.to_string(), "<C-7>");
    }

    #[test]
    fn hotkey_capture_supports_function_keys_and_rejects_bad_input() {
        let chord = chord_from_key_event("F12", false, true, false, false, false).unwrap();
        assert_eq!(chord.to_string(), "<C-F12>");
        assert_eq!(chord_from_key_event("Enter", true, false, false, false, false).unwrap().to_string(), "<M-Enter>");

        assert_eq!(
            chord_from_key_event("s", false, false, true, false, true),
            Err(KeyCaptureError::MissingModifier)
        );
        assert_eq!(
            chord_from_key_event("ß", true, false, false, false, true),
            Err(KeyCaptureError::UnsupportedKey)
        );
        assert_eq!(
            chord_from_key_event("F25", false, true, false, false, false),
            Err(KeyCaptureError::UnsupportedKey)
        );
    }
}
