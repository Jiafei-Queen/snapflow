//! Windows 采集后端：GDI `BitBlt` 按显示器抓取一帧 BGRA8 冻结帧。
//!
//! 调用序列与 `windowctl` 的 Windows 截屏一致：屏幕 DC → 内存 DC →
//! top-down 32bpp DIB 段 → `BitBlt(SRCCOPY | CAPTUREBLT)`。输出直接是
//! 采集层约定的 BGRA8；GDI 不维护 alpha，因此统一把 alpha 刷成不透明。

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::time::Instant;

use windows_sys::Win32::Foundation::{LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetMonitorInfoW, HBITMAP,
    HDC, HGDIOBJ, HMONITOR, MONITORINFO, ReleaseDC, SRCCOPY, SelectObject,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, MONITORINFOF_PRIMARY};

use super::coords::{self, MonitorGeometry, ensure_per_monitor_dpi_awareness};
use crate::capture::{
    CaptureBackend, CaptureCapabilities, CaptureError, CaptureTarget, DisplayId, DisplayInfo,
    Frame, LogicalPoint, PixelFormat, display_by_name,
};

pub struct WindowsCapture;

impl WindowsCapture {
    pub fn new() -> Self {
        ensure_per_monitor_dpi_awareness();
        Self
    }
}

impl CaptureBackend for WindowsCapture {
    fn capabilities(&self) -> CaptureCapabilities {
        CaptureCapabilities {
            cursor_target: true,
            excludes_own_windows: true,
        }
    }

    fn resolve_target(&mut self, target: CaptureTarget) -> Result<DisplayInfo, CaptureError> {
        let records = enumerate_monitors()?;
        match target {
            CaptureTarget::Display(id) => records
                .iter()
                .find(|record| record.id == id)
                .map(monitor_to_display_info)
                .ok_or(CaptureError::DisplayNotFound(id)),
            CaptureTarget::Named(name) => {
                let displays: Vec<DisplayInfo> =
                    records.iter().map(monitor_to_display_info).collect();
                display_by_name(&displays, &name)
                    .cloned()
                    .ok_or(CaptureError::DisplayNameNotFound(name))
            }
            CaptureTarget::Auto => {
                // 混合 DPI 下各屏逻辑矩形不在同一坐标系且可能重叠，必须直接用物理像素矩形命中。
                let point = cursor_physical_position()?;
                resolve_monitor_at(&records, point.x, point.y)
                    .map(monitor_to_display_info)
                    .ok_or(CaptureError::CursorOutsideDisplays {
                        x: f64::from(point.x),
                        y: f64::from(point.y),
                    })
            }
        }
    }

    fn displays(&mut self) -> Result<Vec<DisplayInfo>, CaptureError> {
        let records = enumerate_monitors()?;
        Ok(records.iter().map(monitor_to_display_info).collect())
    }

    fn cursor_position(&mut self) -> Result<Option<LogicalPoint>, CaptureError> {
        let records = enumerate_monitors()?;
        cursor_logical_from_records(&records).map(Some)
    }

    fn capture(&mut self, display: DisplayId) -> Result<Frame, CaptureError> {
        let records = enumerate_monitors()?;
        let record = records
            .iter()
            .find(|record| record.id == display)
            .ok_or(CaptureError::DisplayNotFound(display))?;
        let geometry = record.geometry;
        let data = capture_rect(&geometry)
            .map_err(|message| CaptureError::CaptureFailed { display, message })?;
        let frame = Frame {
            display,
            width: geometry.width as u32,
            height: geometry.height as u32,
            stride: geometry.width as usize * 4,
            format: PixelFormat::Bgra8,
            data: data.into_boxed_slice(),
            captured_at: Instant::now(),
        };
        frame.validate()?;
        Ok(frame)
    }
}

fn monitor_to_display_info(record: &MonitorRecord) -> DisplayInfo {
    DisplayInfo {
        id: record.id,
        name: None,
        logical_bounds: record.geometry.logical_bounds(),
        pixel_size: Some((record.geometry.width as u32, record.geometry.height as u32)),
        scale: record.geometry.scale,
        primary: record.primary,
    }
}

