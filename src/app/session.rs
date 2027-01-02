//! 截屏、冻结帧覆盖层、OCR 流水线与状态 HUD 会话编排。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, Timer};

use crate::capture::{
    CaptureError, CaptureTarget, CaptureTimings, DisplayInfo, Frame, LogicalPoint, LogicalRect,
    PixelRect,
};
use crate::console::OnboardingStep;
use crate::hotkey::HotkeyAction;
use crate::overlay::state::{OverlayInput, OverlayKey, OverlayOutcome, OverlayState};
use crate::overlay::visual::{OverlayVisual, project_with_action};
use crate::pipeline::{OcrJob, OcrReady, OcrTimings, PipelineError};
use crate::platform::contract::{
    DismissFocus, DisplaySnapshot, HotkeyEvent, HudKind, HudRequest, OverlayEvent, OverlayRequest,
    PointerPhase, Readiness, SetupRequirement, WindowGeometry, WindowRole,
    readiness::describe_requirement,
};
use crate::platform::geometry::logical_to_pixel;

use super::events::{AppEvent, PreparedCapture};
use super::permission::{PermissionStage, RESTART_REQUIRED_NOTE};
use super::{App, EMPTY_HUD_HOLD, ERROR_HUD_HOLD, SUCCESS_HUD_HOLD};

pub(super) struct OverlaySession {
    pub(super) generation: u64,
    pub(super) display: DisplayInfo,
    pub(super) frame: Arc<Frame>,
    pub(super) state: OverlayState,
    pub(super) action: HotkeyAction,
}

pub(super) struct CaptureWait {
    pub(super) generation: u64,
}

pub(super) struct OcrWait {
    pub(super) generation: u64,
    pub(super) display: DisplayInfo,
    pub(super) rect: PixelRect,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) action: HotkeyAction,
}

#[derive(Default)]
pub(super) struct SessionDiag {
    pub(super) triggered_at: Option<Instant>,
    pub(super) prepared_at: Option<Instant>,
    pub(super) window_shown_at: Option<Instant>,
    pub(super) first_render_at: Option<Instant>,
    pub(super) capture: CaptureTimings,
    pub(super) swizzle: Duration,
    pub(super) confirmed_at: Option<Instant>,
    pub(super) ocr_ready_at: Option<Instant>,
    pub(super) ocr: OcrTimings,
    pub(super) clipboard_at: Option<Instant>,
}

impl App {
    pub(super) fn refresh_capture_readiness(&mut self) -> Readiness {
        let readiness = if let Some(reason) = self.capture_service.unavailable_reason() {
            Readiness::Unavailable(reason.to_string())
        } else {
            self.readiness.screen_capture()
        };
        self.permission_granted = readiness.is_ready();
        self.capture_readiness = readiness.clone();
        readiness
    }

    pub(super) fn start_capture_if_ready(&mut self) {
        match self.refresh_capture_readiness() {
            Readiness::Ready => self.start_capture(),
            Readiness::NeedsSetup(SetupRequirement::ScreenRecordingPermission) => {
                self.show_permission(PermissionStage::Explain, None);
            }
            Readiness::NeedsSetup(requirement) => {
                let message = describe_requirement(&requirement);
                self.show_status(HudKind::Error, &message, 1, ERROR_HUD_HOLD, None);
            }
            Readiness::Unavailable(reason) => {
                self.show_status(
                    HudKind::Error,
                    &format!("当前平台暂不支持截屏：{reason}"),
                    1,
                    ERROR_HUD_HOLD,
                    None,
                );
            }
        }
    }

