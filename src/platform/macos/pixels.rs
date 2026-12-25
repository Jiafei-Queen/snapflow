//! `SCScreenshotManager` 返回的 CGImage 到 BGRA8 冻结帧的转换。

use std::time::Instant;

use objc2_core_graphics::{CGDataProvider, CGImage, CGImageByteOrderInfo, CGImagePixelFormatInfo};

use crate::capture::{CaptureError, DisplayId, Frame, PixelFormat};

pub(super) fn extract_frame(
    display: DisplayId,
    image: &CGImage,
    expected: (u32, u32),
    captured_at: Instant,
) -> Result<Frame, CaptureError> {
    let width = CGImage::width(Some(image));
    let height = CGImage::height(Some(image));
    let actual = (
        u32::try_from(width).unwrap_or(u32::MAX),
        u32::try_from(height).unwrap_or(u32::MAX),
    );
    if actual != expected {
        return Err(CaptureError::UnexpectedFrameSize { expected, actual });
    }

    let bits_per_pixel = CGImage::bits_per_pixel(Some(image));
    let bits_per_component = CGImage::bits_per_component(Some(image));
    let byte_order = CGImage::byte_order_info(Some(image));
    let alpha = CGImage::alpha_info(Some(image));
    let pixel_format = CGImage::pixel_format_info(Some(image));
    check_bgra_layout(
        bits_per_pixel,
        bits_per_component,
        byte_order.0,
        alpha.0,
        pixel_format.0,
    )
    .map_err(CaptureError::UnsupportedPixelFormat)?;

    let stride = CGImage::bytes_per_row(Some(image));
    let row_bytes = expected.0 as usize * 4;
    if stride < row_bytes {
        return Err(CaptureError::InvalidFrame(format!(
            "bytesPerRow {stride} 小于行宽 {row_bytes}"
        )));
    }
    let needed = (expected.1 as usize - 1)
        .checked_mul(stride)
        .and_then(|value| value.checked_add(row_bytes))
        .ok_or_else(|| CaptureError::InvalidFrame("帧大小溢出".into()))?;

    let provider = CGImage::data_provider(Some(image))
        .ok_or_else(|| CaptureError::UnsupportedPixelFormat("CGImage 没有数据提供者".into()))?;
    let data = CGDataProvider::data(Some(&provider))
        .ok_or_else(|| CaptureError::UnsupportedPixelFormat("无法复制 CGImage 像素".into()))?;
    let available = data.length();
    if available < 0 || (available as usize) < needed {
        return Err(CaptureError::InvalidFrame(format!(
            "CGImage 像素数据不足: 需要 {needed} 字节, 实际 {available}"
        )));
    }
    let ptr = data.byte_ptr();
    if ptr.is_null() {
        return Err(CaptureError::InvalidFrame("CGImage 像素指针为空".into()));
    }
    // SAFETY: `data` 在复制期间保持存活，`available >= needed` 且指针非空。
    let bytes = unsafe { std::slice::from_raw_parts(ptr, needed) };
    let frame = Frame {
        display,
        width: actual.0,
        height: actual.1,
        stride,
        format: PixelFormat::Bgra8,
        data: bytes.into(),
        captured_at,
    };
    frame.validate()?;
    Ok(frame)
}

fn check_bgra_layout(
    bits_per_pixel: usize,
    bits_per_component: usize,
    byte_order: u32,
    alpha: u32,
    pixel_format: u32,
) -> Result<(), String> {
    const ALPHA_PREMULTIPLIED_FIRST: u32 = 2;
    const ALPHA_NONE_SKIP_FIRST: u32 = 6;

    let alpha_first = alpha == ALPHA_PREMULTIPLIED_FIRST || alpha == ALPHA_NONE_SKIP_FIRST;
    if bits_per_pixel == 32
        && bits_per_component == 8
        && byte_order == CGImageByteOrderInfo::Order32Little.0
        && alpha_first
        && pixel_format == CGImagePixelFormatInfo::Packed.0
    {
        Ok(())
    } else {
        Err(format!(
            "需要 32bpp/8bpc、32Little、alphaFirst 的 BGRA8 SDR 图像，实际 bpp={bits_per_pixel}, bpc={bits_per_component}, byteOrder=0x{byte_order:x}, alpha={alpha}, pixelFormat=0x{pixel_format:x}"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORDER_32_LITTLE: u32 = CGImageByteOrderInfo::Order32Little.0;
    const PACKED: u32 = CGImagePixelFormatInfo::Packed.0;

    #[test]
    fn accepts_premultiplied_and_none_skip_first_bgra() {
        assert!(check_bgra_layout(32, 8, ORDER_32_LITTLE, 2, PACKED).is_ok());
        assert!(check_bgra_layout(32, 8, ORDER_32_LITTLE, 6, PACKED).is_ok());
    }

    #[test]
    fn rejects_non_bgra_or_hdr_layouts() {
        // 64 位半浮点 HDR（RGhA）格式。
        assert!(check_bgra_layout(64, 16, ORDER_32_LITTLE, 2, PACKED).is_err());
        // 大端 RGBA。
        assert!(check_bgra_layout(32, 8, CGImageByteOrderInfo::Order32Big.0, 2, PACKED).is_err());
        // 非 packed（例如 10-bit RGB）。
        assert!(check_bgra_layout(32, 8, ORDER_32_LITTLE, 2, 0x30000).is_err());
        // 通道顺序不是 alphaFirst。
        assert!(check_bgra_layout(32, 8, ORDER_32_LITTLE, 1, PACKED).is_err());
    }
}
