//! 翻译工作线程：独占本地翻译模型，完成段落翻译与场景合成后回传主线程。

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::model::{
    IdleTracker, ModelLifecycleConfig, ModelRuntimeState, RecvOutcome, recv_with_idle_timeout,
};

use super::catalog::TranslatePair;
use super::scene::{PreparedTranslation, RgbaImage, prepare_scene};
use super::segment::{OcrBlock, group_blocks};
use super::{Language, LocalTranslator, TranslateError, route};

#[derive(Clone, Debug)]
pub struct CropRgba {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

pub struct TranslateJob {
    pub generation: u64,
    pub blocks: Vec<OcrBlock>,
    pub crop: CropRgba,
    pub display_scale: f32,
    /// 目标语言，每次请求由主线程按当前配置传入。
    pub target: Language,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TranslateTimings {
    pub model_load: Duration,
    pub translate: Duration,
    pub layout: Duration,
    pub total: Duration,
}

#[derive(Debug)]
pub struct TranslateReady {
    pub generation: u64,
    pub outcome: Result<Option<PreparedTranslation>, TranslateError>,
    pub timings: TranslateTimings,
}

pub struct TranslateWorker {
    messages: Option<Sender<WorkerMessage>>,
    thread: Option<thread::JoinHandle<()>>,
}

enum WorkerMessage {
    Job(TranslateJob),
    Preload {
        pair: TranslatePair,
        silent_if_missing: bool,
    },
    SetThreads(usize),
    SetLifecycle(ModelLifecycleConfig),
    Unload(Option<Sender<()>>),
}

impl TranslateWorker {
    pub fn spawn(
        models_root: impl AsRef<Path>,
        threads: usize,
        on_result: impl Fn(TranslateReady) + Send + 'static,
    ) -> Result<Self, TranslateError> {
        Self::spawn_with_lifecycle(
            Some(models_root.as_ref().to_path_buf()),
            threads,
            ModelLifecycleConfig::default(),
            on_result,
            |_| {},
        )
    }

    pub fn spawn_with_lifecycle(
        models_root: Option<PathBuf>,
        threads: usize,
        lifecycle: ModelLifecycleConfig,
        on_result: impl Fn(TranslateReady) + Send + 'static,
        on_state: impl Fn(ModelRuntimeState) + Send + 'static,
    ) -> Result<Self, TranslateError> {
        let threads = threads.max(1);
        let (messages, receiver) = mpsc::channel::<WorkerMessage>();
        let thread = thread::Builder::new()
            .name("snapflow-translate".into())
            .spawn(move || {
                worker_loop(
                    models_root,
                    threads,
                    lifecycle,
                    receiver,
                    on_result,
                    on_state,
                )
            })
            .map_err(|error| TranslateError::Runtime(error.to_string()))?;
        Ok(Self {
            messages: Some(messages),
            thread: Some(thread),
        })
    }

    pub fn submit(&self, job: TranslateJob) -> Result<(), TranslateError> {
        self.messages
            .as_ref()
            .ok_or_else(|| TranslateError::Runtime("translation thread exited".into()))?
            .send(WorkerMessage::Job(job))
            .map_err(|_| TranslateError::Runtime("translation thread exited".into()))
    }

    /// 预加载指定语言对的翻译模型；`silent_if_missing` 为真时，未安装模型不会上报错误态。
    pub fn preload(
        &self,
        pair: TranslatePair,
        silent_if_missing: bool,
    ) -> Result<(), TranslateError> {
        self.messages
            .as_ref()
            .ok_or_else(|| TranslateError::Runtime("translation thread exited".into()))?
            .send(WorkerMessage::Preload {
                pair,
                silent_if_missing,
            })
            .map_err(|_| TranslateError::Runtime("translation thread exited".into()))
    }

    /// 更新推理线程数；变化时卸载当前会话，下一次任务按新线程数重新打开。
    pub fn set_threads(&self, threads: usize) -> Result<(), TranslateError> {
        self.messages
            .as_ref()
            .ok_or_else(|| TranslateError::Runtime("translation thread exited".into()))?
            .send(WorkerMessage::SetThreads(threads.max(1)))
            .map_err(|_| TranslateError::Runtime("translation thread exited".into()))
    }

