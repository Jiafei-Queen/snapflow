//! 主线程应用编排：热键/命令 → 采集 → 冻结帧覆盖窗口 → OCR → 剪贴板 / 翻译窗口 / HUD。

mod capture_service;
mod events;
pub mod permission;
pub mod status;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, LogicalPosition, LogicalSize, RenderingState, Timer};

use crate::capture::{
    CaptureError, CaptureTimings, DisplayInfo, Frame, LogicalPoint, LogicalRect, PixelRect,
    display_at,
};
use crate::config;
use crate::hotkey::{HotkeyAction, parse_bindings};
use crate::output;
use crate::overlay::state::{OverlayInput, OverlayKey, OverlayOutcome, OverlayState};
use crate::overlay::visual::{OverlayVisual, VisualRect, project_with_action};
use crate::pipeline::{OcrJob, OcrReady, OcrTimings, OcrWorker, PipelineError, default_model_dir};
use crate::platform;
use crate::platform::geometry::logical_to_pixel;
use crate::platform::hotkeys::{HotkeyActionMap, RegisteredHotkeys};
use crate::ui::{
    InputKey, Overlay, PermissionDialog, StatusHud, StatusKind, TranslateWindow, UiRect,
};

use capture_service::CaptureService;
use events::{AppEvent, EventSink, PreparedCapture};
use permission::{
    PENDING_NOTE, PermissionAction, PermissionStage, PermissionView, RECHECK_FAILED_NOTE,
    RESTART_REQUIRED_NOTE, SETTINGS_OPENED_NOTE,
};

const SUCCESS_HUD_HOLD: Duration = Duration::from_millis(1600);
const EMPTY_HUD_HOLD: Duration = Duration::from_millis(2400);
const ERROR_HUD_HOLD: Duration = Duration::from_millis(4000);
const DIALOG_WIDTH: f32 = 460.0;
const DIALOG_HEIGHT: f32 = 292.0;
const TRANSLATE_WIDTH: f32 = 560.0;
const TRANSLATE_HEIGHT: f32 = 420.0;
const TRANSLATE_PLACEHOLDER: &str = "翻译功能尚未接入";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunMode {
    OneShot,
    Resident,
}

impl RunMode {
    fn is_resident(self) -> bool {
        matches!(self, Self::Resident)
    }
}

pub fn run_capture(process_started: Instant) -> Result<i32, Box<dyn std::error::Error>> {
    run(process_started, RunMode::OneShot, None)
}

pub fn run_resident(process_started: Instant) -> Result<i32, Box<dyn std::error::Error>> {
    let path = config::config_path()?;
    let config = config::load_from(&path)?;
    let bindings = parse_bindings(&config.hotkeys)
        .map_err(|error| format!("invalid hotkeys in {}: {error}", path.display()))?;
    run(process_started, RunMode::Resident, Some(bindings))
}

fn run(
    process_started: Instant,
    mode: RunMode,
    bindings: Option<crate::hotkey::HotkeyBindings>,
) -> Result<i32, Box<dyn std::error::Error>> {
    select_backend()?;
    platform::window::prepare_app()?;
    let registered = match bindings {
        Some(bindings) => Some(RegisteredHotkeys::register(&bindings)?),
        None => None,
    };
    let overlay = Overlay::new().map_err(slint_error)?;
    let permission_dialog = PermissionDialog::new().map_err(slint_error)?;
    let status_hud = StatusHud::new().map_err(slint_error)?;
    let translate_window = TranslateWindow::new().map_err(slint_error)?;

    let (event_tx, event_rx) = mpsc::channel();
    let wake_weak = Arc::new(Mutex::new(overlay.as_weak()));
    let sink = EventSink::new(event_tx, move || {
        let weak = wake_weak
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone());
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_pump();
            }
        });
    });

    let capture_service = CaptureService::spawn(sink.clone())?;
    let ocr_sink = sink.clone();
    let ocr_worker = OcrWorker::spawn(default_model_dir(), move |ready| {
        ocr_sink.emit(AppEvent::OcrReady(ready));
    })?;

    let app = Rc::new(RefCell::new(App::new(
        overlay,
        permission_dialog,
        status_hud,
        translate_window,
        event_rx,
        sink.clone(),
        capture_service,
        ocr_worker,
        process_started,
        mode,
    )));
    wire_ui(&app);

    if let Some(bindings) = bindings {
        let map = HotkeyActionMap::from_bindings(&bindings);
        platform::hotkeys::spawn_event_listener(map, move |action| {
            sink.emit(AppEvent::Hotkey { action });
        })?;
    } else {
        let begin_app = app.clone();
        Timer::single_shot(Duration::ZERO, move || {
            begin_app.borrow_mut().begin();
        });
    }
    let loop_result = slint::run_event_loop_until_quit();
    drop(registered);
    let exit_code = app.borrow().exit_code;
    loop_result.map_err(|error| Box::new(error) as Box<dyn std::error::Error>)?;
    Ok(exit_code)
}

