//! Slint 窗口呈现的共享运行时（每线程单例）。
//!
//! macOS 的 `makeKeyAndOrderFront:` 钩子与 `PENDING_PRESENTATION`、`PREVIOUS_APP`、
//! `CURSOR_HIDDEN`，以及 Windows 的 `PENDING` 重试、`PREVIOUS_FOREGROUND`、单槽 `FOCUS`
//! 钩子都是线程局部共享状态。`OverlayHost` 与 `AppWindowHost` 必须共享同一运行时实例，
//! 避免待呈现队列或焦点归还状态分裂。

use std::cell::RefCell;
use std::rc::Rc;

use crate::capture::LogicalRect;
use crate::platform::contract::{
    DismissFocus, OverlayError, PresentationKind, WindowError, WindowGeometry,
};
use crate::platform::window::WindowError as LegacyWindowError;

/// 焦点丢失监听守卫；释放时自动注销平台侧观察器。
pub struct FocusGuard {
    #[allow(dead_code)]
    #[cfg(target_os = "macos")]
    inner: Option<crate::platform::macos::window::FocusObserver>,
    #[allow(dead_code)]
    #[cfg(target_os = "windows")]
    inner: Option<crate::platform::windows::window::FocusObserver>,
    #[allow(dead_code)]
    on_drop: Option<Box<dyn FnOnce()>>,
}

impl FocusGuard {
    pub fn noop() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            inner: None,
            #[cfg(target_os = "windows")]
            inner: None,
            on_drop: None,
        }
    }

    pub fn from_cleanup(on_drop: impl FnOnce() + 'static) -> Self {
        Self {
            #[cfg(target_os = "macos")]
            inner: None,
            #[cfg(target_os = "windows")]
            inner: None,
            on_drop: Some(Box::new(on_drop)),
        }
    }
}

impl Drop for FocusGuard {
    fn drop(&mut self) {
        if let Some(cleanup) = self.on_drop.take() {
            cleanup();
        }
    }
}

struct RuntimeState {
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    fallback_present_cancel: Option<Rc<std::cell::Cell<bool>>>,
    _private: (),
}

impl Drop for RuntimeState {
    fn drop(&mut self) {
        // 确保异常退出或运行时析构时恢复进程级光标状态（macOS NSCursor）。
        restore_cursor_native();
    }
}

thread_local! {
    static THREAD_RUNTIME: Rc<RefCell<RuntimeState>> = Rc::new(RefCell::new(RuntimeState {
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        fallback_present_cancel: None,
        _private: (),
    }));
}

/// 每线程共享的 Slint 窗口呈现运行时句柄。
///
/// 通过 `SlintWindowRuntime::current()` 获取的多个句柄始终指向同一份线程局部状态，
/// 供覆盖层宿主与普通窗口宿主共同使用。
#[derive(Clone)]
pub struct SlintWindowRuntime {
    state: Rc<RefCell<RuntimeState>>,
}

impl SlintWindowRuntime {
    pub fn current() -> Self {
        let state = THREAD_RUNTIME.with(Rc::clone);
        Self { state }
    }