    pub(super) fn handle_hotkey_event(&mut self, event: HotkeyEvent) {
        match event {
            HotkeyEvent::Pressed {
                action,
                activation_token,
            } => {
                if self.hotkey_capture.is_none() {
                    self.pending_activation_token = activation_token;
                    self.trigger_hotkey(action);
                }
            }
            HotkeyEvent::Applied { effective } => {
                self.effective_hotkeys = effective;
                if self
                    .hotkey_service
                    .as_ref()
                    .is_some_and(|service| !service.is_paused())
                {
                    self.hotkeys_paused = false;
                }
                self.sync_console();
            }
            HotkeyEvent::Failed { error } => {
                if error.is_cancelled() {
                    return;
                }
                self.hotkeys_paused = true;
                self.last_error = Some(format!("无法恢复热键监听（可能被其他应用占用）：{error}"));
                self.update_tray();
                self.sync_console();
            }
        }
    }

    pub(super) fn trigger_hotkey(&mut self, action: HotkeyAction) {
        self.trigger_capture(action, CaptureTarget::Auto);
    }

    pub(super) fn trigger_capture(&mut self, action: HotkeyAction, target: CaptureTarget) {
        if !self.mode.is_resident()
            || self.hotkey_capture.is_some()
            || self.overlay_session.is_some()
            || self.awaiting_capture.is_some()
            || self.permission_visible
            || self.startup_notice_visible
        {
            return;
        }
        if self.capture_service.capabilities().excludes_own_windows {
            self.hide_translate_without_restore();
        }
        if let Some(ocr) = self.awaiting_ocr.take() {
            ocr.cancel.store(true, Ordering::Relaxed);
        }
        let hud_was_visible = self.status_visible;
        self.hud_host.dismiss(self.status_token);
        self.status_visible = false;
        self.status_token = self.status_token.wrapping_add(1);
        self.pending_hud_hide_sync = hud_was_visible;
        self.active_action = action;
        self.pending_target = target;
        self.exit_code = 0;
        self.start_capture_if_ready();
    }

    pub(super) fn start_capture(&mut self) {
        // 所有调用入口（`start_capture_if_ready` 与权限对话框）均已校验采集就绪态。
        self.hide_overlay_without_restore();
        if let Some(ocr) = self.awaiting_ocr.take() {
            ocr.cancel.store(true, Ordering::Relaxed);
        }
        self.awaiting_capture = None;
        self.generation = self.generation.wrapping_add(1).max(1);
        let generation = self.generation;
        self.diag = SessionDiag {
            triggered_at: Some(Instant::now()),
            ..SessionDiag::default()
        };

        let hud_hide_sync = std::mem::take(&mut self.pending_hud_hide_sync);
        let mut needs_hidden_sync = false;
        // 控制台在截屏期间始终保持可见（所见即所得，也避免关闭动画残影）；
        // 仅隐藏译画面板等临时浮窗。
        if self.capture_service.capabilities().excludes_own_windows {
            self.hide_translate_without_restore();
        } else {
            let translate_was_visible = self.translate_visible;
            let hid_any = self
                .hidden_windows
                .begin_capture(generation, translate_was_visible);
            if (hid_any || hud_hide_sync)
                && let Err(error) = self.window_host.prepare_hide_own_windows()
            {
                eprintln!("Warning: failed to prepare hidden windows before capture: {error}");
            }
            if translate_was_visible {
                let _ = self.translate_window.hide();
                self.translate_visible = false;
            }
            needs_hidden_sync = hid_any || hud_hide_sync;
        }

        if needs_hidden_sync {
            // 不能在隐藏后立刻在 UI 线程阻塞查询合成器：Wayland 下需要让事件循环
            // 至少转一轮，winit 才能完成隐藏窗口的 xdg-toplevel 销毁/提交。
            self.awaiting_capture = Some(CaptureWait { generation });
            let sink = self.sink.clone();
            slint::Timer::single_shot(Duration::from_millis(10), move || {
                sink.emit(AppEvent::HiddenWindowsSettled { generation });
            });
            return;
        }
        self.complete_start_capture(generation, false);
    }

    pub(super) fn handle_hidden_windows_settled(&mut self, generation: u64) {
        if self.awaiting_capture.as_ref().map(|wait| wait.generation) != Some(generation) {
            return;
        }
        self.complete_start_capture(generation, true);
    }

