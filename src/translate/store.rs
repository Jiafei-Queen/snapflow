//! 本地翻译模型的下载、校验与删除。

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::model::fetch::{InstallOutcome, InstallProgress};
use crate::model::staging::{self, StagingDir};
use crate::model::{ModelDir, ModelError, sha256_file, store as model_store};

use super::TranslateError;
use super::catalog::{self, TranslatePair};

const REPO_BASE: &str = "https://huggingface.co";
const MAX_FILE_BYTES: u64 = 1 << 30;

pub const OVERRIDE_ENV: &str = "SNAPFLOW_TRANSLATE_MODEL_DIR";

/// 翻译模型根目录；默认与 OCR 模型相同（配置目录下的 `models/`）。
pub fn override_root() -> Option<PathBuf> {
    std::env::var_os(OVERRIDE_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .map(|path| std::path::absolute(&path).unwrap_or(path))
}

pub fn is_overridden() -> bool {
    override_root().is_some()
}

pub fn models_root(config_path: &Path) -> Result<PathBuf, TranslateError> {
    if let Some(path) = override_root() {
        return Ok(path);
    }
    model_store::models_root(config_path).map_err(TranslateError::Model)
}

pub fn installed(root: &Path, pair: TranslatePair) -> bool {
    let dir = catalog::model_dir(root, pair);
    ModelDir::open(&dir)
        .and_then(|model| model.verify())
        .is_ok()
}

pub fn install(
    root: &Path,
    pair: TranslatePair,
    force: bool,
    progress: impl Fn(InstallProgress),
) -> Result<InstallOutcome, TranslateError> {
    let root = std::path::absolute(root)?;
    let target = catalog::model_dir(&root, pair);
    if target.exists() && !force {
        if ModelDir::open(&target)
            .and_then(|model| model.verify())
            .is_ok()
        {
            return Ok(InstallOutcome::AlreadyInstalled(target));
        }
        return Err(TranslateError::Model(ModelError::Source(format!(
            "{} already exists but failed verification; use --force to download it again",
            target.display()
        ))));
    }

    fs::create_dir_all(&root)?;
    let staging = StagingDir::create(&root, pair.name(), catalog::VERSION_STR)?;
    let agent = staging::default_agent();

    let mut hashes = serde_json::Map::new();
    for (remote, local) in catalog::FILES {
        let url = format!(
            "{}/{}/resolve/main/{remote}",
            REPO_BASE.trim_end_matches('/'),
            pair.repo()
        );
        let destination = staging.path().join(local);
        staging::download_file(&agent, &url, &destination, local, MAX_FILE_BYTES, &progress)?;
        hashes.insert(local.to_string(), Value::String(sha256_file(&destination)?));
    }
    let manifest = json!({
        "schema": 1,
        "name": pair.name(),
        "version": catalog::VERSION_STR,
        "pair": pair.code(),
        "files": hashes,
    });
    fs::write(
        staging.path().join("manifest.json"),
        serde_json::to_string_pretty(&manifest)? + "\n",
    )?;
    ModelDir::open(staging.path())?.verify()?;

    let final_path =
        staging::commit_staging(staging, &target, &root, pair.name(), catalog::VERSION_STR)?;
    Ok(InstallOutcome::Installed(final_path))
}

pub fn uninstall(root: &Path, pair: TranslatePair) -> Result<PathBuf, TranslateError> {
    let root = std::path::absolute(root)?;
    let target = catalog::model_dir(&root, pair);
    if !target.is_dir() {
        return Err(TranslateError::Model(ModelError::NotInstalled(
            target.display().to_string(),
        )));
    }
    fs::remove_dir_all(&target)?;
    let _ = fs::remove_dir(root.join(pair.name()));
    Ok(target)
}
