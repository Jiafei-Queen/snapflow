//! 模型下载与目录原子提交的公共实现，供 OCR 与翻译模型安装复用。

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::ModelError;
use super::fetch::InstallProgress;

const PROGRESS_STEP: u64 = 1 << 20;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

pub(crate) fn default_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(DOWNLOAD_TIMEOUT))
        .build()
        .into()
}

pub(crate) struct StagingDir {
    path: PathBuf,
    keep: bool,
}

impl StagingDir {
    pub(crate) fn create(root: &Path, name: &str, version: &str) -> Result<Self, ModelError> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let path = root
            .join(".staging")
            .join(format!("{name}-{version}-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&path)?;
        Ok(Self { path, keep: false })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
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

pub(crate) fn commit_staging(
    mut staging: StagingDir,
    target: &Path,
    root: &Path,
    name: &str,
    version: &str,
) -> Result<PathBuf, ModelError> {
    let parent = root.join(name);
    fs::create_dir_all(&parent)?;

    let backup = if target.exists() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let backup = root
            .join(".staging")
            .join(format!("backup-{name}-{version}-{nonce}"));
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

pub(crate) fn download_file(
    agent: &ureq::Agent,
    url: &str,
    destination: &Path,
    name: &str,
    max_bytes: u64,
    progress: &impl Fn(InstallProgress),
) -> Result<(), ModelError> {
    let response = agent
        .get(url)
        .call()
        .map_err(|error| ModelError::Network(format!("{url}: {error}")))?;
    let body = response.into_body();
    let total = body.content_length();
    let mut reader = body.into_with_config().limit(max_bytes).reader();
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
            ModelError::Network(format!("{url}: read response body failed: {error}"))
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
