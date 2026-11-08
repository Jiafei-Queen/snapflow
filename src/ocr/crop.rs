use super::{OcrError, Point};
use crate::image::ImageRef;

#[derive(Debug, Clone)]
pub struct Crop {
    pub width: usize,
    pub height: usize,
    /// 紧凑 BGR8，已按竖直方向校正。
    pub bgr: Vec<u8>,
}

impl Crop {
    pub fn aspect_ratio(&self) -> f32 {
        self.width as f32 / self.height as f32
    }
}

/// 从四边形中裁剪出用于识别的图像。
///
/// 四边形按左上、右上、右下、左下排列。裁剪使用逆仿射采样，
/// 越界按边缘复制；高宽比不小于 1.5 时逆时针旋转 90°。
pub fn crop_quad(src: ImageRef<'_>, quad: &[Point; 4]) -> Result<Crop, OcrError> {
    src.validate().map_err(OcrError::InvalidImage)?;

    let width = quad[0]
        .distance(quad[1])
        .max(quad[3].distance(quad[2]))
        .max(1.0) as usize;
    let height = quad[0]
        .distance(quad[3])
        .max(quad[1].distance(quad[2]))
        .max(1.0) as usize;

    let p0 = quad[0];
    let p1 = quad[1];
    let p3 = quad[3];
    let mut bgr = vec![0u8; width * height * 3];

    for v in 0..height {
        let fy = (v as f32 + 0.5) / height as f32;
        for u in 0..width {
            let fx = (u as f32 + 0.5) / width as f32;
            let sx = p0.x + fx * (p1.x - p0.x) + fy * (p3.x - p0.x);
            let sy = p0.y + fx * (p1.y - p0.y) + fy * (p3.y - p0.y);
            let pixel = sample_bilinear(src, sx, sy);
            let offset = (v * width + u) * 3;
            bgr[offset..offset + 3].copy_from_slice(&pixel);
        }
    }

    let crop = Crop { width, height, bgr };
    if crop.height as f32 / crop.width as f32 >= 1.5 {
        Ok(rotate_ccw(crop))
    } else {
        Ok(crop)
    }
}

#[inline]
fn sample_bilinear(src: ImageRef<'_>, x: f32, y: f32) -> [u8; 3] {
    let max_x = src.width as f32 - 1.0;
    let max_y = src.height as f32 - 1.0;
    let x = x.clamp(0.0, max_x);
    let y = y.clamp(0.0, max_y);

    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(src.width as usize - 1);
    let y1 = (y0 + 1).min(src.height as usize - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;

    let row0 = src.row(y0);
    let row1 = src.row(y1);
    let p00 = x0 * 4;
    let p01 = x1 * 4;

    let mut out = [0u8; 3];
    for (channel, slot) in out.iter_mut().enumerate() {
        let v00 = row0[p00 + channel] as f32;
        let v10 = row0[p01 + channel] as f32;
        let v01 = row1[p00 + channel] as f32;
        let v11 = row1[p01 + channel] as f32;
        let top = v00 + (v10 - v00) * fx;
        let bottom = v01 + (v11 - v01) * fx;
        let value = top + (bottom - top) * fy;
        *slot = value.round().clamp(0.0, 255.0) as u8;
    }
    out
}

/// 逆时针旋转 90°，对应 `np.rot90`。
fn rotate_ccw(crop: Crop) -> Crop {
    let src_w = crop.width;
    let src_h = crop.height;
    let dst_w = src_h;
    let dst_h = src_w;
    let mut bgr = vec![0u8; crop.bgr.len()];

    for i in 0..src_w {
        for j in 0..src_h {
            let src = (j * src_w + (src_w - 1 - i)) * 3;
            let dst = (i * dst_w + j) * 3;
            bgr[dst..dst + 3].copy_from_slice(&crop.bgr[src..src + 3]);
        }
    }

    Crop {
        width: dst_w,
        height: dst_h,
        bgr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 4x2 图像：左半红、右半蓝，方便检查方向。
    fn sample_image() -> Vec<u8> {
        let mut data = Vec::new();
        for _y in 0..2 {
            for x in 0..4 {
                if x < 2 {
                    data.extend_from_slice(&[0, 0, 200, 255]);
                } else {
                    data.extend_from_slice(&[200, 0, 0, 255]);
                }
            }
        }
        data
    }

    #[test]
    fn crops_axis_aligned_quad() {
        let data = sample_image();
        let image = ImageRef::new(&data, 4, 2, 16);
        let quad = [
            Point::new(0.0, 0.0),
            Point::new(2.0, 0.0),
            Point::new(2.0, 2.0),
            Point::new(0.0, 2.0),
        ];
        let crop = crop_quad(image, &quad).unwrap();
        assert_eq!((crop.width, crop.height), (2, 2));
        assert_eq!(&crop.bgr[0..3], &[0, 0, 200]);
    }

    #[test]
    fn rotates_tall_crop_counter_clockwise() {
        let data = sample_image();
        let image = ImageRef::new(&data, 4, 2, 16);
        // 竖直框：宽 1、高 4，触发旋转。
        let quad = [
            Point::new(1.5, 0.0),
            Point::new(2.5, 0.0),
            Point::new(2.5, 4.0),
            Point::new(1.5, 4.0),
        ];
        let crop = crop_quad(image, &quad).unwrap();
        assert!(crop.width > crop.height);
        assert_eq!((crop.width, crop.height), (4, 1));
    }
}