fn select_backend() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    {
        use slint::winit_030::winit::platform::macos::{
            ActivationPolicy, EventLoopBuilderExtMacOS,
        };
        let mut builder = slint::winit_030::winit::event_loop::EventLoop::<
            slint::winit_030::SlintEvent,
        >::with_user_event();
        builder
            .with_activation_policy(ActivationPolicy::Accessory)
            .with_activate_ignoring_other_apps(false)
            .with_default_menu(false);
        slint::BackendSelector::new()
            .backend_name("winit".into())
            .with_winit_event_loop_builder(builder)
            .select()?;
    }
    Ok(())
}

fn slint_error(error: slint::PlatformError) -> Box<dyn std::error::Error> {
    Box::new(error)
}

fn wire_ui(app: &Rc<RefCell<App>>) {
    let weak = Rc::downgrade(app);

    app.borrow().overlay.on_pump({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().drain_events();
            }
        }
    });
    app.borrow().overlay.on_pointer_down({
        let weak = weak.clone();
        move |x, y| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().overlay_pointer_down(x, y);
            }
        }
    });
    app.borrow().overlay.on_pointer_move({
        let weak = weak.clone();
        move |x, y| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().overlay_pointer_move(x, y);
            }
        }
    });
    app.borrow().overlay.on_pointer_up({
        let weak = weak.clone();
        move |x, y| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().overlay_pointer_up(x, y);
            }
        }
    });
    app.borrow().overlay.on_pointer_cancel({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().overlay_pointer_cancel();
            }
        }
    });
    let weak_overlay = app.borrow().overlay.as_weak();
    app.borrow().overlay.on_pointer_hover(move |x, y| {
        if let Some(ui) = weak_overlay.upgrade() {
            ui.set_cursor_x(x);
            ui.set_cursor_y(y);
            ui.set_has_cursor(true);
        }
    });
    app.borrow().overlay.on_key_input({
        let weak = weak.clone();
        move |key, shift| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().overlay_key_input(key, shift);
            }
        }
    });

    app.borrow().permission_dialog.on_primary_clicked({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().permission_click_index(0);
            }
        }
    });
    app.borrow().permission_dialog.on_secondary_clicked({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().permission_click_index(1);
            }
        }
    });
    app.borrow().permission_dialog.on_cancel_clicked({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().permission_click_index(2);
            }
        }
    });
    app.borrow().permission_dialog.on_navigate({
        let weak = weak.clone();
        move |delta| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().permission_navigate(delta);
            }
        }
    });
    app.borrow().permission_dialog.on_activate({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().permission_activate();
            }
        }
    });
    app.borrow().permission_dialog.on_drag_window({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                let app = app.borrow();
                if let Err(error) =
                    platform::window::begin_window_drag(app.permission_dialog.window())
                {
                    eprintln!("Failed to drag permission window: {error}");
                }
            }
        }
    });

    app.borrow().translate_window.on_close_clicked({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().close_translate_window();
            }
        }
    });
    app.borrow().translate_window.on_copy_clicked({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().copy_translate_source();
            }
        }
    });
    app.borrow().translate_window.on_drag_window({
        move || {
            if let Some(app) = weak.upgrade() {
                let app = app.borrow();
                if let Err(error) =
                    platform::window::begin_window_drag(app.translate_window.window())
                {
                    eprintln!("Failed to drag translation window: {error}");
                }
            }
        }
    });
}

struct OverlaySession {
    generation: u64,
    display: DisplayInfo,
    frame: Arc<Frame>,
    state: OverlayState,
    action: HotkeyAction,
    observer: Option<platform::window::FocusObserver>,
}

struct CaptureWait {
    generation: u64,
}

struct OcrWait {
    generation: u64,
    display: DisplayInfo,
    cancel: Arc<AtomicBool>,
    action: HotkeyAction,
}

struct PermissionUi {
    stage: PermissionStage,
    focus: PermissionAction,
    note: Option<String>,
    view: PermissionView,
}

#[derive(Default)]
struct SessionDiag {
    triggered_at: Option<Instant>,
    prepared_at: Option<Instant>,
    window_shown_at: Option<Instant>,
    first_render_at: Option<Instant>,
    capture: CaptureTimings,
    swizzle: Duration,
    confirmed_at: Option<Instant>,
    ocr_ready_at: Option<Instant>,
    ocr: OcrTimings,
    clipboard_at: Option<Instant>,
}

