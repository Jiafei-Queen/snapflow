//! 确认选区后的 OCR 流水线。
//!
//! OCR 线程独占推理会话；主线程只提交冻结帧与选区，并按请求代号接收结果。
//! 翻译模式额外返回 OCR 文本块几何与裁剪后的 RGBA 图像，供译画面板合成使用。

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::capture::{CaptureError, Frame, PixelRect, swizzle_view_bgra_to_rgba};
use crate::model::{
    IdleTracker, ModelDir, ModelError, ModelLifecycleConfig, ModelRuntimeState, RecvOutcome,
    recv_with_idle_timeout, store as model_store,
};
use crate::ocr::{OcrEngine, OcrEngineOptions, OcrError, OcrOutput, TextBlock};

pub fn default_model_dir() -> Result<PathBuf, ModelError> {
    model_store::active_dir_from_environment()
}

#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    #[error("{0}")]
    Ocr(#[from] OcrError),
    #[error("{0}")]
    View(#[from] CaptureError),
    #[error("OCR thread exited")]
    WorkerExited,
    #[error("OCR thread panicked: {0}")]
    WorkerPanicked(String),
    #[error("failed to start OCR thread: {0}")]
    Spawn(String),
    #[error("failed to initialize inference environment: {0}")]
    Runtime(String),
    #[error("cancelled")]
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OcrText {
    pub text: String,
    pub lines: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct OcrTimings {
    pub model_load: Duration,
    pub ocr: Duration,
    pub total: Duration,
}

/// 翻译模式需要的选区几何与图像数据。
#[derive(Clone, Debug)]
pub struct OcrDetails {
    /// 文本块坐标相对选区裁剪图左上角。
    pub blocks: Vec<TextBlock>,
    pub width: u32,
    pub height: u32,
    /// 紧凑 RGBA8 裁剪图。
    pub rgba: Vec<u8>,
}

#[derive(Debug)]
pub struct OcrReady {
    pub generation: u64,
    pub outcome: Result<Option<OcrText>, PipelineError>,
    pub details: Option<OcrDetails>,
    pub timings: OcrTimings,
}

pub struct OcrJob {
    pub generation: u64,
    pub frame: Arc<Frame>,
    pub rect: PixelRect,
    pub cancel: Arc<AtomicBool>,
    pub want_details: bool,
}

pub struct OcrWorker {
    messages: Option<Sender<WorkerMessage>>,
    thread: Option<thread::JoinHandle<()>>,
}

enum WorkerMessage {
    Job(OcrJob),
    Preload { silent_if_missing: bool },
    Switch(Option<PathBuf>),
    SetUseGpu(bool),
    SetThreads(usize),
    SetLifecycle(ModelLifecycleConfig),
    Unload(Option<Sender<()>>),
}

impl OcrWorker {
    pub fn spawn(
        model_dir: impl AsRef<Path>,
        threads: usize,
        use_gpu: bool,
        on_result: impl Fn(OcrReady) + Send + 'static,
    ) -> Result<Self, PipelineError> {
        Self::spawn_with_lifecycle(
            Some(model_dir.as_ref().to_path_buf()),
            threads,
            use_gpu,
            ModelLifecycleConfig::default(),
            on_result,
            |_| {},
        )
    }

    pub fn spawn_with_lifecycle(
        model_dir: Option<PathBuf>,
        threads: usize,
        use_gpu: bool,
        lifecycle: ModelLifecycleConfig,
        on_result: impl Fn(OcrReady) + Send + 'static,
        on_state: impl Fn(ModelRuntimeState) + Send + 'static,
    ) -> Result<Self, PipelineError> {
        let threads = threads.max(1);
        let (messages, message_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("snapflow-ocr".into())
            .spawn(move || {
                worker_loop(
                    model_dir, threads, use_gpu, lifecycle, message_rx, on_result, on_state,
                )
            })
            .map_err(|error| PipelineError::Spawn(error.to_string()))?;
        Ok(Self {
            messages: Some(messages),
            thread: Some(thread),
        })
    }

    pub fn submit(&self, job: OcrJob) -> Result<(), PipelineError> {
        self.messages
            .as_ref()
            .ok_or(PipelineError::WorkerExited)?
            .send(WorkerMessage::Job(job))
            .map_err(|_| PipelineError::WorkerExited)
    }

    /// 预加载当前 OCR 模型；`silent_if_missing` 为真时，模型未安装不会上报错误态。
    pub fn preload(&self, silent_if_missing: bool) -> Result<(), PipelineError> {
        self.messages
            .as_ref()
            .ok_or(PipelineError::WorkerExited)?
            .send(WorkerMessage::Preload { silent_if_missing })
            .map_err(|_| PipelineError::WorkerExited)
    }

    /// 切换模型目录；下一次任务会重新打开模型。
    pub fn switch_model(&self, model_dir: Option<PathBuf>) -> Result<(), PipelineError> {
        self.messages
            .as_ref()
            .ok_or(PipelineError::WorkerExited)?
            .send(WorkerMessage::Switch(model_dir))
            .map_err(|_| PipelineError::WorkerExited)
    }

    /// 切换 OCR 推理设备；若有变化则释放当前会话，下一次任务按新配置重新打开模型。
    pub fn set_use_gpu(&self, use_gpu: bool) -> Result<(), PipelineError> {
        self.messages
            .as_ref()
            .ok_or(PipelineError::WorkerExited)?
            .send(WorkerMessage::SetUseGpu(use_gpu))
            .map_err(|_| PipelineError::WorkerExited)
    }

    /// 更新推理线程数；变化时卸载当前会话，下一次任务按新线程数重新打开。
    pub fn set_threads(&self, threads: usize) -> Result<(), PipelineError> {
        self.messages
            .as_ref()
            .ok_or(PipelineError::WorkerExited)?
            .send(WorkerMessage::SetThreads(threads.max(1)))
            .map_err(|_| PipelineError::WorkerExited)
    }

    /// 更新模型驻留与释放策略，必要时立即释放已空闲超期或要求用完即释的会话。
    pub fn set_lifecycle(&self, lifecycle: ModelLifecycleConfig) -> Result<(), PipelineError> {
        self.messages
            .as_ref()
            .ok_or(PipelineError::WorkerExited)?
            .send(WorkerMessage::SetLifecycle(lifecycle))
            .map_err(|_| PipelineError::WorkerExited)
    }

    /// 异步请求卸载当前会话，不阻塞调用线程（用于 UI 手动释放）。
    pub fn request_unload(&self) -> Result<(), PipelineError> {
        self.messages
            .as_ref()
            .ok_or(PipelineError::WorkerExited)?
            .send(WorkerMessage::Unload(None))
            .map_err(|_| PipelineError::WorkerExited)
    }

    /// 卸载当前会话并等待完成，便于随后删除模型文件。
    pub fn unload_model(&self) -> Result<(), PipelineError> {
        let (done, wait) = mpsc::channel();
        self.messages
            .as_ref()
            .ok_or(PipelineError::WorkerExited)?
            .send(WorkerMessage::Unload(Some(done)))
            .map_err(|_| PipelineError::WorkerExited)?;
        wait.recv().map_err(|_| PipelineError::WorkerExited)
    }

    /// 关闭通道并等待 OCR 线程完全退出，确保 GPU/ORT 会话在进程退出析构前释放。
    pub fn close(&mut self) {
        self.messages.take();
        if let Some(thread) = self.thread.take()
            && thread.thread().id() != thread::current().id()
        {
            let _ = thread.join();
        }
    }
}

impl Drop for OcrWorker {
    fn drop(&mut self) {
        self.close();
    }
}

/// 按 OCR 阅读顺序拼装文本；忽略空白块，全部为空时返回 `None`。
pub fn assemble_text(output: &OcrOutput) -> Option<OcrText> {
    let lines: Vec<&str> = output
        .blocks
        .iter()
        .map(|block| block.text.trim())
        .filter(|text| !text.is_empty())
        .collect();
    if lines.is_empty() {
        return None;
    }
    Some(OcrText {
        lines: lines.len(),
        text: lines.join("\n"),
    })
}

struct Session {
    _env: ort::environment::Environment,
    engine: OcrEngine,
    label: String,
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

fn worker_loop(
    mut model_dir: Option<PathBuf>,
    mut threads: usize,
    mut use_gpu: bool,
    lifecycle: ModelLifecycleConfig,
    message_rx: Receiver<WorkerMessage>,
    on_result: impl Fn(OcrReady),
    on_state: impl Fn(ModelRuntimeState),
) {
    let mut session: Option<Session> = None;
    let mut tracker = IdleTracker::new(lifecycle);
    let mut reporter = StateReporter::new(on_state);
    let diag = std::env::var_os("SNAPFLOW_DIAG").is_some();

    loop {
        let timeout = tracker.wait_timeout(session.is_some(), Instant::now());
        match recv_with_idle_timeout(&message_rx, timeout) {
            RecvOutcome::Disconnected => break,
            RecvOutcome::IdleTimeout => {
                if session.take().is_some() {
                    tracker.on_unloaded();
                    reporter.set(ModelRuntimeState::Unloaded);
                    if diag {
                        eprintln!("[diag] OCR model unloaded after idle timeout");
                    }
                }
            }
            RecvOutcome::Message(WorkerMessage::Job(job)) => {
                let started = Instant::now();
                let result = catch_unwind(AssertUnwindSafe(|| {
                    process_job(
                        &mut session,
                        model_dir.as_deref(),
                        threads,
                        use_gpu,
                        &job,
                        &mut reporter,
                    )
                }));
                let (outcome, details, timings) = match result {
                    Ok(Ok((outcome, details, model_load, ocr))) => (
                        outcome,
                        details,
                        OcrTimings {
                            model_load,
                            ocr,
                            total: started.elapsed(),
                        },
                    ),
                    Ok(Err((error, model_load, ocr))) => (
                        Err(error),
                        None,
                        OcrTimings {
                            model_load,
                            ocr,
                            total: started.elapsed(),
                        },
                    ),
                    Err(payload) => {
                        let message = panic_message(payload);
                        session = None;
                        tracker.on_unloaded();
                        reporter.set(ModelRuntimeState::Failed {
                            message: message.clone(),
                        });
                        (
                            Err(PipelineError::WorkerPanicked(message)),
                            None,
                            OcrTimings {
                                model_load: Duration::ZERO,
                                ocr: Duration::ZERO,
                                total: started.elapsed(),
                            },
                        )
                    }
                };
                if tracker.after_job(session.is_some(), Instant::now()) {
                    session = None;
                    reporter.set(ModelRuntimeState::Unloaded);
                    if diag {
                        eprintln!("[diag] OCR model unloaded immediately after use");
                    }
                }
                on_result(OcrReady {
                    generation: job.generation,
                    outcome,
                    details,
                    timings,
                });
            }
            RecvOutcome::Message(WorkerMessage::Preload { silent_if_missing }) => {
                if session.is_some() {
                    tracker.on_loaded(Instant::now());
                    continue;
                }
                reporter.set(ModelRuntimeState::Loading);
                let started = Instant::now();
                match catch_unwind(AssertUnwindSafe(|| {
                    open_session(model_dir.as_deref(), threads, use_gpu)
                })) {
                    Ok(Ok(loaded)) => {
                        let label = loaded.label.clone();
                        session = Some(loaded);
                        tracker.on_loaded(Instant::now());
                        reporter.set(ModelRuntimeState::Loaded { label });
                        if diag {
                            eprintln!(
                                "[diag] OCR model preloaded in {:.0}ms",
                                started.elapsed().as_secs_f64() * 1000.0
                            );
                        }
                    }
                    Ok(Err(error)) => {
                        tracker.on_unloaded();
                        if silent_if_missing && is_missing_ocr_error(&error) {
                            reporter.set(ModelRuntimeState::Unloaded);
                        } else {
                            reporter.set(ModelRuntimeState::Failed {
                                message: error.to_string(),
                            });
                        }
                    }
                    Err(payload) => {
                        tracker.on_unloaded();
                        reporter.set(ModelRuntimeState::Failed {
                            message: panic_message(payload),
                        });
                    }
                }
            }
            RecvOutcome::Message(WorkerMessage::Switch(path)) => {
                model_dir = path;
                session = None;
                tracker.on_unloaded();
                reporter.set(ModelRuntimeState::Unloaded);
            }
            RecvOutcome::Message(WorkerMessage::SetUseGpu(next)) => {
                if use_gpu != next {
                    use_gpu = next;
                    session = None;
                    tracker.on_unloaded();
                    reporter.set(ModelRuntimeState::Unloaded);
                }
            }
            RecvOutcome::Message(WorkerMessage::SetThreads(next_threads)) => {
                let next_threads = next_threads.max(1);
                if threads != next_threads {
                    threads = next_threads;
                    session = None;
                    tracker.on_unloaded();
                    reporter.set(ModelRuntimeState::Unloaded);
                }
            }
            RecvOutcome::Message(WorkerMessage::SetLifecycle(next)) => {
                if tracker.update_policy(next, session.is_some(), Instant::now()) {
                    session = None;
                    reporter.set(ModelRuntimeState::Unloaded);
                }
            }
            RecvOutcome::Message(WorkerMessage::Unload(done)) => {
                session = None;
                tracker.on_unloaded();
                reporter.set(ModelRuntimeState::Unloaded);
                if let Some(done) = done {
                    let _ = done.send(());
                }
            }
        }
    }
}

fn open_session(
    model_dir: Option<&Path>,
    threads: usize,
    force_gpu: bool,
) -> Result<Session, PipelineError> {
    let model_dir = model_dir.ok_or_else(|| {
        PipelineError::Ocr(OcrError::Model(ModelError::NotInstalled(
            "OCR 模型目录不可用（配置目录缺失）".into(),
        )))
    })?;
    let env = crate::runtime::shared_environment().map_err(PipelineError::Runtime)?;
    let label = model_label(model_dir);
    let engine = OcrEngine::open_with_options(
        &env,
        model_dir,
        OcrEngineOptions {
            threads: Some(threads),
            force_gpu,
            ..Default::default()
        },
    )?;
    Ok(Session {
        _env: env,
        engine,
        label,
    })
}

fn model_label(model_dir: &Path) -> String {
    if let Ok(model) = ModelDir::open(model_dir) {
        return model.manifest().name.clone();
    }
    model_dir
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("OCR")
        .to_string()
}

fn is_missing_ocr_error(error: &PipelineError) -> bool {
    matches!(
        error,
        PipelineError::Ocr(OcrError::Model(ModelError::Io(io)))
            if io.kind() == std::io::ErrorKind::NotFound
    ) || matches!(
        error,
        PipelineError::Ocr(OcrError::Model(
            ModelError::MissingFile(_) | ModelError::NotInstalled(_)
        ))
    )
}

type ProcessSuccess = (
    Result<Option<OcrText>, PipelineError>,
    Option<OcrDetails>,
    Duration,
    Duration,
);
type ProcessFailure = (PipelineError, Duration, Duration);

#[allow(clippy::result_large_err)]
fn process_job<F: Fn(ModelRuntimeState)>(
    session: &mut Option<Session>,
    model_dir: Option<&Path>,
    threads: usize,
    force_gpu: bool,
    job: &OcrJob,
    reporter: &mut StateReporter<F>,
) -> Result<ProcessSuccess, ProcessFailure> {
    let mut model_load = Duration::ZERO;
    let mut ocr_time = Duration::ZERO;

    if job.cancel.load(Ordering::Relaxed) {
        return Err((PipelineError::Cancelled, model_load, ocr_time));
    }

    if session.is_none() {
        reporter.set(ModelRuntimeState::Loading);
        let load_started = Instant::now();
        match open_session(model_dir, threads, force_gpu) {
            Ok(loaded) => {
                let label = loaded.label.clone();
                model_load = load_started.elapsed();
                *session = Some(loaded);
                reporter.set(ModelRuntimeState::Loaded { label });
            }
            Err(error) => {
                reporter.set(ModelRuntimeState::Failed {
                    message: error.to_string(),
                });
                return Err((error, load_started.elapsed(), ocr_time));
            }
        }
    }

    let session = session.as_mut().expect("session was just initialized");
    let started = Instant::now();
    let outcome = match job.frame.view(job.rect) {
        Ok(view) => match session.engine.run(view, &job.cancel) {
            Ok(output) => {
                let text = assemble_text(&output);
                let details = if job.want_details && text.is_some() {
                    match build_details(&view, &output, &job.rect) {
                        Ok(details) => Some(details),
                        Err(error) => {
                            ocr_time = started.elapsed();
                            return Err((error, model_load, ocr_time));
                        }
                    }
                } else {
                    None
                };
                Ok((text, details))
            }
            Err(OcrError::Cancelled) => Err(PipelineError::Cancelled),
            Err(error) => Err(PipelineError::Ocr(error)),
        },
        Err(error) => Err(PipelineError::View(error)),
    };
    ocr_time = started.elapsed();
    match outcome {
        Ok((text, details)) => Ok((Ok(text), details, model_load, ocr_time)),
        Err(error) => Ok((Err(error), None, model_load, ocr_time)),
    }
}

fn build_details(
    view: &crate::image::ImageRef<'_>,
    output: &OcrOutput,
    rect: &PixelRect,
) -> Result<OcrDetails, PipelineError> {
    let mut rgba = vec![0u8; rect.width as usize * rect.height as usize * 4];
    swizzle_view_bgra_to_rgba(*view, &mut rgba)?;
    Ok(OcrDetails {
        blocks: output.blocks.clone(),
        width: rect.width,
        height: rect.height,
        rgba,
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::{Point, TextBlock};

    fn output(blocks: &[&str]) -> OcrOutput {
        OcrOutput {
            blocks: blocks
                .iter()
                .map(|text| TextBlock {
                    quad: [Point::default(); 4],
                    text: (*text).to_string(),
                    score: 1.0,
                })
                .collect(),
            width: 100,
            height: 50,
            stats: Default::default(),
        }
    }

    #[test]
    fn joins_trimmed_blocks_in_order() {
        let text = assemble_text(&output(&["  第一行 ", "", "Second line", "  \t "])).unwrap();
        assert_eq!(text.lines, 2);
        assert_eq!(text.text, "第一行\nSecond line");
    }

    #[test]
    fn empty_output_has_no_text() {
        assert!(assemble_text(&output(&[])).is_none());
        assert!(assemble_text(&output(&["", "   "])).is_none());
    }

    #[test]
    fn close_joins_worker_and_rejects_further_messages() {
        let mut worker = OcrWorker::spawn("models", 2, false, |_| {}).unwrap();
        worker.set_threads(4).unwrap();
        worker
            .set_lifecycle(ModelLifecycleConfig::default())
            .unwrap();
        worker.unload_model().unwrap();
        worker.close();
        worker.close();
        assert!(matches!(
            worker.unload_model(),
            Err(PipelineError::WorkerExited)
        ));
    }

    #[test]
    fn preload_missing_model_respects_silent_flag() {
        let (state_tx, state_rx) = mpsc::channel();
        let mut worker = OcrWorker::spawn_with_lifecycle(
            Some(PathBuf::from("/nonexistent-snapflow-ocr-model-dir")),
            1,
            false,
            ModelLifecycleConfig::default(),
            |_| {},
            move |state| {
                let _ = state_tx.send(state);
            },
        )
        .unwrap();

        worker.preload(true).unwrap();
        assert_eq!(
            state_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            ModelRuntimeState::Loading
        );
        assert_eq!(
            state_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            ModelRuntimeState::Unloaded
        );

        worker.preload(false).unwrap();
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
