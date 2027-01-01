//! KDE Plasma Wayland 的 Slint 覆盖层平台适配器。
//!
//! Wayland 下 winit 的 `set_outer_position`、`set_window_level`、`focus_window` 为无操作；
//! 这里通过 winit `set_fullscreen(Borderless(目标 monitor))` 请求目标输出全屏，再用
//! KWin 脚本仅定位/激活 SnapFlow 自己的覆盖窗口（PID + app_id + 固定角色标题）。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use winit::window::Fullscreen;

use crate::capture::DisplayInfo;
use crate::platform::contract::window::WindowRole;
use crate::platform::contract::{APP_ID, DismissFocus, OverlayError, OverlayEventSink};
use crate::platform::linux::diag;
use crate::platform::linux::kwin::bridge::KWinBridge;
use crate::platform::linux::kwin::capture::{CURSOR_POSITION_SCRIPT, parse_cursor_reply};
use crate::platform::linux::kwin::window::{
    OverlayActivationRequest, build_activate_overlay_script, build_active_window_script,
    build_cleanup_overlay_script, build_restore_focus_script, kwin_error_to_overlay,
    parse_activation_reply, parse_active_window_reply,
};
use crate::platform::slint_host::FocusGuard;
use crate::platform::slint_host::overlay::{OverlayActivation, SlintOverlayPlatform};

const WINDOW_READY_TIMEOUT: Duration = Duration::from_millis(600);
const ACTIVATION_TIMEOUT: Duration = Duration::from_millis(1500);
const OVERLAY_SCRIPT_TIMEOUT: Duration = Duration::from_millis(1000);

pub struct KdeOverlayPlatform {
    bridge: Option<KWinBridge>,
    target: Option<DisplayInfo>,
    previous_window_id: Option<String>,
    activated_once: bool,
    window_ready: bool,
    window_ready_deadline: Option<Instant>,
    activation_deadline: Option<Instant>,
    monitor_logged: bool,
}

impl KdeOverlayPlatform {
    pub fn new() -> Self {
        Self {
            bridge: None,
            target: None,
            previous_window_id: None,
            activated_once: false,
            window_ready: false,
            window_ready_deadline: None,
            activation_deadline: None,
            monitor_logged: false,
        }
    }

    fn reset_activation_attempt(&mut self) {
        self.window_ready = false;
        self.window_ready_deadline = None;
        self.activation_deadline = None;
        self.monitor_logged = false;
    }

    fn ensure_bridge(&mut self) -> Result<&KWinBridge, OverlayError> {
        if self.bridge.is_none() {
            self.bridge = Some(KWinBridge::shared().map_err(kwin_error_to_overlay)?);
        }
        Ok(self.bridge.as_ref().expect("bridge initialized"))
    }

    /// 在覆盖窗口映射前记录当前活动窗口，避免 xdg-toplevel 映射后自动成为 activeWindow
    /// 导致 KWin 脚本只能看到自己而丢失“触发前活动窗口”。
    fn capture_previous_window_id(&mut self) -> Option<String> {
        let bridge = match self.ensure_bridge() {
            Ok(bridge) => bridge.clone(),
            Err(error) => {
                diag::log_info(
                    "overlay",
                    &format!("cannot capture previous active window before overlay: {error}"),
                );
                return None;
            }
        };
        let pid = std::process::id();
        let script = build_active_window_script(pid);
        match bridge.run_script(script, OVERLAY_SCRIPT_TIMEOUT) {
            Ok(value) => parse_active_window_reply(&value),
            Err(error) => {
                diag::log_info(
                    "overlay",
                    &format!("cannot query previous active window before overlay: {error}"),
                );
                None
            }
        }
    }
}

impl SlintOverlayPlatform for KdeOverlayPlatform {
    fn initial_cursor_position(&self, display: &DisplayInfo) -> Option<(f32, f32)> {
        let bridge = self
            .bridge
            .clone()
            .or_else(|| KWinBridge::shared().ok())?;
        let value = bridge
            .run_script(CURSOR_POSITION_SCRIPT, OVERLAY_SCRIPT_TIMEOUT)
            .ok()?;
        let cursor = parse_cursor_reply(value).ok()?;
        let bounds = display.logical_bounds;
        if bounds.contains(cursor) {
            Some((
                (cursor.x - bounds.x) as f32,
                (cursor.y - bounds.y) as f32,
            ))
        } else {
            None
        }
    }

