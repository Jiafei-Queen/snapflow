use std::path::Path;

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::{TensorRef, ValueType};

use super::ctc::{self, Decoded};
use super::{CharTable, OcrError};

pub struct Recognizer {
    session: Session,
    output: Option<String>,
}

impl Recognizer {
    pub fn load(
        env: &Environment,
        path: &Path,
        output: Option<String>,
        height: u32,
        table: &CharTable,
        threads: usize,
        force_gpu: bool,
    ) -> Result<Self, OcrError> {
        let builder = super::configure_session(Session::builder(env)?, force_gpu)?;
        let session = builder
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_intra_threads(threads)?
            .with_inter_threads(1)?
            .with_memory_pattern(false)?
            .commit_from_file(path)?;
        validate_session(&session, height, table.expected_classes())?;
        Ok(Self { session, output })
    }

    /// 运行一个识别批次，返回与批内样本一一对应的解码结果。
    pub fn run(
        &mut self,
        input: &[f32],
        batch: usize,
        height: usize,
        width: usize,
        table: &CharTable,
    ) -> Result<Vec<Option<Decoded>>, OcrError> {
        let expected = table.expected_classes();
        let tensor = TensorRef::from_array_view(([batch, 3, height, width], input))?;
        let output_name = self.output.clone();
        let outputs = self.session.run(ort::inputs![tensor])?;
        let value = match output_name.as_deref() {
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

        let per_sample = steps * classes;
        let mut decoded = Vec::with_capacity(batch);
        for index in 0..batch {
            let slice = &data[index * per_sample..(index + 1) * per_sample];
            decoded.push(ctc::decode(slice, steps, classes, table));
        }
        Ok(decoded)
    }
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
