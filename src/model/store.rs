//! 模型目录解析、已安装模型清单与删除。

use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{self, Config};

use super::catalog::{self, ModelSpec};
use super::{ModelError, fetch};

pub const MODELS_DIR: &str = "models";

#[derive(Clone, Debug)]
pub struct ModelSlot {
    pub spec: ModelSpec,
    pub path: PathBuf,
    pub installed: bool,
    pub active: bool,
}

#[derive(Clone, Debug)]
pub struct Inventory {
    pub root: PathBuf,
    pub active_name: String,
    pub active_path: PathBuf,
    pub overridden: bool,
    pub slots: Vec<ModelSlot>,
}

pub fn override_dir() -> Option<PathBuf> {
    std::env::var_os("SNAPFLOW_MODEL_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .map(|path| std::path::absolute(&path).unwrap_or(path))
}

/// `config_path` 为空时（非常驻启动）回退到标准配置路径。
pub fn models_root(config_path: &Path) -> Result<PathBuf, ModelError> {
    let config_path = if config_path.as_os_str().is_empty() {
        config::config_path()?
    } else {
        config_path.to_path_buf()
    };
    let parent = config_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let root = parent.join(MODELS_DIR);
    Ok(std::path::absolute(root)?)
}

pub fn spec_path(root: &Path, spec: &ModelSpec) -> PathBuf {
    root.join(spec.name).join(spec.version)
}

pub fn resolve_spec(input: &str) -> Result<&'static ModelSpec, ModelError> {
    catalog::resolve(input).ok_or_else(|| ModelError::UnknownModel(input.to_string()))
}

pub fn active_spec(config: &Config) -> Result<&'static ModelSpec, ModelError> {
    catalog::by_name(&config.models.active)
        .ok_or_else(|| ModelError::UnknownModel(config.models.active.clone()))
}

pub fn active_dir(config: &Config, config_path: &Path) -> Result<PathBuf, ModelError> {
    if let Some(path) = override_dir() {
        return Ok(path);
    }
    let root = models_root(config_path)?;
    Ok(spec_path(&root, active_spec(config)?))
}

pub fn active_dir_from_environment() -> Result<PathBuf, ModelError> {
    if let Some(path) = override_dir() {
        return Ok(path);
    }
    let config_path = config::config_path()?;
    let config = config::load_from(&config_path)?;
    active_dir(&config, &config_path)
}

pub fn inventory(config: &Config, config_path: &Path) -> Result<Inventory, ModelError> {
    inventory_with_override(config, config_path, override_dir())
}

fn inventory_with_override(
    config: &Config,
    config_path: &Path,
    override_dir: Option<PathBuf>,
) -> Result<Inventory, ModelError> {
    let root = models_root(config_path)?;
    let overridden = override_dir.is_some();
    let active_path = match override_dir {
        Some(path) => path,
        None => spec_path(&root, active_spec(config)?),
    };
    let slots = catalog::ALL
        .iter()
        .map(|spec| {
            let path = spec_path(&root, spec);
            ModelSlot {
                spec: *spec,
                installed: path.is_dir(),
                active: path == active_path,
                path,
            }
        })
        .collect();
    Ok(Inventory {
        root,
        active_name: config.models.active.clone(),
        active_path,
        overridden,
        slots,
    })
}

pub fn install(
    spec: &ModelSpec,
    root: &Path,
    force: bool,
    progress: impl Fn(fetch::InstallProgress),
) -> Result<fetch::InstallOutcome, ModelError> {
    fetch::install(spec, root, force, progress)
}

pub fn uninstall(
    spec: &ModelSpec,
    root: &Path,
    force: bool,
    active_path: &Path,
) -> Result<PathBuf, ModelError> {
    let root = std::path::absolute(root)?;
    let target = spec_path(&root, spec);
    if !target.is_dir() {
        return Err(ModelError::NotInstalled(target.display().to_string()));
    }
    if !force && same_path(&target, active_path) {
        return Err(ModelError::ActiveModel(spec.name.to_string()));
    }
    fs::remove_dir_all(&target)?;
    let parent = root.join(spec.name);
    let _ = fs::remove_dir(parent);
    Ok(target)
}

fn same_path(left: &Path, right: &Path) -> bool {
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => {
            let left = std::path::absolute(left).unwrap_or_else(|_| left.to_path_buf());
            let right = std::path::absolute(right).unwrap_or_else(|_| right.to_path_buf());
            left == right
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("snapflow-store-{name}-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn config_with_active(name: &str) -> Config {
        Config {
            models: config::ModelsConfig {
                active: name.into(),
                ..Default::default()
            },
            ..Config::default()
        }
    }

    #[test]
    fn default_root_sits_next_to_config_file() {
        let config_path = PathBuf::from("/tmp/snapflow-home/snapflow/config.toml");
        let root = models_root(&config_path).unwrap();
        assert_eq!(
            root,
            std::path::absolute("/tmp/snapflow-home/snapflow/models").unwrap()
        );
    }

    #[test]
    fn inventory_marks_installed_and_active_models() {
        let dir = temp_dir("inventory");
        let config_path = dir.join("config.toml");
        let config = config_with_active("pp-ocrv6-tiny");
        let root = models_root(&config_path).unwrap();
        fs::create_dir_all(spec_path(&root, catalog::resolve("tiny").unwrap())).unwrap();
        let inv = inventory_with_override(&config, &config_path, None).unwrap();
        assert!(!inv.overridden);
        assert_eq!(
            inv.active_path,
            spec_path(&root, catalog::resolve("tiny").unwrap())
        );
        assert_eq!(inv.slots.len(), 3);
        let tiny = inv
            .slots
            .iter()
            .find(|slot| slot.spec.tier == "tiny")
            .unwrap();
        assert!(tiny.installed);
        assert!(tiny.active);
        let small = inv
            .slots
            .iter()
            .find(|slot| slot.spec.tier == "small")
            .unwrap();
        assert!(!small.installed);
        assert!(!small.active);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn override_only_changes_active_path_and_blocks_matching_active_flag() {
        let dir = temp_dir("override");
        let config_path = dir.join("config.toml");
        let config = config_with_active("pp-ocrv6-small");
        let override_path = dir.join("external-model");
        let inv =
            inventory_with_override(&config, &config_path, Some(override_path.clone())).unwrap();
        assert!(inv.overridden);
        assert_eq!(inv.active_path, override_path);
        assert!(inv.slots.iter().all(|slot| !slot.active));
        assert_eq!(inv.active_name, "pp-ocrv6-small");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_unknown_model_and_active_uninstall() {
        assert!(resolve_spec("nope").is_err());
        assert!(resolve_spec("tiny").is_ok());
        assert!(resolve_spec("pp-ocrv6-small").is_ok());
        assert!(active_spec(&config_with_active("missing")).is_err());

        let dir = temp_dir("uninstall");
        let root = dir.join("models");
        let spec = catalog::resolve("small").unwrap();
        let target = spec_path(&root, spec);
        fs::create_dir_all(&target).unwrap();
        let error = uninstall(spec, &root, false, &target).unwrap_err();
        assert!(matches!(error, ModelError::ActiveModel(_)));
        assert!(target.is_dir());
        let removed = uninstall(spec, &root, true, &target).unwrap();
        assert_eq!(removed, target);
        assert!(!target.exists());
        assert!(!root.join("pp-ocrv6-small").exists());
        assert!(matches!(
            uninstall(spec, &root, true, &target),
            Err(ModelError::NotInstalled(_))
        ));
        fs::remove_dir_all(&dir).unwrap();
    }
}