    /// 更新模型驻留与释放策略，必要时立即释放已空闲超期或要求用完即释的会话。
    pub fn set_lifecycle(&self, lifecycle: ModelLifecycleConfig) -> Result<(), TranslateError> {
        self.messages
            .as_ref()
            .ok_or_else(|| TranslateError::Runtime("translation thread exited".into()))?
            .send(WorkerMessage::SetLifecycle(lifecycle))
            .map_err(|_| TranslateError::Runtime("translation thread exited".into()))
    }

    /// 异步请求卸载当前翻译会话，不阻塞调用线程（用于 UI 手动释放）。
    pub fn request_unload(&self) -> Result<(), TranslateError> {
        self.messages
            .as_ref()
            .ok_or_else(|| TranslateError::Runtime("translation thread exited".into()))?
            .send(WorkerMessage::Unload(None))
            .map_err(|_| TranslateError::Runtime("translation thread exited".into()))
    }

    /// 卸载当前已加载的翻译会话并等待完成，便于删除或替换模型文件。
    pub fn unload_model(&self) -> Result<(), TranslateError> {
        let (done, wait) = mpsc::channel();
        self.messages
            .as_ref()
            .ok_or_else(|| TranslateError::Runtime("translation thread exited".into()))?
            .send(WorkerMessage::Unload(Some(done)))
            .map_err(|_| TranslateError::Runtime("translation thread exited".into()))?;
        wait.recv()
            .map_err(|_| TranslateError::Runtime("translation thread exited".into()))
    }

    /// 关闭通道并等待翻译线程完全退出，确保 ORT 会话在进程退出析构前释放。
    pub fn close(&mut self) {
        self.messages.take();
        if let Some(thread) = self.thread.take()
            && thread.thread().id() != thread::current().id()
        {
            let _ = thread.join();
        }
    }
}

impl Drop for TranslateWorker {
    fn drop(&mut self) {
        self.close();
    }
}

struct StateReporter<F> {
    current: ModelRuntimeState,
    notify: F,
}

impl<F: Fn(ModelRuntimeState)> StateReporter<F> {
    fn new(notify: F) -> Self {
        Self {
            current: ModelRuntimeState::Unloaded,
            notify,
        }
    }

