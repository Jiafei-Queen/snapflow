//! 跨模块共享的只读图像视图。
//!
//! 采集层对外契约固定为 BGRA8，按行给出 `stride`，不假设行内紧凑。

/// 只读 BGRA8 图像视图。
#[derive(Clone, Copy, Debug)]
pub struct ImageRef<'a> {
    pub data: &'a [u8],
    pub width: u32,
    pub height: u32,
    /// 每行字节数，至少为 `width * 4`。
    pub stride: usize,
}

impl<'a> ImageRef<'a> {
    pub fn new(data: &'a [u8], width: u32, height: u32, stride: usize) -> Self {
        Self {
            data,
            width,
            height,
            stride,
        }
    }

    /// 紧凑 BGRA8 的步长。
    pub fn bgra_stride(width: u32) -> usize {
        width as usize * 4
    }

    /// 返回第 `y` 行的字节切片。
    #[inline]
    pub fn row(&self, y: usize) -> &'a [u8] {
        let start = y * self.stride;
        &self.data[start..start + self.width as usize * 4]
    }

    /// 校验缓冲区与尺寸是否自洽。
    pub fn validate(&self) -> Result<(), String> {
        if self.width == 0 || self.height == 0 {
            return Err("image width and height must be non-zero".to_string());
        }
        let min_stride = self.width as usize * 4;
        if self.stride < min_stride {
            return Err(format!(
                "stride too small: {0} < {min_stride}, 4 bytes per pixel required",
                self.stride
            ));
        }
        let needed = (self.height as usize - 1) * self.stride + min_stride;
        if self.data.len() < needed {
            return Err(format!(
                "incomplete image buffer: need {needed} bytes, got {}",
                self.data.len()
            ));
        }
        Ok(())
    }
}