    pub(super) fn complete_start_capture(&mut self, generation: u64, sync_hidden: bool) {
        if sync_hidden && let Err(error) = self.window_host.sync_hidden_windows() {
            eprintln!("Warning: failed to synchronize hidden windows before capture: {error}");
        }

        if let Some(token) = self.pending_activation_token.take() {
            self.window_host.set_activation_token(Some(token));
        }

        let target = std::mem::replace(&mut self.pending_target, CaptureTarget::Auto);
        self.awaiting_capture = Some(CaptureWait { generation });
        if let Err(error) = self.capture_service.trigger(generation, target) {
            self.awaiting_capture = None;
            self.restore_hidden_windows(generation, true);
            self.show_status(
                HudKind::Error,
                &format!("无法开始采集：{error}"),
                1,
                ERROR_HUD_HOLD,
                None,
            );
        }
    }

    pub(super) fn restore_hidden_windows(&mut self, generation: u64, allow_translate: bool) {
        let plan = self.hidden_windows.finish_generation(
            generation,
            allow_translate,
            self.translate_visible,
            self.translate_session.is_some(),
        );
        if plan.restore_translate
            && let Err(error) = self.present_translate_window()
        {
            eprintln!("Failed to restore translation window after capture: {error}");
        }
    }

    pub(super) fn handle_capture_ready(
        &mut self,
        generation: u64,
        outcome: Result<PreparedCapture, CaptureError>,
    ) {
        if self.awaiting_capture.as_ref().map(|wait| wait.generation) != Some(generation) {
            return;
        }
        self.awaiting_capture = None;
        match outcome {
            Ok(prepared) => self.present_overlay(prepared),
            Err(CaptureError::PermissionNotGranted | CaptureError::PermissionDenied) => {
                self.restore_hidden_windows(generation, true);
                self.show_permission(PermissionStage::Pending, Some(RESTART_REQUIRED_NOTE));
            }
            Err(error) => {
                self.restore_hidden_windows(generation, true);
                self.log_diag("capture failed");
                self.show_status(
                    HudKind::Error,
                    &format!("采集失败：{error}"),
                    1,
                    ERROR_HUD_HOLD,
                    None,
                );
            }
        }
    }

    pub(super) fn present_overlay(&mut self, prepared: PreparedCapture) {
        let PreparedCapture {
            display,
            frame,
            pixels,
            capture,
            swizzle,
            prepared_at,
        } = prepared;
        self.diag.capture = capture;
        self.diag.swizzle = swizzle;
        self.diag.prepared_at = Some(prepared_at);

        let generation = self.generation;
        let frame_size = (frame.width, frame.height);
        let bounds = display.logical_bounds;
        let state = OverlayState::new(frame_size.0, frame_size.1);
        let initial_visual: OverlayVisual = project_with_action(
            &state,
            frame_size,
            (bounds.width, bounds.height),
            self.active_action,
        );
        self.overlay_session = Some(OverlaySession {
            generation,
            display: display.clone(),
            frame,
            state,
            action: self.active_action,
        });
        self.diag.window_shown_at = Some(Instant::now());
        if self.diag_enabled {
            let name = display.name.as_deref().unwrap_or("-");
            eprintln!(
                "[diag] overlay present issued: gen={generation} display={:?} ({name})",
                display.id
            );
        }
        if let Err(error) = self.overlay_host.present(OverlayRequest {
            generation,
            display,
            pixels,
            initial_visual,
        }) {
            self.fail_and_finish(&format!("无法显示覆盖窗口：{error}"));
        }
    }

