//! 模型目录与 manifest 的通用管理。
//!
//! 本模块不感知具体任务；前后处理参数保留为原始 JSON，由各任务模块反序列化。

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub mod catalog;
pub mod fetch;
pub mod lifecycle;
pub(crate) mod staging;
pub mod status;
pub mod store;

pub use lifecycle::{
    DEFAULT_IDLE_TIMEOUT_SECS, IdleTracker, ModelLifecycleConfig, ModelRuntimeState, RecvOutcome,
    RetentionPolicy, StartupLoadPolicy, recv_with_idle_timeout,
};
pub use status::{ModelStatus, format_bytes};

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("failed to access model directory: {0}")]
    Io(#[from] std::io::Error),

    #[error("failed to parse manifest: {0}")]
    Json(#[from] serde_json::Error),

    #[error("manifest is missing file entry: {0}")]
    MissingFile(String),

    #[error("model file hash mismatch: {0}")]
    HashMismatch(String),

    #[error("invalid model file name: {0}")]
    InvalidPath(String),

    #[error("failed to load config: {0}")]
    Config(#[from] crate::config::ConfigError),

    #[error("unknown model: {0}")]
    UnknownModel(String),

    #[error("model is not installed: {0}")]
    NotInstalled(String),

    #[error("model is currently active: {0}")]
    ActiveModel(String),

    #[error("invalid regex: {0}")]
    Regex(#[from] regex::Error),

    #[error("model download failed: {0}")]
    Network(String),

    #[error("invalid model source: {0}")]
    Source(String),
}

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub name: String,
    pub version: String,
    /// 文件名 -> SHA-256（十六进制，大小写不敏感）。
    pub files: BTreeMap<String, String>,
    /// 任务相关参数，保留原始 JSON。
    #[serde(flatten)]
    pub params: serde_json::Map<String, Value>,
}

/// 已打开但尚未校验哈希的模型目录。
#[derive(Debug, Clone)]
pub struct ModelDir {
    root: PathBuf,
    manifest: Manifest,
}

impl ModelDir {
    /// 读取 `<root>/manifest.json`。
    pub fn open(root: impl AsRef<Path>) -> Result<Self, ModelError> {
        let root = root.as_ref().to_path_buf();
        let text = std::fs::read_to_string(root.join("manifest.json"))?;
        let manifest: Manifest = serde_json::from_str(&text)?;
        Ok(Self { root, manifest })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// 解析 manifest 中被引用的文件路径，拒绝绝对路径与目录穿越。
    pub fn path(&self, file: &str) -> Result<PathBuf, ModelError> {
        if file.is_empty()
            || file.contains("..")
            || file.starts_with('/')
            || file.starts_with('\\')
            || file.contains(std::path::MAIN_SEPARATOR)
            || file.contains('/')
        {
            return Err(ModelError::InvalidPath(file.to_string()));
        }
        if !self.manifest.files.contains_key(file) {
            return Err(ModelError::MissingFile(file.to_string()));
        }
        Ok(self.root.join(file))
    }

    /// 校验 manifest 中所有文件的 SHA-256（流式分块读取，避免整文件读入内存）。
    pub fn verify(&self) -> Result<(), ModelError> {
        for (file, expected) in &self.manifest.files {
            let path = self.path(file)?;
            let actual = sha256_file(&path)?;
            if !actual.eq_ignore_ascii_case(expected.trim()) {
                return Err(ModelError::HashMismatch(file.clone()));
            }
        }
        Ok(())
    }

    /// 不校验哈希，仅确认文件存在。
    pub fn check_present(&self) -> Result<(), ModelError> {
        for file in self.manifest.files.keys() {
            if !self.path(file)?.is_file() {
                return Err(ModelError::MissingFile(file.clone()));
            }
        }
        Ok(())
    }
}

pub(crate) fn sha256_file(path: &Path) -> Result<String, std::io::Error> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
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
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    Ok(out)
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
        let dir = std::env::temp_dir().join(format!("snapflow-model-{name}-{nonce}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn verify_streams_multi_chunk_files_and_checks_hashes() {
        let dir = temp_dir("verify-stream");
        let payload: Vec<u8> = (0..(150 * 1024)).map(|i| (i % 251) as u8).collect();
        let file_path = dir.join("weights.bin");
        std::fs::write(&file_path, &payload).unwrap();
        let expected = sha256_file(&file_path).unwrap();

        let manifest = serde_json::json!({
            "schema": 1,
            "name": "sample",
            "version": "1.0.0",
            "files": { "weights.bin": expected.to_uppercase() }
        });
        std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();

        let model = ModelDir::open(&dir).unwrap();
        assert!(model.verify().is_ok());

        // 篡改一个字节应触发 HashMismatch。
        let mut tampered = payload;
        tampered[100_000] ^= 0xFF;
        std::fs::write(&file_path, tampered).unwrap();
        assert!(matches!(
            model.verify(),
            Err(ModelError::HashMismatch(name)) if name == "weights.bin"
        ));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn path_rejects_traversal_and_absolute_names() {
        let dir = temp_dir("traversal");
        let manifest = serde_json::json!({
            "schema": 1,
            "name": "sample",
            "version": "1.0.0",
            "files": { "../escape.bin": "00", "/etc/passwd": "00" }
        });
        std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
        let model = ModelDir::open(&dir).unwrap();

        assert!(matches!(
            model.path("../escape.bin"),
            Err(ModelError::InvalidPath(_))
        ));
        assert!(matches!(
            model.path("/etc/passwd"),
            Err(ModelError::InvalidPath(_))
        ));
        assert!(matches!(
            model.path("missing.bin"),
            Err(ModelError::MissingFile(_))
        ));

        let _ = std::fs::remove_dir_all(dir);
    }
}