    fn set(&mut self, next: ModelRuntimeState) {
        if self.current != next {
            self.current = next.clone();
            (self.notify)(next);
        }
    }
}

fn is_loaded(translator: &Option<LocalTranslator>) -> bool {
    translator
        .as_ref()
        .and_then(LocalTranslator::loaded_pair)
        .is_some()
}

fn worker_loop(
    models_root: Option<PathBuf>,
    mut threads: usize,
    lifecycle: ModelLifecycleConfig,
    receiver: Receiver<WorkerMessage>,
    on_result: impl Fn(TranslateReady),
    on_state: impl Fn(ModelRuntimeState),
) {
    let mut translator: Option<LocalTranslator> = None;
    let mut tracker = IdleTracker::new(lifecycle);
    let mut reporter = StateReporter::new(on_state);
    let diag = std::env::var_os("SNAPFLOW_DIAG").is_some();

    loop {
        let timeout = tracker.wait_timeout(is_loaded(&translator), Instant::now());
        match recv_with_idle_timeout(&receiver, timeout) {
            RecvOutcome::Disconnected => break,
            RecvOutcome::IdleTimeout => {
                if is_loaded(&translator) {
                    translator = None;
                    tracker.on_unloaded();
                    reporter.set(ModelRuntimeState::Unloaded);
                    if diag {
                        eprintln!("[diag] translation model unloaded after idle timeout");
                    }
                }
            }
            RecvOutcome::Message(WorkerMessage::Job(job)) => {
                let started = Instant::now();
                let mut timings = TranslateTimings::default();
                let outcome = match catch_unwind(AssertUnwindSafe(|| {
                    process_job(
                        models_root.as_deref(),
                        threads,
                        &mut translator,
                        &job,
                        &mut timings,
                        &mut reporter,
                    )
                })) {
                    Ok(outcome) => outcome,
                    Err(payload) => {
                        let message =
                            format!("translation worker panicked: {}", panic_message(payload));
                        translator = None;
                        tracker.on_unloaded();
                        reporter.set(ModelRuntimeState::Failed {
                            message: message.clone(),
                        });
                        Err(TranslateError::Runtime(message))
                    }
                };
                if tracker.after_job(is_loaded(&translator), Instant::now()) {
                    translator = None;
                    reporter.set(ModelRuntimeState::Unloaded);
                    if diag {
                        eprintln!("[diag] translation model unloaded immediately after use");
                    }
                }
                timings.total = started.elapsed();
                on_result(TranslateReady {
                    generation: job.generation,
                    outcome,
                    timings,
                });
            }
            RecvOutcome::Message(WorkerMessage::Preload {
                pair,
                silent_if_missing,
            }) => {
                if translator.as_ref().and_then(LocalTranslator::loaded_pair) == Some(pair) {
                    tracker.on_loaded(Instant::now());
                    continue;
                }
                reporter.set(ModelRuntimeState::Loading);
                let started = Instant::now();
                match catch_unwind(AssertUnwindSafe(|| {
                    let root = models_root.as_deref().ok_or_else(|| {
                        TranslateError::Model(crate::model::ModelError::NotInstalled(
                            "翻译模型目录不可用（配置目录缺失）".into(),
                        ))
                    })?;
                    let instance = match &mut translator {
                        Some(instance) => instance,
                        None => {
                            let env = crate::runtime::shared_environment()
                                .map_err(TranslateError::Runtime)?;
                            translator.insert(LocalTranslator::new(env, root, threads))
                        }
                    };
                    instance.preload(pair)
                })) {
                    Ok(Ok(_)) => {
                        tracker.on_loaded(Instant::now());
                        reporter.set(ModelRuntimeState::Loaded {
                            label: pair.code().to_string(),
                        });
                        if diag {
                            eprintln!(
                                "[diag] translation model {} preloaded in {:.0}ms",
                                pair.code(),
                                started.elapsed().as_secs_f64() * 1000.0
                            );
                        }
                    }
                    Ok(Err(error)) => {
                        if !is_loaded(&translator) {
                            translator = None;
                            tracker.on_unloaded();
                        }
                        if silent_if_missing
                            && matches!(
                                error,
                                TranslateError::NotInstalled(_, _)
                                    | TranslateError::Model(
                                        crate::model::ModelError::NotInstalled(_)
                                    )
                            )
                        {
                            reporter.set(ModelRuntimeState::Unloaded);
                        } else {
                            reporter.set(ModelRuntimeState::Failed {
                                message: error.to_string(),
                            });
                        }
                    }
                    Err(payload) => {
                        translator = None;
                        tracker.on_unloaded();
                        reporter.set(ModelRuntimeState::Failed {
                            message: panic_message(payload),
                        });
                    }
                }
            }
            RecvOutcome::Message(WorkerMessage::SetThreads(next_threads)) => {
                let next_threads = next_threads.max(1);
                if threads != next_threads {
                    threads = next_threads;
                    translator = None;
                    tracker.on_unloaded();
                    reporter.set(ModelRuntimeState::Unloaded);
                }
            }
            RecvOutcome::Message(WorkerMessage::SetLifecycle(next)) => {
                if tracker.update_policy(next, is_loaded(&translator), Instant::now()) {
                    translator = None;
                    reporter.set(ModelRuntimeState::Unloaded);
                }
            }
            RecvOutcome::Message(WorkerMessage::Unload(done)) => {
                translator = None;
                tracker.on_unloaded();
                reporter.set(ModelRuntimeState::Unloaded);
                if let Some(done) = done {
                    let _ = done.send(());
                }
            }
        }
    }
}

fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic".into()
    }
}

