use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::{TensorRef, ValueType};

use super::ctc::{self, Decoded};
use super::{CharTable, OcrError};

#[cfg(target_os = "macos")]
pub(crate) const GPU_BATCH: usize = 4;
#[cfg(target_os = "macos")]
pub(crate) const GPU_WIDTH_BUCKETS: [usize; 3] = [480, 1024, 2048];

pub struct Recognizer {
    backend: RecognizerBackend,
    output: Option<String>,
}

enum RecognizerBackend {
    Cpu(Session),
    #[cfg(target_os = "macos")]
    CoremlBuckets(Box<CoremlBuckets>),
}

#[cfg(target_os = "macos")]
struct CoremlBuckets {
    env: Environment,
    path: PathBuf,
    file_hash: String,
    height: u32,
    expected_classes: usize,
    threads: usize,
    /// 与 `GPU_WIDTH_BUCKETS` 一一对应的静态 CoreML 会话，按需懒加载。
    sessions: [Option<Session>; GPU_WIDTH_BUCKETS.len()],
    /// 超出最大分桶宽度的超长文本行回退到动态 CPU 会话，避免横向挤压失真。
    cpu_fallback: Option<Session>,
}

impl Recognizer {
    #[allow(clippy::too_many_arguments)]
    pub fn load(
        env: &Environment,
        path: &Path,
        file_hash: &str,
        output: Option<String>,
        height: u32,
        table: &CharTable,
        threads: usize,
        force_gpu: bool,
    ) -> Result<Self, OcrError> {
        #[cfg(target_os = "macos")]
        if force_gpu {
            let mut buckets = CoremlBuckets {
                env: env.clone(),
                path: path.to_path_buf(),
                file_hash: file_hash.to_string(),
                height,
                expected_classes: table.expected_classes(),
                threads,
                sessions: [None, None, None],
                cpu_fallback: None,
            };
            // 启动时先校验模型结构并预加载中等分桶，确保加载期就能发现契约错误。
            buckets.session_for_bucket(1)?;
            return Ok(Self {
                backend: RecognizerBackend::CoremlBuckets(Box::new(buckets)),
                output,
            });
        }

        let _ = file_hash;
        let session = open_cpu_session(
            env,
            path,
            height,
            table.expected_classes(),
            threads,
            force_gpu,
        )?;
        Ok(Self {
            backend: RecognizerBackend::Cpu(session),
            output,
        })
    }

    pub fn is_bucketed(&self) -> bool {
        #[cfg(target_os = "macos")]
        if matches!(self.backend, RecognizerBackend::CoremlBuckets(_)) {
            return true;
        }
        false
    }

    /// 运行一个识别批次，返回与批内有效样本一一对应的解码结果。
    pub fn run(
        &mut self,
        input: &[f32],
        batch: usize,
        valid_count: usize,
        height: usize,
        width: usize,
        table: &CharTable,
    ) -> Result<Vec<Option<Decoded>>, OcrError> {
        let output_name = self.output.clone();
        match &mut self.backend {
            RecognizerBackend::Cpu(session) => run_session(
                session,
                output_name.as_deref(),
                input,
                batch,
                valid_count,
                height,
                width,
                table,
            ),
            #[cfg(target_os = "macos")]
            RecognizerBackend::CoremlBuckets(buckets) => {
                let session = if batch == GPU_BATCH {
                    if let Some(index) =
                        GPU_WIDTH_BUCKETS.iter().position(|&bucket| bucket == width)
                    {
                        buckets.session_for_bucket(index)?
                    } else {
                        buckets.cpu_fallback()?
                    }
                } else {
                    buckets.cpu_fallback()?
                };
                run_session(
                    session,
                    output_name.as_deref(),
                    input,
                    batch,
                    valid_count,
                    height,
                    width,
                    table,
                )
            }
        }
    }
}

#[cfg(target_os = "macos")]
impl CoremlBuckets {
    fn session_for_bucket(&mut self, index: usize) -> Result<&mut Session, OcrError> {
        if self.sessions[index].is_none() {
            let width = GPU_WIDTH_BUCKETS[index];
            let dims = [
                ("DynamicDimension.0", GPU_BATCH),
                ("DynamicDimension.1", width),
            ];
            let cache_dir =
                super::coreml_cache_dir(&self.file_hash, &format!("rec-{GPU_BATCH}x{width}"));
            let builder = super::configure_session(
                Session::builder(&self.env)?,
                true,
                Some(super::CoremlSessionConfig {
                    static_dims: &dims,
                    cache_dir: cache_dir.as_deref(),
                }),
            )?;
            let session = builder
                .with_optimization_level(GraphOptimizationLevel::Level3)?
                .with_intra_threads(self.threads)?
                .with_inter_threads(1)?
                .with_memory_pattern(false)?
                .commit_from_file(&self.path)?;
            validate_session(&session, self.height, self.expected_classes)?;
            self.sessions[index] = Some(session);
        }
        Ok(self.sessions[index]
            .as_mut()
            .expect("bucket session loaded"))
    }

