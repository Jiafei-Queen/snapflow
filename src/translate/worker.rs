//! 翻译工作线程：独占本地翻译模型，完成段落翻译与场景合成后回传主线程。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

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
    messages: Sender<TranslateJob>,
}

impl TranslateWorker {
    pub fn spawn(
        models_root: impl AsRef<Path>,
        threads: usize,
        on_result: impl Fn(TranslateReady) + Send + 'static,
    ) -> Result<Self, TranslateError> {
        let models_root = models_root.as_ref().to_path_buf();
        let (messages, receiver) = mpsc::channel::<TranslateJob>();
        thread::Builder::new()
            .name("snapflow-translate".into())
            .spawn(move || worker_loop(models_root, threads, receiver, on_result))
            .map_err(|error| TranslateError::Runtime(error.to_string()))?;
        Ok(Self { messages })
    }

    pub fn submit(&self, job: TranslateJob) -> Result<(), TranslateError> {
        self.messages
            .send(job)
            .map_err(|_| TranslateError::Runtime("translation thread exited".into()))
    }
}

fn worker_loop(
    models_root: PathBuf,
    threads: usize,
    receiver: Receiver<TranslateJob>,
    on_result: impl Fn(TranslateReady),
) {
    let mut translator: Option<LocalTranslator> = None;
    while let Ok(job) = receiver.recv() {
        let started = Instant::now();
        let mut timings = TranslateTimings::default();
        let outcome = process_job(&models_root, threads, &mut translator, &job, &mut timings);
        timings.total = started.elapsed();
        on_result(TranslateReady {
            generation: job.generation,
            outcome,
            timings,
        });
    }
}

fn process_job(
    models_root: &Path,
    threads: usize,
    translator: &mut Option<LocalTranslator>,
    job: &TranslateJob,
    timings: &mut TranslateTimings,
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

    let translator = match translator {
        Some(translator) => translator,
        None => {
            let env = crate::runtime::shared_environment().map_err(TranslateError::Runtime)?;
            translator.insert(LocalTranslator::new(env, models_root, threads))
        }
    };

    let translate_started = Instant::now();
    let mut translated = Vec::with_capacity(segments.len());
    for segment in &segments {
        if job.cancel.load(Ordering::Relaxed) {
            return Err(TranslateError::Cancelled);
        }
        // 已经属于目标语言的片段（例如英→中时的纯英文路径或版本号）原样保留。
        if !needs_translation(&segment.source, pair.target) {
            translated.push(segment.source.clone());
            continue;
        }
        let text = translator.translate(&segment.source, pair.source, pair.target, &job.cancel)?;
        translated.push(text);
    }
    timings.translate = translate_started.elapsed();

    // 至少加载过一次模型时，把模型加载耗时从总耗时里单独记录。
    if timings.model_load.is_zero() {
        timings.model_load = timings.total.saturating_sub(timings.translate);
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
        let result =
            process_job(Path::new("models"), 1, &mut translator, &job, &mut timings).unwrap();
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
        let result = process_job(Path::new("models"), 1, &mut translator, &job, &mut timings);
        assert!(matches!(result, Err(TranslateError::Cancelled)));
    }
}
