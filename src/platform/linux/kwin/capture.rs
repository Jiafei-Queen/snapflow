//! KDE Plasma Wayland 采集后端：输出/光标查询与 `ScreenShot2` 原始帧采集。
//!
//! 输出列表优先来自 Wayland `wl_output` + `xdg-output`；仅在协议不可用或信息不完整时
//! 才通过 KWin 脚本的 `workspace.screens` 做兜底。光标查询通过 KWin 桥执行只读脚本。

use std::fs::File;
use std::io::Read;
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::mpsc;
use std::thread;
use std::time::Instant;

use serde::Deserialize;

use crate::capture::{
    CaptureBackend, CaptureCapabilities, CaptureError, CaptureTarget, DisplayId, DisplayInfo,
    Frame, LogicalPoint, PixelFormat, display_at, display_by_name,
};
use crate::platform::linux::diag;
use crate::platform::linux::kwin::KWinError;
use crate::platform::linux::kwin::bridge::{DEFAULT_SCRIPT_TIMEOUT, KWinBridge};
use crate::platform::linux::kwin::screenshot::ScreenShot2Metadata;
use crate::platform::linux::kwin::screensaver::ScreenLockProbe;
use crate::platform::linux::wayland::{self, display_id_from_name};

/// 只读查询全局逻辑光标位置。
pub(crate) const CURSOR_POSITION_SCRIPT: &str = r#"
var pos = workspace.cursorPos;
if (Array.isArray(pos)) {
  return { x: Number(pos[0]), y: Number(pos[1]) };
}
if (pos && typeof pos === "object") {
  return { x: Number(pos.x), y: Number(pos.y) };
}
throw new Error("workspace.cursorPos is unavailable");
"#;

/// 兜底查询 KWin 输出列表；仅在 Wayland 协议输出不可用时调用。
const KWIN_SCREENS_SCRIPT: &str = r#"
var screens = workspace.screens || [];
var out = [];
for (var i = 0; i < screens.length; i++) {
  var screen = screens[i];
  var geometry = screen.geometry;
  if (!geometry) {
    continue;
  }
  out.push({
    name: String(screen.name || ""),
    x: Number(geometry.x),
    y: Number(geometry.y),
    width: Number(geometry.width),
    height: Number(geometry.height),
    scale: Number(screen.devicePixelRatio || screen.scale || 1)
  });
}
return out;
"#;

pub fn kwin_error_to_capture(error: KWinError) -> CaptureError {
    kwin_error_to_capture_with_stage(error, "KWin script callback")
}

pub fn kwin_error_to_capture_with_stage(error: KWinError, stage: &'static str) -> CaptureError {
    match error {
        KWinError::Unavailable(message) => CaptureError::Unavailable(message),
        KWinError::Unsupported(message) => CaptureError::Unavailable(message),
        KWinError::Denied(message) => CaptureError::Denied(message),
        KWinError::Timeout(message) => {
            diag::log_info("kde", &format!("{stage} timeout: {message}"));
            CaptureError::CaptureTimeout { stage }
        }
        KWinError::Failed(message) => CaptureError::CaptureFailed {
            display: DisplayId(0),
            message,
        },
    }
}

#[derive(Deserialize)]
struct CursorReply {
    x: f64,
    y: f64,
}

#[derive(Deserialize)]
struct ScreenReply {
    name: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    #[serde(default = "default_scale")]
    scale: f32,
}

fn default_scale() -> f32 {
    1.0
}

pub fn parse_cursor_reply(value: serde_json::Value) -> Result<LogicalPoint, CaptureError> {
    let reply: CursorReply = serde_json::from_value(value)
        .map_err(|error| CaptureError::CaptureFailed {
            display: DisplayId(0),
            message: format!("invalid KWin cursor reply: {error}"),
        })?;
    if !reply.x.is_finite() || !reply.y.is_finite() {
        return Err(CaptureError::CaptureFailed {
            display: DisplayId(0),
            message: "KWin cursor reply contains non-finite coordinates".into(),
        });
    }
    Ok(LogicalPoint::new(reply.x, reply.y))
}