fn cursor_physical_position() -> Result<POINT, CaptureError> {
    let mut point = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut point) } == 0 {
        return Err(CaptureError::Unavailable(format!(
            "GetCursorPos failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    Ok(point)
}

fn resolve_monitor_at(records: &[MonitorRecord], x: i32, y: i32) -> Option<&MonitorRecord> {
    records.iter().find(|record| record.geometry.contains(x, y))
}

fn cursor_logical_from_records(records: &[MonitorRecord]) -> Result<LogicalPoint, CaptureError> {
    let point = cursor_physical_position()?;
    let geometry: Vec<MonitorGeometry> = records.iter().map(|r| r.geometry).collect();
    coords::cursor_logical_point(&geometry, point.x, point.y).ok_or_else(|| {
        CaptureError::CursorOutsideDisplays {
            x: f64::from(point.x),
            y: f64::from(point.y),
        }
    })
}

struct MonitorRecord {
    id: DisplayId,
    geometry: MonitorGeometry,
    primary: bool,
}

fn handle_id(handle: HMONITOR) -> DisplayId {
    DisplayId(handle as usize as u64)
}

fn enumerate_monitors() -> Result<Vec<MonitorRecord>, CaptureError> {
    let mut handles: Vec<HMONITOR> = Vec::new();
    let ok = unsafe {
        EnumDisplayMonitors(
            null_mut(),
            null(),
            Some(enum_monitor_proc),
            (&mut handles as *mut Vec<HMONITOR>) as LPARAM,
        )
    };
    if ok == 0 {
        return Err(CaptureError::Unavailable(format!(
            "EnumDisplayMonitors failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    if handles.is_empty() {
        return Err(CaptureError::Unavailable("no displays available".into()));
    }

    let mut records = Vec::with_capacity(handles.len());
    for handle in handles {
        let mut info: MONITORINFO = unsafe { zeroed() };
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if unsafe { GetMonitorInfoW(handle, &mut info) } == 0 {
            return Err(CaptureError::Unavailable(format!(
                "GetMonitorInfoW failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        let width = info.rcMonitor.right - info.rcMonitor.left;
        let height = info.rcMonitor.bottom - info.rcMonitor.top;
        if width <= 0 || height <= 0 {
            return Err(CaptureError::Unavailable(format!(
                "invalid monitor rectangle: {width}x{height}"
            )));
        }
        records.push(MonitorRecord {
            id: handle_id(handle),
            geometry: MonitorGeometry {
                left: info.rcMonitor.left,
                top: info.rcMonitor.top,
                width,
                height,
                scale: monitor_scale(handle),
            },
            primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
        });
    }
    Ok(records)
}

unsafe extern "system" fn enum_monitor_proc(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> i32 {
    // SAFETY: lparam 指向调用栈上仍然存活的 `Vec<HMONITOR>`。
    let handles = unsafe { &mut *(lparam as *mut Vec<HMONITOR>) };
    handles.push(monitor);
    1
}

fn monitor_scale(handle: HMONITOR) -> f32 {
    let mut dpi_x = 96u32;
    let mut dpi_y = 96u32;
    let hr = unsafe { GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    if hr == 0 && dpi_x > 0 {
        dpi_x as f32 / 96.0
    } else {
        1.0
    }
}

/// 屏幕 DC，作用域结束时归还。
struct ScreenDc(HDC);

impl Drop for ScreenDc {
    fn drop(&mut self) {
        unsafe {
            ReleaseDC(null_mut(), self.0);
        }
    }
}

/// 内存 DC，作用域结束时删除。
struct MemoryDc(HDC);

impl Drop for MemoryDc {
    fn drop(&mut self) {
        unsafe {
            DeleteDC(self.0);
        }
    }
}

/// 选入内存 DC 的 DIB 段；析构时先恢复原对象再删除位图。
struct Dib {
    mem_dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            if !self.previous.is_null() {
                SelectObject(self.mem_dc, self.previous);
            }
            DeleteObject(self.bitmap);
        }
    }
}

fn capture_rect(geometry: &MonitorGeometry) -> Result<Vec<u8>, String> {
    let width = geometry.width;
    let height = geometry.height;
    if width <= 0 || height <= 0 {
        return Err(format!("invalid capture size: {width}x{height}"));
    }

    // SAFETY: 所有 GDI 句柄都由下方的 RAII 守卫持有，作用域结束按位图、内存 DC、
    // 屏幕 DC 的逆序释放；读取的像素内存来自已选入 DIB 且仍然存活的位图。
    unsafe {
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return Err(format!("GetDC failed: {}", std::io::Error::last_os_error()));
        }
        let screen = ScreenDc(screen);

        let mem = CreateCompatibleDC(screen.0);
        if mem.is_null() {
            return Err(format!(
                "CreateCompatibleDC failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let mem = MemoryDc(mem);

        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // 负高度表示 top-down DIB，内存行序与图像行序一致。
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bits: *mut c_void = null_mut();
        let bitmap = CreateDIBSection(mem.0, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() || bits.is_null() {
            return Err(format!(
                "CreateDIBSection failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let previous = SelectObject(mem.0, bitmap);
        let dib = Dib {
            mem_dc: mem.0,
            bitmap,
            previous,
        };

        // CAPTUREBLT 把分层窗口一起合成进来；个别显示驱动拒绝该标志时退回纯 SRCCOPY。
        let mut copied = BitBlt(
            dib.mem_dc,
            0,
            0,
            width,
            height,
            screen.0,
            geometry.left,
            geometry.top,
            SRCCOPY | CAPTUREBLT,
        );
        if copied == 0 {
            copied = BitBlt(
                dib.mem_dc,
                0,
                0,
                width,
                height,
                screen.0,
                geometry.left,
                geometry.top,
                SRCCOPY,
            );
        }
        if copied == 0 {
            return Err(format!(
                "BitBlt failed at ({}, {}) {width}x{height}: {}",
                geometry.left,
                geometry.top,
                std::io::Error::last_os_error()
            ));
        }

        let len = width as usize * height as usize * 4;
        let source = std::slice::from_raw_parts(bits.cast::<u8>(), len);
        let mut data = vec![0u8; len];
        for (dst, src) in data.chunks_exact_mut(4).zip(source.chunks_exact(4)) {
            dst[0] = src[0];
            dst[1] = src[1];
            dst[2] = src[2];
            // GDI 位图的 alpha 未定义，统一视为不透明，避免 Slint 合成出透明黑块。
            dst[3] = 0xff;
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_ids_are_nonzero_for_valid_handles() {
        let handle = 0x1234 as usize as HMONITOR;
        assert_eq!(handle_id(handle), DisplayId(0x1234));
    }

    #[test]
    fn resolve_monitor_at_handles_overlapping_mixed_dpi_logical_bounds() {
        let records = [
            MonitorRecord {
                id: DisplayId(1),
                geometry: MonitorGeometry {
                    left: 0,
                    top: 0,
                    width: 2560,
                    height: 1440,
                    scale: 1.0,
                },
                primary: true,
            },
            MonitorRecord {
                id: DisplayId(2),
                geometry: MonitorGeometry {
                    left: 2560,
                    top: 0,
                    width: 1920,
                    height: 1080,
                    scale: 1.5,
                },
                primary: false,
            },
        ];
        // 右屏物理 (2600, 100) 换算为 1.5x 逻辑坐标是 (1733.3, 66.7)，与主屏逻辑区间重叠，
        // 物理坐标匹配应精确命中右屏。
        let resolved = resolve_monitor_at(&records, 2600, 100).unwrap();
        assert_eq!(resolved.id, DisplayId(2));
        assert_eq!(
            resolve_monitor_at(&records, 100, 100).unwrap().id,
            DisplayId(1)
        );
        assert!(resolve_monitor_at(&records, 5000, 100).is_none());
    }
}
