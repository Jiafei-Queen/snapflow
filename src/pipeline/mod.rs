//! 确认选区后的 OCR 流水线。
//!
//! OCR 线程独占推理会话；主线程只提交冻结帧与选区，并按请求代号接收结果。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::capture::{CaptureError, Frame, PixelRect};
use crate::model::{ModelError, store as model_store};
use crate::ocr::{OcrEngine, OcrEngineOptions, OcrError, OcrOutput};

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

#[derive(Debug)]
pub struct OcrReady {
    pub generation: u64,
    pub outcome: Result<Option<OcrText>, PipelineError>,
    pub timings: OcrTimings,
}

pub struct OcrJob {
    pub generation: u64,
    pub frame: Arc<Frame>,
    pub rect: PixelRect,
    pub cancel: Arc<AtomicBool>,
}

pub struct OcrWorker {
    messages: Sender<WorkerMessage>,
}

enum WorkerMessage {
    Job(OcrJob),
    Switch(PathBuf),
    Unload(Sender<()>),
}

impl OcrWorker {
    pub fn spawn(
        model_dir: impl AsRef<Path>,
        force_gpu: bool,
        on_result: impl Fn(OcrReady) + Send + 'static,
    ) -> Result<Self, PipelineError> {
        let model_dir = model_dir.as_ref().to_path_buf();
        let (messages, message_rx) = mpsc::channel();
        thread::Builder::new()
            .name("snapflow-ocr".into())
            .spawn(move || worker_loop(model_dir, force_gpu, message_rx, on_result))
            .map_err(|error| PipelineError::Spawn(error.to_string()))?;
        Ok(Self { messages })
    }

    pub fn submit(&self, job: OcrJob) -> Result<(), PipelineError> {
        self.messages
            .send(WorkerMessage::Job(job))
            .map_err(|_| PipelineError::WorkerExited)
    }

    /// 切换模型目录；下一次任务会重新打开模型。
    pub fn switch_model(&self, model_dir: impl Into<PathBuf>) -> Result<(), PipelineError> {
        self.messages
            .send(WorkerMessage::Switch(model_dir.into()))
            .map_err(|_| PipelineError::WorkerExited)
    }

    /// 卸载当前会话并等待完成，便于随后删除模型文件。
    pub fn unload_model(&self) -> Result<(), PipelineError> {
        let (done, wait) = mpsc::channel();
        self.messages
            .send(WorkerMessage::Unload(done))
            .map_err(|_| PipelineError::WorkerExited)?;
        wait.recv().map_err(|_| PipelineError::WorkerExited)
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
    force_gpu: bool,
    message_rx: Receiver<WorkerMessage>,
    on_result: impl Fn(OcrReady),
) {
    let mut session: Option<Session> = None;
    while let Ok(message) = message_rx.recv() {
        match message {
            WorkerMessage::Job(job) => {
                let started = Instant::now();
                let result = process_job(&mut session, &model_dir, force_gpu, &job);
                let (outcome, timings) = match result {
                    Ok((outcome, model_load, ocr)) => (
                        outcome,
                        OcrTimings {
                            model_load,
                            ocr,
                            total: started.elapsed(),
                        },
                    ),
                    Err((error, model_load, ocr)) => (
                        Err(error),
                        OcrTimings {
                            model_load,
                            ocr,
                            total: started.elapsed(),
                        },
                    ),
                };
                on_result(OcrReady {
                    generation: job.generation,
                    outcome,
                    timings,
                });
            }
            WorkerMessage::Switch(path) => {
                model_dir = path;
                session = None;
            }
            WorkerMessage::Unload(done) => {
                session = None;
                let _ = done.send(());
            }
        }
    }
}

type ProcessSuccess = (Result<Option<OcrText>, PipelineError>, Duration, Duration);
type ProcessFailure = (PipelineError, Duration, Duration);

fn process_job(
    session: &mut Option<Session>,
    model_dir: &Path,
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
        let env = match ort::environment::init().with_name("snapflow").build() {
            Ok(env) => env,
            Err(error) => {
                return Err((
                    PipelineError::Runtime(error.to_string()),
                    load_started.elapsed(),
                    ocr_time,
                ));
            }
        };
        let engine = match OcrEngine::open_with_options(
            &env,
            model_dir,
            OcrEngineOptions {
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
            Ok(output) => Ok(assemble_text(&output)),
            Err(OcrError::Cancelled) => Err(PipelineError::Cancelled),
            Err(error) => Err(PipelineError::Ocr(error)),
        },
        Err(error) => Err(PipelineError::View(error)),
    };
    ocr_time = started.elapsed();
    Ok((outcome, model_load, ocr_time))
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
}
