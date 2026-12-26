use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use ort::environment::Environment;

use super::charset::{CharTable, Charset};
use super::crop::{self, Crop};
use super::detect::Detector;
use super::order;
use super::params::{DetParams, OcrParams, RecParams};
use super::preprocess::{self, Normalize};
use super::recognize::Recognizer;
use super::{OcrError, OcrOutput, OcrStats, TextBlock};
use crate::image::ImageRef;
use crate::model::ModelDir;

pub struct OcrEngine {
    detector: Detector,
    recognizer: Recognizer,
    table: CharTable,
    det: DetParams,
    rec: RecParams,
    det_input: Vec<f32>,
    rec_input: Vec<f32>,
}

#[derive(Clone, Copy, Debug)]
pub struct OcrEngineOptions {
    pub verify: bool,
    pub threads: Option<usize>,
    pub force_gpu: bool,
}

impl Default for OcrEngineOptions {
    fn default() -> Self {
        Self {
            verify: true,
            threads: None,
            force_gpu: false,
        }
    }
}

impl OcrEngine {
    /// 打开模型目录，校验哈希后加载；默认使用 CPU。
    pub fn open(env: &Environment, root: impl AsRef<Path>) -> Result<Self, OcrError> {
        Self::open_with_options(env, root, OcrEngineOptions::default())
    }

    /// 打开模型目录，校验哈希，并指定会话线程数。
    pub fn open_with_threads(
        env: &Environment,
        root: impl AsRef<Path>,
        threads: usize,
    ) -> Result<Self, OcrError> {
        Self::open_with_options(
            env,
            root,
            OcrEngineOptions {
                threads: Some(threads),
                ..Default::default()
            },
        )
    }

    /// 打开模型目录，仅确认文件存在，不校验哈希。
    pub fn open_unchecked(env: &Environment, root: impl AsRef<Path>) -> Result<Self, OcrError> {
        Self::open_with_options(
            env,
            root,
            OcrEngineOptions {
                verify: false,
                ..Default::default()
            },
        )
    }

    /// 打开模型目录，仅确认文件存在，并指定会话线程数。
    pub fn open_unchecked_with_threads(
        env: &Environment,
        root: impl AsRef<Path>,
        threads: usize,
    ) -> Result<Self, OcrError> {
        Self::open_with_options(
            env,
            root,
            OcrEngineOptions {
                verify: false,
                threads: Some(threads),
                ..Default::default()
            },
        )
    }

    /// 打开模型目录，按选项校验模型、指定线程数与执行设备。
    pub fn open_with_options(
        env: &Environment,
        root: impl AsRef<Path>,
        options: OcrEngineOptions,
    ) -> Result<Self, OcrError> {
        let model = ModelDir::open(root)?;
        if options.verify {
            model.verify()?;
        } else {
            model.check_present()?;
        }
        Self::load_with_options(env, &model, options)
    }

    pub fn load(env: &Environment, model: &ModelDir) -> Result<Self, OcrError> {
        Self::load_with_options(env, model, OcrEngineOptions::default())
    }

    pub fn load_with_threads(
        env: &Environment,
        model: &ModelDir,
        threads: usize,
    ) -> Result<Self, OcrError> {
        Self::load_with_options(
            env,
            model,
            OcrEngineOptions {
                threads: Some(threads),
                ..Default::default()
            },
        )
    }

    pub fn load_with_options(
        env: &Environment,
        model: &ModelDir,
        options: OcrEngineOptions,
    ) -> Result<Self, OcrError> {
        let params = OcrParams::from_manifest(model.manifest())?;
        let threads = options.threads.unwrap_or_else(default_threads).max(1);

        let det_path = model.path(&params.det.file)?;
        let rec_path = model.path(&params.rec.file)?;
        let charset_path = model.path(&params.rec.charset)?;

        let charset = Charset::load(charset_path)?;
        let table = CharTable::new(
            charset,
            params.rec.blank_index,
            params.rec.chars_offset,
            params.rec.append_space,
        );

        let detector = Detector::load(
            env,
            &det_path,
            params.det.output.clone(),
            threads,
            options.force_gpu,
        )?;
        let recognizer = Recognizer::load(
            env,
            &rec_path,
            params.rec.output.clone(),
            params.rec.height,
            &table,
            threads,
            options.force_gpu,
        )?;

        Ok(Self {
            detector,
            recognizer,
            table,
            det: params.det,
            rec: params.rec,
            det_input: Vec::new(),
            rec_input: Vec::new(),
        })
    }

