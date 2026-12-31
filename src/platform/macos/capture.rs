//! macOS 采集后端。

use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::{AnyThread, available};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayMode, CGError, CGEvent,
    CGGetActiveDisplayList, CGImage, CGMainDisplayID, CGPreflightScreenCaptureAccess,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCCaptureDynamicRange, SCCaptureResolutionType, SCContentFilter, SCScreenshotManager,
    SCShareableContent, SCStreamConfiguration, SCStreamErrorCode, SCStreamErrorDomain, SCWindow,
};

use super::pixels::extract_frame;
use crate::capture::{
    CaptureBackend, CaptureCapabilities, CaptureError, CaptureTarget, DisplayId, DisplayInfo,
    Frame, LogicalPoint, LogicalRect, display_at, display_by_name,
};

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);

pub struct MacosCapture;

impl MacosCapture {
    pub fn new() -> Self {
        Self
    }
}

impl CaptureBackend for MacosCapture {
    fn capabilities(&self) -> CaptureCapabilities {
        CaptureCapabilities {
            cursor_target: true,
            excludes_own_windows: true,
        }
    }

    fn resolve_target(&mut self, target: CaptureTarget) -> Result<DisplayInfo, CaptureError> {
        let displays = enumerate_displays()?;
        match target {
            CaptureTarget::Display(id) => displays
                .into_iter()
                .find(|display| display.id == id)
                .ok_or(CaptureError::DisplayNotFound(id)),
            CaptureTarget::Named(name) => display_by_name(&displays, &name)
                .cloned()
                .ok_or(CaptureError::DisplayNameNotFound(name)),
            CaptureTarget::Auto => {
                let point = cursor_position()?;
                display_at(&displays, point)
                    .cloned()
                    .ok_or(CaptureError::CursorOutsideDisplays {
                        x: point.x,
                        y: point.y,
                    })
            }
        }
    }

    fn displays(&mut self) -> Result<Vec<DisplayInfo>, CaptureError> {
        enumerate_displays()
    }

    fn cursor_position(&mut self) -> Result<Option<LogicalPoint>, CaptureError> {
        cursor_position().map(Some)
    }

    fn capture(&mut self, display: DisplayId) -> Result<Frame, CaptureError> {
        capture_display(display)
    }
}

fn enumerate_displays() -> Result<Vec<DisplayInfo>, CaptureError> {
    let mut count: u32 = 0;
    let error = unsafe { CGGetActiveDisplayList(0, std::ptr::null_mut(), &mut count) };
    if error != CGError::Success {
        return Err(CaptureError::Unavailable(format!(
            "failed to enumerate displays: CGError {}",
            error.0
        )));
    }
    if count == 0 {
        return Err(CaptureError::Unavailable("no displays available".into()));
    }

    let mut ids = vec![0 as CGDirectDisplayID; count as usize];
    let error = unsafe { CGGetActiveDisplayList(count, ids.as_mut_ptr(), &mut count) };
    if error != CGError::Success {
        return Err(CaptureError::Unavailable(format!(
            "failed to read display list: CGError {}",
            error.0
        )));
    }
    ids.truncate(count as usize);

    let main = CGMainDisplayID();
    let mut displays = Vec::with_capacity(ids.len());
    for id in ids {
        let display_id = DisplayId(u64::from(id));
        let bounds = CGDisplayBounds(id);
        if bounds.size.width <= 0.0 || bounds.size.height <= 0.0 {
            return Err(CaptureError::CaptureFailed {
                display: display_id,
                message: format!(
                    "invalid display logical size: {}×{}",
                    bounds.size.width, bounds.size.height
                ),
            });
        }
        let (pixel_width, pixel_height) = display_pixel_size(id)?;
        displays.push(DisplayInfo {
            id: display_id,
            name: None,
            logical_bounds: LogicalRect::new(
                bounds.origin.x,
                bounds.origin.y,
                bounds.size.width,
                bounds.size.height,
            ),
            pixel_size: Some((pixel_width, pixel_height)),
            scale: (pixel_width as f64 / bounds.size.width) as f32,
            primary: id == main,
        });
    }
    Ok(displays)
}

fn display_pixel_size(id: CGDirectDisplayID) -> Result<(u32, u32), CaptureError> {
    let display = DisplayId(u64::from(id));
    let mode = CGDisplayCopyDisplayMode(id).ok_or_else(|| CaptureError::CaptureFailed {
        display,
        message: "failed to read current display mode".into(),
    })?;
    let mode: &CGDisplayMode = &mode;
    let width = CGDisplayMode::pixel_width(Some(mode));
    let height = CGDisplayMode::pixel_height(Some(mode));
    let width = u32::try_from(width).map_err(|_| CaptureError::CaptureFailed {
        display,
        message: format!("display mode pixel width too large: {width}"),
    })?;
    let height = u32::try_from(height).map_err(|_| CaptureError::CaptureFailed {
        display,
        message: format!("display mode pixel height too large: {height}"),
    })?;
    if width == 0 || height == 0 {
        return Err(CaptureError::CaptureFailed {
            display,
            message: format!("invalid display mode pixel size: {width}×{height}"),
        });
    }
    Ok((width, height))
}

fn cursor_position() -> Result<LogicalPoint, CaptureError> {
    let event = CGEvent::new(None)
        .ok_or_else(|| CaptureError::Unavailable("failed to read cursor position".into()))?;
    let event: &CGEvent = &event;
    let point = CGEvent::location(Some(event));
    Ok(LogicalPoint::new(point.x, point.y))
}

