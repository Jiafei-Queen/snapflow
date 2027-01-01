//! 模型目录状态检查与字节数格式化。

use std::path::Path;

use crate::model::{ModelDir, ModelError};

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let bytes_f = bytes as f64;
    if bytes_f >= MIB {
        format!("{:.1} MB", bytes_f / MIB)
    } else if bytes_f >= KIB {
        format!("{:.1} KB", bytes_f / KIB)
    } else {
        format!("{bytes} B")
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
    /// 打开模型目录，确认 manifest 与所有文件存在且哈希匹配。
    fn verified(dir: &Path) -> Result<ModelDir, Self> {
        let model = match ModelDir::open(dir) {
            Ok(model) => model,
            Err(ModelError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(Self::Missing("manifest.json not found".into()));
            }
            Err(error) => return Err(Self::Corrupt(error.to_string())),
        };
        if let Err(error) = model.check_present() {
            return Err(Self::Incomplete(error.to_string()));
        }
        if let Err(error) = model.verify() {
            return Err(Self::Corrupt(error.to_string()));
        }
        Ok(model)
    }

    fn require_file(model: &ModelDir, file: &str) -> Result<(), Self> {
        match model.path(file) {
            Ok(path) if path.is_file() => Ok(()),
            Ok(_) => Err(Self::Incomplete(format!("missing file: {file}"))),
            Err(ModelError::MissingFile(_)) => Err(Self::Incomplete(format!(
                "manifest is missing file entry: {file}"
            ))),
            Err(error) => Err(Self::Corrupt(error.to_string())),
        }
    }

    fn ready(model: &ModelDir) -> Self {
        let manifest = model.manifest();
        Self::Ready {
            name: manifest.name.clone(),
            version: manifest.version.clone(),
        }
    }

    pub fn inspect(dir: &Path) -> Self {
        let model = match Self::verified(dir) {
            Ok(model) => model,
            Err(status) => return status,
        };
        let params = match crate::ocr::OcrParams::from_manifest(model.manifest()) {
            Ok(params) => params,
            Err(error) => return Self::Corrupt(error.to_string()),
        };
        for file in [&params.det.file, &params.rec.file, &params.rec.charset] {
            if let Err(status) = Self::require_file(&model, file) {
                return status;
            }
        }
        Self::ready(&model)
    }

    /// 检查翻译模型目录（Opus-MT）：manifest 与文件列表由翻译模块定义。
    pub fn inspect_translate(dir: &Path) -> Self {
        let model = match Self::verified(dir) {
            Ok(model) => model,
            Err(status) => return status,
        };
        for (_, file) in crate::translate::catalog::FILES {
            if let Err(status) = Self::require_file(&model, file) {
                return status;
            }
        }
        Self::ready(&model)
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

    /// 供命令行输出使用的英文状态摘要。
    pub fn summary_en(&self) -> String {
        match self {
            Self::Ready { name, version } => format!("ready ({name} {version})"),
            Self::Missing(message) => format!("not installed: {message}"),
            Self::Incomplete(message) => format!("incomplete: {message}"),
            Self::Corrupt(message) => format!("verification failed: {message}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use sha2::{Digest, Sha256};

    fn temp_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "snapflow-model-status-{name}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn hex_sha256(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        let mut out = String::with_capacity(digest.len() * 2);
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
        }
        out
    }

    fn model_manifest(files: &[(&str, &[u8])], rec_overrides: &str) -> String {
        let files_json = files
            .iter()
            .map(|(name, data)| format!("\"{name}\":\"{}\"", hex_sha256(data)))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"schema":1,"name":"fake-ocr","version":"1.0.0","files":{{{files_json}}},"det":{{"scale":1.0,"mean":[0.0,0.0,0.0],"std":[1.0,1.0,1.0],"thresh":0.3,"box_thresh":0.6,"unclip_ratio":1.5,"min_size":3.0}},"rec":{{"height":48,"scale":1.0,"mean":[0.0,0.0,0.0],"std":[1.0,1.0,1.0],"charset":"charset.txt","append_space":false{rec_overrides}}}}}"#
        )
    }

    #[test]
    fn missing_model_dir_is_reported_missing() {
        let dir = temp_dir("missing");
        let status = ModelStatus::inspect(&dir.join("absent"));
        assert!(matches!(status, ModelStatus::Missing(_)));
        assert_eq!(
            status.summary_en(),
            "not installed: manifest.json not found"
        );
        assert!(!status.is_ready());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn model_status_distinguishes_ready_incomplete_and_corrupt() {
        let dir = temp_dir("model");
        let det = b"det";
        let rec = b"rec";
        let charset = b"a\nb\n";
        let manifest = model_manifest(
            &[
                ("det.onnx", det),
                ("rec.onnx", rec),
                ("charset.txt", charset),
            ],
            "",
        );
        fs::write(dir.join("manifest.json"), &manifest).unwrap();
        assert!(matches!(
            ModelStatus::inspect(&dir),
            ModelStatus::Incomplete(_)
        ));

        fs::write(dir.join("det.onnx"), det).unwrap();
        fs::write(dir.join("rec.onnx"), rec).unwrap();
        fs::write(dir.join("charset.txt"), charset).unwrap();
        let ready = ModelStatus::inspect(&dir);
        assert_eq!(
            ready,
            ModelStatus::Ready {
                name: "fake-ocr".into(),
                version: "1.0.0".into()
            }
        );
        assert!(ready.summary().contains("fake-ocr 1.0.0"));
        assert_eq!(ready.summary_en(), "ready (fake-ocr 1.0.0)");

        fs::write(dir.join("rec.onnx"), b"tampered").unwrap();
        assert!(matches!(
            ModelStatus::inspect(&dir),
            ModelStatus::Corrupt(_)
        ));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn model_status_requires_ocr_entries_and_valid_params() {
        let dir = temp_dir("model-entries");
        let det = b"det";
        let rec = b"rec";
        fs::write(dir.join("det.onnx"), det).unwrap();
        fs::write(dir.join("rec.onnx"), rec).unwrap();
        fs::write(dir.join("charset.txt"), b"a\n").unwrap();

        let missing_charset = model_manifest(&[("det.onnx", det), ("rec.onnx", rec)], "");
        fs::write(dir.join("manifest.json"), &missing_charset).unwrap();
        assert!(matches!(
            ModelStatus::inspect(&dir),
            ModelStatus::Incomplete(_)
        ));

        let invalid = model_manifest(
            &[
                ("det.onnx", det),
                ("rec.onnx", rec),
                ("charset.txt", b"a\n"),
            ],
            r#","height":0"#,
        );
        fs::write(dir.join("manifest.json"), &invalid).unwrap();
        assert!(matches!(
            ModelStatus::inspect(&dir),
            ModelStatus::Corrupt(_)
        ));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn translate_model_status_checks_opus_mt_files() {
        let dir = temp_dir("translate-model");
        let files: [(&str, &[u8]); 4] = [
            ("encoder.onnx", b"enc"),
            ("decoder.onnx", b"dec"),
            ("tokenizer.json", b"{}"),
            ("config.json", b"{}"),
        ];
        assert!(matches!(
            ModelStatus::inspect_translate(&dir),
            ModelStatus::Missing(_)
        ));
        let files_json = files
            .iter()
            .map(|(name, data)| format!("\"{name}\":\"{}\"", hex_sha256(data)))
            .collect::<Vec<_>>()
            .join(",");
        let manifest = format!(
            r#"{{"schema":1,"name":"opus-mt-en-zh","version":"1.0.0","files":{{{files_json}}}}}"#
        );
        fs::write(dir.join("manifest.json"), &manifest).unwrap();
        assert!(matches!(
            ModelStatus::inspect_translate(&dir),
            ModelStatus::Incomplete(_)
        ));

        for (name, data) in files {
            fs::write(dir.join(name), data).unwrap();
        }
        let ready = ModelStatus::inspect_translate(&dir);
        assert_eq!(
            ready,
            ModelStatus::Ready {
                name: "opus-mt-en-zh".into(),
                version: "1.0.0".into()
            }
        );

        fs::write(dir.join("decoder.onnx"), b"tampered").unwrap();
        assert!(matches!(
            ModelStatus::inspect_translate(&dir),
            ModelStatus::Corrupt(_)
        ));
        fs::remove_dir_all(&dir).unwrap();
    }
}