    pub fn run(&mut self, image: ImageRef<'_>, cancel: &AtomicBool) -> Result<OcrOutput, OcrError> {
        image.validate().map_err(OcrError::InvalidImage)?;
        check_cancel(cancel)?;

        let det_started = Instant::now();
        let (det_width, det_height) = det_input_size(image.width, image.height, &self.det);
        let det_norm = Normalize::new(self.det.scale, self.det.mean, self.det.std);
        preprocess::resize_bgra_to_chw(
            image,
            det_width,
            det_height,
            &det_norm,
            &mut self.det_input,
        )?;
        let pre_ms = det_started.elapsed().as_secs_f32() * 1000.0;
        check_cancel(cancel)?;

        let boxes = self.detector.run(
            &self.det_input,
            det_width,
            det_height,
            &self.det,
            image.width,
            image.height,
        )?;
        let det_ms = det_started.elapsed().as_secs_f32() * 1000.0;
        check_cancel(cancel)?;

        let crop_started = Instant::now();
        let mut crops: Vec<Crop> = Vec::with_capacity(boxes.len());
        for detected in &boxes {
            crops.push(crop::crop_quad(image, &detected.quad)?);
        }
        let crop_ms = crop_started.elapsed().as_secs_f32() * 1000.0;
        check_cancel(cancel)?;

        let rec_started = Instant::now();
        let mut results: Vec<Option<TextBlock>> = vec![None; boxes.len()];
        let mut batches = 0usize;

        if !crops.is_empty() {
            let mut indices: Vec<usize> = (0..crops.len()).collect();
            indices.sort_by(|&a, &b| crops[a].aspect_ratio().total_cmp(&crops[b].aspect_ratio()));

            let height = self.rec.height as usize;
            let min_ratio = self.rec.min_width as f32 / height as f32;
            let rec_norm = Normalize::new(self.rec.scale, self.rec.mean, self.rec.std);

            for chunk in indices.chunks(self.rec.batch) {
                check_cancel(cancel)?;

                let max_ratio = chunk
                    .iter()
                    .map(|&index| crops[index].aspect_ratio())
                    .fold(min_ratio, f32::max);
                let width = ((height as f32 * max_ratio).floor() as usize)
                    .max(self.rec.min_width as usize)
                    .min(self.rec.max_width as usize)
                    .max(1);

                let batch = chunk.len();
                let channel_stride = height * width;
                self.rec_input.clear();
                self.rec_input.resize(batch * 3 * channel_stride, 0.0);

                for (slot, &index) in chunk.iter().enumerate() {
                    let crop = &crops[index];
                    let resized_width =
                        ((height as f32 * crop.aspect_ratio()).ceil() as usize).clamp(1, width);
                    preprocess::resize_bgr_into_chw(
                        &crop.bgr,
                        crop.width,
                        crop.height,
                        resized_width,
                        height,
                        width,
                        &rec_norm,
                        &mut self.rec_input,
                        slot * 3 * channel_stride,
                        channel_stride,
                    )?;
                }

                let decoded =
                    self.recognizer
                        .run(&self.rec_input, batch, height, width, &self.table)?;
                batches += 1;

                for (slot, &index) in chunk.iter().enumerate() {
                    if let Some(decoded) = &decoded[slot]
                        && !decoded.text.is_empty()
                    {
                        results[index] = Some(TextBlock {
                            quad: boxes[index].quad,
                            text: decoded.text.clone(),
                            score: decoded.score,
                        });
                    }
                }
            }
        }

        let rec_ms = rec_started.elapsed().as_secs_f32() * 1000.0;
        check_cancel(cancel)?;

        let mut blocks: Vec<TextBlock> = results.into_iter().flatten().collect();
        order::sort_blocks(&mut blocks);

        Ok(OcrOutput {
            stats: OcrStats {
                pre_ms,
                det_ms,
                crop_ms,
                rec_ms,
                detected: boxes.len(),
                kept: blocks.len(),
                batches,
            },
            blocks,
            width: image.width,
            height: image.height,
        })
    }
}

fn det_input_size(width: u32, height: u32, params: &DetParams) -> (usize, usize) {
    let width = width as f32;
    let height = height as f32;
    let short = width.min(height);
    let long = width.max(height);

    let mut ratio = if short < params.limit_side_len as f32 {
        params.limit_side_len as f32 / short
    } else {
        1.0
    };
    if long * ratio > params.max_side_len as f32 {
        ratio = params.max_side_len as f32 / long;
    }

    let align = params.align as f32;
    let resized_width = (width * ratio).round().max(1.0);
    let resized_height = (height * ratio).round().max(1.0);
    let target_width = ((resized_width / align).round() * align).max(align) as usize;
    let target_height = ((resized_height / align).round() * align).max(align) as usize;
    (target_width, target_height)
}

fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map(|threads| (threads.get() / 2).max(1))
        .unwrap_or(1)
}

#[inline]
fn check_cancel(cancel: &AtomicBool) -> Result<(), OcrError> {
    if cancel.load(Ordering::Relaxed) {
        Err(OcrError::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> DetParams {
        DetParams {
            file: "det.onnx".to_string(),
            output: None,
            limit_side_len: 960,
            max_side_len: 1600,
            align: 32,
            scale: 1.0 / 255.0,
            mean: [0.0; 3],
            std: [1.0; 3],
            thresh: 0.2,
            box_thresh: 0.45,
            unclip_ratio: 1.4,
            min_size: 3.0,
            max_candidates: 3000,
            dilate: false,
        }
    }

    #[test]
    fn upscales_short_side_to_limit() {
        let (w, h) = det_input_size(800, 600, &params());
        assert_eq!((w, h), (1280, 960));
    }

    #[test]
    fn caps_long_side() {
        let (w, h) = det_input_size(4000, 1000, &params());
        assert_eq!(w, 1600);
        assert!(h <= 480 && h % 32 == 0);
    }

    #[test]
    fn keeps_large_screenshot_bounded() {
        let (w, h) = det_input_size(2560, 1440, &params());
        assert_eq!(w, 1600);
        assert_eq!(h, 896);
    }
}
