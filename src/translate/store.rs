//! 本地翻译模型的下载、校验与删除。

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::model::fetch::{InstallOutcome, InstallProgress};
use crate::model::{ModelDir, ModelError, store as model_store};

use super::TranslateError;
use super::catalog::{self, TranslatePair};

const REPO_BASE: &str = "https://huggingface.co";
const MAX_FILE_BYTES: u64 = 1 << 30;
const PROGRESS_STEP: u64 = 1 << 20;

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
    let staging = StagingDir::create(&root, pair)?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(600)))
        .build()
        .into();

    let mut hashes = serde_json::Map::new();
    for (remote, local) in catalog::FILES {
        let url = format!(
            "{}/{}/resolve/main/{remote}",
            REPO_BASE.trim_end_matches('/'),
            pair.repo()
        );
        let destination = staging.path.join(local);
        download(&agent, &url, &destination, local, &progress)?;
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
        staging.path.join("manifest.json"),
        serde_json::to_string_pretty(&manifest)? + "\n",
    )?;
    ModelDir::open(&staging.path)?.verify()?;

    let final_path = commit_staging(staging, &target, &root, pair)?;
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

struct StagingDir {
    path: PathBuf,
    keep: bool,
}

impl StagingDir {
    fn create(root: &Path, pair: TranslatePair) -> Result<Self, TranslateError> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let path = root.join(".staging").join(format!(
            "{}-{}-{}-{nonce}",
            pair.name(),
            catalog::VERSION_STR,
            std::process::id()
        ));
        fs::create_dir_all(&path)?;
        Ok(Self { path, keep: false })
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.path);
            if let Some(parent) = self.path.parent() {
                let _ = fs::remove_dir(parent);
            }
        }
    }
}

fn commit_staging(
    mut staging: StagingDir,
    target: &Path,
    root: &Path,
    pair: TranslatePair,
) -> Result<PathBuf, TranslateError> {
    let parent = root.join(pair.name());
    fs::create_dir_all(&parent)?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let backup = if target.exists() {
        let backup = root.join(".staging").join(format!(
            "backup-{}-{}-{nonce}",
            pair.name(),
            catalog::VERSION_STR
        ));
        fs::rename(target, &backup)?;
        Some(backup)
    } else {
        None
    };
    match fs::rename(&staging.path, target) {
        Ok(()) => {
            staging.keep = true;
            if let Some(parent) = staging.path.parent() {
                let _ = fs::remove_dir(parent);
            }
            if let Some(backup) = backup {
                let _ = fs::remove_dir_all(backup);
            }
            let _ = fs::remove_dir(root.join(".staging"));
            Ok(target.to_path_buf())
        }
        Err(error) => {
            if let Some(backup) = backup {
                let _ = fs::rename(backup, target);
            }
            Err(error.into())
        }
    }
}

fn download(
    agent: &ureq::Agent,
    url: &str,
    destination: &Path,
    name: &str,
    progress: &impl Fn(InstallProgress),
) -> Result<(), TranslateError> {
    let response = agent
        .get(url)
        .call()
        .map_err(|error| TranslateError::Model(ModelError::Network(format!("{url}: {error}"))))?;
    let body = response.into_body();
    let total = body.content_length();
    let mut reader = body.into_with_config().limit(MAX_FILE_BYTES).reader();
    let mut output = fs::File::create(destination)?;
    progress(InstallProgress {
        file: name.to_string(),
        downloaded: 0,
        total,
    });
    let mut buffer = vec![0u8; 1 << 16];
    let mut downloaded = 0u64;
    let mut reported = 0u64;
    loop {
        let count = reader.read(&mut buffer).map_err(|error| {
            TranslateError::Model(ModelError::Network(format!(
                "{url}: read response body failed: {error}"
            )))
        })?;
        if count == 0 {
            break;
        }
        output.write_all(&buffer[..count])?;
        downloaded += count as u64;
        if downloaded - reported >= PROGRESS_STEP {
            reported = downloaded;
            progress(InstallProgress {
                file: name.to_string(),
                downloaded,
                total,
            });
        }
    }
    progress(InstallProgress {
        file: name.to_string(),
        downloaded,
        total,
    });
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, TranslateError> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    Ok(out)
}