pub fn parse_screens_reply(value: serde_json::Value) -> Result<Vec<DisplayInfo>, CaptureError> {
    let screens: Vec<ScreenReply> =
        serde_json::from_value(value).map_err(|error| CaptureError::CaptureFailed {
            display: DisplayId(0),
            message: format!("invalid KWin screens reply: {error}"),
        })?;
    let mut displays = Vec::with_capacity(screens.len());
    for screen in screens {
        let name = screen.name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        if !screen.x.is_finite()
            || !screen.y.is_finite()
            || !screen.width.is_finite()
            || !screen.height.is_finite()
            || screen.width <= 0.0
            || screen.height <= 0.0
        {
            return Err(CaptureError::CaptureFailed {
                display: display_id_from_name(&name),
                message: format!("KWin screen {name} has invalid geometry"),
            });
        }
        let scale = if screen.scale.is_finite() && screen.scale > 0.0 {
            screen.scale
        } else {
            1.0
        };
        displays.push(DisplayInfo {
            id: display_id_from_name(&name),
            name: Some(name),
            logical_bounds: crate::capture::LogicalRect::new(
                screen.x,
                screen.y,
                screen.width,
                screen.height,
            ),
            pixel_size: None,
            scale,
            primary: false,
        });
    }
    displays.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(displays)
}

/// 光标和输出查询的 KDE 采集后端。
///
/// 持有桥的命令发送端，不直接保存 zbus 对象；采集线程独占此后端。
pub struct KdeCaptureBackend {
    bridge: KWinBridge,
    screen_lock: ScreenLockProbe,
}

impl KdeCaptureBackend {
    pub fn connect() -> Result<Self, CaptureError> {
        let bridge = KWinBridge::shared().map_err(kwin_error_to_capture)?;
        Ok(Self {
            bridge,
            screen_lock: ScreenLockProbe::new(),
        })
    }

    fn query_kwin_screens(&self) -> Result<Vec<DisplayInfo>, CaptureError> {
        let value = self
            .bridge
            .query(KWIN_SCREENS_SCRIPT)
            .map_err(kwin_error_to_capture)?;
        parse_screens_reply(value)
    }

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, CaptureError> {
        match wayland::enumerate_outputs() {
            Ok(outputs) if !outputs.is_empty() => Ok(outputs
                .iter()
                .map(wayland::WaylandOutput::to_display_info)
                .collect()),
            Ok(_) => {
                diag::log_info("kde", "Wayland output enumeration was empty; falling back to KWin screens");
                self.query_kwin_screens()
            }
            Err(error) => {
                diag::log_info(
                    "kde",
                    &format!("Wayland output enumeration unavailable ({error}); falling back to KWin screens"),
                );
                self.query_kwin_screens()
            }
        }
    }
}

impl CaptureBackend for KdeCaptureBackend {
    fn capabilities(&self) -> CaptureCapabilities {
        CaptureCapabilities {
            cursor_target: true,
            // KWin 没有可依赖的按应用排除自己的稳定接口；首版由 App 隐藏/恢复自身普通窗口。
            excludes_own_windows: false,
        }
    }

    fn resolve_target(&mut self, target: CaptureTarget) -> Result<DisplayInfo, CaptureError> {
        let displays = self.list_displays()?;
        match target {
            CaptureTarget::Display(id) => displays
                .iter()
                .find(|display| display.id == id)
                .cloned()
                .ok_or(CaptureError::DisplayNotFound(id)),
            CaptureTarget::Named(name) => display_by_name(&displays, &name)
                .cloned()
                .ok_or(CaptureError::DisplayNameNotFound(name)),
            CaptureTarget::Auto => {
                let cursor = self
                    .cursor_position()?
                    .ok_or_else(|| CaptureError::Unavailable("cursor position unavailable".into()))?;
                display_at(&displays, cursor)
                    .cloned()
                    .ok_or(CaptureError::CursorOutsideDisplays {
                        x: cursor.x,
                        y: cursor.y,
                    })
            }
        }
    }