    fn configure_geometry(&mut self, window: &slint::Window, display: &DisplayInfo) {
        // Wayland 无法在 show() 前定位窗口；先设置逻辑尺寸，随后在 activate_window
        // 请求目标输出全屏并由 KWin 脚本确认落位。
        window.set_size(slint::LogicalSize::new(
            display.logical_bounds.width as f32,
            display.logical_bounds.height as f32,
        ));
    }

    fn prepare_present(
        &mut self,
        _window: &slint::Window,
        display: &DisplayInfo,
        on_presented: Box<dyn FnOnce(Result<(), OverlayError>)>,
    ) -> Result<(), OverlayError> {
        self.target = Some(display.clone());
        self.previous_window_id = self.capture_previous_window_id();
        self.activated_once = false;
        self.reset_activation_attempt();
        // 激活与目标输出全屏在 SlintOverlayHost 的下一步事件循环中通过
        // `activate_window` 执行（此时窗口已经 show 并映射）。延迟到下一轮事件循环，
        // 让 winit 的 about_to_wait 先创建/映射新建或重新显示的 Wayland 窗口。
        slint::Timer::single_shot(Duration::from_millis(50), move || {
            on_presented(Ok(()));
        });
        Ok(())
    }

    fn cancel_presentation(&mut self) {
        self.target = None;
        self.previous_window_id = None;
        self.activated_once = false;
        self.reset_activation_attempt();
    }

    fn recreate_window_on_present(&self) -> bool {
        true
    }

    fn uses_custom_cursor(&self) -> bool {
        false
    }

    fn activate_window(
        &mut self,
        window: &slint::Window,
    ) -> Result<OverlayActivation, OverlayError> {
        let display = self
            .target
            .clone()
            .ok_or_else(|| OverlayError::failed("no target display for KDE overlay"))?;

        // 1. 先让 winit 请求目标输出全屏；窗口对象可能尚未由 winit 创建。
        if !self.window_ready {
            let ready_deadline = *self
                .window_ready_deadline
                .get_or_insert_with(|| Instant::now() + WINDOW_READY_TIMEOUT);
            match window.with_winit_window(|winit_window| {
                let monitor = display.name.as_deref().and_then(|name| {
                    winit_window
                        .available_monitors()
                        .find(|monitor| monitor.name().as_deref() == Some(name))
                });
                let matched = monitor.is_some();
                let fullscreen = match monitor {
                    Some(monitor) => Fullscreen::Borderless(Some(monitor)),
                    None => Fullscreen::Borderless(None),
                };
                winit_window.set_fullscreen(Some(fullscreen));
                matched
            }) {
                Some(matched) => {
                    if !matched && !self.monitor_logged {
                        self.monitor_logged = true;
                        diag::log_info(
                            "overlay",
                            &format!(
                                "winit did not expose monitor name {:?}; relying on KWin script to place overlay",
                                display.name
                            ),
                        );
                    }
                    self.window_ready = true;
                    self.activation_deadline =
                        Some(Instant::now() + ACTIVATION_TIMEOUT);
                }
                None => {
                    if Instant::now() >= ready_deadline {
                        return Err(OverlayError::failed(
                            "winit overlay window was not ready for KDE fullscreen",
                        ));
                    }
                    return Ok(OverlayActivation::Pending);
                }
            }
        }

        // 2. 通过 KWin 脚本定位/全屏/置顶并激活自己的覆盖窗口；窗口映射可能有延迟，
        //    每次事件循环重试一次“未找到”。
        let pid = std::process::id();
        let request = OverlayActivationRequest {
            pid,
            app_id: APP_ID.into(),
            title: WindowRole::Overlay.title().into(),
            output_name: display.name.clone(),
        };
        let script = build_activate_overlay_script(&request, display.logical_bounds);
        let deadline = *self
            .activation_deadline
            .get_or_insert_with(|| Instant::now() + ACTIVATION_TIMEOUT);
        let value = self
            .ensure_bridge()?
            .run_script(script, OVERLAY_SCRIPT_TIMEOUT)
            .map_err(kwin_error_to_overlay)?;
        let reply = parse_activation_reply(value)?;
        if reply.found {
            if !reply.ok {
                return Err(OverlayError::failed(reply.error.unwrap_or_else(|| {
                    "KWin failed to position the SnapFlow overlay".into()
                })));
            }
            if self.previous_window_id.is_none() {
                self.previous_window_id = reply.previous_window_id;
            }
            let winit_active = window
                .with_winit_window(|winit_window| winit_window.has_focus())
                .unwrap_or(false);
            self.activated_once = reply.active || winit_active;
            diag::log_info(
                "overlay",
                &format!(
                    "activated KDE overlay window active={} previous={}",
                    reply.active,
                    self.previous_window_id.is_some()
                ),
            );
            return Ok(OverlayActivation::Activated);
        }
        if Instant::now() >= deadline {
            return Err(OverlayError::failed(
                "KWin did not find the SnapFlow Overlay window for activation",
            ));
        }
        Ok(OverlayActivation::Pending)
    }