fn capture_display(display: DisplayId) -> Result<Frame, CaptureError> {
    if !CGPreflightScreenCaptureAccess() {
        return Err(CaptureError::PermissionNotGranted);
    }
    let cg_id = CGDirectDisplayID::try_from(display.0)
        .map_err(|_| CaptureError::DisplayNotFound(display))?;
    let target = display_pixel_size(cg_id)?;
    let (tx, rx) = mpsc::channel::<Result<Frame, CaptureError>>();

    let shareable_block = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            if let Err(error) = begin_capture(display, cg_id, target, content, error, tx.clone()) {
                let _ = tx.send(Err(error));
            }
        },
    );
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            false,
            true,
            &shareable_block,
        );
    }

    match rx.recv_timeout(CAPTURE_TIMEOUT) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(CaptureError::CaptureTimeout {
            stage: "ScreenCaptureKit",
        }),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(CaptureError::Unavailable(
            "ScreenCaptureKit callback channel closed".into(),
        )),
    }
}

fn begin_capture(
    display: DisplayId,
    cg_id: CGDirectDisplayID,
    target: (u32, u32),
    content: *mut SCShareableContent,
    error: *mut NSError,
    tx: Sender<Result<Frame, CaptureError>>,
) -> Result<(), CaptureError> {
    if !error.is_null() {
        return Err(map_shareable_error(error));
    }
    if content.is_null() {
        return Err(CaptureError::ShareableContentFailed(
            "ScreenCaptureKit returned empty content".into(),
        ));
    }

    // SAFETY: `content` 非空，且仅在本次回调内使用。
    let content = unsafe { &*content };
    // SAFETY: 返回的数组由 `content` 持有，回调期间有效。
    let displays = unsafe { content.displays() };
    let mut sc_display = None;
    for index in 0..displays.count() {
        let candidate = displays.objectAtIndex(index);
        // SAFETY: `displayID` 是只读属性。
        if unsafe { candidate.displayID() } == cg_id {
            sc_display = Some(candidate);
            break;
        }
    }
    let sc_display = sc_display.ok_or(CaptureError::DisplayNotFound(display))?;

    let windows = NSArray::<SCWindow>::new();
    // SAFETY: `alloc` 后立即初始化，`sc_display` 在调用期间有效。
    let filter = unsafe {
        SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            &sc_display,
            &windows,
        )
    };
    // SAFETY: `SCStreamConfiguration::new` 创建默认配置对象。
    let config = unsafe { SCStreamConfiguration::new() };
    // SAFETY: 配置对象在本次调用期间独占，属性写入均为有效类型。
    unsafe {
        config.setWidth(target.0 as usize);
        config.setHeight(target.1 as usize);
        config.setShowsCursor(false);
        config.setCaptureResolution(SCCaptureResolutionType::Best);
        if available!(macos = 15.0) {
            config.setCaptureDynamicRange(SCCaptureDynamicRange::SDR);
        }
    }

    let keep_alive = (sc_display.clone(), filter.clone(), config.clone());
    let capture_block = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        // 捕获对象在回调结束前保持存活。
        let _keep_alive = &keep_alive;
        let captured_at = Instant::now();
        let result = if !error.is_null() {
            Err(map_capture_error(error, display))
        } else if image.is_null() {
            Err(CaptureError::CaptureFailed {
                display,
                message: "ScreenCaptureKit returned empty image".into(),
            })
        } else {
            // SAFETY: `image` 非空，且仅在本次回调内使用。
            let image = unsafe { &*image };
            extract_frame(display, image, target, captured_at)
        };
        let _ = tx.send(result);
    });
    // SAFETY: 过滤器与配置有效，回调对象在调用期间存活。
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &config,
            Some(&capture_block),
        );
    }
    Ok(())
}

fn map_shareable_error(error: *mut NSError) -> CaptureError {
    if is_user_declined(error) {
        CaptureError::PermissionDenied
    } else {
        CaptureError::ShareableContentFailed(ns_error_message(error))
    }
}

fn map_capture_error(error: *mut NSError, display: DisplayId) -> CaptureError {
    if is_user_declined(error) {
        CaptureError::PermissionDenied
    } else {
        CaptureError::CaptureFailed {
            display,
            message: ns_error_message(error),
        }
    }
}

fn is_user_declined(error: *mut NSError) -> bool {
    if error.is_null() {
        return false;
    }
    // SAFETY: `error` 非空。
    let error = unsafe { &*error };
    // SAFETY: 系统提供的只读静态字符串。
    let stream_error_domain = unsafe { SCStreamErrorDomain };
    error.domain().isEqualToString(stream_error_domain)
        && error.code() == SCStreamErrorCode::UserDeclined.0
}

fn ns_error_message(error: *mut NSError) -> String {
    if error.is_null() {
        return "unknown error".into();
    }
    // SAFETY: `error` 非空。
    let error = unsafe { &*error };
    let description = error.localizedDescription();
    let domain = error.domain();
    format!(
        "{} (domain: {}, code: {})",
        &*description,
        &*domain,
        error.code()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerate_displays_is_consistent() {
        let displays = enumerate_displays().expect("there should be at least one active display");
        assert!(!displays.is_empty());
        for display in &displays {
            assert!(display.logical_bounds.width > 0.0);
            assert!(display.logical_bounds.height > 0.0);
            let (pixel_w, pixel_h) = display
                .pixel_size
                .expect("macOS display enumeration should report pixel_size");
            assert!(pixel_w > 0);
            assert!(pixel_h > 0);
            assert!(display.scale > 0.0);
        }
    }

    #[test]
    fn cursor_position_is_finite() {
        let point = cursor_position().expect("failed to read cursor position");
        assert!(point.x.is_finite());
        assert!(point.y.is_finite());
    }
}