    pub(super) fn handle_overlay_event(&mut self, event: OverlayEvent) {
        match event {
            OverlayEvent::Presented { generation } => {
                if self
                    .overlay_session
                    .as_ref()
                    .is_some_and(|session| session.generation == generation)
                {
                    self.diag.first_render_at = Some(Instant::now());
                    if self.diag_enabled {
                        eprintln!("[diag] overlay Presented received: gen={generation}");
                    }
                }
            }
            OverlayEvent::Pointer {
                generation,
                phase,
                position,
            } => self.overlay_pointer_event(generation, phase, position),
            OverlayEvent::Key {
                generation,
                key,
                shift,
            } => self.overlay_key_event(generation, key, shift),
            OverlayEvent::FocusLost { generation } => {
                if self
                    .overlay_session
                    .as_ref()
                    .is_some_and(|session| session.generation == generation)
                {
                    self.cancel_overlay_session();
                }
            }
            OverlayEvent::Failed { generation, error } => {
                if self
                    .overlay_session
                    .as_ref()
                    .is_some_and(|session| session.generation == generation)
                {
                    self.fail_and_finish(&format!("覆盖窗口失败：{error}"));
                }
            }
        }
    }

    pub(super) fn fail_and_finish(&mut self, message: &str) {
        let generation = self
            .overlay_session
            .as_ref()
            .map(|session| session.generation)
            .unwrap_or(self.generation);
        self.hide_overlay_without_restore();
        self.restore_hidden_windows(generation, true);
        self.log_diag("failed");
        self.show_status(HudKind::Error, message, 1, ERROR_HUD_HOLD, None);
    }

    pub(super) fn handle_window_presented(&mut self, role: WindowRole) {
        match role {
            WindowRole::Permission => {
                if !self.permission_visible {
                    return;
                }
                if let Err(error) = self.window_host.focus(self.permission_dialog.window()) {
                    eprintln!("Failed to focus permission window: {error}");
                }
                self.permission_dialog.invoke_grab_focus();
            }
            WindowRole::StartupNotice => {
                self.startup_notice_presentation_pending = false;
                if !self.startup_notice_visible {
                    return;
                }
                if let Err(error) = self.window_host.focus(self.startup_notice_dialog.window()) {
                    eprintln!("Failed to focus startup notice dialog: {error}");
                }
                self.startup_notice_dialog.invoke_grab_focus();
            }
            WindowRole::Translate => {
                if !self.translate_visible {
                    return;
                }
                if let Err(error) = self.window_host.focus(self.translate_window.window()) {
                    eprintln!("Failed to focus translation window: {error}");
                }
                self.translate_window.invoke_grab_focus();
            }
            WindowRole::Console => {
                if self.console_visible {
                    if let Err(error) = self.window_host.focus(self.console_window.window()) {
                        eprintln!("Failed to focus console window: {error}");
                    }
                    self.console_window.invoke_grab_focus();
                }
            }
            WindowRole::Overlay | WindowRole::Hud => {}
        }
    }

    pub(super) fn apply_overlay_visual(&mut self) {
        let Some((generation, visual)) = self.overlay_session.as_ref().map(|session| {
            let frame_size = (session.frame.width, session.frame.height);
            let bounds = session.display.logical_bounds;
            let visual = project_with_action(
                &session.state,
                frame_size,
                (bounds.width, bounds.height),
                session.action,
            );
            (session.generation, visual)
        }) else {
            return;
        };
        self.overlay_host.update(generation, &visual);
    }

    pub(super) fn logical_to_pixel(
        &self,
        generation: u64,
        position: LogicalPoint,
    ) -> Option<crate::platform::geometry::PixelPoint> {
        let session = self.overlay_session.as_ref()?;
        if session.generation != generation {
            return None;
        }
        let bounds = session.display.logical_bounds;
        let frame_size = (session.frame.width, session.frame.height);
        Some(logical_to_pixel(
            position,
            (bounds.width, bounds.height),
            frame_size,
        ))
    }