    fn displays(&mut self) -> Result<Vec<DisplayInfo>, CaptureError> {
        self.list_displays()
    }

    fn cursor_position(&mut self) -> Result<Option<LogicalPoint>, CaptureError> {
        let value = self
            .bridge
            .query(CURSOR_POSITION_SCRIPT)
            .map_err(kwin_error_to_capture)?;
        parse_cursor_reply(value).map(Some)
    }

    fn capture(&mut self, display: DisplayId) -> Result<Frame, CaptureError> {
        if self.screen_lock.is_locked() {
            diag::log_info("kde", "capture rejected while session is locked");
            return Err(CaptureError::SessionLocked);
        }
        let displays = self.list_displays()?;
        let info = displays
            .into_iter()
            .find(|candidate| candidate.id == display)
            .ok_or(CaptureError::DisplayNotFound(display))?;
        let output_name = info.name.clone().ok_or_else(|| CaptureError::CaptureFailed {
            display,
            message: "display has no KWin output name".into(),
        })?;

        let (read_fd, write_fd) = create_pipe()?;
        let (reader_tx, reader_rx) = mpsc::channel();
        let reader = thread::Builder::new()
            .name("snapflow-kwin-pipe".into())
            .spawn(move || {
                let mut file = File::from(read_fd);
                let mut data = Vec::new();
                let outcome = file
                    .read_to_end(&mut data)
                    .map(|_| data)
                    .map_err(|error| error.to_string());
                let _ = reader_tx.send(outcome);
            })
            .map_err(|error| {
                CaptureError::Unavailable(format!(
                    "failed to start ScreenShot2 pipe reader thread: {error}"
                ))
            })?;

        let metadata = match self.bridge.capture_screen(
            output_name.clone(),
            write_fd,
            DEFAULT_SCRIPT_TIMEOUT,
        ) {
            Ok(metadata) => metadata,
            Err(error) => {
                // 写端已随命令释放，读取线程会在 EOF 后自行结束。
                let _ = reader;
                return Err(kwin_error_to_capture_with_stage(error, "KWin ScreenShot2"));
            }
        };
        if let Some(captured_screen) = metadata.screen.as_deref()
            && captured_screen != output_name
        {
            let _ = reader;
            return Err(CaptureError::CaptureFailed {
                display,
                message: format!(
                    "ScreenShot2 captured screen '{captured_screen}', expected '{output_name}'"
                ),
            });
        }

        let data = match reader_rx.recv_timeout(DEFAULT_SCRIPT_TIMEOUT) {
            Ok(Ok(data)) => data,
            Ok(Err(error)) => {
                let _ = reader;
                return Err(CaptureError::CaptureFailed {
                    display,
                    message: format!("failed reading ScreenShot2 pipe: {error}"),
                });
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = reader;
                return Err(CaptureError::CaptureTimeout {
                    stage: "reading ScreenShot2 pipe",
                });
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = reader;
                return Err(CaptureError::CaptureFailed {
                    display,
                    message: "ScreenShot2 pipe reader exited without data".into(),
                });
            }
        };
        let _ = reader.join();
        shot_to_frame(display, &metadata, data)
    }
}

