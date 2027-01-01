use super::OcrError;
use crate::image::ImageRef;

/// 归一化参数：`(v * scale - mean[c]) / std[c]`。
#[derive(Clone, Copy, Debug)]
pub struct Normalize {
    pub scale: f32,
    pub mean: [f32; 3],
    pub std: [f32; 3],
}

impl Normalize {
    pub fn new(scale: f32, mean: [f32; 3], std: [f32; 3]) -> Self {
        Self { scale, mean, std }
    }

    #[inline]
    fn apply(&self, channel: usize, value: f32) -> f32 {
        (value * self.scale - self.mean[channel]) / self.std[channel]
    }
}

#[inline]
fn axis_map(src: usize, dst: usize) -> Vec<(usize, usize, f32)> {
    // cv2 的半像素中心约定，避免与参考实现的采样位置产生整体偏移。
    let ratio = src as f32 / dst as f32;
    (0..dst)
        .map(|d| {
            let pos = ((d as f32 + 0.5) * ratio - 0.5).clamp(0.0, src as f32 - 1.0);
            let i0 = pos.floor() as usize;
            let i1 = (i0 + 1).min(src - 1);
            (i0, i1, pos - i0 as f32)
        })
        .collect()
}

/// 将 BGRA8 图像缩放并归一化为 CHW 的 `f32` 平面。
///
/// 平面 0/1/2 分别对应 B/G/R，alpha 被跳过。
pub fn resize_bgra_to_chw(
    src: ImageRef<'_>,
    dst_w: usize,
    dst_h: usize,
    norm: &Normalize,
    out: &mut Vec<f32>,
) -> Result<(), OcrError> {
    resize_bgra_into_padded_chw(src, dst_w, dst_h, dst_w, dst_h, norm, out)
}

/// 将 BGRA8 图像缩放到 `(content_w, content_h)` 并写入 `(canvas_w, canvas_h)` 左上角，右侧/底部补 0。
pub fn resize_bgra_into_padded_chw(
    src: ImageRef<'_>,
    content_w: usize,
    content_h: usize,
    canvas_w: usize,
    canvas_h: usize,
    norm: &Normalize,
    out: &mut Vec<f32>,
) -> Result<(), OcrError> {
    src.validate().map_err(OcrError::InvalidImage)?;
    if content_w == 0 || content_h == 0 || canvas_w < content_w || canvas_h < content_h {
        return Err(OcrError::InvalidImage(
            "target size must be non-zero and fit within canvas".to_string(),
        ));
    }

    let src_w = src.width as usize;
    let src_h = src.height as usize;
    let xs = axis_map(src_w, content_w);
    let ys = axis_map(src_h, content_h);
    let plane = canvas_w * canvas_h;
    out.clear();
    out.resize(plane * 3, 0.0);

    for (y, &(y0, y1, fy)) in ys.iter().enumerate() {
        let row0 = src.row(y0);
        let row1 = src.row(y1);
        for (x, &(x0, x1, fx)) in xs.iter().enumerate() {
            let p00 = x0 * 4;
            let p01 = x1 * 4;
            for channel in 0..3 {
                let v00 = row0[p00 + channel] as f32;
                let v10 = row0[p01 + channel] as f32;
                let v01 = row1[p00 + channel] as f32;
                let v11 = row1[p01 + channel] as f32;
                let top = v00 + (v10 - v00) * fx;
                let bottom = v01 + (v11 - v01) * fx;
                let value = top + (bottom - top) * fy;
                out[channel * plane + y * canvas_w + x] = norm.apply(channel, value);
            }
        }
    }
    Ok(())
}

