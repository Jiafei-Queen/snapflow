//! 用户配置文件：路径解析、TOML 加载与默认值。

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::ModelLifecycleConfig;

#[cfg(target_os = "macos")]
pub const DEFAULT_OCR_TO_CLIPBOARD: &str = "Option+Shift+S";
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_OCR_TO_CLIPBOARD: &str = "Alt+Shift+S";
#[cfg(target_os = "macos")]
pub const DEFAULT_OCR_TO_TRANSLATE: &str = "Option+Shift+T";
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_OCR_TO_TRANSLATE: &str = "Alt+Shift+T";
pub const DEFAULT_ACTIVE_MODEL: &str = "pp-ocrv6-small";

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub general: GeneralConfig,
    pub hotkeys: HotkeysConfig,
    pub models: ModelsConfig,
    pub translate: TranslateConfig,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct GeneralConfig {
    pub open_console_on_launch: bool,
    pub launch_at_login: bool,
    pub onboarding_completed: bool,
    pub ocr_use_gpu: bool,
    /// OCR 与本地翻译使用的推理线程数；`None` 表示自动（逻辑核心数的一半，至少 1）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threads: Option<NonZeroUsize>,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            open_console_on_launch: true,
            launch_at_login: false,
            onboarding_completed: false,
            ocr_use_gpu: false,
            threads: None,
        }
    }
}

impl GeneralConfig {
    /// 生效的推理线程数：显式配置优先，否则回退为自动默认值。
    pub fn effective_threads(&self) -> usize {
        self.threads
            .map(NonZeroUsize::get)
            .unwrap_or_else(default_threads)
    }
}

/// 系统可用逻辑核心数（无法检测时回退为 1）。
pub fn available_threads() -> usize {
    std::thread::available_parallelism()
        .map(NonZeroUsize::get)
        .unwrap_or(1)
}