struct App {
    overlay: Overlay,
    permission_dialog: PermissionDialog,
    status_hud: StatusHud,
    translate_window: TranslateWindow,
    events: mpsc::Receiver<AppEvent>,
    sink: Arc<EventSink>,
    capture_service: CaptureService,
    ocr_worker: OcrWorker,
    process_started: Instant,
    mode: RunMode,
    active_action: HotkeyAction,
    translate_visible: bool,
    translate_source: String,
    diag_enabled: bool,
    exit_code: i32,
    generation: u64,
    overlay_session: Option<OverlaySession>,
    awaiting_capture: Option<CaptureWait>,
    awaiting_ocr: Option<OcrWait>,
    permission: Option<PermissionUi>,
    permission_visible: bool,
    status_visible: bool,
    status_token: u64,
    diag: SessionDiag,
    first_render_at: Arc<Mutex<Option<Instant>>>,
    render_probe_installed: bool,
}

impl App {
    #[allow(clippy::too_many_arguments)]
    fn new(
        overlay: Overlay,
        permission_dialog: PermissionDialog,
        status_hud: StatusHud,
        translate_window: TranslateWindow,
        events: mpsc::Receiver<AppEvent>,
        sink: Arc<EventSink>,
        capture_service: CaptureService,
        ocr_worker: OcrWorker,
        process_started: Instant,
        mode: RunMode,
    ) -> Self {
        let first_render_at = Arc::new(Mutex::new(None));
        let mut app = Self {
            overlay,
            permission_dialog,
            status_hud,
            translate_window,
            events,
            sink,
            capture_service,
            ocr_worker,
            process_started,
            mode,
            active_action: HotkeyAction::OcrToClipboard,
            translate_visible: false,
            translate_source: String::new(),
            diag_enabled: std::env::var_os("SNAPFLOW_DIAG").is_some(),
            exit_code: 0,
            generation: 0,
            overlay_session: None,
            awaiting_capture: None,
            awaiting_ocr: None,
            permission: None,
            permission_visible: false,
            status_visible: false,
            status_token: 0,
            diag: SessionDiag::default(),
            first_render_at,
            render_probe_installed: false,
        };
        app.install_render_probe();
        app
    }

    fn begin(&mut self) {
        if let Some(mode) = std::env::var_os("SNAPFLOW_PREVIEW_PERMISSION") {
            if mode == "pending" {
                self.show_permission(PermissionStage::Pending, Some(PENDING_NOTE));
            } else {
                self.show_permission(PermissionStage::Explain, None);
            }
            return;
        }
        if platform::preflight_screen_capture().is_granted() {
            self.start_capture();
        } else {
            self.show_permission(PermissionStage::Explain, None);
        }
    }

    fn install_render_probe(&mut self) {
        let mark = self.first_render_at.clone();
        let result = self
            .overlay
            .window()
            .set_rendering_notifier(move |state, _| {
                if matches!(state, RenderingState::AfterRendering)
                    && let Ok(mut slot) = mark.lock()
                    && slot.is_none()
                {
                    *slot = Some(Instant::now());
                }
            });
        self.render_probe_installed = result.is_ok();
    }

    fn take_first_render(&self) -> Option<Instant> {
        self.first_render_at.lock().ok().and_then(|slot| *slot)
    }

    fn drain_events(&mut self) {
        loop {
            let mut batch = Vec::new();
            while let Ok(event) = self.events.try_recv() {
                batch.push(event);
            }
            if batch.is_empty() {
                break;
            }
            for event in batch {
                self.handle_event(event);
            }
        }
    }