    pub(super) fn overlay_pointer_event(
        &mut self,
        generation: u64,
        phase: PointerPhase,
        position: LogicalPoint,
    ) {
        let input = match phase {
            PointerPhase::Cancel => {
                if self
                    .overlay_session
                    .as_ref()
                    .is_none_or(|session| session.generation != generation)
                {
                    return;
                }
                OverlayInput::PointerCancel
            }
            PointerPhase::Down | PointerPhase::Move | PointerPhase::Up => {
                let Some(point) = self.logical_to_pixel(generation, position) else {
                    return;
                };
                match phase {
                    PointerPhase::Down => OverlayInput::PointerDown(point),
                    PointerPhase::Move => OverlayInput::PointerMove(point),
                    PointerPhase::Up => OverlayInput::PointerUp(point),
                    PointerPhase::Cancel => unreachable!(),
                }
            }
        };
        let outcome = self
            .overlay_session
            .as_mut()
            .filter(|session| session.generation == generation)
            .map(|session| session.state.handle(input));
        if let Some(outcome) = outcome {
            self.handle_overlay_outcome(outcome);
        }
    }

    pub(super) fn overlay_key_event(&mut self, generation: u64, key: OverlayKey, shift: bool) {
        let outcome = self
            .overlay_session
            .as_mut()
            .filter(|session| session.generation == generation)
            .map(|session| session.state.handle(OverlayInput::Key { key, shift }));
        if let Some(outcome) = outcome {
            self.handle_overlay_outcome(outcome);
        }
    }

    pub(super) fn handle_overlay_outcome(&mut self, outcome: OverlayOutcome) {
        match outcome {
            OverlayOutcome::None => self.apply_overlay_visual(),
            OverlayOutcome::Cancelled => self.cancel_overlay_session(),
            OverlayOutcome::Selection(rect) => self.confirm_selection(rect),
        }
    }

    pub(super) fn confirm_selection(&mut self, rect: PixelRect) {
        let Some(session) = self.overlay_session.take() else {
            return;
        };
        let confirmed_at = Instant::now();
        self.diag.confirmed_at = Some(confirmed_at);

        let action = session.action;
        let focus = if action == HotkeyAction::OcrToClipboard {
            DismissFocus::RestorePrevious
        } else {
            DismissFocus::KeepCurrent
        };
        self.overlay_host.dismiss(session.generation, focus);
        if action == HotkeyAction::OcrToClipboard {
            self.restore_hidden_windows(session.generation, true);
        }

        let generation = session.generation;
        let frame = session.frame.clone();
        let display = session.display.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let want_details = action == HotkeyAction::OcrToTranslate;
        let job = OcrJob {
            generation,
            frame,
            rect,
            cancel: cancel.clone(),
            want_details,
        };
        self.awaiting_ocr = Some(OcrWait {
            generation,
            display,
            rect,
            cancel,
            action,
        });
        if let Err(error) = self.ocr_worker.submit(job) {
            self.awaiting_ocr = None;
            self.restore_hidden_windows(generation, true);
            self.log_diag("failed");
            self.show_status(
                HudKind::Error,
                &format!("无法提交识别任务：{error}"),
                1,
                ERROR_HUD_HOLD,
                Some((session.display.logical_bounds, session.display.scale)),
            );
        }
    }

    pub(super) fn cancel_overlay_session(&mut self) {
        let Some(session) = self.overlay_session.take() else {
            return;
        };
        self.overlay_host
            .dismiss(session.generation, DismissFocus::RestorePrevious);
        if let Some(ocr) = self.awaiting_ocr.take() {
            ocr.cancel.store(true, Ordering::Relaxed);
        }
        self.restore_hidden_windows(session.generation, true);
        self.log_diag("cancelled");
        self.exit_code = 0;
        self.quit_if_oneshot();
    }

    pub(super) fn hide_overlay_without_restore(&mut self) {
        if let Some(session) = self.overlay_session.take() {
            self.overlay_host
                .dismiss(session.generation, DismissFocus::KeepCurrent);
        }
    }