/// 将紧凑 BGR8 图像缩放并归一化，写入 `[N, C, H, W]` 批张量中的第 `batch` 项。
///
/// `channel_stride` 为单个通道的 `H * W`，`batch_base` 为该样本在 `out` 中的起始偏移。
/// 超出 `write_w` 的部分保持调用方预置的 0。
#[allow(clippy::too_many_arguments)]
pub fn resize_bgr_into_chw(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    write_w: usize,
    dst_h: usize,
    dst_w: usize,
    norm: &Normalize,
    out: &mut [f32],
    batch_base: usize,
    channel_stride: usize,
) -> Result<(), OcrError> {
    if src_w == 0 || src_h == 0 || write_w == 0 || dst_h == 0 || dst_w == 0 {
        return Err(OcrError::InvalidImage(
            "recognition input size must be non-zero".to_string(),
        ));
    }
    if write_w > dst_w {
        return Err(OcrError::InvalidImage(format!(
            "write width {write_w} exceeds batch width {dst_w}"
        )));
    }
    if src.len() < src_w * src_h * 3 {
        return Err(OcrError::InvalidImage(
            "crop buffer is incomplete".to_string(),
        ));
    }
    if out.len() < batch_base + 3 * channel_stride {
        return Err(OcrError::InvalidImage(
            "recognition batch tensor buffer is too small".to_string(),
        ));
    }

    let xs = axis_map(src_w, write_w);
    let ys = axis_map(src_h, dst_h);

    for (y, &(y0, y1, fy)) in ys.iter().enumerate() {
        for (x, &(x0, x1, fx)) in xs.iter().enumerate() {
            let p00 = (y0 * src_w + x0) * 3;
            let p01 = (y0 * src_w + x1) * 3;
            let p10 = (y1 * src_w + x0) * 3;
            let p11 = (y1 * src_w + x1) * 3;
            for channel in 0..3 {
                let v00 = src[p00 + channel] as f32;
                let v10 = src[p01 + channel] as f32;
                let v01 = src[p10 + channel] as f32;
                let v11 = src[p11 + channel] as f32;
                let top = v00 + (v10 - v00) * fx;
                let bottom = v01 + (v11 - v01) * fx;
                let value = top + (bottom - top) * fy;
                out[batch_base + channel * channel_stride + y * dst_w + x] =
                    norm.apply(channel, value);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bgra(px: &[[u8; 4]]) -> Vec<u8> {
        px.iter().flat_map(|p| p.iter().copied()).collect()
    }

    #[test]
    fn keeps_channel_order_and_normalizes() {
        let data = bgra(&[[10, 20, 30, 255], [40, 50, 60, 0]]);
        let image = ImageRef::new(&data, 2, 1, 8);
        let norm = Normalize::new(1.0 / 255.0, [0.0; 3], [1.0; 3]);
        let mut out = Vec::new();
        resize_bgra_to_chw(image, 2, 1, &norm, &mut out).unwrap();

        assert!((out[0] - 10.0 / 255.0).abs() < 1e-6);
        assert!((out[1] - 40.0 / 255.0).abs() < 1e-6);
        assert!((out[2] - 20.0 / 255.0).abs() < 1e-6);
        assert!((out[3] - 50.0 / 255.0).abs() < 1e-6);
        assert!((out[4] - 30.0 / 255.0).abs() < 1e-6);
        assert!((out[5] - 60.0 / 255.0).abs() < 1e-6);
    }

    #[test]
    fn respects_row_stride() {
        // 1x1 图像，stride 为 12，尾部是填充字节。
        let data = [7u8, 8, 9, 255, 0, 0, 0, 0, 1, 2, 3, 4];
        let image = ImageRef::new(&data, 1, 1, 12);
        let norm = Normalize::new(1.0, [0.0; 3], [1.0; 3]);
        let mut out = Vec::new();
        resize_bgra_to_chw(image, 1, 1, &norm, &mut out).unwrap();
        assert_eq!(out, vec![7.0, 8.0, 9.0]);
    }

    #[test]
    fn writes_into_batch_slice() {
        let src = [1u8, 2, 3, 4, 5, 6]; // 2x1 BGR
        let norm = Normalize::new(1.0, [0.0; 3], [1.0; 3]);
        let mut out = vec![9.0f32; 2 * 3 * 2];
        // 第二项：每通道 1x2，W=2。
        resize_bgr_into_chw(&src, 2, 1, 2, 1, 2, &norm, &mut out, 6, 2).unwrap();
        assert_eq!(&out[6..12], &[1.0, 4.0, 2.0, 5.0, 3.0, 6.0]);
        assert_eq!(&out[0..6], &[9.0; 6]);
    }

    #[test]
    fn letterboxes_bgra_into_top_left_with_zero_padding() {
        let data = bgra(&[[10, 20, 30, 255]]);
        let image = ImageRef::new(&data, 1, 1, 4);
        let norm = Normalize::new(1.0, [0.0; 3], [1.0; 3]);
        let mut out = Vec::new();
        resize_bgra_into_padded_chw(image, 1, 1, 2, 2, &norm, &mut out).unwrap();
        // 3 个通道，每通道 2x2，仅左上角 (0, 0) 有值，其余补 0。
        assert_eq!(
            out,
            vec![
                10.0, 0.0, 0.0, 0.0, // B
                20.0, 0.0, 0.0, 0.0, // G
                30.0, 0.0, 0.0, 0.0, // R
            ]
        );
    }
}