fn create_pipe() -> Result<(OwnedFd, OwnedFd), CaptureError> {
    let mut fds = [0i32; 2];
    // SAFETY: pipe2 写入两个有效 fd 到局部数组；O_CLOEXEC 防止泄漏给子进程。
    let result = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    if result != 0 {
        return Err(CaptureError::Unavailable(format!(
            "failed to create ScreenShot2 pipe: {}",
            std::io::Error::last_os_error()
        )));
    }
    // SAFETY: fds[0]/fds[1] 是 pipe2 刚创建且当前进程拥有的文件描述符。
    let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    Ok((read_fd, write_fd))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SourceLayout {
    bytes_per_pixel: usize,
    red: usize,
    green: usize,
    blue: usize,
}

/// 把 KWin 返回的 QImage::Format 映射为源像素布局。
///
/// Qt 的 `Format_RGB32/ARGB32/ARGB32_Premultiplied` 按 32 位整数 0xAARRGGBB 存储，
/// 字节序依赖主机端序；其余列出的格式按字节顺序定义，与端序无关。
fn qt_format_layout(format: u32) -> Result<SourceLayout, CaptureError> {
    match format {
        // QImage::Format_RGB32 / ARGB32 / ARGB32_Premultiplied
        4 | 5 | 6 => {
            if cfg!(target_endian = "little") {
                Ok(SourceLayout {
                    bytes_per_pixel: 4,
                    red: 2,
                    green: 1,
                    blue: 0,
                })
            } else {
                Ok(SourceLayout {
                    bytes_per_pixel: 4,
                    red: 1,
                    green: 2,
                    blue: 3,
                })
            }
        }
        // QImage::Format_RGBX8888 / RGBA8888 / RGBA8888_Premultiplied
        16 | 17 | 18 => Ok(SourceLayout {
            bytes_per_pixel: 4,
            red: 0,
            green: 1,
            blue: 2,
        }),
        // QImage::Format_RGB888 / BGR888
        13 => Ok(SourceLayout {
            bytes_per_pixel: 3,
            red: 0,
            green: 1,
            blue: 2,
        }),
        29 => Ok(SourceLayout {
            bytes_per_pixel: 3,
            red: 2,
            green: 1,
            blue: 0,
        }),
        other => Err(CaptureError::UnsupportedPixelFormat(format!(
            "QImage::Format({other}) is not a supported 8-bit SDR pixel layout"
        ))),
    }
}

/// 将 KWin 原始像素转换为 BGRA8 帧并校验尺寸/步长/字节数。
///
/// 所有支持的格式都强制 alpha 为 `0xFF`：屏幕捕获是不透明帧，RGBX/ARGB 源数据的
/// alpha 字节可能未定义，不能原样透传到覆盖层。
pub fn shot_to_frame(
    display: DisplayId,
    metadata: &ScreenShot2Metadata,
    data: Vec<u8>,
) -> Result<Frame, CaptureError> {
    let layout = qt_format_layout(metadata.format)?;
    if metadata.width == 0 || metadata.height == 0 {
        return Err(CaptureError::InvalidFrame(format!(
            "ScreenShot2 returned empty frame {}x{}",
            metadata.width, metadata.height
        )));
    }
    let width = metadata.width as usize;
    let height = metadata.height as usize;
    let stride = metadata.stride as usize;
    let row_bytes = width
        .checked_mul(layout.bytes_per_pixel)
        .ok_or_else(|| CaptureError::InvalidFrame("row byte size overflow".into()))?;
    if stride < row_bytes {
        return Err(CaptureError::InvalidFrame(format!(
            "ScreenShot2 stride {stride} is smaller than row size {row_bytes}"
        )));
    }
    let expected = stride
        .checked_mul(height)
        .ok_or_else(|| CaptureError::InvalidFrame("frame byte size overflow".into()))?;
    if data.len() != expected {
        return Err(CaptureError::InvalidFrame(format!(
            "ScreenShot2 frame byte count mismatch: expected {expected} (stride {stride} x height {height}), got {}",
            data.len()
        )));
    }

    let is_bgra = layout.bytes_per_pixel == 4
        && layout.blue == 0
        && layout.green == 1
        && layout.red == 2;
    let (data, frame_stride) = if is_bgra {
        // 已匹配 BGRA 通道顺序：原地保留 stride，仅把 alpha 强制为不透明。
        let mut data = data;
        for y in 0..height {
            let row = &mut data[y * stride..y * stride + row_bytes];
            for pixel in row.chunks_exact_mut(4) {
                pixel[3] = 0xFF;
            }
        }
        (data, stride)
    } else {
        let target_stride = width
            .checked_mul(4)
            .ok_or_else(|| CaptureError::InvalidFrame("target stride overflow".into()))?;
        let mut out = vec![0u8; target_stride * height];
        for y in 0..height {
            let src_row = &data[y * stride..y * stride + row_bytes];
            let dst_row = &mut out[y * target_stride..(y + 1) * target_stride];
            for x in 0..width {
                let src = &src_row[x * layout.bytes_per_pixel..];
                let dst = &mut dst_row[x * 4..x * 4 + 4];
                dst[0] = src[layout.blue];
                dst[1] = src[layout.green];
                dst[2] = src[layout.red];
                dst[3] = 0xFF;
            }
        }
        (out, target_stride)
    };

    let frame = Frame {
        display,
        width: metadata.width,
        height: metadata.height,
        stride: frame_stride,
        format: PixelFormat::Bgra8,
        data: data.into_boxed_slice(),
        captured_at: Instant::now(),
    };
    frame.validate()?;
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::LogicalRect;

    fn metadata(width: u32, height: u32, stride: u32, format: u32) -> ScreenShot2Metadata {
        ScreenShot2Metadata {
            width,
            height,
            stride,
            format,
            screen: Some("DP-1".into()),
            scale: Some(1.0),
        }
    }

    #[test]
    fn cursor_reply_requires_finite_coordinates() {
        assert_eq!(
            parse_cursor_reply(serde_json::json!({"x": -12.5, "y": 33.25})).unwrap(),
            LogicalPoint::new(-12.5, 33.25)
        );
        assert!(parse_cursor_reply(serde_json::json!({"x": "bad", "y": 1})).is_err());
        assert!(parse_cursor_reply(serde_json::json!(null)).is_err());
    }

    #[test]
    fn screens_reply_builds_stable_display_info_without_pixel_size() {
        let displays = parse_screens_reply(serde_json::json!([
            {"name": "DP-1", "x": 0, "y": 0, "width": 2560, "height": 1440, "scale": 1.5},
            {"name": "", "x": 0, "y": 0, "width": 10, "height": 10, "scale": 1},
            {"name": "HDMI-A-1", "x": -1920, "y": 100, "width": 1920, "height": 1080, "scale": 1}
        ]))
        .unwrap();
        assert_eq!(displays.len(), 2);
        assert_eq!(displays[0].name.as_deref(), Some("DP-1"));
        assert_eq!(displays[0].id, display_id_from_name("DP-1"));
        assert_eq!(
            displays[0].logical_bounds,
            LogicalRect::new(0.0, 0.0, 2560.0, 1440.0)
        );
        assert_eq!(displays[0].pixel_size, None);
        assert_eq!(displays[0].scale, 1.5);
        assert_eq!(displays[1].name.as_deref(), Some("HDMI-A-1"));
        assert_eq!(
            displays[1].logical_bounds,
            LogicalRect::new(-1920.0, 100.0, 1920.0, 1080.0)
        );
    }

    #[test]
    fn screens_reply_rejects_non_positive_geometry() {
        let error = parse_screens_reply(serde_json::json!([
            {"name": "DP-1", "x": 0, "y": 0, "width": 0, "height": 1080, "scale": 1}
        ]))
        .unwrap_err();
        assert!(matches!(error, CaptureError::CaptureFailed { .. }));
    }

    #[test]
    fn kwin_errors_map_to_capture_error_categories() {
        assert!(matches!(
            kwin_error_to_capture(KWinError::unavailable("no bus")),
            CaptureError::Unavailable(_)
        ));
        assert!(matches!(
            kwin_error_to_capture(KWinError::denied("denied")),
            CaptureError::Denied(_)
        ));
        assert!(matches!(
            kwin_error_to_capture(KWinError::timeout("slow")),
            CaptureError::CaptureTimeout {
                stage: "KWin script callback"
            }
        ));
        assert!(matches!(
            kwin_error_to_capture_with_stage(KWinError::timeout("slow"), "KWin ScreenShot2"),
            CaptureError::CaptureTimeout {
                stage: "KWin ScreenShot2"
            }
        ));
    }

    #[test]
    fn rgb32_bgra_is_preserved_with_source_stride_and_opaque_alpha() {
        // 2x2 像素，stride 12 含 4 字节行尾填充；每像素 [B,G,R,X]。
        let data = vec![
            1, 2, 3, 0, 4, 5, 6, 0, 0, 0, 0, 0,
            7, 8, 9, 0, 10, 11, 12, 0, 0, 0, 0, 0,
        ];
        let frame = shot_to_frame(DisplayId(5), &metadata(2, 2, 12, 4), data).unwrap();
        assert_eq!(frame.stride, 12);
        assert_eq!(&frame.data[0..4], &[1, 2, 3, 0xFF]);
        assert_eq!(&frame.data[4..8], &[4, 5, 6, 0xFF]);
        assert_eq!(&frame.data[12..16], &[7, 8, 9, 0xFF]);
        assert_eq!(&frame.data[16..20], &[10, 11, 12, 0xFF]);
        assert_eq!(frame.width, 2);
        assert_eq!(frame.height, 2);
    }

    #[test]
    fn rgba8888_and_rgbx8888_are_reordered_to_bgra_with_ff_alpha() {
        let rgba = vec![1, 2, 3, 4, 5, 6, 7, 8];
        let frame = shot_to_frame(DisplayId(1), &metadata(2, 1, 8, 17), rgba).unwrap();
        assert_eq!(frame.stride, 8);
        assert_eq!(&frame.data[..], &[3, 2, 1, 0xFF, 7, 6, 5, 0xFF]);

        // RGBX8888 的第四字节未定义，仍必须输出不透明 alpha。
        let rgbx = vec![10, 20, 30, 0, 40, 50, 60, 123];
        let frame = shot_to_frame(DisplayId(1), &metadata(2, 1, 8, 16), rgbx).unwrap();
        assert_eq!(&frame.data[..], &[30, 20, 10, 0xFF, 60, 50, 40, 0xFF]);
    }

    #[test]
    fn rgb888_24bpp_is_converted_with_padded_source_stride() {
        // 2x2，stride 8（每行 6 字节数据 + 2 字节填充），格式 Format_BGR888(29)。
        let data = vec![
            1, 2, 3, 4, 5, 6, 9, 9,
            7, 8, 9, 10, 11, 12, 9, 9,
        ];
        let frame = shot_to_frame(DisplayId(2), &metadata(2, 2, 8, 29), data).unwrap();
        assert_eq!(frame.stride, 8);
        assert_eq!(&frame.data[0..4], &[1, 2, 3, 0xFF]);
        assert_eq!(&frame.data[4..8], &[4, 5, 6, 0xFF]);
        assert_eq!(&frame.data[8..12], &[7, 8, 9, 0xFF]);
        assert_eq!(&frame.data[12..16], &[10, 11, 12, 0xFF]);
    }

    #[test]
    fn rejects_unsupported_hdr_formats_with_detected_format_number() {
        let error = shot_to_frame(DisplayId(1), &metadata(1, 1, 4, 30), vec![0; 4]).unwrap_err();
        assert!(matches!(error, CaptureError::UnsupportedPixelFormat(_)));
        assert!(error.to_string().contains("30"));
    }

    #[test]
    fn rejects_bad_stride_and_byte_count() {
        let bad_stride = shot_to_frame(
            DisplayId(1),
            &metadata(2, 1, 4, 4),
            vec![0; 8],
        )
        .unwrap_err();
        assert!(matches!(bad_stride, CaptureError::InvalidFrame(_)));

        let short = shot_to_frame(
            DisplayId(1),
            &metadata(2, 1, 8, 4),
            vec![0; 7],
        )
        .unwrap_err();
        assert!(matches!(short, CaptureError::InvalidFrame(_)));

        let extra = shot_to_frame(
            DisplayId(1),
            &metadata(2, 1, 8, 4),
            vec![0; 16],
        )
        .unwrap_err();
        assert!(matches!(extra, CaptureError::InvalidFrame(_)));
    }
}