    pub(super) fn handle_ocr_ready(&mut self, ready: OcrReady) {
        if self.awaiting_ocr.as_ref().map(|wait| wait.generation) != Some(ready.generation) {
            return;
        }
        let wait = self
            .awaiting_ocr
            .take()
            .expect("awaiting OCR was just validated");
        let ready_at = Instant::now();
        self.diag.ocr_ready_at = Some(ready_at);
        self.diag.ocr = ready.timings;
        let bounds = (wait.display.logical_bounds, wait.display.scale);
        let action = wait.action;
        let details = ready.details;

        match ready.outcome {
            Ok(Some(text)) => match action {
                HotkeyAction::OcrToClipboard => match self.clipboard.set_text(text.text.clone()) {
                    Ok(()) => {
                        self.diag.clipboard_at = Some(Instant::now());
                        let elapsed = self
                            .diag
                            .confirmed_at
                            .zip(self.diag.clipboard_at)
                            .map(|(confirmed, copied)| copied.duration_since(confirmed));
                        self.last_result = Some(match elapsed {
                            Some(elapsed) => format!(
                                "上次结果：已复制 {} 行文字 · 确认到剪贴板 {:.0}ms",
                                text.lines,
                                elapsed.as_secs_f64() * 1000.0
                            ),
                            None => format!("上次结果：已复制 {} 行文字", text.lines),
                        });
                        let message = format!("已复制 {} 行文字", text.lines);
                        self.log_diag("done");
                        self.show_status(
                            HudKind::Success,
                            &message,
                            0,
                            SUCCESS_HUD_HOLD,
                            Some(bounds),
                        );
                        if self.console_onboarding == Some(OnboardingStep::TryIt) {
                            self.console_onboarding = Some(OnboardingStep::Done);
                            self.show_console_or_report();
                        }
                    }
                    Err(error) => {
                        self.last_result = Some(format!("上次结果：写入剪贴板失败：{error}"));
                        self.log_diag("clipboard failed");
                        self.show_status(
                            HudKind::Error,
                            &format!("已识别文字，但写入剪贴板失败：{error}"),
                            1,
                            ERROR_HUD_HOLD,
                            Some(bounds),
                        );
                    }
                },
                HotkeyAction::OcrToTranslate => {
                    self.last_result = Some(format!(
                        "上次结果：已识别 {} 行文字并打开翻译窗口",
                        text.lines
                    ));
                    if let Some(details) = details {
                        // 新翻译窗口即将展示，丢弃旧翻译窗的待恢复快照。
                        self.restore_hidden_windows(ready.generation, false);
                        self.show_translation_pending(
                            ready.generation,
                            &wait.display,
                            wait.rect,
                            &text.text,
                            details,
                        );
                    } else {
                        self.restore_hidden_windows(ready.generation, true);
                        let message = "翻译失败：缺少裁剪图像数据";
                        self.last_result = Some(format!("上次结果：{message}"));
                        self.show_status(HudKind::Error, message, 1, ERROR_HUD_HOLD, Some(bounds));
                    }
                }
            },
            Ok(None) => {
                self.restore_hidden_windows(ready.generation, true);
                self.last_result = Some("上次结果：未识别到文字".into());
                self.log_diag("no text");
                self.show_status(
                    HudKind::Empty,
                    "未识别到文字",
                    0,
                    EMPTY_HUD_HOLD,
                    Some(bounds),
                );
            }
            Err(PipelineError::Cancelled) => {
                self.restore_hidden_windows(ready.generation, true);
                self.quit_if_oneshot();
            }
            Err(error) => {
                self.restore_hidden_windows(ready.generation, true);
                let message = format!("识别失败：{error}");
                self.last_result = Some(format!("上次结果：{message}"));
                self.log_diag("OCR failed");
                self.show_status(HudKind::Error, &message, 1, ERROR_HUD_HOLD, Some(bounds));
            }
        }
        self.sync_console();
    }

    pub(super) fn cached_display_geometry(&mut self) -> WindowGeometry {
        if self.display_snapshot.is_none() {
            self.display_snapshot = self
                .capture_service
                .wait_initial_displays(Duration::from_millis(150));
        }
        if let Some(display) = self
            .display_snapshot
            .as_ref()
            .and_then(DisplaySnapshot::preferred_display)
        {
            return WindowGeometry::new(display.logical_bounds, display.scale);
        }
        WindowGeometry::new(LogicalRect::new(0.0, 0.0, 1440.0, 900.0), 1.0)
    }