fn process_job<F: Fn(ModelRuntimeState)>(
    models_root: Option<&Path>,
    threads: usize,
    translator: &mut Option<LocalTranslator>,
    job: &TranslateJob,
    timings: &mut TranslateTimings,
    reporter: &mut StateReporter<F>,
) -> Result<Option<PreparedTranslation>, TranslateError> {
    if job.cancel.load(Ordering::Relaxed) {
        return Err(TranslateError::Cancelled);
    }
    if job.blocks.is_empty() {
        return Ok(None);
    }
    // 纯符号/装饰块（项目符号、图标字符等）不参与翻译，保留原始像素。
    let blocks: Vec<OcrBlock> = job
        .blocks
        .iter()
        .filter(|block| block.text.chars().any(char::is_alphanumeric))
        .cloned()
        .collect();
    let segments = group_blocks(&blocks);
    if segments.is_empty() {
        return Ok(None);
    }
    let all_source: String = segments
        .iter()
        .map(|segment| segment.source.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let pair = route(&all_source, job.target);

    let mut translated = vec![String::new(); segments.len()];
    let mut pending_indices = Vec::new();
    let mut pending_texts = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        // 已经属于目标语言的片段（例如英→中时的纯英文路径或版本号）原样保留。
        if !needs_translation(&segment.source, pair.target) {
            translated[index] = segment.source.clone();
            continue;
        }
        pending_indices.push(index);
        pending_texts.push(segment.source.as_str());
    }
    if !pending_texts.is_empty() {
        let needs_load = translator.as_ref().and_then(LocalTranslator::loaded_pair) != Some(pair);
        if needs_load {
            reporter.set(ModelRuntimeState::Loading);
        }
        let instance = match translator {
            Some(instance) => instance,
            None => {
                let root = match models_root {
                    Some(root) => root,
                    None => {
                        let error = TranslateError::Model(crate::model::ModelError::NotInstalled(
                            "翻译模型目录不可用（配置目录缺失）".into(),
                        ));
                        reporter.set(ModelRuntimeState::Failed {
                            message: error.to_string(),
                        });
                        return Err(error);
                    }
                };
                let env = match crate::runtime::shared_environment() {
                    Ok(env) => env,
                    Err(error) => {
                        let error = TranslateError::Runtime(error);
                        reporter.set(ModelRuntimeState::Failed {
                            message: error.to_string(),
                        });
                        return Err(error);
                    }
                };
                translator.insert(LocalTranslator::new(env, root, threads))
            }
        };
        if needs_load {
            match instance.preload(pair) {
                Ok(load_duration) => {
                    timings.model_load = load_duration;
                    reporter.set(ModelRuntimeState::Loaded {
                        label: pair.code().to_string(),
                    });
                }
                Err(error) => {
                    reporter.set(ModelRuntimeState::Failed {
                        message: error.to_string(),
                    });
                    return Err(error);
                }
            }
        }
        let translate_started = Instant::now();
        let batch_outputs =
            instance.translate_batch(&pending_texts, pair.source, pair.target, &job.cancel)?;
        for (index, text) in pending_indices.into_iter().zip(batch_outputs) {
            translated[index] = text;
        }
        timings.translate = translate_started.elapsed();
    }

    let layout_started = Instant::now();
    let mut segments = segments;
    for (segment, translation) in segments.iter_mut().zip(translated) {
        segment.translation = Some(translation);
    }
    let image = RgbaImage {
        width: job.crop.width,
        height: job.crop.height,
        data: job.crop.data.clone(),
    };
    let prepared = prepare_scene(&image, &blocks, &segments, job.display_scale);
    timings.layout = layout_started.elapsed();
    Ok(Some(prepared))
}

