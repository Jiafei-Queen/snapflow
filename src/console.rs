//! 控制台的纯 Rust 状态与文本生成：模型检查、诊断信息、热键捕获解析。

use std::path::Path;

use crate::hotkey::{HotkeyPlatform, KeyChord, Modifiers, parse_key};
pub use crate::model::{ModelStatus, format_bytes};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsolePage {
    Overview,
    Settings,
    Models,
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

    pub fn previous(self) -> Option<Self> {
        match self {
            Self::Welcome => None,
            Self::Permission => Some(Self::Welcome),
            Self::Model => Some(Self::Permission),
            Self::Hotkeys => Some(Self::Model),
            Self::TryIt => Some(Self::Hotkeys),
            Self::Done => Some(Self::TryIt),
        }
    }

    pub fn from_index(index: usize) -> Option<Self> {
        match index {
            1 => Some(Self::Welcome),
            2 => Some(Self::Permission),
            3 => Some(Self::Model),
            4 => Some(Self::Hotkeys),
            5 => Some(Self::TryIt),
            6 => Some(Self::Done),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelDownloadInfo {
    pub tier: String,
    pub file: String,
    pub downloaded: u64,
    pub total: Option<u64>,
}

impl ModelDownloadInfo {
    pub fn progress_text(&self) -> String {
        match self.total {
            Some(total) if total > 0 => {
                let percent = (self.downloaded.min(total) as f64 / total as f64 * 100.0).round();
                format!(
                    "{}% （{} / {}）",
                    percent,
                    format_bytes(self.downloaded),
                    format_bytes(total)
                )
            }
            _ => format_bytes(self.downloaded),
        }
    }

    pub fn summary(&self) -> String {
        if self.file.is_empty() {
            "准备下载模型…".to_string()
        } else {
            format!("正在下载 {}：{}", self.file, self.progress_text())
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
    pub ocr_device: &'a str,
    pub ocr_lifecycle: &'a str,
    pub translate_target: &'a str,
    pub translate_models_root: &'a str,
    pub translate_models_status: &'a str,
    pub translate_lifecycle: &'a str,
    pub inference_threads: &'a str,
    pub hotkeys: &'a str,
    pub hotkeys_paused: bool,
    pub launch_at_login: bool,
    pub startup_warnings: &'a [String],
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
        format!("OCR 推理设备：{}", info.ocr_device),
        format!("OCR 加载/释放策略：{}", info.ocr_lifecycle),
        format!("翻译目标语言：{}", info.translate_target),
        format!("翻译模型目录：{}", info.translate_models_root),
        format!("翻译模型状态：{}", info.translate_models_status),
        format!("翻译加载/释放策略：{}", info.translate_lifecycle),
        format!("推理线程：{}", info.inference_threads),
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
    if !info.startup_warnings.is_empty() {
        lines.push("启动降级告警：".into());
        for warning in info.startup_warnings {
            lines.push(format!("  {warning}"));
        }
    }
    if let Some(error) = info.last_error {
        let trimmed: String = error.chars().take(400).collect();
        lines.push(format!("最近错误：{trimmed}"));
    }
    lines.join("\n")
}

pub struct OnboardingContext<'a> {
    pub permission_granted: bool,
    pub permission_requested: bool,
    pub model_status: &'a ModelStatus,
    pub model_path: &'a Path,
    pub model_installed: bool,
    pub model_overridden: bool,
    pub model_download: Option<&'a ModelDownloadInfo>,
    pub model_download_error: Option<&'a str>,
    pub clipboard_hotkey: &'a str,
    pub translate_hotkey: &'a str,
    pub open_console_on_launch: bool,
}

pub struct OnboardingView {
    pub title: String,
    pub body: String,
    pub primary_label: String,
    pub primary_enabled: bool,
    pub secondary_label: String,
    pub has_secondary: bool,
}

pub fn onboarding_view(step: OnboardingStep, context: &OnboardingContext<'_>) -> OnboardingView {
    let mut view = OnboardingView {
        title: String::new(),
        body: String::new(),
        primary_label: String::new(),
        primary_enabled: true,
        secondary_label: String::new(),
        has_secondary: false,
    };
    match step {
        OnboardingStep::Welcome => {
            view.title = "欢迎使用 SnapFlow".into();
            view.body = "SnapFlow 在后台运行：按下全局快捷键，拖拽框选屏幕上的文字，就会在本机完成识别，并把文字写入剪贴板或打开翻译窗口。\n\n接下来用几步检查屏幕权限、OCR 模型和快捷键。所有设置都可以稍后在控制台修改。".into();
            view.primary_label = "开始设置".into();
        }
        OnboardingStep::Permission => {
            if context.permission_granted {
                view.title = "屏幕录制权限已就绪".into();
                view.body = "只有在你触发截图时，SnapFlow 才会采集光标所在显示器的一帧，并在本机完成文字识别；截图内容不会上传。\n\n当前状态：已授权。".into();
                view.primary_label = "下一步".into();
                view.secondary_label = "打开系统设置".into();
                view.has_secondary = true;
            } else {
                view.title = "允许 SnapFlow 截取屏幕".into();
                let status = if context.permission_requested {
                    "当前状态：权限尚未生效。请在系统设置中允许 SnapFlow，然后点击「重新检查」；授权后可能需要重新打开应用。"
                } else {
                    "当前状态：未授权。点击「申请权限」会打开系统权限提示；如果没有看到提示，可以打开系统设置手动允许。"
                };
                view.body = format!(
                    "框选文字前需要先截取当前屏幕。只有在你触发截图后，SnapFlow 才会采集光标所在显示器的一帧，并在本机完成文字识别；截图内容不会上传。\n\n{status}"
                );
                view.primary_label = if context.permission_requested {
                    "重新检查".into()
                } else {
                    "申请权限".into()
                };
                view.secondary_label = "打开系统设置".into();
                view.has_secondary = true;
            }
        }
        OnboardingStep::Model => {
            let status = context.model_status.summary();
            view.secondary_label = "打开模型文件夹".into();
            view.has_secondary = true;
            if context.model_status.is_ready() {
                view.title = "OCR 模型已就绪".into();
                view.body = format!(
                    "当前状态：{status}\n模型目录：{}\n\n识别在本机完成，模型文件不会上传到任何地方。",
                    context.model_path.display()
                );
                view.primary_label = "下一步".into();
            } else if let Some(download) = context.model_download {
                view.title = "正在下载 OCR 模型".into();
                view.body = format!(
                    "当前状态：{status}\n模型目录：{}\n\n正在下载 {}（{}）\n下载完成后会校验文件哈希，并在这里显示模型的绝对路径。",
                    context.model_path.display(),
                    download.file,
                    download.progress_text()
                );
                view.primary_label = "下载中…".into();
                view.primary_enabled = false;
            } else if context.model_overridden {
                view.title = "准备 OCR 模型".into();
                view.body = format!(
                    "当前状态：{status}\n模型目录：{}\n\n模型目录由 SNAPFLOW_MODEL_DIR 指定，SnapFlow 只加载该目录。请确认其中包含有效的模型文件（manifest.json），然后点击「重新检查」。",
                    context.model_path.display()
                );
                view.primary_label = "重新检查".into();
            } else if let Some(error) = context.model_download_error {
                view.title = "OCR 模型下载失败".into();
                view.body = format!(
                    "当前状态：{status}\n模型目录：{}\n\n下载失败：{error}\n\n请检查网络后重试；也可以手动把模型文件放到模型目录中，再点击「重新检查」。",
                    context.model_path.display()
                );
                view.primary_label = if context.model_installed {
                    "重新下载模型".into()
                } else {
                    "重试下载".into()
                };
            } else {
                let primary = if context.model_installed {
                    "重新下载模型"
                } else {
                    "下载模型"
                };
                view.title = "下载 OCR 模型".into();
                view.body = format!(
                    "当前状态：{status}\n模型目录：{}\n\n点击「{primary}」从 HuggingFace 下载官方 PP-OCRv6 模型并校验文件哈希。下载完成后会显示模型的绝对路径。",
                    context.model_path.display()
                );
                view.primary_label = primary.into();
            }
        }
        OnboardingStep::Hotkeys => {
            view.title = "确认快捷键".into();
            view.body = format!(
                "OCR 到剪贴板：{}\nOCR 到翻译窗口：{}\n\n可以在「设置」中随时修改快捷键。点击「下一步」后，用一次真实截图试试看。",
                context.clipboard_hotkey, context.translate_hotkey
            );
            view.primary_label = "下一步".into();
            view.secondary_label = "恢复默认键位".into();
            view.has_secondary = true;
        }
        OnboardingStep::TryIt => {
            view.title = "试一次截图".into();
            view.body = format!(
                "按下 {}（或点击「开始试一次」）：屏幕会冻结并进入框选；拖拽选区后按 Enter，文字会复制到剪贴板。\n\n完成后会自动回到这里。也可以跳过试用，直接进入完成步骤。",
                context.clipboard_hotkey
            );
            view.primary_label = "开始试一次".into();
            view.secondary_label = "跳过试用".into();
            view.has_secondary = true;
        }
        OnboardingStep::Done => {
            let launch_note = if context.open_console_on_launch {
                "当前设置：启动时打开控制台。"
            } else {
                "当前设置：启动时只驻留菜单栏图标，不打开控制台。"
            };
            view.title = "设置完成".into();
            view.body = format!(
                "SnapFlow 会在后台继续监听快捷键 {} 和 {}。关闭控制台窗口只会隐藏到菜单栏图标；需要再次打开时，点击菜单栏的 SnapFlow 图标或运行 snapflow desktop console。\n\n{launch_note}",
                context.clipboard_hotkey, context.translate_hotkey
            );
            view.primary_label = "完成".into();
        }
    }
    view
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
            Self::UnsupportedKey => f.write_str("不支持该按键，请使用字母、数字或功能键"),
            Self::MissingModifier => match HotkeyPlatform::current() {
                HotkeyPlatform::Macos => {
                    f.write_str("快捷键至少需要 Control、Option 或 Command 修饰键")
                }
                HotkeyPlatform::Windows => f.write_str("快捷键至少需要 Ctrl、Alt 或 Win 修饰键"),
                HotkeyPlatform::Linux => f.write_str("快捷键至少需要 Ctrl、Alt 或 Super 修饰键"),
            },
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
    let modifiers = Modifiers {
        control,
        alt,
        shift,
        command,
    };
    if !modifiers.has_non_shift() {
        return Err(KeyCaptureError::MissingModifier);
    }
    let key_token = normalize_key_token(token).ok_or(KeyCaptureError::UnsupportedKey)?;
    let key = parse_key(&key_token).map_err(|_| KeyCaptureError::Invalid)?;
    Ok(KeyChord { modifiers, key })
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
        "space" | "cr" | "enter" | "esc" | "escape" | "tab" | "bs" | "backspace" | "del"
        | "delete" | "ins" | "insert" | "home" | "end" | "pageup" | "pagedown" | "up" | "down"
        | "left" | "right" => lower,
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

    #[test]
    fn onboarding_steps_advance_and_count() {
        assert_eq!(OnboardingStep::Welcome.index(), 1);
        assert_eq!(OnboardingStep::Done.index(), OnboardingStep::TOTAL);
        assert_eq!(
            OnboardingStep::Welcome.next(),
            Some(OnboardingStep::Permission)
        );
        assert_eq!(OnboardingStep::TryIt.next(), Some(OnboardingStep::Done));
        assert_eq!(OnboardingStep::Done.next(), None);
        assert_eq!(OnboardingStep::Welcome.previous(), None);
        assert_eq!(
            OnboardingStep::Permission.previous(),
            Some(OnboardingStep::Welcome)
        );
        assert_eq!(OnboardingStep::Done.previous(), Some(OnboardingStep::TryIt));
        assert_eq!(OnboardingStep::from_index(1), Some(OnboardingStep::Welcome));
        assert_eq!(OnboardingStep::from_index(6), Some(OnboardingStep::Done));
        assert_eq!(OnboardingStep::from_index(0), None);
        assert_eq!(OnboardingStep::from_index(7), None);
    }

    #[test]
    fn onboarding_view_guides_permission_and_model_states() {
        let missing = ModelStatus::Missing("找不到 manifest.json".into());
        let context = OnboardingContext {
            permission_granted: false,
            permission_requested: false,
            model_status: &missing,
            model_path: Path::new("/home/u/.config/snapflow/models/pp-ocrv6-small/1.0.0"),
            model_installed: false,
            model_overridden: false,
            model_download: None,
            model_download_error: None,
            clipboard_hotkey: "Option+Shift+S",
            translate_hotkey: "Option+Shift+T",
            open_console_on_launch: true,
        };
        let permission = onboarding_view(OnboardingStep::Permission, &context);
        assert_eq!(permission.primary_label, "申请权限");
        assert!(permission.has_secondary);

        let requested = OnboardingContext {
            permission_requested: true,
            ..context
        };
        let permission = onboarding_view(OnboardingStep::Permission, &requested);
        assert_eq!(permission.primary_label, "重新检查");

        let model = onboarding_view(OnboardingStep::Model, &requested);
        assert_eq!(model.primary_label, "下载模型");
        assert!(model.primary_enabled);
        assert!(model.body.contains("/home/u/.config"));

        let download = ModelDownloadInfo {
            tier: "small".into(),
            file: "det.onnx".into(),
            downloaded: 1_000_000,
            total: Some(2_000_000),
        };
        let downloading = OnboardingContext {
            model_download: Some(&download),
            ..requested
        };
        let model = onboarding_view(OnboardingStep::Model, &downloading);
        assert_eq!(model.primary_label, "下载中…");
        assert!(!model.primary_enabled);
        assert!(model.body.contains("50%"));

        let failed = OnboardingContext {
            model_download_error: Some("timeout"),
            ..requested
        };
        let model = onboarding_view(OnboardingStep::Model, &failed);
        assert_eq!(model.primary_label, "重试下载");
        assert!(model.body.contains("timeout"));

        let overridden = OnboardingContext {
            model_overridden: true,
            ..requested
        };
        let model = onboarding_view(OnboardingStep::Model, &overridden);
        assert_eq!(model.primary_label, "重新检查");
        assert!(model.body.contains("SNAPFLOW_MODEL_DIR"));

        let ready = ModelStatus::Ready {
            name: "PP-OCRv6".into(),
            version: "1.0.0".into(),
        };
        let context = OnboardingContext {
            permission_granted: true,
            model_status: &ready,
            ..requested
        };
        let model = onboarding_view(OnboardingStep::Model, &context);
        assert_eq!(model.primary_label, "下一步");
        assert!(model.body.contains("已就绪"));
        let done = onboarding_view(OnboardingStep::Done, &context);
        assert!(done.body.contains("snapflow desktop console"));
        assert!(done.body.contains("启动时打开控制台"));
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
            ocr_device: "CPU（默认）",
            ocr_lifecycle: "懒加载 / 一直常驻",
            translate_target: "中文（zh）",
            translate_models_root: "/tmp/models",
            translate_models_status: "en-zh 已就绪；zh-en 未安装",
            translate_lifecycle: "启动时预加载 / 空闲 5 分钟后释放",
            inference_threads: "自动（7 线程）",
            hotkeys: "OCR 到剪贴板 Option+Shift+S；OCR 到翻译窗口 Option+Shift+T",
            hotkeys_paused: false,
            launch_at_login: true,
            startup_warnings: &["1. 全局快捷键注册失败：Alt+Shift+S 已被占用".into()],
            last_error: Some("识别失败"),
        });
        assert!(text.contains("SnapFlow 0.1.0"));
        assert!(text.contains("OCR 推理设备：CPU（默认）"));
        assert!(text.contains("OCR 加载/释放策略：懒加载 / 一直常驻"));
        assert!(text.contains(
            "热键：OCR 到剪贴板 Option+Shift+S；OCR 到翻译窗口 Option+Shift+T（监听中）"
        ));
        assert!(text.contains("翻译目标语言：中文（zh）"));
        assert!(text.contains("翻译模型目录：/tmp/models"));
        assert!(text.contains("翻译模型状态：en-zh 已就绪；zh-en 未安装"));
        assert!(text.contains("翻译加载/释放策略：启动时预加载 / 空闲 5 分钟后释放"));
        assert!(text.contains("推理线程：自动（7 线程）"));
        assert!(text.contains("登录时启动：开启"));
        assert!(text.contains("启动降级告警："));
        assert!(text.contains("Alt+Shift+S 已被占用"));
        assert!(text.contains("最近错误：识别失败"));
    }

    #[test]
    fn hotkey_capture_maps_macos_command_and_control() {
        let chord = chord_from_key_event("s", true, true, true, false, true).unwrap();
        assert_eq!(
            chord.format_for(HotkeyPlatform::Macos),
            "Command+Option+Shift+S"
        );

        let chord = chord_from_key_event("s", false, false, false, true, true).unwrap();
        assert_eq!(chord.format_for(HotkeyPlatform::Macos), "Control+S");

        let chord = chord_from_key_event("7", false, true, false, false, false).unwrap();
        assert_eq!(chord.format_for(HotkeyPlatform::Windows), "Ctrl+7");
    }

    #[test]
    fn hotkey_capture_supports_function_keys_and_rejects_bad_input() {
        let chord = chord_from_key_event("F12", false, true, false, false, false).unwrap();
        assert_eq!(chord.format_for(HotkeyPlatform::Windows), "Ctrl+F12");
        assert_eq!(
            chord_from_key_event("Enter", true, false, false, false, false)
                .unwrap()
                .format_for(HotkeyPlatform::Windows),
            "Alt+Enter"
        );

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