    pub(super) fn show_status(
        &mut self,
        kind: HudKind,
        message: &str,
        exit_code: i32,
        hold: Duration,
        bounds: Option<(LogicalRect, f32)>,
    ) {
        self.exit_code = exit_code;
        if kind == HudKind::Error {
            self.last_error = Some(message.to_string());
        }
        if self.status_visible {
            self.hud_host.dismiss(self.status_token);
            self.status_visible = false;
        }
        self.status_token = self.status_token.wrapping_add(1);
        let token = self.status_token;
        let display_bounds = bounds
            .map(|(bounds, scale)| WindowGeometry::new(bounds, scale))
            .unwrap_or_else(|| self.cached_display_geometry());

        if let Err(error) = self.hud_host.show(HudRequest {
            token,
            kind,
            message: message.to_string(),
            display_bounds: Some(display_bounds),
        }) {
            if error.is_unavailable() {
                // 通知服务器缺失或禁用时静默退回控制台和日志，不阻断 OCR/剪贴板。
                eprintln!("Info: status HUD/notification unavailable ({error}); status: {message}");
                self.sync_console();
            } else {
                eprintln!("Failed to show status HUD: {error}");
            }
            self.quit_if_oneshot();
            return;
        }
        self.status_visible = true;

        let sink = self.sink.clone();
        Timer::single_shot(hold, move || {
            sink.emit(AppEvent::DismissStatus { token });
        });
    }

    pub(super) fn log_diag(&self, outcome: &str) {
        if !self.diag_enabled {
            return;
        }
        let diag = &self.diag;
        let triggered = diag.triggered_at;
        let ms = |duration: Duration| duration.as_secs_f64() * 1000.0;
        eprintln!("[diag] outcome: {outcome}");
        if let Some(triggered) = triggered {
            if let Some(prepared) = diag.prepared_at {
                eprintln!(
                    "[diag] trigger→capture ready {:.1}ms (capture {:.1}ms, BGRA→RGBA {:.1}ms)",
                    ms(prepared.duration_since(triggered)),
                    ms(diag.capture.total),
                    ms(diag.swizzle)
                );
            }
            if let Some(shown) = diag.window_shown_at {
                eprintln!(
                    "[diag] trigger→window shown {:.1}ms",
                    ms(shown.duration_since(triggered))
                );
            }
            if let Some(first_render) = diag.first_render_at {
                if self.mode.is_resident() {
                    eprintln!(
                        "[diag] trigger→first frame presented {:.1}ms",
                        ms(first_render.duration_since(triggered))
                    );
                } else {
                    eprintln!(
                        "[diag] trigger→first frame presented {:.1}ms, process start→first frame presented {:.1}ms",
                        ms(first_render.duration_since(triggered)),
                        ms(first_render.duration_since(self.process_started))
                    );
                }
            }
        }
        if let Some(confirmed) = diag.confirmed_at {
            if let Some(ocr_ready) = diag.ocr_ready_at {
                eprintln!(
                    "[diag] confirm→OCR complete {:.1}ms (model load {:.1}ms, inference {:.1}ms)",
                    ms(ocr_ready.duration_since(confirmed)),
                    ms(diag.ocr.model_load),
                    ms(diag.ocr.ocr)
                );
            }
            if let Some(clipboard) = diag.clipboard_at {
                eprintln!(
                    "[diag] confirm→clipboard {:.1}ms",
                    ms(clipboard.duration_since(confirmed))
                );
            }
        }
    }
}

pub(super) fn rgba_to_image(width: u32, height: u32, data: &[u8]) -> Image {
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    let bytes = buffer.make_mut_bytes();
    let copy_len = bytes.len().min(data.len());
    bytes[..copy_len].copy_from_slice(&data[..copy_len]);
    Image::from_rgba8(buffer)
}