/// 自动模式下的默认推理线程数：取逻辑核心数的一半（至少为 1）。
pub fn default_threads() -> usize {
    (available_threads() / 2).max(1)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct HotkeysConfig {
    pub ocr_to_clipboard: String,
    pub ocr_to_translate: String,
}

impl Default for HotkeysConfig {
    fn default() -> Self {
        Self {
            ocr_to_clipboard: DEFAULT_OCR_TO_CLIPBOARD.into(),
            ocr_to_translate: DEFAULT_OCR_TO_TRANSLATE.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct TranslateConfig {
    /// 翻译后端；当前支持 `local`（本机 Opus-MT ONNX 模型）。
    pub backend: String,
    /// 源语言；当前固定为自动检测。
    pub source: String,
    /// 目标语言，支持 `zh` 与 `en`；原文已是目标语言时自动译为另一种。
    pub target: String,
}

impl Default for TranslateConfig {
    fn default() -> Self {
        Self {
            backend: "local".into(),
            source: "auto".into(),
            target: "zh".into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ModelsConfig {
    pub active: String,
    pub ocr: ModelLifecycleConfig,
    pub translate: ModelLifecycleConfig,
}

impl Default for ModelsConfig {
    fn default() -> Self {
        Self {
            active: DEFAULT_ACTIVE_MODEL.into(),
            ocr: ModelLifecycleConfig::default(),
            translate: ModelLifecycleConfig::default(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot determine config directory: set XDG_CONFIG_HOME, APPDATA, or HOME")]
    NoConfigDir,
    #[error("failed to read config {}: {source}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid config {}: {source}", path.display())]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("failed to serialize config: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("failed to write config {}: {source}", path.display())]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

pub fn config_path() -> Result<PathBuf, ConfigError> {
    let xdg = env_non_empty("XDG_CONFIG_HOME");
    let appdata = env_non_empty("APPDATA");
    let home = env_non_empty("HOME");
    resolve_config_path(
        xdg.as_deref(),
        appdata.as_deref(),
        home.as_deref(),
        cfg!(windows),
    )
}

fn env_non_empty(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

fn resolve_config_path(
    xdg_config_home: Option<&OsStr>,
    appdata: Option<&OsStr>,
    home: Option<&OsStr>,
    windows: bool,
) -> Result<PathBuf, ConfigError> {
    let base = if let Some(xdg) = xdg_config_home.filter(|value| !value.is_empty()) {
        PathBuf::from(xdg)
    } else if windows {
        PathBuf::from(
            appdata
                .filter(|value| !value.is_empty())
                .ok_or(ConfigError::NoConfigDir)?,
        )
    } else {
        PathBuf::from(
            home.filter(|value| !value.is_empty())
                .ok_or(ConfigError::NoConfigDir)?,
        )
        .join(".config")
    };
    Ok(base.join("snapflow").join("config.toml"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadOrigin {
    /// 成功读取并解析了已有配置文件。
    File,
    /// 配置文件尚不存在，使用默认配置。
    DefaultNew,
}

pub fn load() -> Result<Config, ConfigError> {
    let path = config_path()?;
    load_from(&path)
}

pub fn load_from(path: &Path) -> Result<Config, ConfigError> {
    load_from_with_origin(path).map(|(config, _)| config)
}

pub fn load_from_with_origin(path: &Path) -> Result<(Config, LoadOrigin), ConfigError> {
    match fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text)
            .map(|config| (config, LoadOrigin::File))
            .map_err(|source| ConfigError::Parse {
                path: path.to_path_buf(),
                source,
            }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Ok((Config::default(), LoadOrigin::DefaultNew))
        }
        Err(source) => Err(ConfigError::Read {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// 将已有的配置文件复制到同目录不冲突的 `.bak` 文件中（例如 `config.toml.bak`），
/// 避免在覆盖损坏或修正后的配置时丢失用户原文件。
pub fn backup_existing(path: &Path) -> Result<PathBuf, ConfigError> {
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    let target = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            fs::canonicalize(path).map_err(|source| ConfigError::Read {
                path: path.to_path_buf(),
                source,
            })?
        }
        Ok(_) => path.to_path_buf(),
        Err(source) => {
            return Err(ConfigError::Read {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let bytes = fs::read(&target).map_err(|source| ConfigError::Read {
        path: target.clone(),
        source,
    })?;
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config.toml");

    let mut candidates = vec![parent.join(format!("{file_name}.bak"))];
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    candidates.push(parent.join(format!("{file_name}.{stamp}.bak")));
    for index in 1..=32u32 {
        candidates.push(parent.join(format!("{file_name}.{stamp}-{index}.bak")));
    }

    for candidate in candidates {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                if let Err(source) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(&candidate);
                    return Err(ConfigError::Write {
                        path: candidate,
                        source,
                    });
                }
                return Ok(candidate);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(source) => {
                return Err(ConfigError::Write {
                    path: candidate,
                    source,
                });
            }
        }
    }

    Err(ConfigError::Write {
        path: parent.join(format!("{file_name}.bak")),
        source: io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate non-colliding backup path",
        ),
    })
}

pub fn save(config: &Config) -> Result<PathBuf, ConfigError> {
    let path = config_path()?;
    save_to(&path, config)?;
    Ok(path)
}

pub fn save_to(path: &Path, config: &Config) -> Result<(), ConfigError> {
    let text = toml::to_string_pretty(config)?;
    let target = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            fs::canonicalize(path).map_err(|source| ConfigError::Write {
                path: path.to_path_buf(),
                source,
            })?
        }
        Ok(_) => path.to_path_buf(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => path.to_path_buf(),
        Err(source) => {
            return Err(ConfigError::Write {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|source| ConfigError::Write {
            path: target.clone(),
            source,
        })?;
    }
    let temp = target.with_extension("toml.tmp");
    fs::write(&temp, text).map_err(|source| ConfigError::Write {
        path: temp.clone(),
        source,
    })?;
    fs::rename(&temp, &target).map_err(|source| ConfigError::Write {
        path: target,
        source,
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_config_path(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        std::env::temp_dir().join(format!("snapflow-config-{name}-{nonce}.toml"))
    }

    #[test]
    fn xdg_takes_precedence_on_every_platform() {
        let path = resolve_config_path(
            Some(OsStr::new("/xdg")),
            Some(OsStr::new("C:/AppData/Roaming")),
            Some(OsStr::new("/home/u")),
            true,
        )
        .unwrap();
        assert_eq!(path, PathBuf::from("/xdg/snapflow/config.toml"));
    }

    #[test]
    fn windows_falls_back_to_appdata() {
        let path = resolve_config_path(
            None,
            Some(OsStr::new("C:/AppData/Roaming")),
            Some(OsStr::new("C:/Users/u")),
            true,
        )
        .unwrap();
        assert_eq!(
            path,
            PathBuf::from("C:/AppData/Roaming")
                .join("snapflow")
                .join("config.toml")
        );
    }

    #[test]
    fn unix_falls_back_to_home_config() {
        let path = resolve_config_path(None, None, Some(OsStr::new("/home/u")), false).unwrap();
        assert_eq!(path, PathBuf::from("/home/u/.config/snapflow/config.toml"));
    }

    #[test]
    fn missing_environment_is_an_error() {
        assert!(resolve_config_path(None, None, None, false).is_err());
        assert!(resolve_config_path(None, None, Some(OsStr::new("/home/u")), true).is_err());
    }

    #[test]
    fn missing_file_uses_defaults() {
        let path = temp_config_path("missing");
        let config = load_from(&path).unwrap();
        assert_eq!(config, Config::default());
        assert_eq!(config.hotkeys.ocr_to_clipboard, DEFAULT_OCR_TO_CLIPBOARD);
        assert_eq!(config.hotkeys.ocr_to_translate, DEFAULT_OCR_TO_TRANSLATE);
        assert_eq!(config.models.active, DEFAULT_ACTIVE_MODEL);
    }

    #[test]
    fn parses_partial_hotkeys() {
        let path = temp_config_path("partial");
        fs::write(&path, "[hotkeys]\nocr_to_clipboard = \"Ctrl+Shift+A\"\n").unwrap();
        let config = load_from(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(config.hotkeys.ocr_to_clipboard, "Ctrl+Shift+A");
        assert_eq!(config.hotkeys.ocr_to_translate, DEFAULT_OCR_TO_TRANSLATE);
    }

    #[test]
    fn parses_models_section_and_rejects_unknown_fields() {
        let path = temp_config_path("models");
        fs::write(&path, "[models]\nactive = \"pp-ocrv6-tiny\"\n").unwrap();
        let config = load_from(&path).unwrap();
        assert_eq!(config.models.active, "pp-ocrv6-tiny");
        assert_eq!(config.models.ocr, ModelLifecycleConfig::default());
        assert_eq!(config.models.translate, ModelLifecycleConfig::default());

        fs::write(
            &path,
            "[models]\nactive = \"pp-ocrv6-small\"\n\n[models.ocr]\nload = \"eager\"\nretention = \"idle\"\nidle_timeout_secs = 180\n\n[models.translate]\nretention = \"immediate\"\n",
        )
        .unwrap();
        let config = load_from(&path).unwrap();
        assert_eq!(
            config.models.ocr.load,
            crate::model::StartupLoadPolicy::Eager
        );
        assert_eq!(
            config.models.ocr.retention,
            crate::model::RetentionPolicy::Idle
        );
        assert_eq!(config.models.ocr.idle_timeout_secs.get(), 180);
        assert_eq!(
            config.models.translate.load,
            crate::model::StartupLoadPolicy::Lazy
        );
        assert_eq!(
            config.models.translate.retention,
            crate::model::RetentionPolicy::Immediate
        );
        assert_eq!(
            config.models.translate.idle_timeout_secs.get(),
            crate::model::DEFAULT_IDLE_TIMEOUT_SECS
        );

        fs::write(&path, "[models.ocr]\nidle_timeout_secs = 0\n").unwrap();
        assert!(matches!(
            load_from(&path).unwrap_err(),
            ConfigError::Parse { .. }
        ));

        fs::write(&path, "[models.translate]\nload = \"always\"\n").unwrap();
        assert!(matches!(
            load_from(&path).unwrap_err(),
            ConfigError::Parse { .. }
        ));

        fs::write(&path, "[models]\nunknown = \"x\"\n").unwrap();
        assert!(matches!(
            load_from(&path).unwrap_err(),
            ConfigError::Parse { .. }
        ));
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn parses_translate_section_and_defaults_to_local_zh() {
        let config = Config::default();
        assert_eq!(config.translate.backend, "local");
        assert_eq!(config.translate.source, "auto");
        assert_eq!(config.translate.target, "zh");

        let path = temp_config_path("translate");
        fs::write(&path, "[translate]\ntarget = \"en\"\n").unwrap();
        let config = load_from(&path).unwrap();
        assert_eq!(config.translate.target, "en");
        assert_eq!(config.translate.backend, "local");

        fs::write(&path, "[translate]\nunknown = \"x\"\n").unwrap();
        assert!(matches!(
            load_from(&path).unwrap_err(),
            ConfigError::Parse { .. }
        ));
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn defaults_open_console_and_skip_onboarding_status() {
        let config = Config::default();
        assert!(config.general.open_console_on_launch);
        assert!(!config.general.launch_at_login);
        assert!(!config.general.onboarding_completed);
        assert!(!config.general.ocr_use_gpu);
        assert_eq!(config.general.threads, None);
        assert_eq!(config.general.effective_threads(), default_threads());
        assert!(default_threads() >= 1);
    }

    #[test]
    fn parses_general_threads_and_rejects_zero() {
        let path = temp_config_path("threads");
        fs::write(&path, "[general]\nthreads = 4\n").unwrap();
        let config = load_from(&path).unwrap();
        assert_eq!(config.general.threads, NonZeroUsize::new(4));
        assert_eq!(config.general.effective_threads(), 4);

        fs::write(&path, "[general]\nthreads = 0\n").unwrap();
        assert!(matches!(
            load_from(&path).unwrap_err(),
            ConfigError::Parse { .. }
        ));

        fs::write(&path, "[general]\nthreads = -2\n").unwrap();
        assert!(matches!(
            load_from(&path).unwrap_err(),
            ConfigError::Parse { .. }
        ));
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn old_config_without_general_section_uses_defaults() {
        let path = temp_config_path("old");
        fs::write(&path, "[hotkeys]\nocr_to_clipboard = \"<C-S-a>\"\n").unwrap();
        let config = load_from(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(config.general, GeneralConfig::default());
        assert_eq!(config.hotkeys.ocr_to_clipboard, "<C-S-a>");
    }

    #[test]
    fn partial_general_section_defaults_ocr_use_gpu_and_parses_true() {
        let path = temp_config_path("general-ocr-gpu");
        fs::write(&path, "[general]\nopen_console_on_launch = false\n").unwrap();
        let config = load_from(&path).unwrap();
        assert!(!config.general.open_console_on_launch);
        assert!(!config.general.ocr_use_gpu);

        fs::write(&path, "[general]\nocr_use_gpu = true\n").unwrap();
        let config = load_from(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert!(config.general.open_console_on_launch);
        assert!(config.general.ocr_use_gpu);
    }

    #[test]
    fn save_roundtrips_general_and_hotkeys_and_creates_parent() {
        let dir = temp_config_path("save-dir");
        let path = dir.join("nested").join("config.toml");
        let config = Config {
            general: GeneralConfig {
                open_console_on_launch: false,
                launch_at_login: true,
                onboarding_completed: true,
                ocr_use_gpu: true,
                threads: NonZeroUsize::new(6),
            },
            hotkeys: HotkeysConfig {
                ocr_to_clipboard: "<C-S-a>".into(),
                ocr_to_translate: "<M-S-t>".into(),
            },
            models: ModelsConfig {
                active: "pp-ocrv6-tiny".into(),
                ocr: ModelLifecycleConfig {
                    load: crate::model::StartupLoadPolicy::Eager,
                    retention: crate::model::RetentionPolicy::Idle,
                    idle_timeout_secs: std::num::NonZeroU64::new(120).unwrap(),
                },
                translate: ModelLifecycleConfig {
                    load: crate::model::StartupLoadPolicy::Lazy,
                    retention: crate::model::RetentionPolicy::Immediate,
                    idle_timeout_secs: std::num::NonZeroU64::new(600).unwrap(),
                },
            },
            translate: TranslateConfig {
                backend: "local".into(),
                source: "auto".into(),
                target: "en".into(),
            },
        };
        save_to(&path, &config).unwrap();
        assert!(!path.with_extension("toml.tmp").exists());
        assert!(fs::read_to_string(&path).unwrap().contains("threads = 6"));
        assert_eq!(load_from(&path).unwrap(), config);

        let mut auto_config = config;
        auto_config.general.threads = None;
        save_to(&path, &auto_config).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("threads"));
        assert_eq!(load_from(&path).unwrap(), auto_config);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn save_preserves_symlink_target() {
        use std::os::unix::fs::symlink;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("snapflow-config-symlink-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("real.toml");
        fs::write(&target, "old").unwrap();
        let link = dir.join("config.toml");
        symlink(&target, &link).unwrap();
        let config = Config::default();
        save_to(&link, &config).unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(load_from(&target).unwrap(), config);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_unknown_fields_and_syntax_errors() {
        let path = temp_config_path("invalid");
        fs::write(&path, "[hotkeys]\nunknown = \"<C-a>\"\n").unwrap();
        let error = load_from(&path).unwrap_err();
        assert!(matches!(error, ConfigError::Parse { .. }));

        fs::write(&path, "not = [valid").unwrap();
        let error = load_from(&path).unwrap_err();
        fs::remove_file(&path).unwrap();
        assert!(matches!(error, ConfigError::Parse { .. }));
    }

    #[test]
    fn backup_existing_preserves_original_and_avoids_overwriting_existing_bak() {
        let dir = temp_config_path("backup-dir");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        fs::write(&path, "broken = [toml").unwrap();

        let first = backup_existing(&path).unwrap();
        assert_eq!(first, dir.join("config.toml.bak"));
        assert_eq!(fs::read_to_string(&first).unwrap(), "broken = [toml");

        fs::write(&path, "second = [broken").unwrap();
        let second = backup_existing(&path).unwrap();
        assert_ne!(second, first);
        assert_eq!(fs::read_to_string(&first).unwrap(), "broken = [toml");
        assert_eq!(fs::read_to_string(&second).unwrap(), "second = [broken");

        fs::remove_dir_all(&dir).unwrap();
    }
}
