//! 模型下载、参数提取与目录安装。

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::catalog::ModelSpec;
use super::{ModelDir, ModelError};

const DEFAULT_REPO_BASE: &str = "https://huggingface.co/PaddlePaddle";
const MAX_MODEL_BYTES: u64 = 4 << 30;
const MAX_YAML_BYTES: u64 = 16 << 20;
const PROGRESS_STEP: u64 = 1 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallProgress {
    pub file: String,
    pub downloaded: u64,
    pub total: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallOutcome {
    Installed(PathBuf),
    AlreadyInstalled(PathBuf),
}

impl InstallOutcome {
    pub fn path(&self) -> &Path {
        match self {
            Self::Installed(path) | Self::AlreadyInstalled(path) => path,
        }
    }
}

pub fn install(
    spec: &ModelSpec,
    root: &Path,
    force: bool,
    progress: impl Fn(InstallProgress),
) -> Result<InstallOutcome, ModelError> {
    install_with_base(spec, root, force, DEFAULT_REPO_BASE, progress)
}

pub fn install_with_base(
    spec: &ModelSpec,
    root: &Path,
    force: bool,
    repo_base: &str,
    progress: impl Fn(InstallProgress),
) -> Result<InstallOutcome, ModelError> {
    let root = absolute(root)?;
    let target = root.join(spec.name).join(spec.version);
    if target.exists() && !force {
        if ModelDir::open(&target)
            .and_then(|model| model.verify())
            .is_ok()
        {
            return Ok(InstallOutcome::AlreadyInstalled(target));
        }
        return Err(ModelError::Source(format!(
            "{} already exists but failed verification; use --force to download it again",
            target.display()
        )));
    }

    fs::create_dir_all(&root)?;
    let staging = StagingDir::create(&root, spec)?;
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(600)))
        .build()
        .into();

    let mut texts = Vec::new();
    for (task, repo) in [("det", spec.det_repo), ("rec", spec.rec_repo)] {
        let onnx = staging.path.join(format!("{task}.onnx"));
        let url = repo_url(repo_base, repo, "inference.onnx");
        download_onnx(&agent, &url, &onnx, &format!("{task}.onnx"), &progress)?;
        let url = repo_url(repo_base, repo, "inference.yml");
        let text = download_text(&agent, &url, &format!("{task}.yml"))?;
        texts.push(text);
    }

    let (det_text, rec_text) = (&texts[0], &texts[1]);
    let charset = parse_character_dict(rec_text)?;
    let charset_path = staging.path.join("charset.txt");
    fs::write(&charset_path, charset.join("\n") + "\n")?;

    let files = [
        ("det.onnx", staging.path.join("det.onnx")),
        ("rec.onnx", staging.path.join("rec.onnx")),
        ("charset.txt", charset_path),
    ];
    let mut hashes = serde_json::Map::new();
    for (name, path) in &files {
        hashes.insert((*name).to_string(), Value::String(sha256_file(path)?));
    }
    let manifest = build_manifest(det_text, rec_text, hashes, spec.tier)?;
    let manifest_path = staging.path.join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest)? + "\n",
    )?;
    ModelDir::open(&staging.path)?.verify()?;

    let final_path = commit_staging(staging, &target, &root, spec)?;
    Ok(InstallOutcome::Installed(final_path))
}

fn repo_url(base: &str, repo: &str, file: &str) -> String {
    format!("{}/{repo}/resolve/main/{file}", base.trim_end_matches('/'))
}

fn absolute(path: &Path) -> Result<PathBuf, ModelError> {
    Ok(std::path::absolute(path)?)
}

struct StagingDir {
    path: PathBuf,
    keep: bool,
}

impl StagingDir {
    fn create(root: &Path, spec: &ModelSpec) -> Result<Self, ModelError> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let path = root.join(".staging").join(format!(
            "{}-{}-{}-{nonce}",
            spec.name,
            spec.version,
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
    spec: &ModelSpec,
) -> Result<PathBuf, ModelError> {
    let parent = root.join(spec.name);
    fs::create_dir_all(&parent)?;

    let backup = if target.exists() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let backup = root
            .join(".staging")
            .join(format!("backup-{}-{}-{nonce}", spec.name, spec.version));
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

fn download_onnx(
    agent: &ureq::Agent,
    url: &str,
    destination: &Path,
    name: &str,
    progress: &impl Fn(InstallProgress),
) -> Result<(), ModelError> {
    let response = agent
        .get(url)
        .call()
        .map_err(|error| ModelError::Network(format!("{url}: {error}")))?;
    let body = response.into_body();
    let total = body.content_length();
    let mut reader = body.into_with_config().limit(MAX_MODEL_BYTES).reader();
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

fn download_text(agent: &ureq::Agent, url: &str, name: &str) -> Result<String, ModelError> {
    let response = agent
        .get(url)
        .call()
        .map_err(|error| ModelError::Network(format!("{url}: {error}")))?;
    response
        .into_body()
        .into_with_config()
        .limit(MAX_YAML_BYTES)
        .read_to_string()
        .map_err(|error| {
            ModelError::Network(format!("{name} ({url}): failed to read response text: {error}"))
        })
}

fn sha256_file(path: &Path) -> Result<String, ModelError> {
    let mut source = fs::File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let count = source.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    let digest = digest.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    Ok(out)
}

fn parse_scalar(raw: &str) -> Result<String, ModelError> {
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return Ok(raw[1..raw.len() - 1].replace("''", "'"));
    }
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        return serde_json::from_str(raw)
            .map_err(|error| ModelError::Source(format!("invalid quoted scalar: {error}")));
    }
    Ok(raw.to_string())
}

pub fn parse_character_dict(text: &str) -> Result<Vec<String>, ModelError> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|line| line.trim() == "character_dict:")
        .ok_or_else(|| {
            ModelError::Source("PostProcess.character_dict not found in inference.yml".into())
        })?;