    fn focus_lost_observer(
        &mut self,
        window: &slint::Window,
        on_lost: Box<dyn Fn() + 'static>,
    ) -> Result<FocusGuard, OverlayError> {
        // winit 在 Wayland 上通过键盘 enter/leave 发出 Focused 事件；只有在覆盖层
        // 确实获得过一次焦点后，离开才报告 FocusLost，避免首次映射过渡误取消会话。
        let alive = Arc::new(AtomicBool::new(true));
        let currently_focused = window
            .with_winit_window(|winit_window| winit_window.has_focus())
            .unwrap_or(false);
        let activated_once = Arc::new(AtomicBool::new(self.activated_once || currently_focused));
        let alive_for_event = alive.clone();
        let activated_for_event = activated_once.clone();
        let on_lost = std::sync::Mutex::new(on_lost);
        window.on_winit_window_event(move |_window, event| {
            if !alive_for_event.load(Ordering::SeqCst) {
                return EventResult::Propagate;
            }
            match event {
                winit::event::WindowEvent::Focused(true) => {
                    activated_for_event.store(true, Ordering::SeqCst);
                }
                winit::event::WindowEvent::Focused(false) => {
                    let was_active = activated_for_event.swap(false, Ordering::SeqCst);
                    if was_active
                        && let Ok(callback) = on_lost.lock()
                    {
                        (callback)();
                    }
                }
                _ => {}
            }
            EventResult::Propagate
        });
        let alive_cleanup = alive;
        Ok(FocusGuard::from_cleanup(move || {
            alive_cleanup.store(false, Ordering::SeqCst);
        }))
    }

    fn finish_dismiss(&mut self, focus: DismissFocus) {
        let pid = std::process::id();
        if let Some(bridge) = self.bridge.as_ref() {
            if focus == DismissFocus::RestorePrevious
                && let Some(previous_window_id) = self.previous_window_id.take()
            {
                let restore = build_restore_focus_script(&previous_window_id);
                if let Err(error) = bridge
                    .run_script(restore, OVERLAY_SCRIPT_TIMEOUT)
                    .and_then(|value| {
                        let restored = value
                            .get("restored")
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(false);
                        if restored {
                            diag::log_info("overlay", "restored previous focus window");
                            Ok(())
                        } else {
                            Err(crate::platform::linux::kwin::KWinError::failed(
                                "previous active window is no longer available",
                            ))
                        }
                    })
                {
                    diag::log_info("overlay", &format!("restore previous focus skipped: {error}"));
                }
            }
            let cleanup = build_cleanup_overlay_script(pid, WindowRole::Overlay.title(), APP_ID);
            let _ = bridge.run_script(cleanup, OVERLAY_SCRIPT_TIMEOUT);
        }
        self.target = None;
        self.previous_window_id = None;
        self.activated_once = false;
        self.reset_activation_attempt();
    }
}

/// 为 KDE Wayland 会话创建覆盖层宿主；其他会话沿用默认 Slint 宿主。
pub fn create_overlay_host(
    sink: OverlayEventSink,
) -> Result<Box<dyn crate::platform::contract::OverlayHost>, OverlayError> {
    Ok(Box::new(
        crate::platform::slint_host::SlintOverlayHost::with_platform(
            sink,
            Box::new(KdeOverlayPlatform::new()),
        )?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kde_overlay_relies_on_compositor_cursor() {
        assert!(!KdeOverlayPlatform::new().uses_custom_cursor());
    }
}
