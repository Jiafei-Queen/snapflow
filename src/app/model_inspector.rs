//! 后台模型完整性检查服务：将流式 SHA-256 校验移出 UI 主线程，并按文件元数据缓存结果。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::SystemTime;

use crate::console::ModelStatus;
use crate::model::ModelDir;
use crate::translate::catalog::{self as translate_catalog, TranslatePair};

use super::events::{AppEvent, EventSink};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModelKind {
    Ocr,
    Translate,
}

#[derive(Clone, Debug)]
pub struct ModelInspectionRequest {
    pub generation: u64,
    pub active_ocr_path: Option<PathBuf>,
    pub ocr_slots: Vec<PathBuf>,
    pub translate_root: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct ModelInspectionResult {
    pub generation: u64,
    pub active_ocr_path: Option<PathBuf>,
    pub active_ocr_status: Option<ModelStatus>,
    pub ocr_statuses: HashMap<PathBuf, ModelStatus>,
    pub translate_root: Option<PathBuf>,
    pub translate_statuses: HashMap<TranslatePair, ModelStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    name: String,
    len: u64,
    modified: Option<SystemTime>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DirFingerprint {
    manifest: FileStamp,
    files: Vec<FileStamp>,
}

#[derive(Default)]
struct InspectionCache {
    entries: HashMap<(ModelKind, PathBuf), (DirFingerprint, ModelStatus)>,
}

impl InspectionCache {
    fn inspect(&mut self, kind: ModelKind, dir: &Path) -> ModelStatus {
        let key = (kind, dir.to_path_buf());
        let fingerprint = collect_fingerprint(dir);
        if let Some(fp) = &fingerprint
            && let Some((cached_fp, status)) = self.entries.get(&key)
            && cached_fp == fp
        {
            return status.clone();
        }
        let status = match kind {
            ModelKind::Ocr => ModelStatus::inspect(dir),
            ModelKind::Translate => ModelStatus::inspect_translate(dir),
        };
        if let Some(fp) = fingerprint {
            self.entries.insert(key, (fp, status.clone()));
        } else {
            self.entries.remove(&key);
        }
        status
    }
}

fn file_stamp(name: impl Into<String>, path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some(FileStamp {
        name: name.into(),
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

fn collect_fingerprint(dir: &Path) -> Option<DirFingerprint> {
    let manifest_path = dir.join("manifest.json");
    let manifest_stamp = file_stamp("manifest.json", &manifest_path)?;
    let model = ModelDir::open(dir).ok()?;
    let mut files = Vec::with_capacity(model.manifest().files.len());
    for file in model.manifest().files.keys() {
        let path = model.path(file).ok()?;
        files.push(file_stamp(file.clone(), &path)?);
    }
    Some(DirFingerprint {
        manifest: manifest_stamp,
        files,
    })
}

pub struct ModelInspector {
    requests: Option<Sender<ModelInspectionRequest>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl ModelInspector {
    pub fn spawn(sink: Arc<EventSink>) -> Self {
        Self::spawn_with_callback(move |result| {
            sink.emit(AppEvent::ModelsInspected(result));
        })
    }

    fn spawn_with_callback(on_result: impl Fn(ModelInspectionResult) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("snapflow-model-check".into())
            .spawn(move || inspector_loop(rx, on_result))
            .ok();
        Self {
            requests: thread.as_ref().map(|_| tx),
            thread,
        }
    }

    pub fn submit(&self, request: ModelInspectionRequest) {
        if let Some(requests) = &self.requests {
            let _ = requests.send(request);
        }
    }

    pub fn close(&mut self) {
        self.requests.take();
        if let Some(thread) = self.thread.take()
            && thread.thread().id() != thread::current().id()
        {
            let _ = thread.join();
        }
    }
}

impl Drop for ModelInspector {
    fn drop(&mut self) {
        self.close();
    }
}

fn inspector_loop(
    requests: Receiver<ModelInspectionRequest>,
    on_result: impl Fn(ModelInspectionResult),
) {
    let mut cache = InspectionCache::default();
    while let Ok(mut request) = requests.recv() {
        // 合并短时间内的连续刷新请求，仅执行最新代次。
        while let Ok(newer) = requests.try_recv() {
            request = newer;
        }
        let result = run_inspection(&mut cache, request);
        on_result(result);
    }
}

fn run_inspection(
    cache: &mut InspectionCache,
    request: ModelInspectionRequest,
) -> ModelInspectionResult {
    let mut ocr_statuses = HashMap::new();
    let active_ocr_status = request.active_ocr_path.as_ref().map(|path| {
        let status = cache.inspect(ModelKind::Ocr, path);
        ocr_statuses.insert(path.clone(), status.clone());
        status
    });
    for slot_path in &request.ocr_slots {
        if ocr_statuses.contains_key(slot_path) {
            continue;
        }
        let status = if slot_path.is_dir() {
            cache.inspect(ModelKind::Ocr, slot_path)
        } else {
            ModelStatus::Missing("manifest.json not found".into())
        };
        ocr_statuses.insert(slot_path.clone(), status);
    }

    let mut translate_statuses = HashMap::new();
    if let Some(translate_root) = &request.translate_root {
        for pair in translate_catalog::ALL {
            let dir = translate_catalog::model_dir(translate_root, pair);
            let status = if dir.is_dir() {
                cache.inspect(ModelKind::Translate, &dir)
            } else {
                ModelStatus::Missing("manifest.json not found".into())
            };
            translate_statuses.insert(pair, status);
        }
    }

    ModelInspectionResult {
        generation: request.generation,
        active_ocr_path: request.active_ocr_path,
        active_ocr_status,
        ocr_statuses,
        translate_root: request.translate_root,
        translate_statuses,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::sha256_file;
    use crate::translate::Language;
    use std::time::{Duration, UNIX_EPOCH};

    const EN_ZH: TranslatePair = TranslatePair::new(Language::En, Language::Zh);
    const ZH_EN: TranslatePair = TranslatePair::new(Language::Zh, Language::En);

    fn temp_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("snapflow-inspector-{name}-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_translate_fixture(root: &Path, pair: TranslatePair, encoder_bytes: &[u8]) -> PathBuf {
        let dir = translate_catalog::model_dir(root, pair);
        fs::create_dir_all(&dir).unwrap();
        let mut hashes = serde_json::Map::new();
        for (_, local) in translate_catalog::FILES {
            let path = dir.join(local);
            let content = if local == "encoder.onnx" {
                encoder_bytes
            } else {
                b"{}"
            };
            fs::write(&path, content).unwrap();
            hashes.insert(
                local.to_string(),
                serde_json::Value::String(sha256_file(&path).unwrap()),
            );
        }
        let manifest = serde_json::json!({
            "schema": 1,
            "name": pair.name(),
            "version": translate_catalog::VERSION_STR,
            "pair": pair.code(),
            "files": hashes,
        });
        fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
        dir
    }

    #[test]
    fn cache_reuses_result_and_invalidates_when_file_size_changes() {
        let root = temp_dir("cache");
        let dir = write_translate_fixture(&root, EN_ZH, b"encoder-v1");
        let mut cache = InspectionCache::default();

        let first = cache.inspect(ModelKind::Translate, &dir);
        assert!(first.is_ready());
        assert_eq!(cache.entries.len(), 1);

        // 未变更时命中缓存。
        let second = cache.inspect(ModelKind::Translate, &dir);
        assert_eq!(first, second);

        // 篡改文件长度应触发缓存失效并重新校验失败。
        fs::write(dir.join("encoder.onnx"), b"encoder-corrupted-longer").unwrap();
        let third = cache.inspect(ModelKind::Translate, &dir);
        assert!(matches!(third, ModelStatus::Corrupt(_)));

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn inspector_runs_in_background_and_closes_cleanly() {
        let root = temp_dir("worker");
        let _dir = write_translate_fixture(&root, EN_ZH, b"encoder-ok");
        let (tx, rx) = mpsc::channel();
        let mut inspector = ModelInspector::spawn_with_callback(move |result| {
            let _ = tx.send(result);
        });

        inspector.submit(ModelInspectionRequest {
            generation: 3,
            active_ocr_path: Some(root.join("missing-ocr")),
            ocr_slots: vec![root.join("missing-ocr")],
            translate_root: Some(root.clone()),
        });

        let result = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(result.generation, 3);
        assert!(matches!(
            result.active_ocr_status,
            Some(ModelStatus::Missing(_))
        ));
        assert!(
            result
                .translate_statuses
                .get(&EN_ZH)
                .is_some_and(ModelStatus::is_ready)
        );
        assert!(matches!(
            result.translate_statuses.get(&ZH_EN),
            Some(ModelStatus::Missing(_))
        ));

        inspector.close();
        let _ = fs::remove_dir_all(root);
    }
}