    let mut entries = Vec::new();
    for line in &lines[start + 1..] {
        let Some(raw) = line.strip_prefix("  - ") else {
            break;
        };
        entries.push(parse_scalar(raw)?);
    }

    if entries.is_empty() {
        return Err(ModelError::Source("character_dict is empty".into()));
    }
    if entries.iter().any(|entry| entry.is_empty()) {
        return Err(ModelError::Source(
            "character_dict contains an empty entry; refusing to generate an incomplete charset"
                .into(),
        ));
    }
    Ok(entries)
}

fn parse_postprocess(text: &str) -> Result<serde_json::Map<String, Value>, ModelError> {
    let mut params = serde_json::Map::new();
    for key in ["thresh", "box_thresh", "unclip_ratio"] {
        let pattern = Regex::new(&format!(r"(?m)^\s+{key}:\s*([0-9.]+)\s*$"))?;
        if let Some(captures) = pattern.captures(text) {
            let value: f64 = captures[1]
                .parse()
                .map_err(|error| ModelError::Source(format!("invalid {key}: {error}")))?;
            params.insert(key.to_string(), json!(value));
        }
    }
    let pattern = Regex::new(r"(?m)^\s+max_candidates:\s*([0-9]+)\s*$")?;
    if let Some(captures) = pattern.captures(text) {
        let value: u64 = captures[1]
            .parse()
            .map_err(|error| ModelError::Source(format!("invalid max_candidates: {error}")))?;
        params.insert("max_candidates".to_string(), json!(value));
    }
    Ok(params)
}

fn parse_float_list(text: &str, key: &str) -> Option<Vec<f64>> {
    let lines: Vec<&str> = text.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        if line.trim() == format!("{key}:") {
            let mut values = Vec::new();
            for item in &lines[index + 1..] {
                let stripped = item.trim();
                let Some(value) = stripped.strip_prefix("- ") else {
                    break;
                };
                match value.parse() {
                    Ok(number) => values.push(number),
                    Err(_) => break,
                }
            }
            return Some(values);
        }
    }
    None
}

fn parse_scale(text: &str) -> Result<f64, ModelError> {
    let pattern = Regex::new(r"(?m)^\s+scale:\s*(\S+)\s*$")?;
    let Some(captures) = pattern.captures(text) else {
        return Ok(1.0 / 255.0);
    };
    let raw = &captures[1];
    if let Some((left, right)) = raw.split_once('/') {
        let left = left.trim_end_matches('.');
        let right = right.trim_end_matches('.');
        let numerator: f64 = if left.is_empty() { 1.0 } else { left.parse().map_err(|_| {
            ModelError::Source(format!("invalid scale: {raw}"))
        })? };
        let denominator: f64 = if right.is_empty() { 1.0 } else { right.parse().map_err(|_| {
            ModelError::Source(format!("invalid scale: {raw}"))
        })? };
        if denominator == 0.0 {
            return Err(ModelError::Source(format!("invalid scale: {raw}")));
        }
        return Ok(numerator / denominator);
    }
    raw.parse()
        .map_err(|_| ModelError::Source(format!("invalid scale: {raw}")))
}

fn parse_rec_shape(text: &str) -> Result<Vec<i64>, ModelError> {
    let pattern =
        Regex::new(r"RecResizeImg:\s*\n\s+image_shape:\s*\n((?:\s*-\s*\d+\s*\n)+)")?;
    let Some(captures) = pattern.captures(text) else {
        return Ok(vec![3, 48, 320]);
    };
    let number = Regex::new(r"-\s*(\d+)")?;
    let mut shape = Vec::new();
    for capture in number.captures_iter(&captures[1]) {
        shape.push(capture[1].parse::<i64>().map_err(|_| {
            ModelError::Source(format!("invalid RecResizeImg.image_shape: {}", &captures[1]))
        })?);
    }
    Ok(shape)
}