    #[cfg(test)]
    pub(crate) fn shares_state_with(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.state, &other.state)
    }

    pub fn prepare_app(&self) -> Result<(), WindowError> {
        let _guard = self.state.borrow();
        #[cfg(target_os = "macos")]
        {
            crate::platform::macos::window::prepare_app().map_err(map_window_error)
        }
        #[cfg(target_os = "windows")]
        {
            crate::platform::windows::window::prepare_app().map_err(map_window_error)
        }
        #[cfg(target_os = "linux")]
        {
            crate::platform::linux::window::prepare_app()
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            Err(WindowError::unsupported("prepare_app"))
        }
    }

    /// 按目标显示器的逻辑坐标与缩放设置窗口几何。
    ///
    /// Windows 使用物理像素定位，避免跨 DPI 显示器换算偏差；其他平台保持逻辑坐标语义。
    pub fn set_window_geometry(&self, window: &slint::Window, geometry: WindowGeometry) {
        let _guard = self.state.borrow();
        let bounds = geometry.bounds;
        #[cfg(target_os = "windows")]
        {
            let scale = f64::from(geometry.scale.max(0.5));
            window.set_size(slint::PhysicalSize::new(
                (bounds.width * scale).round().max(1.0) as u32,
                (bounds.height * scale).round().max(1.0) as u32,
            ));
            window.set_position(slint::PhysicalPosition::new(
                (bounds.x * scale).round() as i32,
                (bounds.y * scale).round() as i32,
            ));
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = geometry.scale;
            window.set_size(slint::LogicalSize::new(
                bounds.width as f32,
                bounds.height as f32,
            ));
            window.set_position(slint::LogicalPosition::new(
                bounds.x as f32,
                bounds.y as f32,
            ));
        }
    }

    pub fn queue_overlay_presentation(
        &self,
        window: &slint::Window,
        bounds: LogicalRect,
        scale: f32,
        on_presented: impl FnOnce(Result<(), WindowError>) + 'static,
    ) -> Result<(), WindowError> {
        let _guard = self.state.borrow();
        #[cfg(target_os = "macos")]
        {
            crate::platform::macos::window::queue_overlay_presentation(
                window,
                bounds,
                scale,
                move |result| on_presented(result.map_err(map_window_error)),
            )
            .map_err(map_window_error)
        }
        #[cfg(target_os = "windows")]
        {
            crate::platform::windows::window::queue_overlay_presentation(
                window,
                bounds,
                scale,
                move |result| on_presented(result.map_err(map_window_error)),
            )
            .map_err(map_window_error)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = (window, bounds, scale, on_presented);
            Err(WindowError::unsupported("queue_overlay_presentation"))
        }
    }

    pub fn queue_presentation(
        &self,
        window: &slint::Window,
        kind: PresentationKind,
        geometry: Option<WindowGeometry>,
        on_presented: impl FnOnce(Result<(), WindowError>) + 'static,
    ) -> Result<(), WindowError> {
        if let Some(geometry) = geometry {
            self.set_window_geometry(window, geometry);
        }
        let _guard = self.state.borrow();
        #[cfg(target_os = "macos")]
        {
            let callback =
                move |result: Result<(), LegacyWindowError>| on_presented(result.map_err(map_window_error));
            match kind {
                PresentationKind::Dialog => {
                    crate::platform::macos::window::queue_dialog_presentation(window, callback)
                        .map_err(map_window_error)
                }
                PresentationKind::Console => {
                    crate::platform::macos::window::queue_console_presentation(window, callback)
                        .map_err(map_window_error)
                }
                PresentationKind::Hud => {
                    drop(callback);
                    crate::platform::macos::window::queue_hud_presentation(window)
                        .map_err(map_window_error)
                }
            }
        }
        #[cfg(target_os = "windows")]
        {
            let callback =
                move |result: Result<(), LegacyWindowError>| on_presented(result.map_err(map_window_error));
            match kind {
                PresentationKind::Dialog => {
                    crate::platform::windows::window::queue_dialog_presentation(window, callback)
                        .map_err(map_window_error)
                }
                PresentationKind::Console => {
                    crate::platform::windows::window::queue_console_presentation(window, callback)
                        .map_err(map_window_error)
                }
                PresentationKind::Hud => {
                    drop(callback);
                    crate::platform::windows::window::queue_hud_presentation(window)
                        .map_err(map_window_error)
                }
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            drop(_guard);
            let _ = window;
            match kind {
                PresentationKind::Console | PresentationKind::Dialog => {
                    let cancelled = Rc::new(std::cell::Cell::new(false));
                    {
                        let mut state = self.state.borrow_mut();
                        if let Some(previous) = state.fallback_present_cancel.replace(cancelled.clone())
                        {
                            previous.set(true);
                        }
                    }
                    let mut callback = Some(on_presented);
                    let state_rc = self.state.clone();
                    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                        if cancelled.get() {
                            return;
                        }
                        {
                            let mut state = state_rc.borrow_mut();
                            if state
                                .fallback_present_cancel
                                .as_ref()
                                .is_some_and(|current| Rc::ptr_eq(current, &cancelled))
                            {
                                state.fallback_present_cancel = None;
                            }
                        }
                        if let Some(cb) = callback.take() {
                            cb(Ok(()));
                        }
                    });
                    Ok(())
                }
                PresentationKind::Hud => {
                    let _ = on_presented;
                    Err(WindowError::unsupported("queue_hud_presentation"))
                }
            }
        }
    }

    pub fn cancel_queued_presentation(&self) {
        #[cfg(target_os = "macos")]
        {
            let _guard = self.state.borrow();
            crate::platform::macos::window::cancel_queued_presentation();
        }
        #[cfg(target_os = "windows")]
        {
            let _guard = self.state.borrow();
            crate::platform::windows::window::cancel_queued_presentation();
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let mut state = self.state.borrow_mut();
            if let Some(cancel) = state.fallback_present_cancel.take() {
                cancel.set(true);
            }
        }
    }

    pub fn focus_window(&self, window: &slint::Window) -> Result<(), WindowError> {
        let _guard = self.state.borrow();
        #[cfg(target_os = "macos")]
        {
            crate::platform::macos::window::focus_window(window).map_err(map_window_error)
        }
        #[cfg(target_os = "windows")]
        {
            crate::platform::windows::window::focus_window(window).map_err(map_window_error)
        }
        #[cfg(target_os = "linux")]
        {
            crate::platform::linux::window::focus_window(window)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = window;
            Err(WindowError::unsupported("focus_window"))
        }
    }

    pub fn begin_window_drag(&self, window: &slint::Window) -> Result<(), WindowError> {
        let _guard = self.state.borrow();
        #[cfg(target_os = "macos")]
        {
            crate::platform::macos::window::begin_window_drag(window).map_err(map_window_error)
        }
        #[cfg(target_os = "windows")]
        {
            crate::platform::windows::window::begin_window_drag(window).map_err(map_window_error)
        }
        #[cfg(target_os = "linux")]
        {
            crate::platform::linux::window::begin_window_drag(window)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = window;
            Err(WindowError::unsupported("begin_window_drag"))
        }
    }

    pub fn prepare_hide_own_windows(&self) -> Result<(), WindowError> {
        let _guard = self.state.borrow();
        #[cfg(target_os = "linux")]
        {
            crate::platform::linux::window::prepare_hide_own_windows()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Ok(())
        }
    }

    pub fn sync_hidden_windows(&self) -> Result<(), WindowError> {
        let _guard = self.state.borrow();
        #[cfg(target_os = "linux")]
        {
            crate::platform::linux::window::sync_hidden_windows()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Ok(())
        }
    }

    pub fn set_activation_token(&self, token: Option<String>) {
        let _guard = self.state.borrow();
        #[cfg(target_os = "linux")]
        {
            crate::platform::linux::window::set_activation_token(token);
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = token;
        }
    }

    pub fn initial_cursor_position(&self, bounds: LogicalRect, scale: f32) -> Option<(f32, f32)> {
        let _guard = self.state.borrow();
        #[cfg(target_os = "macos")]
        {
            crate::platform::macos::window::initial_cursor_position(bounds, scale)
        }
        #[cfg(target_os = "windows")]
        {
            crate::platform::windows::window::initial_cursor_position(bounds, scale)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = (bounds, scale);
            None
        }
    }

    pub fn restore_cursor(&self) {
        let _guard = self.state.borrow();
        restore_cursor_native();
    }

    pub fn observe_focus_loss(
        &self,
        window: &slint::Window,
        on_lost: impl Fn() + 'static,
    ) -> Result<FocusGuard, WindowError> {
        let _guard = self.state.borrow();
        #[cfg(target_os = "macos")]
        {
            let inner = crate::platform::macos::window::observe_focus_loss(window, on_lost)
                .map_err(map_window_error)?;
            Ok(FocusGuard {
                inner: Some(inner),
                on_drop: None,
            })
        }
        #[cfg(target_os = "windows")]
        {
            let inner = crate::platform::windows::window::observe_focus_loss(window, on_lost)
                .map_err(map_window_error)?;
            Ok(FocusGuard {
                inner: Some(inner),
                on_drop: None,
            })
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = (window, on_lost);
            Err(WindowError::unsupported("observe_focus_loss"))
        }
    }

    pub fn restore_previous_app(&self) {
        let _guard = self.state.borrow();
        #[cfg(target_os = "macos")]
        crate::platform::macos::window::restore_previous_app();
        #[cfg(target_os = "windows")]
        crate::platform::windows::window::restore_previous_app();
    }

    /// 结束覆盖层呈现后的平台收尾：恢复系统光标，并按 `DismissFocus` 决定是否归还前台应用。
    pub fn finish_overlay_dismiss(&self, focus: DismissFocus) {
        self.restore_cursor();
        if focus == DismissFocus::RestorePrevious {
            self.restore_previous_app();
        }
    }
}

