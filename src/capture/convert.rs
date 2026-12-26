//! 冻结帧 BGRA8 到 RGBA8 显示缓冲的转换。

use super::{CaptureError, Frame};
use crate::image::ImageRef;

/// 把整帧 BGRA8 转换为紧凑 RGBA8，写入 `dst`。
pub fn swizzle_bgra_to_rgba(frame: &Frame, dst: &mut [u8]) -> Result<(), CaptureError> {
    frame.validate()?;
    let width = frame.width as usize;
    let height = frame.height as usize;
    let needed = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| CaptureError::InvalidFrame("RGBA buffer size overflow".into()))?;
    if dst.len() < needed {
        return Err(CaptureError::InvalidFrame(format!(
            "RGBA buffer too small: need {needed} bytes, got {}",
            dst.len()
        )));
    }

    for y in 0..height {
        let src_start = y * frame.stride;
        let src_row = &frame.data[src_start..src_start + width * 4];
        let dst_start = y * width * 4;
        let dst_row = &mut dst[dst_start..dst_start + width * 4];
        for (src, out) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
            out[0] = src[2];
            out[1] = src[1];
            out[2] = src[0];
            out[3] = src[3];
        }
    }
    Ok(())
}

/// 把 BGRA8 子视图转换为紧凑 RGBA8，写入 `dst`。
pub fn swizzle_view_bgra_to_rgba(image: ImageRef<'_>, dst: &mut [u8]) -> Result<(), CaptureError> {
    image.validate().map_err(CaptureError::InvalidFrame)?;
    let width = image.width as usize;
    let height = image.height as usize;
    let needed = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| CaptureError::InvalidFrame("RGBA buffer size overflow".into()))?;
    if dst.len() < needed {
        return Err(CaptureError::InvalidFrame(format!(
            "RGBA buffer too small: need {needed} bytes, got {}",
            dst.len()
        )));
    }
    for y in 0..height {
        let src_row = image.row(y);
        let dst_start = y * width * 4;
        let dst_row = &mut dst[dst_start..dst_start + width * 4];
        for (src, out) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
            out[0] = src[2];
            out[1] = src[1];
            out[2] = src[0];
            out[3] = src[3];
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{DisplayId, PixelFormat};
    use std::time::Instant;

    fn frame(width: u32, height: u32, stride: usize) -> Frame {
        let mut data = vec![0xEEu8; stride * height as usize];
        for y in 0..height as usize {
            for x in 0..width as usize {
                let index = y * stride + x * 4;
                data[index..index + 4].copy_from_slice(&[x as u8, y as u8, 0x5a, 0xff]);
            }
        }
        Frame {
            display: DisplayId(1),
            width,
            height,
            stride,
            format: PixelFormat::Bgra8,
            data: data.into_boxed_slice(),
            captured_at: Instant::now(),
        }
    }

    #[test]
    fn swizzles_channels_and_skips_stride_padding() {
        let frame = frame(3, 2, 20);
        let mut out = vec![0u8; 3 * 2 * 4];
        swizzle_bgra_to_rgba(&frame, &mut out).unwrap();
        assert_eq!(
            out,
            vec![
                0x5a, 0, 0, 0xff, 0x5a, 0, 1, 0xff, 0x5a, 0, 2, 0xff, 0x5a, 1, 0, 0xff, 0x5a, 1, 1,
                0xff, 0x5a, 1, 2, 0xff,
            ]
        );
    }

    #[test]
    fn rejects_short_output_and_invalid_frames() {
        let frame = frame(3, 2, 20);
        let mut short = vec![0u8; 23];
        assert!(matches!(
            swizzle_bgra_to_rgba(&frame, &mut short),
            Err(CaptureError::InvalidFrame(_))
        ));

        let mut broken = frame;
        broken.stride = 4;
        let mut out = vec![0u8; 24];
        assert!(matches!(
            swizzle_bgra_to_rgba(&broken, &mut out),
            Err(CaptureError::InvalidFrame(_))
        ));
    }
}