pub fn build_manifest(
    det_text: &str,
    rec_text: &str,
    files: serde_json::Map<String, Value>,
    tier: &str,
) -> Result<Value, ModelError> {
    let post = parse_postprocess(det_text)?;
    let number = |key: &str, default: f64| -> f64 {
        post.get(key)
            .and_then(Value::as_f64)
            .unwrap_or(default)
    };
    let mean = parse_float_list(det_text, "mean").unwrap_or_else(|| vec![0.485, 0.456, 0.406]);
    let std = parse_float_list(det_text, "std").unwrap_or_else(|| vec![0.229, 0.224, 0.225]);
    let rec_shape = parse_rec_shape(rec_text)?;
    let rec_height = rec_shape.get(1).copied().unwrap_or(48);
    let rec_min_width = rec_shape.get(2).copied().unwrap_or(320);
    let scale = parse_scale(det_text)?;
    let max_candidates = post
        .get("max_candidates")
        .and_then(Value::as_u64)
        .unwrap_or(3000);

    Ok(json!({
        "schema": 1,
        "name": format!("pp-ocrv6-{tier}"),
        "version": "1.0.0",
        "files": Value::Object(files),
        "det": {
            "file": "det.onnx",
            "output": Value::Null,
            "limit_side_len": 960,
            "max_side_len": 1600,
            "align": 32,
            "scale": scale,
            "mean": mean,
            "std": std,
            "thresh": number("thresh", 0.2),
            "box_thresh": number("box_thresh", 0.45),
            "unclip_ratio": number("unclip_ratio", 1.4),
            "min_size": 3,
            "max_candidates": max_candidates,
            "dilate": false,
        },
        "rec": {
            "file": "rec.onnx",
            "output": Value::Null,
            "height": rec_height,
            "min_width": rec_min_width,
            "max_width": 3200,
            "batch": 8,
            "scale": 1.0 / 255.0,
            "mean": [0.5, 0.5, 0.5],
            "std": [0.5, 0.5, 0.5],
            "charset": "charset.txt",
            "blank_index": 0,
            "chars_offset": 1,
            "append_space": true,
        },
        "cls": Value::Null,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    fn fixture_yml(task: &str) -> String {
        if task == "det" {
            r#"
PreProcess:
  - DetResizeForTest:
      limit_side_len: 960
  - NormalizeImage:
      scale: 1./255.
      mean:
        - 0.485
        - 0.456
        - 0.406
      std:
        - 0.229
        - 0.224
        - 0.225
PostProcess:
    name: DBPostProcess
    thresh: 0.2
    box_thresh: 0.45
    unclip_ratio: 1.4
    max_candidates: 3000
"#
            .into()
        } else {
            r#"
PostProcess:
    character_dict:
      - 'a'
      - "b"
      - ' '
      - ''
      - 啊
PreProcess:
  - RecResizeImg:
      image_shape:
        - 3
        - 48
        - 320
"#
            .into()
        }
    }

    #[test]
    fn parses_character_dict_preserving_whitespace_and_quotes() {
        let text = "PostProcess:\n  character_dict:\n  - 'a'\n  - \"b\\\"c\"\n  - ' '\n  - 啊\nOther:\n  - x\n";
        let entries = parse_character_dict(text).unwrap();
        assert_eq!(entries, vec!["a", "b\"c", " ", "啊"]);
        let text = "PostProcess:\n  character_dict:\n  - 'it''s'\n";
        assert_eq!(parse_character_dict(text).unwrap(), vec!["it's"]);
    }

    #[test]
    fn rejects_empty_character_dict_or_entries() {
        assert!(parse_character_dict("PostProcess:\n  character_dict:\n").is_err());
        assert!(parse_character_dict("PostProcess:\n  character_dict:\n  - a\n  - \n").is_err());
        assert!(parse_character_dict("PostProcess:\n  name: x\n").is_err());
    }

    #[test]
    fn parses_detection_and_recognition_parameters() {
        let det = fixture_yml("det").replace("  - ''\n", "");
        let rec = fixture_yml("rec").replace("      - ''\n", "");
        let mut files = serde_json::Map::new();
        files.insert("det.onnx".into(), json!("aa"));
        let manifest = build_manifest(&det, &rec, files, "small").unwrap();
        assert_eq!(manifest["name"], "pp-ocrv6-small");
        assert_eq!(manifest["det"]["scale"], 1.0 / 255.0);
        assert_eq!(manifest["det"]["mean"], json!([0.485, 0.456, 0.406]));
        assert_eq!(manifest["det"]["thresh"], 0.2);
        assert_eq!(manifest["det"]["max_candidates"], 3000);
        assert_eq!(manifest["rec"]["height"], 48);
        assert_eq!(manifest["rec"]["min_width"], 320);
        assert_eq!(manifest["rec"]["append_space"], true);
        assert!(manifest["cls"].is_null());
    }

    #[test]
    fn defaults_match_python_script_when_fields_absent() {
        let manifest = build_manifest("", "", serde_json::Map::new(), "tiny").unwrap();
        assert_eq!(manifest["det"]["scale"], 1.0 / 255.0);
        assert_eq!(manifest["det"]["mean"], json!([0.485, 0.456, 0.406]));
        assert_eq!(manifest["rec"]["height"], 48);
        assert_eq!(manifest["rec"]["min_width"], 320);
        assert_eq!(manifest["rec"]["mean"], json!([0.5, 0.5, 0.5]));
    }

    struct TestServer {
        base: String,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl TestServer {
        fn spawn(det_yml: String, rec_yml: String, fail_path: Option<&'static str>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap();
            let fail_path = fail_path.map(str::to_string);
            let stop = Arc::new(AtomicBool::new(false));
            let thread_stop = stop.clone();
            let handle = thread::spawn(move || {
                while !thread_stop.load(Ordering::Relaxed) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    };
                    let _ = stream.set_nonblocking(false);
                    let mut buffer = [0u8; 4096];
                    let Ok(count) = stream.read(&mut buffer) else {
                        continue;
                    };
                    let request = String::from_utf8_lossy(&buffer[..count]);
                    let path = request
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("");
                    if fail_path.as_deref() == Some(path) {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        continue;
                    }
                    let body: Vec<u8> = if path.ends_with("inference.onnx") {
                        if path.contains("_det_") {
                            b"det-onnx".to_vec()
                        } else {
                            b"rec-onnx".to_vec()
                        }
                    } else if path.contains("_det_") {
                        det_yml.as_bytes().to_vec()
                    } else {
                        rec_yml.as_bytes().to_vec()
                    };
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&body);
                }
            });
            Self {
                base: format!("http://{addr}/PaddlePaddle"),
                stop,
                handle: Some(handle),
            }
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("snapflow-fetch-{name}-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn installs_verifies_and_is_idempotent() {
        let det = fixture_yml("det");
        let rec = "PostProcess:\n  character_dict:\n  - a\n  - b\nPreProcess:\n  - RecResizeImg:\n      image_shape:\n        - 3\n        - 48\n        - 320\n".to_string();
        let server = TestServer::spawn(det, rec, None);
        let root = temp_dir("install");
        let spec = super::super::catalog::resolve("small").unwrap();
        let seen = std::cell::RefCell::new(Vec::new());
        let outcome = install_with_base(spec, &root, false, &server.base, |progress| {
            seen.borrow_mut().push(progress.file);
        })
        .unwrap();
        let seen = seen.into_inner();
        let target = root.join("pp-ocrv6-small").join("1.0.0");
        assert_eq!(outcome, InstallOutcome::Installed(target.clone()));
        assert!(seen.iter().any(|file| file == "det.onnx"));
        assert!(seen.iter().any(|file| file == "rec.onnx"));
        assert!(target.join("manifest.json").is_file());
        assert!(target.join("charset.txt").is_file());
        let model = ModelDir::open(&target).unwrap();
        model.verify().unwrap();
        assert_eq!(
            fs::read_to_string(target.join("charset.txt")).unwrap(),
            "a\nb\n"
        );

        let again = install_with_base(spec, &root, false, &server.base, |_| {}).unwrap();
        assert_eq!(again, InstallOutcome::AlreadyInstalled(target.clone()));
        fs::write(target.join("charset.txt"), b"tampered\n").unwrap();
        let error = install_with_base(spec, &root, false, &server.base, |_| {}).unwrap_err();
        assert!(matches!(error, ModelError::Source(_)));
        let forced = install_with_base(spec, &root, true, &server.base, |_| {}).unwrap();
        assert_eq!(forced, InstallOutcome::Installed(target.clone()));
        ModelDir::open(&target).unwrap().verify().unwrap();
        assert!(!root.join(".staging").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn failed_install_leaves_no_partial_model() {
        let det = fixture_yml("det");
        let rec = fixture_yml("rec");
        let server = TestServer::spawn(det, rec, Some("/PaddlePaddle/PP-OCRv6_small_rec_onnx/resolve/main/inference.yml"));
        let root = temp_dir("failed");
        let spec = super::super::catalog::resolve("small").unwrap();
        let error = install_with_base(spec, &root, false, &server.base, |_| {}).unwrap_err();
        assert!(matches!(error, ModelError::Network(_)), "unexpected error: {error:?}");
        assert!(!root.join("pp-ocrv6-small").exists());
        assert!(!root.join(".staging").exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