fn restore_cursor_native() {
    #[cfg(target_os = "macos")]
    crate::platform::macos::window::restore_cursor();
    #[cfg(target_os = "windows")]
    crate::platform::windows::window::restore_cursor();
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
pub(crate) fn map_window_error(error: LegacyWindowError) -> WindowError {
    match error {
        LegacyWindowError::Unsupported(op) => WindowError::unsupported(op),
        LegacyWindowError::Handle(message) | LegacyWindowError::Native(message) => {
            WindowError::failed(message)
        }
    }
}

pub(crate) fn window_to_overlay_error(error: WindowError) -> OverlayError {
    match error {
        WindowError::Unsupported(message) => OverlayError::Unsupported(message),
        WindowError::Unavailable(message) => OverlayError::Unavailable(message),
        WindowError::Denied(message) => OverlayError::Denied(message),
        WindowError::Cancelled(message) => OverlayError::Cancelled(message),
        WindowError::Failed(message) => OverlayError::Failed(message),
    }
}

pub(crate) fn to_legacy_window_error(error: WindowError) -> LegacyWindowError {
    match error {
        WindowError::Unsupported(_) => LegacyWindowError::Unsupported("window operation"),
        WindowError::Unavailable(message)
        | WindowError::Denied(message)
        | WindowError::Cancelled(message)
        | WindowError::Failed(message) => LegacyWindowError::Native(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::contract::ErrorKind;

    #[test]
    fn thread_runtime_handles_share_single_instance() {
        let overlay_view = SlintWindowRuntime::current();
        let app_window_view = SlintWindowRuntime::current();
        assert!(overlay_view.shares_state_with(&app_window_view));
    }

    #[test]
    fn error_mapping_preserves_categories() {
        let unsupported = map_window_error(LegacyWindowError::Unsupported("focus_window"));
        assert_eq!(unsupported.kind(), ErrorKind::Unsupported);
        assert_eq!(
            window_to_overlay_error(unsupported).kind(),
            ErrorKind::Unsupported
        );

        let failed = map_window_error(LegacyWindowError::Handle("missing hwnd".into()));
        assert_eq!(failed.kind(), ErrorKind::Failed);
        assert_eq!(window_to_overlay_error(failed).kind(), ErrorKind::Failed);
    }

    #[test]
    fn focus_guard_runs_cleanup_on_drop() {
        let dropped = Rc::new(std::cell::Cell::new(false));
        let flag = dropped.clone();
        {
            let _guard = FocusGuard::from_cleanup(move || flag.set(true));
            assert!(!dropped.get());
        }
        assert!(dropped.get());
    }
}