/// 片段是否包含需要翻译成目标语言的文字。目标为中文时看是否存在 CJK；
/// 目标为英文时看是否存在非 ASCII 字母（纯路径、数字、版本号不需要翻译）。
fn needs_translation(text: &str, target: Language) -> bool {
    match target {
        Language::En => !text.is_ascii(),
        Language::Zh => text.chars().any(|ch| ch.is_ascii_alphabetic()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::segment::RectF;

    #[test]
    fn empty_blocks_produce_no_scene() {
        let job = TranslateJob {
            generation: 1,
            blocks: vec![],
            crop: CropRgba {
                width: 2,
                height: 2,
                data: vec![0; 16],
            },
            display_scale: 2.0,
            target: Language::Zh,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let mut translator = None;
        let mut timings = TranslateTimings::default();
        let mut reporter = StateReporter::new(|_| {});
        let result = process_job(
            Some(Path::new("models")),
            1,
            &mut translator,
            &job,
            &mut timings,
            &mut reporter,
        )
        .unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn cancelled_job_returns_cancelled() {
        let job = TranslateJob {
            generation: 1,
            blocks: vec![OcrBlock {
                rect: RectF::new(0.0, 0.0, 10.0, 10.0),
                text: "Hello".into(),
            }],
            crop: CropRgba {
                width: 2,
                height: 2,
                data: vec![0; 16],
            },
            display_scale: 2.0,
            target: Language::Zh,
            cancel: Arc::new(AtomicBool::new(true)),
        };
        let mut translator = None;
        let mut timings = TranslateTimings::default();
        let mut reporter = StateReporter::new(|_| {});
        let result = process_job(
            Some(Path::new("models")),
            1,
            &mut translator,
            &job,
            &mut timings,
            &mut reporter,
        );
        assert!(matches!(result, Err(TranslateError::Cancelled)));
    }

    #[test]
    fn missing_models_root_reports_model_not_installed_without_cli_install_hint() {
        let job = TranslateJob {
            generation: 1,
            blocks: vec![OcrBlock {
                rect: RectF::new(0.0, 0.0, 10.0, 10.0),
                text: "Hello".into(),
            }],
            crop: CropRgba {
                width: 2,
                height: 2,
                data: vec![0; 16],
            },
            display_scale: 2.0,
            target: Language::Zh,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let mut translator = None;
        let mut timings = TranslateTimings::default();
        let mut reporter = StateReporter::new(|_| {});
        let error = process_job(None, 1, &mut translator, &job, &mut timings, &mut reporter)
            .expect_err("missing models_root must return error");
        assert!(matches!(
            error,
            TranslateError::Model(crate::model::ModelError::NotInstalled(_))
        ));
        assert!(!error.to_string().contains("snapflow models install"));
    }

    #[test]
    fn preload_with_missing_models_root_respects_silent_if_missing() {
        let (state_tx, state_rx) = mpsc::channel();
        let mut worker = TranslateWorker::spawn_with_lifecycle(
            None,
            1,
            ModelLifecycleConfig::default(),
            |_| {},
            move |state| {
                let _ = state_tx.send(state);
            },
        )
        .unwrap();

        let pair = TranslatePair::new(Language::En, Language::Zh);
        worker.preload(pair, true).unwrap();
        let mut states = Vec::new();
        while let Ok(state) = state_rx.recv_timeout(Duration::from_secs(2)) {
            let done = matches!(state, ModelRuntimeState::Unloaded);
            states.push(state);
            if done {
                break;
            }
        }
        assert_eq!(states.last(), Some(&ModelRuntimeState::Unloaded));

        worker.preload(pair, false).unwrap();
        let mut failed_state = None;
        while let Ok(state) = state_rx.recv_timeout(Duration::from_secs(2)) {
            if matches!(state, ModelRuntimeState::Failed { .. }) {
                failed_state = Some(state);
                break;
            }
        }
        assert!(matches!(failed_state, Some(ModelRuntimeState::Failed { .. })));
        worker.close();
    }

    #[test]
    fn unload_model_completes_and_keeps_worker_alive() {
        let (tx, rx) = mpsc::channel();
        let worker = TranslateWorker::spawn("models", 1, move |ready| {
            let _ = tx.send(ready);
        })
        .unwrap();

        worker.set_threads(4).unwrap();
        worker.unload_model().unwrap();

        worker
            .submit(TranslateJob {
                generation: 7,
                blocks: vec![],
                crop: CropRgba {
                    width: 2,
                    height: 2,
                    data: vec![0; 16],
                },
                display_scale: 1.0,
                target: Language::Zh,
                cancel: Arc::new(AtomicBool::new(false)),
            })
            .unwrap();
        let ready = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(ready.generation, 7);
        assert!(ready.outcome.unwrap().is_none());
    }

    #[test]
    fn close_joins_worker_and_rejects_further_messages() {
        let mut worker = TranslateWorker::spawn("models", 1, |_| {}).unwrap();
        worker
            .set_lifecycle(ModelLifecycleConfig::default())
            .unwrap();
        worker.close();
        worker.close();
        assert!(worker.unload_model().is_err());
    }

    #[test]
    fn preload_missing_model_respects_silent_flag() {
        let (state_tx, state_rx) = mpsc::channel();
        let mut worker = TranslateWorker::spawn_with_lifecycle(
            Some(PathBuf::from("/nonexistent-snapflow-translate-models")),
            1,
            ModelLifecycleConfig::default(),
            |_| {},
            move |state| {
                let _ = state_tx.send(state);
            },
        )
        .unwrap();
        let pair = TranslatePair::new(Language::En, Language::Zh);

        worker.preload(pair, true).unwrap();
        assert_eq!(
            state_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            ModelRuntimeState::Loading
        );
        assert_eq!(
            state_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            ModelRuntimeState::Unloaded
        );

        worker.preload(pair, false).unwrap();
        assert_eq!(
            state_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            ModelRuntimeState::Loading
        );
        assert!(matches!(
            state_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            ModelRuntimeState::Failed { .. }
        ));

        worker.unload_model().unwrap();
        assert_eq!(
            state_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            ModelRuntimeState::Unloaded
        );
        worker.close();
    }
}