    fn cpu_fallback(&mut self) -> Result<&mut Session, OcrError> {
        if self.cpu_fallback.is_none() {
            let session = open_cpu_session(
                &self.env,
                &self.path,
                self.height,
                self.expected_classes,
                self.threads,
                false,
            )?;
            self.cpu_fallback = Some(session);
        }
        Ok(self
            .cpu_fallback
            .as_mut()
            .expect("cpu fallback session loaded"))
    }
}

fn open_cpu_session(
    env: &Environment,
    path: &Path,
    height: u32,
    expected_classes: usize,
    threads: usize,
    force_gpu: bool,
) -> Result<Session, OcrError> {
    #[cfg(target_os = "macos")]
    let builder = super::configure_session(Session::builder(env)?, force_gpu, None)?;
    #[cfg(not(target_os = "macos"))]
    let builder = super::configure_session(Session::builder(env)?, force_gpu)?;
    let session = builder
        .with_optimization_level(GraphOptimizationLevel::Level3)?
        .with_intra_threads(threads)?
        .with_inter_threads(1)?
        .with_memory_pattern(false)?
        .commit_from_file(path)?;
    validate_session(&session, height, expected_classes)?;
    Ok(session)
}

#[allow(clippy::too_many_arguments)]
fn run_session(
    session: &mut Session,
    output_name: Option<&str>,
    input: &[f32],
    batch: usize,
    valid_count: usize,
    height: usize,
    width: usize,
    table: &CharTable,
) -> Result<Vec<Option<Decoded>>, OcrError> {
    let expected = table.expected_classes();
    let tensor = TensorRef::from_array_view(([batch, 3, height, width], input))?;
    let outputs = session.run(ort::inputs![tensor])?;
    let value = match output_name {
        Some(name) => outputs.get(name).ok_or_else(|| OcrError::ShapeMismatch {
            what: "recognition output",
            expected: name.to_string(),
            got: outputs
                .iter()
                .map(|(key, _)| key)
                .collect::<Vec<_>>()
                .join(", "),
        })?,
        None if outputs.len() != 0 => &outputs[0],
        None => {
            return Err(OcrError::ShapeMismatch {
                what: "recognition output",
                expected: "at least one output".to_string(),
                got: "0".to_string(),
            });
        }
    };
    let (shape, data) = value.try_extract_tensor::<f32>()?;
    let dims: Vec<i64> = shape.iter().copied().collect();
    let (n, steps, classes) = match dims.as_slice() {
        [n, steps, classes] => (*n as usize, *steps as usize, *classes as usize),
        _ => {
            return Err(OcrError::ShapeMismatch {
                what: "recognition output",
                expected: "[N,T,C]".to_string(),
                got: format!("{dims:?}"),
            });
        }
    };
    if n != batch {
        return Err(OcrError::ShapeMismatch {
            what: "recognition batch size",
            expected: batch.to_string(),
            got: n.to_string(),
        });
    }
    if classes != expected {
        return Err(OcrError::CharsetMismatch {
            output_dim: classes,
            expected,
        });
    }

    let count = valid_count.min(batch);
    let per_sample = steps * classes;
    let mut decoded = Vec::with_capacity(count);
    for index in 0..count {
        let slice = &data[index * per_sample..(index + 1) * per_sample];
        decoded.push(ctc::decode(slice, steps, classes, table));
    }
    Ok(decoded)
}

fn validate_session(
    session: &Session,
    height: u32,
    expected_classes: usize,
) -> Result<(), OcrError> {
    if let Some(input) = session.inputs().first()
        && let ValueType::Tensor { shape, .. } = input.dtype()
    {
        if shape.len() != 4 {
            return Err(OcrError::ShapeMismatch {
                what: "recognition input",
                expected: "4 dimensions".to_string(),
                got: format!("{shape}"),
            });
        }
        if shape[2] > 0 && shape[2] as u32 != height {
            return Err(OcrError::ShapeMismatch {
                what: "recognition input height",
                expected: height.to_string(),
                got: shape[2].to_string(),
            });
        }
    }

    if let Some(output) = session.outputs().first()
        && let ValueType::Tensor { shape, .. } = output.dtype()
    {
        if shape.len() != 3 {
            return Err(OcrError::ShapeMismatch {
                what: "recognition output",
                expected: "3 dimensions".to_string(),
                got: format!("{shape}"),
            });
        }
        if let Some(&classes) = shape.last()
            && classes > 0
            && classes as usize != expected_classes
        {
            return Err(OcrError::CharsetMismatch {
                output_dim: classes as usize,
                expected: expected_classes,
            });
        }
    }
    Ok(())
}
