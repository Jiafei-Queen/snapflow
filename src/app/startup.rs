//! 桌面可降级启动状态：配置容错加载、启动告警收集以及错误卡片/顶部横幅的文案生成。

use std::path::PathBuf;

use crate::config::{self, Config, ConfigError, LoadOrigin};
use crate::hotkey::{HotkeyBindings, parse_bindings};
use crate::model::store as model_store;
use crate::translate::Language;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupWarningKind {
    Config,
    Hotkey,
    Capture,
    Instance,
    Tray,
    WindowHost,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupWarning {
    pub kind: StartupWarningKind,
    pub title: String,
    pub detail: String,
    pub hint: String,
}

impl StartupWarning {
    pub fn hotkey_registration_failed(detail: impl Into<String>) -> Self {
        Self {
            kind: StartupWarningKind::Hotkey,
            title: "全局快捷键注册失败".into(),
            detail: detail.into(),
            hint: "请前往「设置 → 快捷键」更换未被其他应用占用的组合键，或先关闭占用相同快捷键的软件。".into(),
        }
    }

    pub fn hotkey_unavailable(detail: impl Into<String>) -> Self {
        Self {
            kind: StartupWarningKind::Hotkey,
            title: "全局快捷键服务不可用".into(),
            detail: detail.into(),
            hint: "仍可在控制台内手动点击截屏按钮；如需使用全局快捷键，请检查系统权限或桌面环境设置后重启。".into(),
        }
    }

    pub fn hotkey_external_fallback(detail: impl Into<String>) -> Self {
        Self {
            kind: StartupWarningKind::Hotkey,
            title: "系统快捷键门户不可用，已切换为外部命令模式".into(),
            detail: detail.into(),
            hint: "请前往「设置 → 快捷键」查看外部命令配置片段，在桌面环境的系统设置中手动绑定快捷键。".into(),
        }
    }

    pub fn capture_unavailable(detail: impl Into<String>) -> Self {
        Self {
            kind: StartupWarningKind::Capture,
            title: "屏幕采集服务不可用".into(),
            detail: detail.into(),
            hint: "请查看「诊断」页确认当前桌面环境与屏幕采集依赖是否受支持。".into(),
        }
    }

    pub fn instance_ipc_failed(detail: impl Into<String>) -> Self {
        Self {
            kind: StartupWarningKind::Instance,
            title: "单实例通信通道初始化失败".into(),
            detail: detail.into(),
            hint: "应用仍可继续运行，但重复启动或命令行控制可能无法唤醒当前窗口；请检查运行目录权限。".into(),
        }
    }

    pub fn tray_unavailable(detail: impl Into<String>) -> Self {
        Self {
            kind: StartupWarningKind::Tray,
            title: "系统托盘图标不可用".into(),
            detail: detail.into(),
            hint: "请保持控制台窗口或通过系统应用入口重新打开控制台；关闭控制台前可先确认是否需要继续使用。".into(),
        }
    }

    pub fn window_host_degraded(component: &str, detail: impl Into<String>) -> Self {
        Self {
            kind: StartupWarningKind::WindowHost,
            title: format!("{component}初始化失败（已降级）"),
            detail: detail.into(),
            hint: "控制台仍可打开，但相关浮层或提示功能在当前会话中不可用；请查看「诊断」页排查环境问题。".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigLoadState {
    Loaded,
    DefaultNew,
    Sanitized { detail: String },
    ParseFallback { detail: String },
    ReadFailed { detail: String },
    NoConfigDir { detail: String },
    Recovered { backup_path: PathBuf },
}

impl ConfigLoadState {
    pub fn suppresses_onboarding(&self) -> bool {
        matches!(
            self,
            Self::Sanitized { .. }
                | Self::ParseFallback { .. }
                | Self::ReadFailed { .. }
                | Self::NoConfigDir { .. }
        )
    }

    pub fn needs_backup_before_write(&self) -> bool {
        matches!(self, Self::Sanitized { .. } | Self::ParseFallback { .. })
    }

    pub fn write_block_reason(&self) -> Option<&str> {
        match self {
            Self::ReadFailed { detail } => Some(detail.as_str()),
            Self::NoConfigDir { detail } => Some(detail.as_str()),
            _ => None,
        }
    }

    pub fn diagnostics_note(&self) -> String {
        match self {
            Self::Loaded => "（已加载）".into(),
            Self::DefaultNew => "（首次启动，使用默认配置）".into(),
            Self::Sanitized { detail } => format!("（部分字段已恢复默认：{detail}）"),
            Self::ParseFallback { detail } => {
                format!("（解析失败，已临时使用默认配置：{detail}）")
            }
            Self::ReadFailed { detail } => format!("（读取失败，已只读回退默认配置：{detail}）"),
            Self::NoConfigDir { detail } => format!("（配置目录不可用：{detail}）"),
            Self::Recovered { backup_path } => {
                format!("（已保存新配置，原文件已备份至 {}）", backup_path.display())
            }
        }
    }
}

pub struct DesktopConfigLoad {
    pub config: Config,
    pub config_path: Option<PathBuf>,
    pub bindings: HotkeyBindings,
    pub state: ConfigLoadState,
    pub warnings: Vec<StartupWarning>,
}

pub fn default_bindings() -> HotkeyBindings {
    parse_bindings(&config::HotkeysConfig::default())
        .expect("built-in default hotkeys must always be valid")
}

pub fn validate_translate_config(config: &Config) -> Result<Language, String> {
    if config.translate.backend != "local" {
        return Err(format!(
            "unsupported [translate] backend `{}`; only `local` is supported",
            config.translate.backend
        ));
    }
    if config.translate.source != "auto" {
        return Err(format!(
            "unsupported [translate] source `{}`; only `auto` is supported",
            config.translate.source
        ));
    }
    match config.translate.target.as_str() {
        "zh" => Ok(Language::Zh),
        "en" => Ok(Language::En),
        other => Err(format!(
            "unsupported [translate] target `{other}`; expected `zh` or `en`"
        )),
    }
}

pub fn load_config_for_desktop() -> DesktopConfigLoad {
    load_config_from_result(config::config_path(), model_store::override_dir().is_some())
}

pub fn load_config_from_result(
    path_result: Result<PathBuf, ConfigError>,
    model_overridden: bool,
) -> DesktopConfigLoad {
    let path = match path_result {
        Ok(path) => path,
        Err(error) => {
            let detail = error.to_string();
            return DesktopConfigLoad {
                config: Config::default(),
                config_path: None,
                bindings: default_bindings(),
                state: ConfigLoadState::NoConfigDir {
                    detail: detail.clone(),
                },
                warnings: vec![StartupWarning {
                    kind: StartupWarningKind::Config,
                    title: "无法定位配置目录".into(),
                    detail,
                    hint: "已临时使用默认配置启动，且本次会话无法保存设置或管理本地模型。请检查系统环境变量（APPDATA / HOME / XDG_CONFIG_HOME）后重启。".into(),
                }],
            };
        }
    };

    match config::load_from_with_origin(&path) {
        Ok((mut cfg, origin)) => {
            let mut fixes = Vec::new();
            if !model_overridden && let Err(error) = model_store::active_spec(&cfg) {
                fixes.push(format!("[models].active 无效（{error}），已恢复默认模型"));
                cfg.models.active = config::DEFAULT_ACTIVE_MODEL.into();
            }

            let bindings = match parse_bindings(&cfg.hotkeys) {
                Ok(bindings) => bindings,
                Err(error) => {
                    fixes.push(format!("[hotkeys] 无效（{error}），已恢复默认快捷键"));
                    cfg.hotkeys = config::HotkeysConfig::default();
                    default_bindings()
                }
            };

            if let Err(error) = validate_translate_config(&cfg) {
                fixes.push(format!("[translate] 无效（{error}），已恢复默认翻译设置"));
                if cfg.translate.backend != "local" {
                    cfg.translate.backend = "local".into();
                }
                if cfg.translate.source != "auto" {
                    cfg.translate.source = "auto".into();
                }
                if !matches!(cfg.translate.target.as_str(), "zh" | "en") {
                    cfg.translate.target = "zh".into();
                }
            }

            if fixes.is_empty() {
                let state = match origin {
                    LoadOrigin::File => ConfigLoadState::Loaded,
                    LoadOrigin::DefaultNew => ConfigLoadState::DefaultNew,
                };
                DesktopConfigLoad {
                    config: cfg,
                    config_path: Some(path),
                    bindings,
                    state,
                    warnings: Vec::new(),
                }
            } else {
                let detail = fixes.join("；");
                DesktopConfigLoad {
                    config: cfg,
                    config_path: Some(path),
                    bindings,
                    state: ConfigLoadState::Sanitized {
                        detail: detail.clone(),
                    },
                    warnings: vec![StartupWarning {
                        kind: StartupWarningKind::Config,
                        title: "配置文件包含无效项，已对异常字段恢复默认值".into(),
                        detail,
                        hint: "其余有效配置已保留。请前往「诊断」打开配置目录检查 config.toml；在「设置」中保存修改时，原文件会自动备份为 config.toml.bak。".into(),
                    }],
                }
            }
        }
        Err(ConfigError::Parse { source, .. }) => {
            let detail = format!("{}：{source}", path.display());
            DesktopConfigLoad {
                config: Config::default(),
                config_path: Some(path),
                bindings: default_bindings(),
                state: ConfigLoadState::ParseFallback {
                    detail: detail.clone(),
                },
                warnings: vec![StartupWarning {
                    kind: StartupWarningKind::Config,
                    title: "配置文件解析失败，已临时使用默认配置".into(),
                    detail,
                    hint: "请前往「诊断」打开配置目录修正 config.toml 的语法或字段名；如在「设置」中保存修改，原文件会自动备份为 config.toml.bak，不会直接丢失。".into(),
                }],
            }
        }
        Err(error) => {
            let detail = error.to_string();
            DesktopConfigLoad {
                config: Config::default(),
                config_path: Some(path),
                bindings: default_bindings(),
                state: ConfigLoadState::ReadFailed {
                    detail: detail.clone(),
                },
                warnings: vec![StartupWarning {
                    kind: StartupWarningKind::Config,
                    title: "无法读取配置文件，已临时使用默认配置".into(),
                    detail,
                    hint: "为避免覆盖原始文件，本次会话已暂停保存配置。请检查 config.toml 的文件权限后重启应用。".into(),
                }],
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupNoticeView {
    pub title: String,
    pub body: String,
    pub note: String,
}

pub fn format_startup_notice(warnings: &[StartupWarning]) -> StartupNoticeView {
    let count = warnings.len();
    let title = if count <= 1 {
        warnings
            .first()
            .map(|warning| format!("启动提示：{}", warning.title))
            .unwrap_or_else(|| "启动提示".into())
    } else {
        format!("启动时遇到 {count} 项异常，已降级启动")
    };

    let mut sections = Vec::with_capacity(count);
    for (index, warning) in warnings.iter().enumerate() {
        if count == 1 {
            sections.push(format!(
                "原因：{}\n\n建议处理：{}",
                warning.detail, warning.hint
            ));
        } else {
            sections.push(format!(
                "{}. {}\n原因：{}\n建议：{}",
                index + 1,
                warning.title,
                warning.detail,
                warning.hint
            ));
        }
    }

    StartupNoticeView {
        title,
        body: sections.join("\n\n"),
        note: "点击「确认并打开控制台」可继续使用 SnapFlow，详细状态也可在「诊断」页查看。"
            .into(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupBannerView {
    pub title: String,
    pub body: String,
}

pub fn format_startup_banner(warnings: &[StartupWarning]) -> Option<StartupBannerView> {
    let first = warnings.first()?;
    let title = if warnings.len() > 1 {
        format!(
            "{}（共 {} 项启动异常，完整详情见「诊断」页）",
            first.title,
            warnings.len()
        )
    } else {
        first.title.clone()
    };
    let body = format!("{}  {}", first.detail, first.hint);
    Some(StartupBannerView { title, body })
}

pub fn format_warnings_for_diagnostics(warnings: &[StartupWarning]) -> Vec<String> {
    warnings
        .iter()
        .enumerate()
        .map(|(index, warning)| {
            format!(
                "{}. {}：{}（建议：{}）",
                index + 1,
                warning.title,
                warning.detail,
                warning.hint
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_config_path(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("snapflow-startup-{name}-{nonce}.toml"))
    }

    #[test]
    fn missing_config_dir_degrades_cleanly_and_blocks_writes() {
        let loaded = load_config_from_result(Err(ConfigError::NoConfigDir), false);
        assert!(loaded.config_path.is_none());
        assert!(loaded.state.suppresses_onboarding());
        assert!(loaded.state.write_block_reason().is_some());
        assert!(!loaded.state.needs_backup_before_write());
        assert_eq!(loaded.warnings.len(), 1);
        assert_eq!(loaded.warnings[0].kind, StartupWarningKind::Config);
    }

    #[test]
    fn syntax_error_or_unknown_field_falls_back_to_default_with_backup_flag() {
        let path = temp_config_path("syntax");
        fs::write(&path, "[general]\nunknown_key = true\n").unwrap();

        let loaded = load_config_from_result(Ok(path.clone()), false);
        let _ = fs::remove_file(&path);

        assert_eq!(loaded.config, Config::default());
        assert_eq!(loaded.config_path, Some(path));
        assert!(matches!(
            loaded.state,
            ConfigLoadState::ParseFallback { .. }
        ));
        assert!(loaded.state.suppresses_onboarding());
        assert!(loaded.state.needs_backup_before_write());
        assert_eq!(loaded.warnings.len(), 1);
    }

    #[test]
    fn semantic_errors_preserve_valid_fields_and_sanitize_only_invalid_ones() {
        let path = temp_config_path("semantic");
        fs::write(
            &path,
            "[general]\nopen_console_on_launch = false\nonboarding_completed = true\n\n[hotkeys]\nocr_to_clipboard = \"not-a-key\"\nocr_to_translate = \"Alt+Shift+T\"\n\n[models]\nactive = \"nonexistent-model\"\n\n[translate]\ntarget = \"jp\"\n",
        )
        .unwrap();

        let loaded = load_config_from_result(Ok(path.clone()), false);
        let _ = fs::remove_file(&path);

        assert!(!loaded.config.general.open_console_on_launch);
        assert!(loaded.config.general.onboarding_completed);
        assert_eq!(loaded.config.models.active, config::DEFAULT_ACTIVE_MODEL);
        assert_eq!(
            loaded.config.hotkeys.ocr_to_clipboard,
            config::DEFAULT_OCR_TO_CLIPBOARD
        );
        assert_eq!(loaded.config.translate.target, "zh");
        assert!(matches!(loaded.state, ConfigLoadState::Sanitized { .. }));
        assert!(loaded.state.suppresses_onboarding());
        assert!(loaded.state.needs_backup_before_write());
        assert_eq!(loaded.warnings.len(), 1);
    }

    #[test]
    fn formats_notice_and_banner_for_single_and_multiple_warnings() {
        let first = StartupWarning::hotkey_registration_failed("Alt+Shift+S 已被占用");
        let single_notice = format_startup_notice(std::slice::from_ref(&first));
        assert!(single_notice.title.contains("全局快捷键注册失败"));
        assert!(single_notice.body.contains("Alt+Shift+S 已被占用"));
        assert!(single_notice.body.contains("设置 → 快捷键"));

        let second = StartupWarning::tray_unavailable("tray init failed");
        let warnings = vec![first, second];
        let multi_notice = format_startup_notice(&warnings);
        assert!(multi_notice.title.contains("2 项异常"));
        assert!(multi_notice.body.contains("1. 全局快捷键注册失败"));
        assert!(multi_notice.body.contains("2. 系统托盘图标不可用"));

        let banner = format_startup_banner(&warnings).unwrap();
        assert!(banner.title.contains("共 2 项启动异常"));
        assert!(banner.body.contains("Alt+Shift+S 已被占用"));
    }
}
