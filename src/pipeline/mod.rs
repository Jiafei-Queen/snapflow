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
use crate::model::{ModelError, store as model_store};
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
    Switch(PathBuf),
    SetUseGpu(bool),
    SetThreads(usize),
    Unload(Sender<()>),
}

impl OcrWorker {
    pub fn spawn(
        model_dir: impl AsRef<Path>,
        threads: usize,
        use_gpu: bool,
        on_result: impl Fn(OcrReady) + Send + 'static,
    ) -> Result<Self, PipelineError> {
        let model_dir = model_dir.as_ref().to_path_buf();
        let threads = threads.max(1);
        let (messages, message_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("snapflow-ocr".into())
            .spawn(move || worker_loop(model_dir, threads, use_gpu, message_rx, on_result))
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

    /// 切换模型目录；下一次任务会重新打开模型。
    pub fn switch_model(&self, model_dir: impl Into<PathBuf>) -> Result<(), PipelineError> {
        self.messages
            .as_ref()
            .ok_or(PipelineError::WorkerExited)?
            .send(WorkerMessage::Switch(model_dir.into()))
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

    /// 卸载当前会话并等待完成，便于随后删除模型文件。
    pub fn unload_model(&self) -> Result<(), PipelineError> {
        let (done, wait) = mpsc::channel();
        self.messages
            .as_ref()
            .ok_or(PipelineError::WorkerExited)?
            .send(WorkerMessage::Unload(done))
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
}

fn worker_loop(
    mut model_dir: PathBuf,
    mut threads: usize,
    mut use_gpu: bool,
    message_rx: Receiver<WorkerMessage>,
    on_result: impl Fn(OcrReady),
) {
    let mut session: Option<Session> = None;
    while let Ok(message) = message_rx.recv() {
        match message {
            WorkerMessage::Job(job) => {
                let started = Instant::now();
                let result = catch_unwind(AssertUnwindSafe(|| {
                    process_job(&mut session, &model_dir, threads, use_gpu, &job)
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
                        session = None;
                        (
                            Err(PipelineError::WorkerPanicked(panic_message(payload))),
                            None,
                            OcrTimings {
                                model_load: Duration::ZERO,
                                ocr: Duration::ZERO,
                                total: started.elapsed(),
                            },
                        )
                    }
                };
                on_result(OcrReady {
                    generation: job.generation,
                    outcome,
                    details,
                    timings,
                });
            }
            WorkerMessage::Switch(path) => {
                model_dir = path;
                session = None;
            }
            WorkerMessage::SetUseGpu(next) => {
                if use_gpu != next {
                    use_gpu = next;
                    session = None;
                }
            }
            WorkerMessage::SetThreads(next_threads) => {
                let next_threads = next_threads.max(1);
                if threads != next_threads {
                    threads = next_threads;
                    session = None;
                }
            }
            WorkerMessage::Unload(done) => {
                session = None;
                let _ = done.send(());
            }
        }
    }
}

type ProcessSuccess = (
    Result<Option<OcrText>, PipelineError>,
    Option<OcrDetails>,
    Duration,
    Duration,
);
type ProcessFailure = (PipelineError, Duration, Duration);

#[allow(clippy::result_large_err)]
fn process_job(
    session: &mut Option<Session>,
    model_dir: &Path,
    threads: usize,
    force_gpu: bool,
    job: &OcrJob,
) -> Result<ProcessSuccess, ProcessFailure> {
    let mut model_load = Duration::ZERO;
    let mut ocr_time = Duration::ZERO;

    if job.cancel.load(Ordering::Relaxed) {
        return Err((PipelineError::Cancelled, model_load, ocr_time));
    }

    if session.is_none() {
        let load_started = Instant::now();
        let env = match crate::runtime::shared_environment() {
            Ok(env) => env,
            Err(error) => {
                return Err((
                    PipelineError::Runtime(error),
                    load_started.elapsed(),
                    ocr_time,
                ));
            }
        };
        let engine = match OcrEngine::open_with_options(
            &env,
            model_dir,
            OcrEngineOptions {
                threads: Some(threads),
                force_gpu,
                ..Default::default()
            },
        ) {
            Ok(engine) => engine,
            Err(error) => {
                return Err((PipelineError::Ocr(error), load_started.elapsed(), ocr_time));
            }
        };
        model_load = load_started.elapsed();
        *session = Some(Session { _env: env, engine });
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
        worker.unload_model().unwrap();
        worker.close();
        worker.close();
        assert!(matches!(
            worker.unload_model(),
            Err(PipelineError::WorkerExited)
        ));
    }
}
