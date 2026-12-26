use std::path::Path;

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::{TensorRef, ValueType};

use super::OcrError;
use super::db::{self, DetBox};
use super::params::DetParams;

pub struct Detector {
    session: Session,
    output: Option<String>,
}

impl Detector {
    pub fn load(
        env: &Environment,
        path: &Path,
        output: Option<String>,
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
        validate_session(&session)?;
        Ok(Self { session, output })
    }

    pub fn run(
        &mut self,
        input: &[f32],
        width: usize,
        height: usize,
        params: &DetParams,
        image_width: u32,
        image_height: u32,
    ) -> Result<Vec<DetBox>, OcrError> {
        let tensor = TensorRef::from_array_view(([1usize, 3, height, width], input))?;
        let output_name = self.output.clone();
        let outputs = self.session.run(ort::inputs![tensor])?;
        let value = match output_name.as_deref() {
            Some(name) => outputs.get(name).ok_or_else(|| OcrError::ShapeMismatch {
                what: "detection output",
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
                    what: "detection output",
                    expected: "at least one output".to_string(),
                    got: "0".to_string(),
                });
            }
        };
        let (shape, data) = value.try_extract_tensor::<f32>()?;
        let dims: Vec<i64> = shape.iter().copied().collect();
        let (prob_width, prob_height) = match dims.as_slice() {
            [1, 1, h, w] => (*w as usize, *h as usize),
            [1, h, w] => (*w as usize, *h as usize),
            [h, w] => (*w as usize, *h as usize),
            _ => {
                return Err(OcrError::ShapeMismatch {
                    what: "detection output",
                    expected: "[1,1,H,W]".to_string(),
                    got: format!("{dims:?}"),
                });
            }
        };
        if prob_width == 0 || prob_height == 0 {
            return Err(OcrError::ShapeMismatch {
                what: "detection output",
                expected: "non-zero width and height".to_string(),
                got: format!("{dims:?}"),
            });
        }

        let mut max = f32::NEG_INFINITY;
        for &value in data {
            if !value.is_finite() {
                return Err(OcrError::NotProbabilityMap { max: f32::NAN });
            }
            max = max.max(value);
        }
        if max > 1.001 {
            return Err(OcrError::NotProbabilityMap { max });
        }

        Ok(db::boxes_from_prob(
            data,
            prob_width,
            prob_height,
            params,
            image_width,
            image_height,
        ))
    }
}

fn validate_session(session: &Session) -> Result<(), OcrError> {
    if let Some(input) = session.inputs().first()
        && let ValueType::Tensor { shape, .. } = input.dtype()
        && shape.len() != 4
    {
        return Err(OcrError::ShapeMismatch {
            what: "detection input",
            expected: "4 dimensions".to_string(),
            got: format!("{shape}"),
        });
    }
    if let Some(output) = session.outputs().first()
        && let ValueType::Tensor { shape, .. } = output.dtype()
    {
        if shape.len() != 4 && shape.len() != 3 {
            return Err(OcrError::ShapeMismatch {
                what: "detection output",
                expected: "3 or 4 dimensions".to_string(),
                got: format!("{shape}"),
            });
        }
        if shape.len() == 4 && shape[1] > 0 && shape[1] != 1 {
            return Err(OcrError::ShapeMismatch {
                what: "detection output channels",
                expected: "1".to_string(),
                got: shape[1].to_string(),
            });
        }
    }
    Ok(())
}