    fn handle_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::CaptureReady {
                generation,
                outcome,
            } => self.handle_capture_ready(generation, outcome),
            AppEvent::OcrReady(ready) => self.handle_ocr_ready(ready),
            AppEvent::FocusLost { generation } => {
                if self
                    .overlay_session
                    .as_ref()
                    .is_some_and(|session| session.generation == generation)
                {
                    self.cancel_overlay_session();
                }
            }
            AppEvent::OverlayPresented { generation } => {
                if self
                    .overlay_session
                    .as_ref()
                    .map(|session| session.generation)
                    != Some(generation)
                {
                    return;
                }
                self.diag.window_shown_at = Some(Instant::now());
                if let Err(error) = platform::window::focus_window(self.overlay.window()) {
                    self.fail_and_finish(&format!("无法激活覆盖窗口：{error}"));
                    return;
                }
                self.overlay.invoke_grab_focus();
                let sink = self.sink.clone();
                match platform::window::observe_focus_loss(self.overlay.window(), move || {
                    sink.emit(AppEvent::FocusLost { generation });
                }) {
                    Ok(observer) => {
                        if let Some(session) = self.overlay_session.as_mut() {
                            session.observer = Some(observer);
                        }
                    }
                    Err(error) => {
                        self.fail_and_finish(&format!("无法监听窗口焦点：{error}"));
                    }
                }
            }
            AppEvent::DismissStatus { token } => {
                if token == self.status_token && self.status_visible {
                    let _ = self.status_hud.hide();
                    self.status_visible = false;
                    self.quit_if_oneshot();
                }
            }
            AppEvent::Hotkey { action } => self.trigger_hotkey(action),
        }
    }

    fn quit_if_oneshot(&self) {
        if !self.mode.is_resident() {
            let _ = slint::quit_event_loop();
        }
    }

    fn trigger_hotkey(&mut self, action: HotkeyAction) {
        if !self.mode.is_resident()
            || self.overlay_session.is_some()
            || self.awaiting_capture.is_some()
            || self.permission_visible
        {
            return;
        }
        self.hide_translate_without_restore();
        if let Some(ocr) = self.awaiting_ocr.take() {
            ocr.cancel.store(true, Ordering::Relaxed);
        }
        if self.status_visible {
            let _ = self.status_hud.hide();
            self.status_visible = false;
            self.status_token = self.status_token.wrapping_add(1);
        }
        self.active_action = action;
        self.exit_code = 0;
        if platform::preflight_screen_capture().is_granted() {
            self.start_capture();
        } else {
            self.show_permission(PermissionStage::Explain, None);
        }
    }

    fn start_capture(&mut self) {
        if !platform::preflight_screen_capture().is_granted() {
            self.show_permission(PermissionStage::Explain, None);
            return;
        }
        self.hide_overlay_without_restore();
        self.hide_translate_without_restore();
        if let Some(ocr) = self.awaiting_ocr.take() {
            ocr.cancel.store(true, Ordering::Relaxed);
        }
        self.awaiting_capture = None;
        self.generation = self.generation.wrapping_add(1).max(1);
        let generation = self.generation;
        let now = Instant::now();
        self.diag = SessionDiag {
            triggered_at: Some(now),
            ..SessionDiag::default()
        };
        if let Ok(mut slot) = self.first_render_at.lock() {
            *slot = None;
        }
        self.awaiting_capture = Some(CaptureWait { generation });
        if let Err(error) = self.capture_service.trigger(generation) {
            self.awaiting_capture = None;
            self.show_status(
                StatusKind::Error,
                &format!("无法开始采集：{error}"),
                1,
                ERROR_HUD_HOLD,
                None,
            );
        }
    }

    fn handle_capture_ready(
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
                self.show_permission(PermissionStage::Pending, Some(RESTART_REQUIRED_NOTE));
            }
            Err(error) => {
                self.log_diag("capture failed");
                self.show_status(
                    StatusKind::Error,
                    &format!("采集失败：{error}"),
                    1,
                    ERROR_HUD_HOLD,
                    None,
                );
            }
        }
    }

    fn present_overlay(&mut self, prepared: PreparedCapture) {
        let PreparedCapture {
            display,
            frame,
            rgba,
            capture,
            swizzle,
            prepared_at,
        } = prepared;
        self.diag.capture = capture;
        self.diag.swizzle = swizzle;
        self.diag.prepared_at = Some(prepared_at);

        let frame_size = (frame.width, frame.height);
        let bounds = display.logical_bounds;
        let state = OverlayState::new(frame_size.0, frame_size.1);
        self.overlay.set_frame(Image::from_rgba8(rgba));
        self.overlay.set_has_cursor(true);
        let (cursor_x, cursor_y) = platform::window::initial_cursor_position(bounds)
            .unwrap_or((bounds.width as f32 / 2.0, bounds.height as f32 / 2.0));
        self.overlay.set_cursor_x(cursor_x);
        self.overlay.set_cursor_y(cursor_y);
        self.overlay
            .window()
            .set_size(LogicalSize::new(bounds.width as f32, bounds.height as f32));
        self.overlay
            .window()
            .set_position(LogicalPosition::new(bounds.x as f32, bounds.y as f32));
        self.overlay_session = Some(OverlaySession {
            generation: self.generation,
            display,
            frame,
            state,
            action: self.active_action,
            observer: None,
        });
        self.apply_overlay_visual();

        if !self.render_probe_installed {
            self.install_render_probe();
        }
        let sink = self.sink.clone();
        let generation = self.generation;
        if let Err(error) = platform::window::queue_overlay_presentation(bounds, move || {
            sink.emit(AppEvent::OverlayPresented { generation });
        }) {
            self.fail_and_finish(&format!("无法准备覆盖窗口：{error}"));
            return;
        }
        if let Err(error) = self.overlay.show() {
            platform::window::cancel_queued_presentation();
            self.fail_and_finish(&format!("无法显示覆盖窗口：{error}"));
        }
    }

    fn fail_and_finish(&mut self, message: &str) {
        self.hide_overlay_without_restore();
        self.log_diag("failed");
        self.show_status(StatusKind::Error, message, 1, ERROR_HUD_HOLD, None);
    }

    fn apply_overlay_visual(&self) {
        let Some(session) = self.overlay_session.as_ref() else {
            return;
        };
        let frame_size = (session.frame.width, session.frame.height);
        let bounds = session.display.logical_bounds;
        let window_size = (bounds.width, bounds.height);
        let visual: OverlayVisual =
            project_with_action(&session.state, frame_size, window_size, session.action);
        let overlay = &self.overlay;
        overlay.set_has_selection(visual.has_selection);
        overlay.set_mask_top(to_ui_rect(visual.mask_top));
        overlay.set_mask_bottom(to_ui_rect(visual.mask_bottom));
        overlay.set_mask_left(to_ui_rect(visual.mask_left));
        overlay.set_mask_right(to_ui_rect(visual.mask_right));
        overlay.set_border_inner(to_ui_rect(visual.border_inner));
        overlay.set_border_outer(to_ui_rect(visual.border_outer));
        if let Some(readout) = &visual.readout {
            overlay.set_has_readout(true);
            overlay.set_readout_rect(UiRect {
                x: readout.x,
                y: readout.y,
                width: readout.width,
                height: 22.0,
            });
            overlay.set_readout_text(readout.text.as_str().into());
        } else {
            overlay.set_has_readout(false);
            overlay.set_readout_rect(UiRect {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            });
            overlay.set_readout_text("".into());
        }
        overlay.set_hint_text(visual.hint.as_str().into());
    }

    fn logical_to_pixel(
        &self,
        x: f32,
        y: f32,
    ) -> Option<(u64, crate::platform::geometry::PixelPoint)> {
        let session = self.overlay_session.as_ref()?;
        let bounds = session.display.logical_bounds;
        let frame_size = (session.frame.width, session.frame.height);
        let point = logical_to_pixel(
            LogicalPoint::new(f64::from(x), f64::from(y)),
            (bounds.width, bounds.height),
            frame_size,
        );
        Some((session.generation, point))
    }

    fn overlay_pointer_down(&mut self, x: f32, y: f32) {
        let Some((_, point)) = self.logical_to_pixel(x, y) else {
            return;
        };
        let outcome = self
            .overlay_session
            .as_mut()
            .map(|session| session.state.handle(OverlayInput::PointerDown(point)));
        if let Some(outcome) = outcome {
            self.handle_overlay_outcome(outcome);
        }
    }

    fn overlay_pointer_move(&mut self, x: f32, y: f32) {
        let Some((_, point)) = self.logical_to_pixel(x, y) else {
            return;
        };
        let outcome = self
            .overlay_session
            .as_mut()
            .map(|session| session.state.handle(OverlayInput::PointerMove(point)));
        if let Some(outcome) = outcome {
            self.handle_overlay_outcome(outcome);
        }
    }

    fn overlay_pointer_up(&mut self, x: f32, y: f32) {
        let Some((_, point)) = self.logical_to_pixel(x, y) else {
            return;
        };
        let outcome = self
            .overlay_session
            .as_mut()
            .map(|session| session.state.handle(OverlayInput::PointerUp(point)));
        if let Some(outcome) = outcome {
            self.handle_overlay_outcome(outcome);
        }
    }

    fn overlay_pointer_cancel(&mut self) {
        let outcome = self
            .overlay_session
            .as_mut()
            .map(|session| session.state.handle(OverlayInput::PointerCancel));
        if let Some(outcome) = outcome {
            self.handle_overlay_outcome(outcome);
        }
    }

    fn overlay_key_input(&mut self, key: InputKey, shift: bool) {
        let key = match key {
            InputKey::Left => OverlayKey::Left,
            InputKey::Right => OverlayKey::Right,
            InputKey::Up => OverlayKey::Up,
            InputKey::Down => OverlayKey::Down,
            InputKey::Enter => OverlayKey::Enter,
            InputKey::Escape => OverlayKey::Escape,
            _ => OverlayKey::Other,
        };
        let outcome = self
            .overlay_session
            .as_mut()
            .map(|session| session.state.handle(OverlayInput::Key { key, shift }));
        if let Some(outcome) = outcome {
            self.handle_overlay_outcome(outcome);
        }
    }

    fn handle_overlay_outcome(&mut self, outcome: OverlayOutcome) {
        match outcome {
            OverlayOutcome::None => self.apply_overlay_visual(),
            OverlayOutcome::Cancelled => self.cancel_overlay_session(),
            OverlayOutcome::Selection(rect) => self.confirm_selection(rect),
        }
    }

    fn confirm_selection(&mut self, rect: PixelRect) {
        let Some(session) = self.overlay_session.take() else {
            return;
        };
        let confirmed_at = Instant::now();
        drop(session.observer);
        self.diag.confirmed_at = Some(confirmed_at);
        self.diag.first_render_at = self.take_first_render();

        let _ = self.overlay.hide();
        self.overlay.set_frame(Image::default());
        platform::window::restore_cursor();
        let action = session.action;
        if action == HotkeyAction::OcrToClipboard {
            platform::window::restore_previous_app();
        }

        let generation = session.generation;
        let frame = session.frame.clone();
        let display = session.display.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let job = OcrJob {
            generation,
            frame,
            rect,
            cancel: cancel.clone(),
        };
        self.awaiting_ocr = Some(OcrWait {
            generation,
            display,
            cancel,
            action,
        });
        if let Err(error) = self.ocr_worker.submit(job) {
            self.awaiting_ocr = None;
            self.log_diag("failed");
            self.show_status(
                StatusKind::Error,
                &format!("无法提交识别任务：{error}"),
                1,
                ERROR_HUD_HOLD,
                Some(session.display.logical_bounds),
            );
        }
    }

    fn cancel_overlay_session(&mut self) {
        let Some(session) = self.overlay_session.take() else {
            return;
        };
        drop(session.observer);
        self.diag.first_render_at = self.take_first_render();
        let _ = self.overlay.hide();
        self.overlay.set_frame(Image::default());
        platform::window::restore_cursor();
        if let Some(ocr) = self.awaiting_ocr.take() {
            ocr.cancel.store(true, Ordering::Relaxed);
        }
        self.log_diag("cancelled");
        platform::window::restore_previous_app();
        self.exit_code = 0;
        self.quit_if_oneshot();
    }

    fn hide_overlay_without_restore(&mut self) {
        if let Some(session) = self.overlay_session.take() {
            drop(session.observer);
            let _ = self.overlay.hide();
            self.overlay.set_frame(Image::default());
            platform::window::restore_cursor();
        }
    }

    fn handle_ocr_ready(&mut self, ready: OcrReady) {
        if self.awaiting_ocr.as_ref().map(|wait| wait.generation) != Some(ready.generation) {
            return;
        }
        let wait = self.awaiting_ocr.take().expect("刚刚校验过等待中的 OCR");
        let ready_at = Instant::now();
        self.diag.ocr_ready_at = Some(ready_at);
        self.diag.ocr = ready.timings;
        let bounds = wait.display.logical_bounds;
        let action = wait.action;

        match ready.outcome {
            Ok(Some(text)) => match action {
                HotkeyAction::OcrToClipboard => match output::set_text(&text.text) {
                    Ok(()) => {
                        self.diag.clipboard_at = Some(Instant::now());
                        let message = format!("已复制 {} 行文字", text.lines);
                        self.log_diag("done");
                        self.show_status(
                            StatusKind::Success,
                            &message,
                            0,
                            SUCCESS_HUD_HOLD,
                            Some(bounds),
                        );
                    }
                    Err(error) => {
                        self.log_diag("clipboard failed");
                        self.show_status(
                            StatusKind::Error,
                            &format!("已识别文字，但写入剪贴板失败：{error}"),
                            1,
                            ERROR_HUD_HOLD,
                            Some(bounds),
                        );
                    }
                },
                HotkeyAction::OcrToTranslate => self.show_translation(&text.text, bounds),
            },
            Ok(None) => {
                self.log_diag("no text");
                self.show_status(
                    StatusKind::Empty,
                    "未识别到文字",
                    0,
                    EMPTY_HUD_HOLD,
                    Some(bounds),
                );
            }
            Err(PipelineError::Cancelled) => {
                self.quit_if_oneshot();
            }
            Err(error) => {
                self.log_diag("OCR failed");
                self.show_status(
                    StatusKind::Error,
                    &format!("识别失败：{error}"),
                    1,
                    ERROR_HUD_HOLD,
                    Some(bounds),
                );
            }
        }
    }

    fn current_display_bounds(&self) -> LogicalRect {
        let mut backend = match platform::create_capture_backend() {
            Ok(backend) => backend,
            Err(_) => return LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
        };
        let cursor = backend.cursor_position().ok();
        let displays = backend.displays().ok();
        if let (Some(cursor), Some(displays)) = (cursor, displays)
            && let Some(display) = display_at(&displays, cursor)
                .or_else(|| displays.iter().find(|display| display.primary))
                .or_else(|| displays.first())
        {
            return display.logical_bounds;
        }
        LogicalRect::new(0.0, 0.0, 1440.0, 900.0)
    }

    fn show_status(
        &mut self,
        kind: StatusKind,
        message: &str,
        exit_code: i32,
        hold: Duration,
        bounds: Option<LogicalRect>,
    ) {
        self.exit_code = exit_code;
        if self.status_visible {
            let _ = self.status_hud.hide();
            self.status_visible = false;
        }
        self.status_token = self.status_token.wrapping_add(1);
        let token = self.status_token;
        let bounds = bounds.unwrap_or_else(|| self.current_display_bounds());
        let layout = status::layout(kind, message);
        let (width, height) = (layout.width, layout.height);
        let (x, y) = status::bottom_center(bounds, width, height);

        self.status_hud.set_kind(kind);
        self.status_hud.set_message(layout.text.into());
        self.status_hud.set_hud_width(layout.width);
        self.status_hud.set_hud_height(layout.height);
        self.status_hud
            .window()
            .set_size(LogicalSize::new(width, height));
        self.status_hud
            .window()
            .set_position(LogicalPosition::new(x as f32, y as f32));
        if let Err(error) = platform::window::queue_hud_presentation() {
            eprintln!("Failed to prepare status HUD: {error}");
            self.quit_if_oneshot();
            return;
        }
        if let Err(error) = self.status_hud.show() {
            platform::window::cancel_queued_presentation();
            eprintln!("Failed to show status HUD: {error}");
            self.quit_if_oneshot();
            return;
        }
        platform::window::restore_previous_app();
        self.status_visible = true;

        let sink = self.sink.clone();
        Timer::single_shot(hold, move || {
            sink.emit(AppEvent::DismissStatus { token });
        });
    }

    fn show_permission(&mut self, stage: PermissionStage, note: Option<&str>) {
        let focus = self.permission.as_ref().map(|permission| permission.focus);
        let view = permission::view(stage, focus, note);
        self.permission = Some(PermissionUi {
            stage,
            focus: view.focused_action,
            note: note.map(str::to_string),
            view: view.clone(),
        });
        self.apply_permission_ui(&view);

        if !self.permission_visible {
            let bounds = self.current_display_bounds();
            let (x, y) = dialog_position(bounds, DIALOG_WIDTH, DIALOG_HEIGHT);
            self.permission_dialog
                .window()
                .set_size(LogicalSize::new(DIALOG_WIDTH, DIALOG_HEIGHT));
            self.permission_dialog
                .window()
                .set_position(LogicalPosition::new(x as f32, y as f32));
            let weak_dialog = self.permission_dialog.as_weak();
            if let Err(error) = platform::window::queue_dialog_presentation(move || {
                let Some(ui) = weak_dialog.upgrade() else {
                    return;
                };
                if let Err(error) = platform::window::focus_window(ui.window()) {
                    eprintln!("Failed to focus permission window: {error}");
                }
                ui.invoke_grab_focus();
            }) {
                eprintln!("Failed to prepare permission window: {error}");
                self.exit_code = 1;
                self.quit_if_oneshot();
                return;
            }
            if let Err(error) = self.permission_dialog.show() {
                platform::window::cancel_queued_presentation();
                eprintln!("Failed to show permission dialog: {error}");
                self.exit_code = 1;
                self.quit_if_oneshot();
                return;
            }
            self.permission_visible = true;
        } else {
            self.permission_dialog.invoke_grab_focus();
        }
    }

    fn apply_permission_ui(&self, view: &PermissionView) {
        let dialog = &self.permission_dialog;
        dialog.set_title_text(view.title.as_str().into());
        dialog.set_body_text(view.body.as_str().into());
        dialog.set_note_text(view.note.as_str().into());
        dialog.set_has_note(view.has_note);
        dialog.set_primary_label(view.primary_label.as_str().into());
        dialog.set_secondary_label(view.secondary_label.as_str().into());
        dialog.set_has_secondary(view.has_secondary);
        dialog.set_cancel_label(view.cancel_label.as_str().into());
        dialog.set_focused_action(view.focused_index);
    }

    fn refresh_permission(
        &mut self,
        stage: PermissionStage,
        focus: PermissionAction,
        note: Option<String>,
    ) {
        let view = permission::view(stage, Some(focus), note.as_deref());
        self.permission = Some(PermissionUi {
            stage,
            focus: view.focused_action,
            note,
            view: view.clone(),
        });
        self.apply_permission_ui(&view);
    }

    fn permission_navigate(&mut self, delta: i32) {
        let Some(permission) = self.permission.as_ref() else {
            return;
        };
        let next = permission::navigate(&permission.view.actions, permission.focus, delta);
        let stage = permission.stage;
        let note = permission.note.clone();
        self.refresh_permission(stage, next, note);
    }

    fn permission_activate(&mut self) {
        let Some(permission) = self.permission.as_ref() else {
            return;
        };
        let action = permission.focus;
        self.execute_permission_action(action);
    }

    fn permission_click_index(&mut self, index: usize) {
        let Some(action) = self
            .permission
            .as_ref()
            .and_then(|permission| permission.view.actions.get(index).copied().flatten())
        else {
            return;
        };
        self.execute_permission_action(action);
    }

    fn execute_permission_action(&mut self, action: PermissionAction) {
        let Some(permission) = self.permission.as_ref() else {
            return;
        };
        let stage = permission.stage;
        let note = permission.note.clone();
        self.refresh_permission(stage, action, note);

        match action {
            PermissionAction::Request => {
                let state = platform::request_screen_capture();
                if state.is_granted() {
                    self.close_permission();
                    self.start_capture();
                } else {
                    self.show_permission(PermissionStage::Pending, Some(PENDING_NOTE));
                }
            }
            PermissionAction::OpenSettings => {
                if let Err(error) = platform::window::open_screen_recording_settings() {
                    self.show_permission(
                        PermissionStage::Pending,
                        Some(&format!("无法打开系统设置：{error}")),
                    );
                } else {
                    self.show_permission(PermissionStage::Pending, Some(SETTINGS_OPENED_NOTE));
                }
            }
            PermissionAction::Recheck => {
                if platform::preflight_screen_capture().is_granted() {
                    self.close_permission();
                    self.start_capture();
                } else {
                    self.show_permission(PermissionStage::Pending, Some(RECHECK_FAILED_NOTE));
                }
            }
            PermissionAction::Cancel => {
                self.close_permission();
                platform::window::restore_previous_app();
                self.exit_code = 0;
                self.quit_if_oneshot();
            }
        }
    }

    fn close_permission(&mut self) {
        let _ = self.permission_dialog.hide();
        self.permission_visible = false;
        self.permission = None;
    }

    fn show_translation(&mut self, source: &str, bounds: LogicalRect) {
        self.translate_source = source.to_string();
        self.translate_window.set_source_text(source.into());
        self.translate_window
            .set_translation_text(TRANSLATE_PLACEHOLDER.into());
        self.translate_window.set_status_text("".into());
        self.translate_window.set_has_status(false);
        self.exit_code = 0;

        if self.translate_visible {
            if let Err(error) = platform::window::focus_window(self.translate_window.window()) {
                eprintln!("Failed to focus translation window: {error}");
            }
            self.translate_window.invoke_grab_focus();
            self.log_diag("done");
            return;
        }

        let (x, y) = dialog_position(bounds, TRANSLATE_WIDTH, TRANSLATE_HEIGHT);
        self.translate_window
            .window()
            .set_size(LogicalSize::new(TRANSLATE_WIDTH, TRANSLATE_HEIGHT));
        self.translate_window
            .window()
            .set_position(LogicalPosition::new(x as f32, y as f32));
        let weak_window = self.translate_window.as_weak();
        if let Err(error) = platform::window::queue_dialog_presentation(move || {
            let Some(ui) = weak_window.upgrade() else {
                return;
            };
            if let Err(error) = platform::window::focus_window(ui.window()) {
                eprintln!("Failed to focus translation window: {error}");
            }
            ui.invoke_grab_focus();
        }) {
            eprintln!("Failed to prepare translation window: {error}");
            self.show_status(
                StatusKind::Error,
                &format!("无法显示翻译窗口：{error}"),
                1,
                ERROR_HUD_HOLD,
                Some(bounds),
            );
            return;
        }
        if let Err(error) = self.translate_window.show() {
            platform::window::cancel_queued_presentation();
            eprintln!("Failed to show translation window: {error}");
            self.show_status(
                StatusKind::Error,
                &format!("无法显示翻译窗口：{error}"),
                1,
                ERROR_HUD_HOLD,
                Some(bounds),
            );
            return;
        }
        self.translate_visible = true;
        self.log_diag("done");
    }

    fn hide_translate_without_restore(&mut self) {
        if self.translate_visible {
            let _ = self.translate_window.hide();
            self.translate_visible = false;
        }
        self.translate_window.set_source_text("".into());
        self.translate_window.set_translation_text("".into());
        self.translate_window.set_status_text("".into());
        self.translate_window.set_has_status(false);
        self.translate_source.clear();
    }

    fn close_translate_window(&mut self) {
        self.hide_translate_without_restore();
        platform::window::restore_previous_app();
        self.exit_code = 0;
        self.quit_if_oneshot();
    }

    fn copy_translate_source(&mut self) {
        if self.translate_source.is_empty() {
            return;
        }
        match output::set_text(&self.translate_source) {
            Ok(()) => {
                self.translate_window.set_status_text("已复制原文".into());
                self.translate_window.set_has_status(true);
            }
            Err(error) => {
                self.translate_window
                    .set_status_text(format!("复制失败：{error}").into());
                self.translate_window.set_has_status(true);
            }
        }
    }

    fn log_diag(&self, outcome: &str) {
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

fn to_ui_rect(rect: VisualRect) -> UiRect {
    UiRect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    }
}

fn dialog_position(bounds: LogicalRect, width: f32, height: f32) -> (f64, f64) {
    let width = f64::from(width);
    let height = f64::from(height);
    let x = bounds.x + (bounds.width - width) / 2.0;
    let y = bounds.y + (bounds.height - height) / 2.0;
    let x = x.clamp(bounds.x, (bounds.x + bounds.width - width).max(bounds.x));
    let y = y.clamp(bounds.y, (bounds.y + bounds.height - height).max(bounds.y));
    (x, y)
}
