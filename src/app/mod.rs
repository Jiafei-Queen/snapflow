//! 主线程应用编排：热键/命令 → 采集 → 冻结帧覆盖窗口 → OCR → 剪贴板 / 翻译窗口 / HUD。

mod capture_service;
mod events;
mod model_inspector;
pub mod permission;
pub mod status;
mod window_visibility;

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use slint::{
    Color, ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, Timer, VecModel,
};

use crate::capture::{
    CaptureError, CaptureTarget, CaptureTimings, DisplayInfo, Frame, LogicalPoint, LogicalRect,
    PixelRect,
};
use crate::config::{self, Config};
use crate::console::{
    self, ConsolePage, DiagnosticsInfo, ModelDownloadInfo, ModelStatus, OnboardingContext,
    OnboardingStep, diagnostics_text, onboarding_view,
};
use crate::hotkey::{HotkeyAction, HotkeyBindings, parse_bindings};
use crate::model::store::{self as model_store, Inventory};
use crate::overlay::state::{OverlayInput, OverlayKey, OverlayOutcome, OverlayState};
use crate::overlay::visual::{OverlayVisual, project_with_action};
use crate::pipeline::{OcrJob, OcrReady, OcrTimings, OcrWorker, PipelineError, default_model_dir};
use crate::platform::contract::{
    APP_ID, AppWindowHost, ClipboardService, DismissFocus, DisplaySnapshot, ExternalHotkeyGuide,
    HotkeyCaptureGuard, HotkeyDisplayBindings, HotkeyEvent, HotkeyMode, HotkeyService, HudHost,
    HudKind, HudRequest, OverlayEvent, OverlayHost, OverlayRequest, PointerPhase, PresentationKind,
    Readiness, ReadinessService, SetupRequirement, TrayAction, TrayService, WindowGeometry,
    WindowRole, readiness::describe_requirement,
};
use crate::platform::geometry::logical_to_pixel;
use crate::platform::instance::{self, InstanceCommand};
use crate::platform::{self, autostart};
use crate::translate::{
    CropRgba, Language, OcrBlock, PreparedTranslation, TranslateJob, TranslateReady,
    TranslateWorker, catalog as translate_catalog, store as translate_store, translate_geometry,
};
use crate::ui::{ConsoleWindow, ModelItem, PermissionDialog, TranslateItem, TranslateWindow};

use capture_service::CaptureService;
use events::{AppEvent, EventSink, PreparedCapture, WakeHandle};
use model_inspector::{ModelInspectionRequest, ModelInspectionResult, ModelInspector};
use window_visibility::HiddenWindowTracker;
use permission::{
    PENDING_NOTE, PermissionAction, PermissionStage, PermissionView, RECHECK_FAILED_NOTE,
    RESTART_REQUIRED_NOTE, SETTINGS_OPENED_NOTE,
};

const SUCCESS_HUD_HOLD: Duration = Duration::from_millis(3000);
const EMPTY_HUD_HOLD: Duration = Duration::from_millis(2400);
const ERROR_HUD_HOLD: Duration = Duration::from_millis(4000);
const DIALOG_WIDTH: f32 = 460.0;
const DIALOG_HEIGHT: f32 = 292.0;
const CONSOLE_WIDTH: f32 = 920.0;
const CONSOLE_HEIGHT: f32 = 620.0;
const TOAST_HOLD: Duration = Duration::from_millis(3000);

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DesktopLaunch {
    /// 普通启动：按设置决定是否打开控制台。
    Gui,
    /// `snapflow console`：强制打开控制台。
    Console,
    /// `snapflow run`：无界面常驻。
    Headless,
}

struct ResidentOptions {
    config: Config,
    config_path: PathBuf,
    bindings: HotkeyBindings,
    launch: DesktopLaunch,
}

struct OneShotOptions {
    action: HotkeyAction,
    target: CaptureTarget,
}

pub fn run_capture(
    process_started: Instant,
    force_gpu: bool,
) -> Result<i32, Box<dyn std::error::Error>> {
    run_capture_with(process_started, HotkeyAction::OcrToClipboard, None, force_gpu)
}

pub fn run_capture_with(
    process_started: Instant,
    action: HotkeyAction,
    display: Option<String>,
    force_gpu: bool,
) -> Result<i32, Box<dyn std::error::Error>> {
    match instance::send(InstanceCommand::capture(action, display.clone())) {
        Ok(()) => return Ok(0),
        Err(instance::InstanceError::Unsupported) => {}
        Err(instance::InstanceError::Connect { source, .. })
            if matches!(
                source.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) => {}
        Err(error) => return Err(error.into()),
    }
    platform::window::detach_owned_console();
    let target = capture_target_from_display(display);
    run(
        process_started,
        RunMode::OneShot,
        None,
        Some(OneShotOptions { action, target }),
        force_gpu,
    )
}

fn capture_target_from_display(display: Option<String>) -> CaptureTarget {
    match display {
        Some(name) => CaptureTarget::Named(name),
        None => CaptureTarget::Auto,
    }
}

pub fn run_resident(
    process_started: Instant,
    force_gpu: bool,
) -> Result<i32, Box<dyn std::error::Error>> {
    platform::window::detach_owned_console();
    launch_desktop(process_started, DesktopLaunch::Headless, force_gpu)
}

pub fn run_gui(
    process_started: Instant,
    force_gpu: bool,
) -> Result<i32, Box<dyn std::error::Error>> {
    platform::window::detach_owned_console();
    launch_desktop(process_started, DesktopLaunch::Gui, force_gpu)
}

pub fn run_console(
    process_started: Instant,
    force_gpu: bool,
) -> Result<i32, Box<dyn std::error::Error>> {
    platform::window::detach_owned_console();
    launch_desktop(process_started, DesktopLaunch::Console, force_gpu)
}

fn launch_desktop(
    process_started: Instant,
    launch: DesktopLaunch,
    force_gpu: bool,
) -> Result<i32, Box<dyn std::error::Error>> {
    if matches!(launch, DesktopLaunch::Headless) && instance::probe()? {
        return Ok(0);
    }
    let config_path = config::config_path()?;
    let config = config::load_from(&config_path)?;
    if model_store::override_dir().is_none() {
        model_store::active_spec(&config).map_err(|error| {
            format!(
                "invalid [models] active in {}: {error}",
                config_path.display()
            )
        })?;
    }
    if !matches!(launch, DesktopLaunch::Headless) {
        let show_console = matches!(launch, DesktopLaunch::Console)
            || (matches!(launch, DesktopLaunch::Gui) && config.general.open_console_on_launch);
        if show_console {
            if instance::send(InstanceCommand::ShowConsole).is_ok() {
                return Ok(0);
            }
        } else if instance::probe()? {
            return Ok(0);
        }
    }
    let bindings = parse_bindings(&config.hotkeys)
        .map_err(|error| format!("invalid hotkeys in {}: {error}", config_path.display()))?;
    run(
        process_started,
        RunMode::Resident,
        Some(ResidentOptions {
            config,
            config_path,
            bindings,
            launch,
        }),
        None,
        force_gpu,
    )
}

fn run(
    process_started: Instant,
    mode: RunMode,
    resident: Option<ResidentOptions>,
    oneshot: Option<OneShotOptions>,
    force_gpu: bool,
) -> Result<i32, Box<dyn std::error::Error>> {
    select_backend()?;
    slint::set_xdg_app_id(APP_ID).map_err(slint_error)?;
    platform::window::prepare_app()?;
    let permission_dialog = PermissionDialog::new().map_err(slint_error)?;
    let translate_window = TranslateWindow::new().map_err(slint_error)?;
    let console_window = ConsoleWindow::new().map_err(slint_error)?;

    let (event_tx, event_rx) = mpsc::channel();
    let wake = WakeHandle::slint_event_loop();
    let sink = EventSink::new(event_tx, wake.clone());
    let window_host = platform::create_app_window_host();
    let hud_host = platform::create_hud_host()?;
    let readiness = platform::create_readiness_service();
    let clipboard = platform::create_clipboard_service_for_mode(mode.is_resident());
    let overlay_host = platform::create_overlay_host({
        let overlay_sink = sink.clone();
        Arc::new(move |event| overlay_sink.emit(AppEvent::Overlay(event)))
    })?;
    let preferred_pixels = overlay_host.preferred_pixels();

    let (config, config_path, launch, bindings) = match resident {
        Some(options) => (
            options.config,
            options.config_path,
            options.launch,
            Some(options.bindings),
        ),
        None => (
            Config::default(),
            PathBuf::new(),
            DesktopLaunch::Headless,
            None,
        ),
    };

    let show_on_existing = matches!(launch, DesktopLaunch::Console)
        || (matches!(launch, DesktopLaunch::Gui) && config.general.open_console_on_launch);
    let _instance_guard = if mode.is_resident() {
        match instance::bind_or_probe({
            let sink = sink.clone();
            move |command| sink.emit(AppEvent::Instance(command))
        }) {
            Ok(Some(guard)) => Some(guard),
            Ok(None) => {
                if show_on_existing {
                    let _ = instance::send(InstanceCommand::ShowConsole);
                }
                return Ok(0);
            }
            Err(error) => return Err(error.into()),
        }
    } else {
        None
    };

    let hotkey_service = if let Some(bindings) = bindings {
        let hotkey_sink = sink.clone();
        Some(platform::create_hotkey_service(
            Arc::new(move |event| hotkey_sink.emit(AppEvent::Hotkey(event))),
            &bindings,
        )?)
    } else {
        None
    };

    let capture_service = CaptureService::spawn(sink.clone(), preferred_pixels)?;
    let ocr_sink = sink.clone();
    let ocr_worker = OcrWorker::spawn(default_model_dir()?, force_gpu, move |ready| {
        ocr_sink.emit(AppEvent::OcrReady(ready));
    })?;
    parse_translate_config(&config).map_err(|message| {
        Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            message,
        )) as Box<dyn std::error::Error>
    })?;
    let translate_root = translate_store::models_root(&config_path)?;
    let translate_threads = std::thread::available_parallelism()
        .map(|count| (count.get() / 2).max(1))
        .unwrap_or(2);
    let translate_sink = sink.clone();
    let translate_worker =
        TranslateWorker::spawn(translate_root, translate_threads, move |ready| {
            translate_sink.emit(AppEvent::TranslateReady(ready))
        })?;

    let app = Rc::new(RefCell::new(App::new(
        overlay_host,
        window_host,
        hud_host,
        readiness,
        clipboard,
        hotkey_service,
        permission_dialog,
        translate_window,
        console_window,
        event_rx,
        sink.clone(),
        capture_service,
        ocr_worker,
        translate_worker,
        process_started,
        mode,
        config,
        config_path,
    )));
    wire_ui(&app);
    let _wake_guard = wake.register_main_handler({
        let weak = Rc::downgrade(&app);
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().drain_events();
            }
        }
    });
    let wake_after_loop_start = wake.clone();
    Timer::single_shot(Duration::ZERO, move || {
        wake_after_loop_start.reschedule();
    });

    if mode.is_resident() {
        let tray_sink = sink.clone();
        match platform::create_tray_service(move |action| tray_sink.emit(AppEvent::Tray(action))) {
            Ok(tray) => app.borrow_mut().tray = Some(tray),
            Err(error) => eprintln!("Warning: system tray unavailable: {error}"),
        }
        app.borrow_mut().initialize_desktop(launch);
        if std::env::var_os("SNAPFLOW_DIAG").is_some() {
            eprintln!("[diag] resident ready");
        }
    } else {
        if let Some(oneshot) = oneshot {
            let mut app_ref = app.borrow_mut();
            app_ref.active_action = oneshot.action;
            app_ref.pending_target = oneshot.target;
        }
        let begin_app = app.clone();
        Timer::single_shot(Duration::ZERO, move || {
            begin_app.borrow_mut().begin();
        });
    }
    let loop_result = slint::run_event_loop_until_quit();
    let exit_code = app.borrow().exit_code;
    app.borrow_mut().capture_service.close();
    app.borrow_mut().model_inspector.close();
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
    #[cfg(not(target_os = "macos"))]
    {
        slint::BackendSelector::new().select()?;
    }
    Ok(())
}

fn slint_error(error: slint::PlatformError) -> Box<dyn std::error::Error> {
    Box::new(error)
}

fn wire_ui(app: &Rc<RefCell<App>>) {
    let weak = Rc::downgrade(app);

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
    app.borrow().translate_window.on_close_clicked({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().close_translate_window();
            }
        }
    });
    app.borrow().translate_window.on_copy_translation_clicked({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().copy_translate_translation();
            }
        }
    });
    app.borrow().translate_window.on_copy_source_clicked({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().copy_translate_source();
            }
        }
    });
    app.borrow().translate_window.on_toggle_original_clicked({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().toggle_translate_original();
            }
        }
    });
    app.borrow().console_window.on_close_clicked({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().close_console();
            }
        }
    });
    app.borrow().console_window.window().on_close_requested({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().close_console();
            }
            slint::CloseRequestResponse::HideWindow
        }
    });
    app.borrow().console_window.on_quit_clicked({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().quit_app();
            }
        }
    });
    app.borrow().console_window.on_navigate({
        let weak = weak.clone();
        move |page| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().console_navigate(page);
            }
        }
    });
    app.borrow().console_window.on_onboarding_primary({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().onboarding_primary();
            }
        }
    });
    app.borrow().console_window.on_onboarding_secondary({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().onboarding_secondary();
            }
        }
    });
    app.borrow().console_window.on_onboarding_skip({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().onboarding_skip();
            }
        }
    });
    app.borrow().console_window.on_onboarding_back({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().onboarding_back();
            }
        }
    });
    app.borrow().console_window.on_onboarding_back_to({
        let weak = weak.clone();
        move |step| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().onboarding_back_to(step);
            }
        }
    });
    app.borrow().console_window.on_capture_clipboard({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut()
                    .console_capture(HotkeyAction::OcrToClipboard);
            }
        }
    });
    app.borrow().console_window.on_capture_translate({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut()
                    .console_capture(HotkeyAction::OcrToTranslate);
            }
        }
    });
    app.borrow().console_window.on_toggle_pause({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().toggle_pause();
            }
        }
    });
    app.borrow().console_window.on_permission_request({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().console_permission_request();
            }
        }
    });
    app.borrow().console_window.on_permission_settings({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().console_permission_settings();
            }
        }
    });
    app.borrow().console_window.on_permission_recheck({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().console_permission_recheck();
            }
        }
    });
    app.borrow().console_window.on_open_model_folder({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().open_model_folder();
            }
        }
    });
    app.borrow().console_window.on_download_model({
        let weak = weak.clone();
        move |tier| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().download_model(&tier);
            }
        }
    });
    app.borrow().console_window.on_remove_model({
        let weak = weak.clone();
        move |tier| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().remove_model(&tier);
            }
        }
    });
    app.borrow().console_window.on_activate_model({
        let weak = weak.clone();
        move |tier| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().activate_model(&tier);
            }
        }
    });
    app.borrow().console_window.on_download_active_model({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().start_active_model_download();
            }
        }
    });
    app.borrow().console_window.on_download_translate_model({
        let weak = weak.clone();
        move |pair| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().download_translate_model(&pair);
            }
        }
    });
    app.borrow().console_window.on_remove_translate_model({
        let weak = weak.clone();
        move |pair| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().remove_translate_model(&pair);
            }
        }
    });
    app.borrow().console_window.on_set_translate_target({
        let weak = weak.clone();
        move |target| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().set_translate_target(&target);
            }
        }
    });
    app.borrow().console_window.on_open_config_folder({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().open_config_folder();
            }
        }
    });
    app.borrow().console_window.on_toggle_open_console({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().toggle_open_console_on_launch();
            }
        }
    });
    app.borrow().console_window.on_toggle_launch_at_login({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().toggle_launch_at_login();
            }
        }
    });
    app.borrow().console_window.on_copy_autostart_snippet({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().copy_autostart_snippet();
            }
        }
    });
    app.borrow().console_window.on_edit_hotkey({
        let weak = weak.clone();
        move |action| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().begin_hotkey_capture(action);
            }
        }
    });
    app.borrow().console_window.on_cancel_hotkey_edit({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().cancel_hotkey_capture();
            }
        }
    });
    app.borrow().console_window.on_hotkey_key({
        let weak = weak.clone();
        move |token, alt, ctrl, shift, meta| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut()
                    .hotkey_key_input(&token, alt, ctrl, shift, meta);
            }
        }
    });
    app.borrow().console_window.on_reset_hotkeys({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().reset_hotkeys();
            }
        }
    });
    app.borrow().console_window.on_configure_hotkeys({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().configure_system_hotkeys();
            }
        }
    });
    app.borrow().console_window.on_copy_hotkey_snippet({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().copy_hotkey_snippet();
            }
        }
    });
    app.borrow().console_window.on_refresh_checks({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().console_refresh_checks();
            }
        }
    });
    app.borrow().console_window.on_copy_diagnostics({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().copy_diagnostics();
            }
        }
    });
    app.borrow().console_window.on_replay_onboarding({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().replay_onboarding();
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
}

struct CaptureWait {
    generation: u64,
}

struct OcrWait {
    generation: u64,
    display: DisplayInfo,
    rect: PixelRect,
    cancel: Arc<AtomicBool>,
    action: HotkeyAction,
}

struct TranslateWait {
    generation: u64,
    cancel: Arc<AtomicBool>,
}

struct TranslateSession {
    generation: u64,
    source_text: String,
    translation_text: String,
    geometry: crate::translate::scene::TranslateGeometry,
    showing_original: bool,
    /// 是否已有可切换/查看的翻译结果。
    ready: bool,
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

struct ModelDownloadState {
    info: ModelDownloadInfo,
    activate_if_missing: bool,
}

struct TranslateModelDownloadState {
    pair: String,
    info: ModelDownloadInfo,
}

struct App {
    overlay_host: Box<dyn OverlayHost>,
    window_host: Box<dyn AppWindowHost>,
    hud_host: Box<dyn HudHost>,
    readiness: Box<dyn ReadinessService>,
    clipboard: Box<dyn ClipboardService>,
    hotkey_service: Option<Box<dyn HotkeyService>>,
    permission_dialog: PermissionDialog,
    translate_window: TranslateWindow,
    console_window: ConsoleWindow,
    display_snapshot: Option<DisplaySnapshot>,
    events: mpsc::Receiver<AppEvent>,
    sink: Arc<EventSink>,
    capture_service: CaptureService,
    model_inspector: ModelInspector,
    model_inspect_generation: u64,
    ocr_model_statuses: HashMap<PathBuf, ModelStatus>,
    translate_model_statuses: HashMap<translate_catalog::TranslatePair, ModelStatus>,
    ocr_worker: OcrWorker,
    translate_worker: TranslateWorker,
    process_started: Instant,
    mode: RunMode,
    active_action: HotkeyAction,
    pending_target: CaptureTarget,
    hidden_windows: HiddenWindowTracker,
    translate_visible: bool,
    translate_session: Option<TranslateSession>,
    diag_enabled: bool,
    exit_code: i32,
    generation: u64,
    overlay_session: Option<OverlaySession>,
    awaiting_capture: Option<CaptureWait>,
    awaiting_ocr: Option<OcrWait>,
    awaiting_translate: Option<TranslateWait>,
    permission: Option<PermissionUi>,
    permission_visible: bool,
    status_visible: bool,
    status_token: u64,
    pending_hud_hide_sync: bool,
    diag: SessionDiag,
    console_visible: bool,
    console_page: ConsolePage,
    console_onboarding: Option<OnboardingStep>,
    onboarding_offered: bool,
    hotkey_capture: Option<HotkeyAction>,
    hotkey_capture_guard: Option<HotkeyCaptureGuard>,
    hotkey_message: Option<String>,
    effective_hotkeys: HotkeyDisplayBindings,
    hotkey_external_guide: Option<ExternalHotkeyGuide>,
    pending_activation_token: Option<String>,
    config: Config,
    config_path: PathBuf,
    hotkeys_paused: bool,
    capture_readiness: Readiness,
    permission_granted: bool,
    permission_requested: bool,
    model_status: ModelStatus,
    model_path: PathBuf,
    models_root: PathBuf,
    model_overridden: bool,
    model_items: Vec<ModelItem>,
    model_download: Option<ModelDownloadState>,
    model_download_error: Option<String>,
    pending_model_delete: Option<String>,
    translate_target: Language,
    translate_models_root: PathBuf,
    translate_models_overridden: bool,
    translate_model_items: Vec<ModelItem>,
    translate_models_ready: bool,
    translate_models_summary: String,
    translate_model_download: Option<TranslateModelDownloadState>,
    pending_translate_model_delete: Option<String>,
    last_result: Option<String>,
    last_error: Option<String>,
    toast: Option<String>,
    toast_token: u64,
    tray: Option<Box<dyn TrayService>>,
}

impl App {
    #[allow(clippy::too_many_arguments)]
    fn new(
        overlay_host: Box<dyn OverlayHost>,
        window_host: Box<dyn AppWindowHost>,
        hud_host: Box<dyn HudHost>,
        mut readiness: Box<dyn ReadinessService>,
        clipboard: Box<dyn ClipboardService>,
        hotkey_service: Option<Box<dyn HotkeyService>>,
        permission_dialog: PermissionDialog,
        translate_window: TranslateWindow,
        console_window: ConsoleWindow,
        events: mpsc::Receiver<AppEvent>,
        sink: Arc<EventSink>,
        capture_service: CaptureService,
        ocr_worker: OcrWorker,
        translate_worker: TranslateWorker,
        process_started: Instant,
        mode: RunMode,
        config: Config,
        config_path: PathBuf,
    ) -> Self {
        let capture_readiness = readiness.screen_capture();
        let permission_granted = capture_readiness.is_ready();
        let translate_target = parse_translate_config(&config).unwrap_or(Language::Zh);
        let effective_hotkeys = hotkey_service
            .as_ref()
            .and_then(|service| service.effective_bindings())
            .unwrap_or_else(|| HotkeyDisplayBindings {
                ocr_to_clipboard: config.hotkeys.ocr_to_clipboard.clone(),
                ocr_to_translate: config.hotkeys.ocr_to_translate.clone(),
            });
        let hotkey_external_guide = hotkey_service
            .as_ref()
            .and_then(|service| service.external_guide());
        let model_inspector = ModelInspector::spawn(sink.clone());
        let mut app = Self {
            overlay_host,
            window_host,
            hud_host,
            readiness,
            clipboard,
            hotkey_service,
            permission_dialog,
            translate_window,
            console_window,
            display_snapshot: None,
            events,
            sink,
            capture_service,
            model_inspector,
            model_inspect_generation: 0,
            ocr_model_statuses: HashMap::new(),
            translate_model_statuses: HashMap::new(),
            ocr_worker,
            translate_worker,
            process_started,
            mode,
            active_action: HotkeyAction::OcrToClipboard,
            pending_target: CaptureTarget::Auto,
            hidden_windows: HiddenWindowTracker::default(),
            translate_visible: false,
            translate_session: None,
            diag_enabled: std::env::var_os("SNAPFLOW_DIAG").is_some(),
            exit_code: 0,
            generation: 0,
            overlay_session: None,
            awaiting_capture: None,
            awaiting_ocr: None,
            awaiting_translate: None,
            permission: None,
            permission_visible: false,
            status_visible: false,
            status_token: 0,
            pending_hud_hide_sync: false,
            diag: SessionDiag::default(),
            console_visible: false,
            console_page: ConsolePage::Overview,
            console_onboarding: None,
            onboarding_offered: false,
            hotkey_capture: None,
            hotkey_capture_guard: None,
            hotkey_message: None,
            effective_hotkeys,
            hotkey_external_guide,
            pending_activation_token: None,
            config,
            config_path,
            hotkeys_paused: false,
            capture_readiness,
            permission_granted,
            permission_requested: false,
            model_status: ModelStatus::Missing("尚未检查".into()),
            model_path: PathBuf::new(),
            models_root: PathBuf::new(),
            model_overridden: false,
            model_items: Vec::new(),
            model_download: None,
            model_download_error: None,
            pending_model_delete: None,
            translate_target,
            translate_models_root: PathBuf::new(),
            translate_models_overridden: false,
            translate_model_items: Vec::new(),
            translate_models_ready: false,
            translate_models_summary: "尚未检查".into(),
            translate_model_download: None,
            pending_translate_model_delete: None,
            last_result: None,
            last_error: None,
            toast: None,
            toast_token: 0,
            tray: None,
        };
        if app.mode.is_resident() {
            app.refresh_models();
        }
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
        self.start_capture_if_ready();
    }

    fn refresh_capture_readiness(&mut self) -> Readiness {
        let readiness = self.readiness.screen_capture();
        self.permission_granted = readiness.is_ready();
        self.capture_readiness = readiness.clone();
        readiness
    }

    fn start_capture_if_ready(&mut self) {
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
            AppEvent::HiddenWindowsSettled { generation } => {
                self.handle_hidden_windows_settled(generation)
            }
            AppEvent::OcrReady(ready) => self.handle_ocr_ready(ready),
            AppEvent::TranslateReady(ready) => self.handle_translate_ready(ready),
            AppEvent::Overlay(event) => self.handle_overlay_event(event),
            AppEvent::DisplaySnapshot(snapshot) => {
                self.display_snapshot = Some(snapshot);
            }
            AppEvent::WindowPresented(role) => self.handle_window_presented(role),
            AppEvent::DismissStatus { token } => {
                if token == self.status_token && self.status_visible {
                    self.hud_host.dismiss_on_timeout(token);
                    self.status_visible = false;
                    self.quit_if_oneshot();
                }
            }
            AppEvent::Hotkey(event) => self.handle_hotkey_event(event),
            AppEvent::Instance(command) => self.handle_instance_command(command),
            AppEvent::Tray(action) => self.handle_tray_action(action),
            AppEvent::DismissToast { token } => {
                if token == self.toast_token && self.toast.is_some() {
                    self.toast = None;
                    self.sync_console();
                }
            }
            AppEvent::CapturedHotkey(key) => {
                if key.token == "Escape" {
                    self.cancel_hotkey_capture();
                } else {
                    self.hotkey_key_input(&key.token, key.alt, key.ctrl, key.shift, key.meta);
                }
            }
            AppEvent::ModelDownloadProgress { tier, info } => {
                self.handle_model_download_progress(tier, info);
            }
            AppEvent::ModelDownloadFinished { tier, outcome } => {
                self.handle_model_download_finished(tier, outcome);
            }
            AppEvent::TranslateModelDownloadProgress { pair, info } => {
                self.handle_translate_model_download_progress(pair, info);
            }
            AppEvent::TranslateModelDownloadFinished { pair, outcome } => {
                self.handle_translate_model_download_finished(pair, outcome);
            }
            AppEvent::ModelsInspected(result) => {
                self.handle_models_inspected(result);
            }
        }
    }

    fn quit_if_oneshot(&self) {
        if !self.mode.is_resident() {
            let _ = slint::quit_event_loop();
        }
    }

    fn handle_hotkey_event(&mut self, event: HotkeyEvent) {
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

    fn trigger_hotkey(&mut self, action: HotkeyAction) {
        self.trigger_capture(action, CaptureTarget::Auto);
    }

    fn trigger_capture(&mut self, action: HotkeyAction, target: CaptureTarget) {
        if !self.mode.is_resident()
            || self.hotkey_capture.is_some()
            || self.overlay_session.is_some()
            || self.awaiting_capture.is_some()
            || self.permission_visible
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

    fn start_capture(&mut self) {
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
        if self.capture_service.capabilities().excludes_own_windows {
            self.hide_translate_without_restore();
            self.hide_console_without_restore();
        } else {
            let console_was_visible = self.console_visible;
            let translate_was_visible = self.translate_visible;
            let hid_any = self.hidden_windows.begin_capture(
                generation,
                console_was_visible,
                translate_was_visible,
            );
            if (hid_any || hud_hide_sync)
                && let Err(error) = self.window_host.prepare_hide_own_windows()
            {
                eprintln!("Warning: failed to prepare hidden windows before capture: {error}");
            }
            if console_was_visible {
                self.clear_hotkey_capture();
                let _ = self.console_window.hide();
                self.console_visible = false;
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

    fn handle_hidden_windows_settled(&mut self, generation: u64) {
        if self.awaiting_capture.as_ref().map(|wait| wait.generation) != Some(generation) {
            return;
        }
        self.complete_start_capture(generation, true);
    }

    fn complete_start_capture(&mut self, generation: u64, sync_hidden: bool) {
        if sync_hidden
            && let Err(error) = self.window_host.sync_hidden_windows()
        {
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

    fn restore_hidden_windows(&mut self, generation: u64, allow_translate: bool) {
        let plan = self.hidden_windows.finish_generation(
            generation,
            allow_translate,
            self.console_visible,
            self.translate_visible,
            self.translate_session.is_some(),
        );
        if plan.restore_console {
            self.show_console();
        }
        if plan.restore_translate
            && let Err(error) = self.present_translate_window()
        {
            eprintln!("Failed to restore translation window after capture: {error}");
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

    fn present_overlay(&mut self, prepared: PreparedCapture) {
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

    fn handle_overlay_event(&mut self, event: OverlayEvent) {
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

    fn fail_and_finish(&mut self, message: &str) {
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

    fn handle_window_presented(&mut self, role: WindowRole) {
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

    fn apply_overlay_visual(&mut self) {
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

    fn logical_to_pixel(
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

    fn overlay_pointer_event(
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

    fn overlay_key_event(&mut self, generation: u64, key: OverlayKey, shift: bool) {
        let outcome = self
            .overlay_session
            .as_mut()
            .filter(|session| session.generation == generation)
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

    fn cancel_overlay_session(&mut self) {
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

    fn hide_overlay_without_restore(&mut self) {
        if let Some(session) = self.overlay_session.take() {
            self.overlay_host
                .dismiss(session.generation, DismissFocus::KeepCurrent);
        }
    }

    fn handle_ocr_ready(&mut self, ready: OcrReady) {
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
                            self.show_console();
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
                        // 新翻译窗口即将展示，仅恢复此前可见的控制台（不恢复旧翻译窗）。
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
                        self.show_status(
                            HudKind::Error,
                            message,
                            1,
                            ERROR_HUD_HOLD,
                            Some(bounds),
                        );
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

    fn cached_display_geometry(&mut self) -> WindowGeometry {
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

    fn show_status(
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
            let display = self.cached_display_geometry();
            let (x, y) = dialog_position(display.bounds, DIALOG_WIDTH, DIALOG_HEIGHT);
            let geometry = WindowGeometry::new(
                LogicalRect::new(x, y, f64::from(DIALOG_WIDTH), f64::from(DIALOG_HEIGHT)),
                display.scale,
            );
            let sink = self.sink.clone();
            if let Err(error) = self.window_host.queue_presentation(
                self.permission_dialog.window(),
                PresentationKind::Dialog,
                Some(geometry),
                Box::new(move || {
                    sink.emit(AppEvent::WindowPresented(WindowRole::Permission));
                }),
            ) {
                eprintln!("Failed to prepare permission window: {error}");
                self.exit_code = 1;
                self.quit_if_oneshot();
                return;
            }
            if let Err(error) = self.permission_dialog.show() {
                self.window_host.cancel_queued_presentation();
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
                let _ = self
                    .readiness
                    .begin_setup(SetupRequirement::ScreenRecordingPermission);
                if self.refresh_capture_readiness().is_ready() {
                    self.close_permission();
                    self.start_capture();
                } else {
                    self.show_permission(PermissionStage::Pending, Some(PENDING_NOTE));
                }
            }
            PermissionAction::OpenSettings => {
                if let Err(error) = self
                    .readiness
                    .open_settings(SetupRequirement::ScreenRecordingPermission)
                {
                    self.show_permission(
                        PermissionStage::Pending,
                        Some(&format!("无法打开系统设置：{error}")),
                    );
                } else {
                    self.show_permission(PermissionStage::Pending, Some(SETTINGS_OPENED_NOTE));
                }
            }
            PermissionAction::Recheck => {
                if self.refresh_capture_readiness().is_ready() {
                    self.close_permission();
                    self.start_capture();
                } else {
                    self.show_permission(PermissionStage::Pending, Some(RECHECK_FAILED_NOTE));
                }
            }
            PermissionAction::Cancel => {
                self.close_permission();
                self.window_host.restore_previous_app();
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

    fn show_translation_pending(
        &mut self,
        generation: u64,
        display: &DisplayInfo,
        rect: PixelRect,
        source_text: &str,
        details: crate::pipeline::OcrDetails,
    ) {
        let blocks: Vec<OcrBlock> = details
            .blocks
            .iter()
            .map(OcrBlock::from_text_block)
            .collect();
        let crop = CropRgba {
            width: details.width,
            height: details.height,
            data: details.rgba,
        };
        let scale = display.scale.max(0.5);
        let selection = selection_logical_rect(display, rect);
        let geometry = translate_geometry(
            crop.width,
            crop.height,
            scale,
            display.logical_bounds,
            selection,
        );
        self.exit_code = 0;

        let image = rgba_to_image(crop.width, crop.height, &crop.data);
        let window = &self.translate_window;
        window.set_translated_image(image.clone());
        window.set_original_image(image);
        window.set_items(ModelRc::from(Rc::new(VecModel::<TranslateItem>::from(
            Vec::new(),
        ))));
        window.set_showing_original(false);
        window.set_toggle_label("显示原文".into());
        window.set_status_text("翻译中…".into());
        window.set_busy(true);
        window.set_has_translation(false);
        self.apply_translate_geometry(&geometry, scale);

        self.translate_session = Some(TranslateSession {
            generation,
            source_text: source_text.to_string(),
            translation_text: String::new(),
            geometry,
            showing_original: false,
            ready: false,
        });

        let cancel = Arc::new(AtomicBool::new(false));
        let job = TranslateJob {
            generation,
            blocks,
            crop,
            display_scale: scale,
            target: self.translate_target,
            cancel: cancel.clone(),
        };
        self.awaiting_translate = Some(TranslateWait { generation, cancel });
        if let Err(error) = self.translate_worker.submit(job) {
            self.awaiting_translate = None;
            let message = format!("无法提交翻译任务：{error}");
            self.last_error = Some(message.clone());
            self.set_translate_status(&message);
        }

        if let Err(error) = self.present_translate_window() {
            eprintln!("Failed to show translation window: {error}");
            self.show_status(
                HudKind::Error,
                &format!("无法显示翻译窗口：{error}"),
                1,
                ERROR_HUD_HOLD,
                Some((display.logical_bounds, display.scale)),
            );
        }
    }

    fn apply_translate_geometry(
        &mut self,
        geometry: &crate::translate::scene::TranslateGeometry,
        scale: f32,
    ) {
        self.window_host.set_geometry(
            self.translate_window.window(),
            WindowGeometry::new(
                LogicalRect::new(
                    geometry.window_x,
                    geometry.window_y,
                    geometry.window_width,
                    geometry.window_height,
                ),
                scale,
            ),
        );
        let window = &self.translate_window;
        window.set_window_width(geometry.window_width as f32);
        window.set_window_height(geometry.window_height as f32);
        window.set_stage_width(geometry.stage_width as f32);
        window.set_stage_height(geometry.stage_height as f32);
        window.set_image_x(geometry.image_x as f32);
        window.set_image_width(geometry.image_width as f32);
        window.set_image_height(geometry.image_height as f32);
    }

    fn present_translate_window(&mut self) -> Result<(), String> {
        if self.translate_visible {
            if let Err(error) = self.window_host.focus(self.translate_window.window()) {
                eprintln!("Failed to focus translation window: {error}");
            }
            self.translate_window.invoke_grab_focus();
            return Ok(());
        }
        let sink = self.sink.clone();
        self.window_host
            .queue_presentation(
                self.translate_window.window(),
                PresentationKind::Dialog,
                None,
                Box::new(move || {
                    sink.emit(AppEvent::WindowPresented(WindowRole::Translate));
                }),
            )
            .map_err(|error| error.to_string())?;
        if let Err(error) = self.translate_window.show() {
            self.window_host.cancel_queued_presentation();
            return Err(error.to_string());
        }
        self.translate_visible = true;
        Ok(())
    }

    fn handle_translate_ready(&mut self, ready: TranslateReady) {
        if self.awaiting_translate.as_ref().map(|wait| wait.generation) != Some(ready.generation) {
            return;
        }
        self.awaiting_translate = None;
        let Some(session) = self.translate_session.as_ref() else {
            return;
        };
        if session.generation != ready.generation {
            return;
        }
        let geometry = session.geometry;
        match ready.outcome {
            Ok(Some(prepared)) => {
                let items = build_translate_items(&prepared, &geometry);
                let base_image = rgba_to_image(prepared.width, prepared.height, &prepared.base);
                let original_image =
                    rgba_to_image(prepared.width, prepared.height, &prepared.original);
                let source_text = prepared.source_text.clone();
                let translation_text = prepared.translation_text.clone();
                let has_translation = !translation_text.is_empty();
                let item_count = prepared.items.len();
                if let Some(session) = self.translate_session.as_mut() {
                    session.source_text = source_text;
                    session.translation_text = translation_text;
                    session.showing_original = false;
                    session.ready = has_translation;
                }
                let status = if has_translation {
                    String::new()
                } else {
                    "没有可显示的译文".to_string()
                };
                let window = &self.translate_window;
                window.set_translated_image(base_image);
                window.set_original_image(original_image);
                window.set_items(ModelRc::from(Rc::new(VecModel::from(items))));
                window.set_showing_original(false);
                window.set_toggle_label("显示原文".into());
                window.set_status_text(status.into());
                window.set_busy(false);
                window.set_has_translation(has_translation);
                self.last_result = Some(format!(
                    "上次结果：已翻译 {item_count} 处文本并打开翻译窗口"
                ));
                self.log_diag("translated");
            }
            Ok(None) => {
                if let Some(session) = self.translate_session.as_mut() {
                    session.ready = false;
                }
                self.set_translate_status("没有可翻译的文本");
            }
            Err(crate::translate::TranslateError::Cancelled) => {}
            Err(error) => {
                let message = format!("翻译失败：{error}");
                if let Some(session) = self.translate_session.as_mut() {
                    session.ready = false;
                }
                self.last_error = Some(message.clone());
                self.last_result = Some(format!("上次结果：{message}"));
                self.set_translate_status(&message);
                self.log_diag("translate failed");
            }
        }
        self.sync_console();
    }

    fn set_translate_status(&mut self, status: &str) {
        self.translate_window.set_busy(false);
        self.translate_window.set_status_text(status.into());
    }

    fn toggle_translate_original(&mut self) {
        let Some(session) = self.translate_session.as_mut() else {
            return;
        };
        if !session.ready {
            return;
        }
        session.showing_original = !session.showing_original;
        let showing = session.showing_original;
        self.translate_window.set_showing_original(showing);
        self.translate_window.set_toggle_label(if showing {
            "显示译文".into()
        } else {
            "显示原文".into()
        });
    }

    fn hide_translate_without_restore(&mut self) {
        if let Some(wait) = self.awaiting_translate.take() {
            wait.cancel.store(true, Ordering::Relaxed);
        }
        if self.translate_visible {
            let _ = self.translate_window.hide();
            self.translate_visible = false;
        }
        let window = &self.translate_window;
        window.set_translated_image(Image::default());
        window.set_original_image(Image::default());
        window.set_items(ModelRc::from(Rc::new(VecModel::<TranslateItem>::from(
            Vec::new(),
        ))));
        window.set_showing_original(false);
        window.set_toggle_label("显示原文".into());
        window.set_status_text("".into());
        window.set_busy(false);
        window.set_has_translation(false);
        self.translate_session = None;
    }

    fn close_translate_window(&mut self) {
        self.hidden_windows.clear_translate();
        self.hide_translate_without_restore();
        self.window_host.restore_previous_app();
        self.exit_code = 0;
        self.quit_if_oneshot();
    }

    fn copy_translate_translation(&mut self) {
        let Some(text) = self
            .translate_session
            .as_ref()
            .map(|session| session.translation_text.clone())
        else {
            return;
        };
        if text.is_empty() {
            return;
        }
        match self.clipboard.set_text(text) {
            Ok(()) => self.set_translate_status("已复制译文"),
            Err(error) => {
                let message = format!("复制失败：{error}");
                self.last_error = Some(message.clone());
                self.set_translate_status(&message);
            }
        }
    }

    fn copy_translate_source(&mut self) {
        let Some(text) = self
            .translate_session
            .as_ref()
            .map(|session| session.source_text.clone())
        else {
            return;
        };
        if text.is_empty() {
            return;
        }
        match self.clipboard.set_text(text) {
            Ok(()) => self.set_translate_status("已复制原文"),
            Err(error) => {
                let message = format!("复制失败：{error}");
                self.last_error = Some(message.clone());
                self.set_translate_status(&message);
            }
        }
    }

    fn initialize_desktop(&mut self, launch: DesktopLaunch) {
        let show = match launch {
            DesktopLaunch::Console => true,
            DesktopLaunch::Gui => self.config.general.open_console_on_launch,
            DesktopLaunch::Headless => false,
        };
        if show {
            self.show_console();
        } else {
            self.refresh_checks();
            self.sync_console();
        }
        self.update_tray();
    }

    fn handle_instance_command(&mut self, command: InstanceCommand) {
        match command {
            InstanceCommand::ShowConsole => self.show_console(),
            InstanceCommand::CaptureClipboard { display } => self.trigger_capture(
                HotkeyAction::OcrToClipboard,
                capture_target_from_display(display),
            ),
            InstanceCommand::CaptureTranslate { display } => self.trigger_capture(
                HotkeyAction::OcrToTranslate,
                capture_target_from_display(display),
            ),
        }
    }

    fn handle_tray_action(&mut self, action: TrayAction) {
        match action {
            TrayAction::OpenConsole => self.show_console(),
            TrayAction::CaptureClipboard => self.trigger_hotkey(HotkeyAction::OcrToClipboard),
            TrayAction::CaptureTranslate => self.trigger_hotkey(HotkeyAction::OcrToTranslate),
            TrayAction::TogglePause => self.toggle_pause(),
            TrayAction::Quit => self.quit_app(),
        }
    }

    fn quit_app(&mut self) {
        self.exit_code = 0;
        let _ = slint::quit_event_loop();
    }

    fn show_console(&mut self) {
        if !self.mode.is_resident() {
            return;
        }
        self.hidden_windows.clear_console();
        // 打开控制台前主动结束当前覆盖层/采集等待，避免焦点切走触发 FocusLost 抢回之前应用焦点。
        self.awaiting_capture = None;
        self.hide_overlay_without_restore();
        if !self.onboarding_offered {
            self.onboarding_offered = true;
            if !self.config.general.onboarding_completed {
                self.console_onboarding = Some(OnboardingStep::Welcome);
            }
        }
        self.refresh_checks();
        self.capture_service.refresh_displays();
        if !self.console_visible {
            let display = self.cached_display_geometry();
            let (x, y) = dialog_position(display.bounds, CONSOLE_WIDTH, CONSOLE_HEIGHT);
            let geometry = WindowGeometry::new(
                LogicalRect::new(x, y, f64::from(CONSOLE_WIDTH), f64::from(CONSOLE_HEIGHT)),
                display.scale,
            );
            let sink = self.sink.clone();
            if let Err(error) = self.window_host.queue_presentation(
                self.console_window.window(),
                PresentationKind::Console,
                Some(geometry),
                Box::new(move || {
                    sink.emit(AppEvent::WindowPresented(WindowRole::Console));
                }),
            ) {
                let message = format!("无法准备控制台窗口：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
                return;
            }
            if let Err(error) = self.console_window.show() {
                self.window_host.cancel_queued_presentation();
                eprintln!("Failed to show console window: {error}");
                let message = format!("无法显示控制台：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
                return;
            }
            self.console_visible = true;
        } else {
            self.sync_console();
            if let Err(error) = self.window_host.focus(self.console_window.window()) {
                eprintln!("Failed to focus console window: {error}");
            }
            self.console_window.invoke_grab_focus();
            return;
        }
        self.sync_console();
    }

    fn close_console(&mut self) {
        self.hidden_windows.clear_console();
        self.clear_hotkey_capture();
        if self.console_visible {
            let _ = self.console_window.hide();
            self.console_visible = false;
        }
    }

    fn hide_console_without_restore(&mut self) {
        self.clear_hotkey_capture();
        if self.console_visible {
            let _ = self.console_window.hide();
            self.console_visible = false;
        }
    }

    fn console_navigate(&mut self, page: i32) {
        self.console_page = match page {
            1 => ConsolePage::Settings,
            2 => ConsolePage::Models,
            3 => ConsolePage::Diagnostics,
            _ => ConsolePage::Overview,
        };
        self.pending_model_delete = None;
        self.pending_translate_model_delete = None;
        let left_onboarding = self.console_onboarding.take().is_some();
        self.clear_hotkey_capture();
        self.toast = None;
        if left_onboarding {
            self.config.general.onboarding_completed = true;
            match self.save_config() {
                Ok(()) => self.set_toast("已跳过引导，可在诊断页重新运行"),
                Err(error) => {
                    let message = format!("已关闭引导，但保存配置失败：{error}");
                    self.last_error = Some(message.clone());
                    self.set_toast(message);
                }
            }
        }
        self.sync_console();
        self.console_window.invoke_grab_focus();
    }

    fn sync_console(&self) {
        let console = &self.console_window;
        console.set_page(match self.console_page {
            ConsolePage::Overview => 0,
            ConsolePage::Settings => 1,
            ConsolePage::Models => 2,
            ConsolePage::Diagnostics => 3,
        });
        console.set_onboarding_active(self.console_onboarding.is_some());
        if let Some(step) = self.console_onboarding {
            let view = {
                let context = OnboardingContext {
                    permission_granted: self.permission_granted,
                    permission_requested: self.permission_requested,
                    model_status: &self.model_status,
                    model_path: &self.model_path,
                    model_installed: self.model_path.is_dir(),
                    model_overridden: self.model_overridden,
                    model_download: self.model_download.as_ref().map(|state| &state.info),
                    model_download_error: self.model_download_error.as_deref(),
                    clipboard_hotkey: &self.effective_hotkeys.ocr_to_clipboard,
                    translate_hotkey: &self.effective_hotkeys.ocr_to_translate,
                    open_console_on_launch: self.config.general.open_console_on_launch,
                };
                onboarding_view(step, &context)
            };
            console.set_onboarding_step(step.index() as i32);
            console.set_onboarding_title(view.title.into());
            console.set_onboarding_body(view.body.into());
            console.set_onboarding_primary_label(view.primary_label.into());
            console.set_onboarding_primary_enabled(view.primary_enabled);
            console.set_onboarding_secondary_label(view.secondary_label.into());
            console.set_onboarding_has_secondary(view.has_secondary);
        }

        let permission_dot = if self.permission_granted {
            slint::Color::from_rgb_u8(61, 122, 94)
        } else {
            slint::Color::from_rgb_u8(181, 67, 74)
        };
        let permission_status = match &self.capture_readiness {
            Readiness::Ready => "已授权，可正常截取屏幕".to_string(),
            Readiness::NeedsSetup(SetupRequirement::ScreenRecordingPermission) => {
                if self.permission_requested {
                    "尚未生效：请在系统设置中允许后点击「重新检查」".to_string()
                } else {
                    "未授权：点击「申请权限」或到系统设置允许".to_string()
                }
            }
            Readiness::NeedsSetup(requirement) => describe_requirement(requirement),
            Readiness::Unavailable(reason) => format!("当前环境不可用：{reason}"),
        };
        let model_dot = if self.model_status.is_ready() {
            slint::Color::from_rgb_u8(61, 122, 94)
        } else {
            slint::Color::from_rgb_u8(181, 67, 74)
        };

        console.set_hotkeys_paused(self.hotkeys_paused);
        console.set_permission_dot(permission_dot);
        console.set_permission_status(permission_status.into());
        console.set_permission_granted(self.permission_granted);
        console.set_model_dot(model_dot);
        let model_ready = self.model_status.is_ready();
        let active_busy = self
            .model_download
            .as_ref()
            .zip(model_store::active_spec(&self.config).ok())
            .is_some_and(|(download, spec)| download.info.tier == spec.tier);
        let download_label = if active_busy {
            "下载中…"
        } else if self.model_path.is_dir() {
            "重新下载模型"
        } else {
            "下载模型"
        };
        let models_note = if self.model_overridden {
            format!(
                "由 SNAPFLOW_MODEL_DIR 指定，只加载该目录：{}\n配置目录：{}",
                self.model_path.display(),
                self.models_root.display()
            )
        } else {
            format!(
                "当前模型：{}（{}）\n模型目录：{}",
                self.config.models.active,
                self.model_path.display(),
                self.models_root.display()
            )
        };
        let mut model_items = self.model_items.clone();
        for item in &mut model_items {
            let downloading = self
                .model_download
                .as_ref()
                .is_some_and(|state| state.info.tier == item.tier.as_str());
            item.busy = downloading;
            item.confirm_delete = self.pending_model_delete.as_deref() == Some(item.tier.as_str());
            if downloading && let Some(state) = &self.model_download {
                item.status = state.info.summary().into();
            }
        }
        console.set_model_status(self.model_status.summary().into());
        console.set_model_path(self.model_path.display().to_string().into());
        console.set_model_ready(model_ready);
        console.set_model_download_label(download_label.into());
        console.set_models_root(self.models_root.display().to_string().into());
        console.set_models_note(models_note.into());
        console.set_models_overridden(self.model_overridden);
        console.set_model_items(ModelRc::new(VecModel::from(model_items)));
        let translate_label = match self.translate_target {
            Language::Zh => "中文",
            Language::En => "English",
        };
        let translate_note = if self.translate_models_overridden {
            format!(
                "翻译模型目录由 SNAPFLOW_TRANSLATE_MODEL_DIR 指定：{}",
                self.translate_models_root.display()
            )
        } else {
            format!(
                "翻译模型目录：{}（目标：{translate_label}）",
                self.translate_models_root.display()
            )
        };
        let mut translate_items = self.translate_model_items.clone();
        for item in &mut translate_items {
            let downloading = self
                .translate_model_download
                .as_ref()
                .is_some_and(|state| state.pair == item.tier.as_str());
            item.busy = downloading;
            item.confirm_delete =
                self.pending_translate_model_delete.as_deref() == Some(item.tier.as_str());
            if downloading && let Some(state) = &self.translate_model_download {
                item.status = state.info.summary().into();
            }
        }
        let translate_dot = if self.translate_models_ready {
            slint::Color::from_rgb_u8(61, 122, 94)
        } else {
            slint::Color::from_rgb_u8(181, 67, 74)
        };
        console.set_translate_target(self.translate_target.code().into());
        console.set_translate_models_root(self.translate_models_root.display().to_string().into());
        console.set_translate_models_note(translate_note.into());
        console.set_translate_models_overridden(self.translate_models_overridden);
        console.set_translate_model_items(ModelRc::new(VecModel::from(translate_items)));
        console.set_translate_model_dot(translate_dot);
        console.set_translate_model_status(self.translate_models_summary.clone().into());
        console.set_translate_model_ready(self.translate_models_ready);
        console.set_last_result_text(
            self.last_result
                .clone()
                .unwrap_or_else(|| "尚无记录".into())
                .into(),
        );
        console.set_hotkey_clipboard_text(self.effective_hotkeys.ocr_to_clipboard.as_str().into());
        console.set_hotkey_translate_text(self.effective_hotkeys.ocr_to_translate.as_str().into());
        let pause_supported = self
            .hotkey_service
            .as_ref()
            .is_none_or(|service| service.pause_supported());
        let capture_supported = self
            .hotkey_service
            .as_ref()
            .is_none_or(|service| service.capture_supported());
        let configure_supported = self
            .hotkey_service
            .as_ref()
            .is_some_and(|service| service.configure_supported());
        let external_mode = self
            .hotkey_service
            .as_ref()
            .is_some_and(|service| service.mode() == HotkeyMode::External);
        console.set_hotkey_pause_supported(pause_supported);
        console.set_hotkey_capture_supported(capture_supported);
        console.set_hotkey_configure_supported(configure_supported);
        console.set_hotkey_external_mode(external_mode);
        if let Some(guide) = &self.hotkey_external_guide {
            console.set_hotkey_external_summary(guide.summary.as_str().into());
            console.set_hotkey_external_snippet(guide.config_snippet.as_str().into());
        } else {
            console.set_hotkey_external_summary("".into());
            console.set_hotkey_external_snippet("".into());
        }
        console.set_hotkey_capturing(match self.hotkey_capture {
            Some(HotkeyAction::OcrToClipboard) => 1,
            Some(HotkeyAction::OcrToTranslate) => 2,
            None => 0,
        });
        console.set_hotkey_message(self.hotkey_message.clone().unwrap_or_default().into());
        console.set_has_hotkey_message(self.hotkey_message.is_some());
        console.set_open_console_on_launch(self.config.general.open_console_on_launch);
        console.set_launch_at_login(self.config.general.launch_at_login);
        match autostart::support() {
            autostart::AutostartSupport::Managed => {
                console.set_autostart_managed(true);
                console.set_autostart_snippet_summary("".into());
                console.set_autostart_snippet("".into());
            }
            autostart::AutostartSupport::ConfigSnippet { summary, snippet } => {
                console.set_autostart_managed(false);
                console.set_autostart_snippet_summary(summary.into());
                console.set_autostart_snippet(snippet.into());
            }
        }
        console.set_diagnostics_text(self.diagnostics_content().into());
        console.set_toast_text(self.toast.clone().unwrap_or_default().into());
        console.set_has_toast(self.toast.is_some());
    }

    fn refresh_checks(&mut self) {
        let _ = self.refresh_capture_readiness();
        self.refresh_models();
        if self.mode.is_resident() {
            self.config.general.launch_at_login = autostart::is_enabled();
        }
    }

    fn refresh_models(&mut self) {
        self.pending_model_delete = None;
        let ocr_slots = match model_store::inventory(&self.config, &self.config_path) {
            Ok(inventory) => {
                self.models_root = inventory.root.clone();
                self.model_overridden = inventory.overridden;
                self.model_path = inventory.active_path.clone();
                self.model_status = self
                    .ocr_model_statuses
                    .get(&self.model_path)
                    .cloned()
                    .unwrap_or_else(|| quick_dir_status(&self.model_path));
                self.model_items = build_model_items(
                    &inventory,
                    &self.ocr_model_statuses,
                    self.pending_model_delete.as_deref(),
                );
                inventory
                    .slots
                    .into_iter()
                    .map(|slot| slot.path)
                    .collect::<Vec<_>>()
            }
            Err(error) => {
                let message = error.to_string();
                self.model_status = ModelStatus::Corrupt(message.clone());
                self.last_error = Some(message);
                if let Ok(root) = model_store::models_root(&self.config_path) {
                    self.models_root = root;
                }
                self.model_items.clear();
                Vec::new()
            }
        };
        self.refresh_translate_models_local();
        self.schedule_model_inspection(ocr_slots);
    }

    fn refresh_translate_models(&mut self) {
        self.refresh_translate_models_local();
        let ocr_slots = model_store::inventory(&self.config, &self.config_path)
            .map(|inventory| inventory.slots.into_iter().map(|slot| slot.path).collect())
            .unwrap_or_default();
        self.schedule_model_inspection(ocr_slots);
    }

    fn refresh_translate_models_local(&mut self) {
        self.pending_translate_model_delete = None;
        self.translate_models_overridden = translate_store::is_overridden();
        match translate_store::models_root(&self.config_path) {
            Ok(root) => {
                self.translate_models_root = root;
                self.refresh_translate_model_items();
            }
            Err(error) => {
                let message = error.to_string();
                self.last_error = Some(message);
                self.translate_model_items.clear();
                self.translate_models_ready = false;
                self.translate_models_summary = "无法检查翻译模型".into();
            }
        }
    }

    fn schedule_model_inspection(&mut self, ocr_slots: Vec<PathBuf>) {
        self.model_inspect_generation = self.model_inspect_generation.wrapping_add(1).max(1);
        self.model_inspector.submit(ModelInspectionRequest {
            generation: self.model_inspect_generation,
            active_ocr_path: self.model_path.clone(),
            ocr_slots,
            translate_root: self.translate_models_root.clone(),
        });
    }

    fn handle_models_inspected(&mut self, result: ModelInspectionResult) {
        if result.generation != self.model_inspect_generation {
            return;
        }
        if result.active_ocr_path == self.model_path {
            self.model_status = result.active_ocr_status;
        }
        self.ocr_model_statuses = result.ocr_statuses;
        if result.translate_root == self.translate_models_root {
            self.translate_model_statuses = result.translate_statuses;
        }
        self.refresh_model_items();
        self.refresh_translate_model_items();
        self.sync_console();
    }

    fn refresh_translate_model_items(&mut self) {
        let (items, ready, summary) = build_translate_model_items(
            &self.translate_models_root,
            &self.translate_model_statuses,
            self.pending_translate_model_delete.as_deref(),
        );
        self.translate_model_items = items;
        self.translate_models_ready = ready;
        self.translate_models_summary = summary;
    }

    fn refresh_model_items(&mut self) {
        match model_store::inventory(&self.config, &self.config_path) {
            Ok(inventory) => {
                self.models_root = inventory.root.clone();
                self.model_overridden = inventory.overridden;
                self.model_items = build_model_items(
                    &inventory,
                    &self.ocr_model_statuses,
                    self.pending_model_delete.as_deref(),
                );
            }
            Err(error) => {
                let message = error.to_string();
                self.last_error = Some(message.clone());
                self.set_toast(format!("检查模型目录失败：{message}"));
            }
        }
    }

    fn start_model_download(&mut self, spec: &'static crate::model::catalog::ModelSpec) {
        if self.model_download.is_some() {
            self.set_toast("已有模型正在下载，请等待完成");
            return;
        }
        if self.model_overridden {
            self.set_toast("SNAPFLOW_MODEL_DIR 已设置，不能在此下载模型");
            return;
        }
        let root = self.models_root.clone();
        let target = model_store::spec_path(&root, spec);
        let force = target.exists();
        let activate_if_missing = !self.model_status.is_ready();
        self.model_download = Some(ModelDownloadState {
            info: ModelDownloadInfo {
                tier: spec.tier.to_string(),
                file: String::new(),
                downloaded: 0,
                total: None,
            },
            activate_if_missing,
        });
        self.model_download_error = None;
        self.pending_model_delete = None;
        self.sync_console();
        let tier = spec.tier.to_string();
        let spec = *spec;
        let sink = self.sink.clone();
        let spawn = std::thread::Builder::new()
            .name("snapflow-model".into())
            .spawn(move || {
                let progress_sink = sink.clone();
                let progress_tier = tier.clone();
                let outcome = model_store::install(&spec, &root, force, move |progress| {
                    progress_sink.emit(AppEvent::ModelDownloadProgress {
                        tier: progress_tier.clone(),
                        info: ModelDownloadInfo {
                            tier: progress_tier.clone(),
                            file: progress.file,
                            downloaded: progress.downloaded,
                            total: progress.total,
                        },
                    });
                })
                .map(|outcome| outcome.path().to_path_buf())
                .map_err(|error| error.to_string());
                sink.emit(AppEvent::ModelDownloadFinished { tier, outcome });
            });
        if let Err(error) = spawn {
            self.model_download = None;
            let message = format!("无法启动模型下载：{error}");
            self.last_error = Some(message.clone());
            self.set_toast(message);
        }
    }

    fn start_active_model_download(&mut self) {
        match model_store::active_spec(&self.config) {
            Ok(spec) => self.start_model_download(spec),
            Err(error) => {
                let message = format!("无法确定当前模型：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
            }
        }
    }

    fn download_model(&mut self, tier: &str) {
        match crate::model::catalog::resolve(tier) {
            Some(spec) => self.start_model_download(spec),
            None => self.set_toast(format!("未知模型：{tier}")),
        }
    }

    fn handle_model_download_progress(&mut self, tier: String, info: ModelDownloadInfo) {
        if let Some(state) = &mut self.model_download
            && state.info.tier == tier
        {
            state.info = info;
            self.sync_console();
        }
    }

    fn handle_model_download_finished(&mut self, tier: String, outcome: Result<PathBuf, String>) {
        let Some(state) = self.model_download.take() else {
            return;
        };
        if state.info.tier != tier {
            self.model_download = Some(state);
            return;
        }
        match outcome {
            Ok(path) => {
                self.model_download_error = None;
                let path = std::path::absolute(&path).unwrap_or(path);
                let previous_path = self.model_path.clone();
                let mut warning = None;
                if state.activate_if_missing
                    && !self.model_overridden
                    && let Some(spec) = crate::model::catalog::resolve(&tier)
                    && self.config.models.active != spec.name
                {
                    let previous_active = self.config.models.active.clone();
                    self.config.models.active = spec.name.to_string();
                    if let Err(error) = self.save_config() {
                        self.config.models.active = previous_active;
                        warning = Some(format!("当前模型设置未保存：{error}"));
                    }
                }
                self.refresh_checks();
                let active_changed = previous_path != self.model_path;
                if (active_changed || path == self.model_path)
                    && let Err(error) = self.ocr_worker.switch_model(self.model_path.clone())
                {
                    warning = Some(format!("OCR 线程无法切换模型：{error}"));
                }
                if let Some(warning) = &warning {
                    self.last_error = Some(warning.clone());
                }
                let message = match warning {
                    Some(warning) => {
                        format!("模型已下载到：{}（{warning}）", path.display())
                    }
                    None => format!("模型已下载到：{}", path.display()),
                };
                self.set_toast(message);
            }
            Err(error) => {
                let message = format!("模型下载失败：{error}");
                self.model_download_error = Some(error);
                self.last_error = Some(message.clone());
                self.refresh_checks();
                self.set_toast(message);
            }
        }
    }

    fn activate_model(&mut self, tier: &str) {
        if self.model_overridden {
            self.set_toast("SNAPFLOW_MODEL_DIR 已设置，不能切换模型");
            return;
        }
        let spec = match crate::model::catalog::resolve(tier) {
            Some(spec) => spec,
            None => {
                self.set_toast(format!("未知模型：{tier}"));
                return;
            }
        };
        let path = model_store::spec_path(&self.models_root, spec);
        if !path.is_dir() {
            self.set_toast(format!("模型尚未下载：{}", spec.name));
            return;
        }
        let Some(status) = self.ocr_model_statuses.get(&path) else {
            self.refresh_models();
            self.set_toast(format!("正在校验 {}，请稍后再切换", spec.name));
            return;
        };
        if !status.is_ready() {
            self.set_toast(format!("无法切换为 {}：{}", spec.name, status.summary()));
            return;
        }
        self.pending_model_delete = None;
        if self.config.models.active == spec.name {
            self.refresh_checks();
            self.set_toast(format!("当前模型：{}（{}）", spec.name, path.display()));
            return;
        }
        let previous = self.config.models.active.clone();
        self.config.models.active = spec.name.to_string();
        if let Err(error) = self.save_config() {
            self.config.models.active = previous;
            let message = format!("保存配置失败：{error}");
            self.last_error = Some(message.clone());
            self.set_toast(message);
            return;
        }
        self.model_download_error = None;
        self.refresh_checks();
        if let Err(error) = self.ocr_worker.switch_model(self.model_path.clone()) {
            self.last_error = Some(format!("OCR 线程无法切换模型：{error}"));
        }
        self.set_toast(format!(
            "当前模型已切换为 {}（{}）",
            spec.name,
            self.model_path.display()
        ));
    }

    fn remove_model(&mut self, tier: &str) {
        if self.model_overridden {
            self.set_toast("SNAPFLOW_MODEL_DIR 已设置，不能在此删除模型");
            return;
        }
        let spec = match crate::model::catalog::resolve(tier) {
            Some(spec) => spec,
            None => {
                self.set_toast(format!("未知模型：{tier}"));
                return;
            }
        };
        let target = model_store::spec_path(&self.models_root, spec);
        if !target.is_dir() {
            self.refresh_checks();
            self.set_toast(format!("模型尚未安装：{}", spec.name));
            return;
        }
        let active = self
            .model_path
            .canonicalize()
            .ok()
            .zip(target.canonicalize().ok())
            .is_some_and(|(left, right)| left == right);
        if self.pending_model_delete.as_deref() != Some(spec.tier) {
            self.pending_model_delete = Some(spec.tier.to_string());
            self.refresh_model_items();
            self.set_toast(if active {
                format!("再次点击「确认删除」删除当前模型 {}", spec.name)
            } else {
                format!("再次点击「确认删除」删除 {}", spec.name)
            });
            return;
        }
        self.pending_model_delete = None;
        if active {
            let _ = self.ocr_worker.unload_model();
        }
        match model_store::uninstall(spec, &self.models_root, active, &self.model_path) {
            Ok(path) => {
                self.model_download_error = None;
                self.refresh_checks();
                if active {
                    let _ = self.ocr_worker.switch_model(self.model_path.clone());
                }
                self.set_toast(format!("已删除模型：{}", path.display()));
            }
            Err(error) => {
                let message = format!("删除模型失败：{error}");
                self.last_error = Some(message.clone());
                self.refresh_checks();
                self.set_toast(message);
            }
        }
    }

    fn download_translate_model(&mut self, pair: &str) {
        let Some(pair_spec) = translate_catalog::resolve(pair) else {
            self.set_toast(format!("未知翻译模型：{pair}"));
            return;
        };
        if self.translate_model_download.is_some() {
            self.set_toast("已有翻译模型正在下载，请等待完成");
            return;
        }
        if self.translate_models_overridden {
            self.set_toast("SNAPFLOW_TRANSLATE_MODEL_DIR 已设置，不能在此下载翻译模型");
            return;
        }
        let root = self.translate_models_root.clone();
        let target = translate_catalog::model_dir(&root, pair_spec);
        let force = target.exists();
        let code = pair_spec.code().to_string();
        self.pending_translate_model_delete = None;
        self.translate_model_download = Some(TranslateModelDownloadState {
            pair: code.clone(),
            info: ModelDownloadInfo {
                tier: code.clone(),
                file: String::new(),
                downloaded: 0,
                total: None,
            },
        });
        self.sync_console();
        let sink = self.sink.clone();
        let progress_code = code.clone();
        let spawn = std::thread::Builder::new()
            .name("snapflow-translate-model".into())
            .spawn(move || {
                let progress_sink = sink.clone();
                let outcome = translate_store::install(&root, pair_spec, force, move |progress| {
                    progress_sink.emit(AppEvent::TranslateModelDownloadProgress {
                        pair: progress_code.clone(),
                        info: ModelDownloadInfo {
                            tier: progress_code.clone(),
                            file: progress.file,
                            downloaded: progress.downloaded,
                            total: progress.total,
                        },
                    });
                })
                .map(|outcome| outcome.path().to_path_buf())
                .map_err(|error| error.to_string());
                sink.emit(AppEvent::TranslateModelDownloadFinished {
                    pair: code,
                    outcome,
                });
            });
        if let Err(error) = spawn {
            self.translate_model_download = None;
            let message = format!("无法启动翻译模型下载：{error}");
            self.last_error = Some(message.clone());
            self.set_toast(message);
        }
    }

    fn handle_translate_model_download_progress(&mut self, pair: String, info: ModelDownloadInfo) {
        if let Some(state) = &mut self.translate_model_download
            && state.pair == pair
        {
            state.info = info;
            self.sync_console();
        }
    }

    fn handle_translate_model_download_finished(
        &mut self,
        pair: String,
        outcome: Result<PathBuf, String>,
    ) {
        let Some(state) = self.translate_model_download.take() else {
            return;
        };
        if state.pair != pair {
            self.translate_model_download = Some(state);
            return;
        }
        match outcome {
            Ok(path) => {
                let path = std::path::absolute(&path).unwrap_or(path);
                let _ = self.translate_worker.unload_model();
                self.refresh_translate_models();
                self.set_toast(format!("翻译模型已下载到：{}", path.display()));
            }
            Err(error) => {
                let message = format!("翻译模型下载失败：{error}");
                self.last_error = Some(message.clone());
                self.refresh_translate_models();
                self.set_toast(message);
            }
        }
        self.sync_console();
    }

    fn remove_translate_model(&mut self, pair: &str) {
        if self.translate_models_overridden {
            self.set_toast("SNAPFLOW_TRANSLATE_MODEL_DIR 已设置，不能在此删除翻译模型");
            return;
        }
        let Some(pair_spec) = translate_catalog::resolve(pair) else {
            self.set_toast(format!("未知翻译模型：{pair}"));
            return;
        };
        let target = translate_catalog::model_dir(&self.translate_models_root, pair_spec);
        if !target.is_dir() {
            self.refresh_translate_models();
            self.set_toast(format!("翻译模型尚未安装：{}", pair_spec.code()));
            return;
        }
        if self.pending_translate_model_delete.as_deref() != Some(pair_spec.code()) {
            self.pending_translate_model_delete = Some(pair_spec.code().to_string());
            self.refresh_translate_model_items();
            self.sync_console();
            self.set_toast(format!(
                "再次点击「确认删除」删除 {} 翻译模型",
                pair_spec.code()
            ));
            return;
        }
        self.pending_translate_model_delete = None;
        let _ = self.translate_worker.unload_model();
        match translate_store::uninstall(&self.translate_models_root, pair_spec) {
            Ok(path) => {
                self.refresh_translate_models();
                self.set_toast(format!("已删除翻译模型：{}", path.display()));
            }
            Err(error) => {
                let message = format!("删除翻译模型失败：{error}");
                self.last_error = Some(message.clone());
                self.refresh_translate_models();
                self.set_toast(message);
            }
        }
    }

    fn set_translate_target(&mut self, target: &str) {
        let language = match target {
            "zh" => Language::Zh,
            "en" => Language::En,
            other => {
                self.set_toast(format!("未知目标语言：{other}"));
                return;
            }
        };
        self.pending_translate_model_delete = None;
        self.refresh_translate_model_items();
        if self.translate_target == language && self.config.translate.target == language.code() {
            self.sync_console();
            return;
        }
        let previous = self.config.translate.target.clone();
        self.config.translate.target = language.code().to_string();
        if let Err(error) = self.save_config() {
            self.config.translate.target = previous;
            let message = format!("保存配置失败：{error}");
            self.last_error = Some(message.clone());
            self.set_toast(message);
            return;
        }
        self.translate_target = language;
        let label = match language {
            Language::Zh => "中文",
            Language::En => "English",
        };
        self.set_toast(format!("翻译目标语言已设为 {label}"));
    }

    fn console_refresh_checks(&mut self) {
        self.model_download_error = None;
        self.refresh_checks();
        self.set_toast("已重新检查权限与模型状态");
    }

    fn set_toast(&mut self, text: impl Into<String>) {
        self.toast = Some(text.into());
        self.toast_token = self.toast_token.wrapping_add(1);
        let token = self.toast_token;
        let sink = self.sink.clone();
        Timer::single_shot(TOAST_HOLD, move || {
            sink.emit(AppEvent::DismissToast { token });
        });
        self.sync_console();
    }

    fn diagnostics_content(&self) -> String {
        let hotkeys = match self.hotkey_service.as_ref() {
            Some(service) => format!(
                "[{}] OCR 到剪贴板 {}；OCR 到翻译窗口 {}",
                service.backend_label(),
                self.effective_hotkeys.ocr_to_clipboard,
                self.effective_hotkeys.ocr_to_translate
            ),
            None => format!(
                "OCR 到剪贴板 {}；OCR 到翻译窗口 {}",
                self.effective_hotkeys.ocr_to_clipboard, self.effective_hotkeys.ocr_to_translate
            ),
        };
        let permission = match &self.capture_readiness {
            Readiness::Ready => "已授权".to_string(),
            Readiness::NeedsSetup(SetupRequirement::ScreenRecordingPermission) => {
                if self.permission_requested {
                    "尚未生效".to_string()
                } else {
                    "未授权".to_string()
                }
            }
            Readiness::NeedsSetup(requirement) => describe_requirement(requirement),
            Readiness::Unavailable(reason) => format!("不可用（{reason}）"),
        };
        let config_path = self.config_path.display().to_string();
        let model_path = self.model_path.display().to_string();
        let model_status = self.model_status.summary();
        let model_status = model_status.as_str();
        let translate_target = match self.translate_target {
            Language::Zh => "中文（zh）".to_string(),
            Language::En => "English（en）".to_string(),
        };
        let translate_models_root = self.translate_models_root.display().to_string();
        let translate_models_status = if self.translate_model_items.is_empty() {
            self.translate_models_summary.clone()
        } else {
            self.translate_model_items
                .iter()
                .map(|item| format!("{}：{}", item.tier, item.status))
                .collect::<Vec<_>>()
                .join("；")
        };
        #[cfg(target_os = "linux")]
        let os = format!(
            "{} {} ({})",
            std::env::consts::OS,
            std::env::consts::ARCH,
            crate::platform::linux::session::LinuxSession::detect().summary()
        );
        #[cfg(not(target_os = "linux"))]
        let os = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
        diagnostics_text(&DiagnosticsInfo {
            version: env!("CARGO_PKG_VERSION"),
            os: &os,
            config_path: &config_path,
            config_note: "（已加载）",
            permission: &permission,
            model_path: &model_path,
            model_status,
            translate_target: &translate_target,
            translate_models_root: &translate_models_root,
            translate_models_status: &translate_models_status,
            hotkeys: &hotkeys,
            hotkeys_paused: self.hotkeys_paused,
            launch_at_login: self.config.general.launch_at_login,
            last_error: self.last_error.as_deref(),
        })
    }

    fn copy_diagnostics(&mut self) {
        let text = self.diagnostics_content();
        match self.clipboard.set_text(text) {
            Ok(()) => self.set_toast("已复制诊断信息"),
            Err(error) => {
                let message = format!("复制诊断信息失败：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
            }
        }
    }

    fn open_folder(&mut self, path: PathBuf, label: &str) {
        let result = fs::create_dir_all(&path)
            .map_err(|error| format!("{error}"))
            .and_then(|()| platform::open_path(&path));
        match result {
            Ok(()) => self.set_toast(format!("已打开{label}")),
            Err(error) => {
                let message = format!("无法打开{label}：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
            }
        }
    }

    fn open_model_folder(&mut self) {
        self.refresh_checks();
        let path = self.models_root.clone();
        self.open_folder(path, "模型文件夹");
    }

    fn open_config_folder(&mut self) {
        let path = self
            .config_path
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        self.open_folder(path, "配置文件夹");
    }

    fn console_capture(&mut self, action: HotkeyAction) {
        self.clear_hotkey_capture();
        self.trigger_hotkey(action);
    }

    fn toggle_pause(&mut self) {
        let Some(service) = self.hotkey_service.as_mut() else {
            return;
        };
        if !service.pause_supported() {
            self.set_toast("当前桌面环境的快捷键由系统配置管理，不支持应用内暂停");
            return;
        }
        let target_paused = !self.hotkeys_paused;
        match service.set_paused(target_paused) {
            Ok(()) => {
                self.hotkeys_paused = target_paused;
                self.update_tray();
                if target_paused {
                    self.set_toast("已暂停热键监听；控制台和托盘按钮仍可使用");
                } else {
                    self.set_toast("已恢复热键监听");
                }
            }
            Err(error) => {
                let message = format!("无法恢复热键监听（可能被其他应用占用）：{error}");
                self.last_error = Some(message.clone());
                self.update_tray();
                self.set_toast(message);
            }
        }
    }

    fn update_tray(&mut self) {
        if let Some(tray) = self.tray.as_mut() {
            tray.set_paused(self.hotkeys_paused);
        }
    }

    fn save_config(&mut self) -> Result<(), String> {
        config::save_to(&self.config_path, &self.config).map_err(|error| error.to_string())
    }

    fn toggle_open_console_on_launch(&mut self) {
        self.config.general.open_console_on_launch = !self.config.general.open_console_on_launch;
        let enabled = self.config.general.open_console_on_launch;
        match self.save_config() {
            Ok(()) => {
                if enabled {
                    self.set_toast("已开启：启动时打开控制台");
                } else {
                    self.set_toast("已关闭：启动时只驻留菜单栏图标");
                }
            }
            Err(error) => {
                let message = format!("保存配置失败：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
            }
        }
    }

    fn toggle_launch_at_login(&mut self) {
        let target = !self.config.general.launch_at_login;
        match autostart::set_enabled(target) {
            Ok(()) => {
                self.config.general.launch_at_login = target;
                match self.save_config() {
                    Ok(()) => {
                        if target {
                            self.set_toast("已开启登录时启动（后台驻留，不弹控制台）");
                        } else {
                            self.set_toast("已关闭登录时启动");
                        }
                    }
                    Err(error) => {
                        let message = format!("已更新登录项，但保存配置失败：{error}");
                        self.last_error = Some(message.clone());
                        self.set_toast(message);
                    }
                }
            }
            Err(error) => {
                let message = format!("无法更新登录时启动：{error}");
                self.last_error = Some(message.clone());
                self.config.general.launch_at_login = autostart::is_enabled();
                self.set_toast(message);
            }
        }
    }

    fn copy_autostart_snippet(&mut self) {
        let autostart::AutostartSupport::ConfigSnippet { snippet, .. } = autostart::support()
        else {
            return;
        };
        match self.clipboard.set_text(snippet) {
            Ok(()) => self.set_toast("已复制自启动配置片段"),
            Err(error) => {
                let message = format!("复制自启动片段失败：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
            }
        }
    }

    fn primary_setup_requirement(&mut self) -> SetupRequirement {
        self.readiness
            .requirements()
            .into_iter()
            .next()
            .unwrap_or(SetupRequirement::ScreenRecordingPermission)
    }

    fn console_permission_request(&mut self) {
        self.permission_requested = true;
        let requirement = self.primary_setup_requirement();
        if let Err(error) = self.readiness.begin_setup(requirement) {
            let message = format!("无法执行设置流程：{error}");
            self.last_error = Some(message.clone());
            self.refresh_checks();
            self.set_toast(message);
            return;
        }
        self.refresh_checks();
        if self.permission_granted {
            self.set_toast("已获得屏幕录制权限");
        } else {
            self.set_toast("权限尚未生效，请到系统设置允许后点击重新检查");
        }
    }

    fn console_permission_settings(&mut self) {
        self.permission_requested = true;
        let requirement = self.primary_setup_requirement();
        match self.readiness.open_settings(requirement) {
            Ok(()) => self.set_toast("已打开系统设置；允许后请回到这里点击重新检查"),
            Err(error) => {
                let message = format!("无法打开系统设置：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
            }
        }
    }

    fn console_permission_recheck(&mut self) {
        self.refresh_checks();
        if self.permission_granted {
            self.set_toast("屏幕录制权限已授予");
        } else {
            self.set_toast("权限仍未生效：请确认已在系统设置中允许 SnapFlow");
        }
    }

    fn set_onboarding(&mut self, step: Option<OnboardingStep>) {
        self.console_onboarding = step;
        self.clear_hotkey_capture();
        self.sync_console();
        self.console_window.invoke_grab_focus();
    }

    fn onboarding_primary(&mut self) {
        match self.console_onboarding {
            Some(OnboardingStep::Welcome) => {
                self.refresh_checks();
                self.set_onboarding(Some(OnboardingStep::Permission));
            }
            Some(OnboardingStep::Permission) => {
                self.refresh_checks();
                if self.permission_granted {
                    self.set_onboarding(Some(OnboardingStep::Model));
                } else if !self.permission_requested {
                    self.console_permission_request();
                } else {
                    self.refresh_checks();
                    if self.permission_granted {
                        self.set_onboarding(Some(OnboardingStep::Model));
                    } else {
                        self.set_toast("权限仍未生效：请确认已允许 SnapFlow 后重试");
                    }
                }
            }
            Some(OnboardingStep::Model) => {
                self.refresh_checks();
                if self.model_status.is_ready() {
                    self.set_onboarding(Some(OnboardingStep::Hotkeys));
                } else if self.model_download.is_some() {
                    self.sync_console();
                } else if self.model_overridden {
                    self.set_toast("模型仍未就绪：请确认 SNAPFLOW_MODEL_DIR 指向有效模型目录后重新检查");
                } else {
                    self.start_active_model_download();
                }
            }
            Some(OnboardingStep::Hotkeys) => {
                self.set_onboarding(Some(OnboardingStep::TryIt));
            }
            Some(OnboardingStep::TryIt) => {
                self.trigger_hotkey(HotkeyAction::OcrToClipboard);
            }
            Some(OnboardingStep::Done) => {
                self.complete_onboarding();
            }
            None => {}
        }
    }

    fn onboarding_secondary(&mut self) {
        match self.console_onboarding {
            Some(OnboardingStep::Permission) => self.console_permission_settings(),
            Some(OnboardingStep::Model) => self.open_model_folder(),

            Some(OnboardingStep::Hotkeys) => self.reset_hotkeys(),
            Some(OnboardingStep::TryIt) => self.set_onboarding(Some(OnboardingStep::Done)),
            _ => {}
        }
    }

    fn onboarding_back(&mut self) {
        let Some(step) = self.console_onboarding else {
            return;
        };
        if let Some(previous) = step.previous() {
            self.set_onboarding(Some(previous));
        }
    }

    fn onboarding_back_to(&mut self, target: i32) {
        let Some(step) = self.console_onboarding else {
            return;
        };
        let Ok(index) = usize::try_from(target) else {
            return;
        };
        let Some(target_step) = OnboardingStep::from_index(index) else {
            return;
        };
        if target_step.index() < step.index() {
            self.set_onboarding(Some(target_step));
        }
    }

    fn onboarding_skip(&mut self) {
        self.config.general.onboarding_completed = true;
        self.console_onboarding = None;
        self.clear_hotkey_capture();
        match self.save_config() {
            Ok(()) => self.set_toast("已跳过引导，可在诊断页重新运行"),
            Err(error) => {
                let message = format!("已关闭引导，但保存配置失败：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
            }
        }
    }

    fn complete_onboarding(&mut self) {
        self.config.general.onboarding_completed = true;
        self.console_onboarding = None;
        self.clear_hotkey_capture();
        match self.save_config() {
            Ok(()) => self.set_toast("设置已完成"),
            Err(error) => {
                let message = format!("设置已完成，但保存配置失败：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
            }
        }
    }

    fn replay_onboarding(&mut self) {
        self.config.general.onboarding_completed = false;
        if let Err(error) = self.save_config() {
            let message = format!("保存配置失败：{error}");
            self.last_error = Some(message);
        }
        self.onboarding_offered = true;
        self.console_onboarding = Some(OnboardingStep::Welcome);
        self.console_page = ConsolePage::Overview;
        self.clear_hotkey_capture();
        self.toast = None;
        self.refresh_checks();
        self.sync_console();
        self.console_window.invoke_grab_focus();
    }

    fn clear_hotkey_capture(&mut self) {
        self.hotkey_capture = None;
        self.hotkey_capture_guard = None;
        self.hotkey_message = None;
    }

    fn begin_hotkey_capture(&mut self, action: i32) {
        let action = match action {
            1 => Some(HotkeyAction::OcrToClipboard),
            2 => Some(HotkeyAction::OcrToTranslate),
            _ => None,
        };
        let Some(action) = action else {
            self.clear_hotkey_capture();
            self.toast = None;
            self.sync_console();
            self.console_window.invoke_grab_focus();
            return;
        };
        // 先释放旧录键守卫，避免旧守卫晚于新会话析构。
        self.clear_hotkey_capture();
        let capture_guard = if let Some(service) = self.hotkey_service.as_mut() {
            if service.mode() == HotkeyMode::External || !service.capture_supported() {
                self.hotkey_message = Some("当前桌面环境的快捷键由系统配置管理".into());
                self.sync_console();
                return;
            }
            let sink = self.sink.clone();
            match service.begin_capture(
                action,
                Box::new(move |key| sink.emit(AppEvent::CapturedHotkey(key))),
            ) {
                Ok(guard) => Some(guard),
                Err(error) => {
                    let message = format!("无法开始录制快捷键：{error}");
                    self.hotkey_message = Some(message.clone());
                    self.last_error = Some(message);
                    self.sync_console();
                    return;
                }
            }
        } else {
            None
        };
        self.hotkey_capture = Some(action);
        self.hotkey_capture_guard = capture_guard;
        self.hotkey_message = None;
        self.toast = None;
        self.sync_console();
        self.console_window.invoke_grab_focus();
    }

    fn cancel_hotkey_capture(&mut self) {
        let captured = self.hotkey_capture.is_some();
        self.clear_hotkey_capture();
        if captured {
            self.sync_console();
        }
        self.console_window.invoke_grab_focus();
    }

    fn hotkey_key_input(&mut self, token: &str, alt: bool, ctrl: bool, shift: bool, meta: bool) {
        let Some(action) = self.hotkey_capture else {
            return;
        };
        let chord = match console::chord_from_key_event(
            token,
            alt,
            ctrl,
            shift,
            meta,
            cfg!(target_os = "macos"),
        ) {
            Ok(chord) => chord,
            Err(error) => {
                self.hotkey_message = Some(error.to_string());
                self.sync_console();
                return;
            }
        };
        let unchanged = match action {
            HotkeyAction::OcrToClipboard => {
                self.config.hotkeys.ocr_to_clipboard == chord.to_string()
            }
            HotkeyAction::OcrToTranslate => {
                self.config.hotkeys.ocr_to_translate == chord.to_string()
            }
        };
        if unchanged {
            self.clear_hotkey_capture();
            self.sync_console();
            return;
        }
        let mut proposed = self.config.clone();
        match action {
            HotkeyAction::OcrToClipboard => proposed.hotkeys.ocr_to_clipboard = chord.to_string(),
            HotkeyAction::OcrToTranslate => proposed.hotkeys.ocr_to_translate = chord.to_string(),
        }
        self.apply_hotkey_config(proposed, "已更新快捷键");
    }

    fn apply_hotkey_config(&mut self, proposed: Config, success_toast: &str) {
        let bindings = match parse_bindings(&proposed.hotkeys) {
            Ok(bindings) => bindings,
            Err(error) => {
                let message = format!("快捷键不可用：{error}");
                self.hotkey_message = Some(message.clone());
                self.last_error = Some(message);
                self.sync_console();
                return;
            }
        };
        let previous_bindings = parse_bindings(&self.config.hotkeys).ok();
        if let Some(service) = self.hotkey_service.as_mut()
            && let Err(error) = service.request_bindings(&bindings)
        {
            let message = format!("无法注册快捷键（可能已被占用）：{error}");
            self.hotkey_message = Some("该快捷键无法使用，已保留原键位".into());
            self.last_error = Some(message);
            self.set_toast("快捷键已被占用或无法注册，已保留原键位");
            return;
        }
        if let Err(error) = config::save_to(&self.config_path, &proposed) {
            let mut rollback_failed = None;
            if let (Some(service), Some(previous)) =
                (self.hotkey_service.as_mut(), previous_bindings.as_ref())
                && let Err(rollback_error) = service.request_bindings(previous)
            {
                // 回滚失败时主动暂停并把服务内绑定恢复为原值，避免与未保存配置分叉。
                let _ = service.set_paused(true);
                let _ = service.request_bindings(previous);
                self.hotkeys_paused = true;
                rollback_failed = Some(rollback_error);
            }
            self.clear_hotkey_capture();
            let message = if let Some(ref rollback_error) = rollback_failed {
                format!(
                    "保存配置失败（{error}），且恢复原快捷键失败（{rollback_error}），已暂停全局快捷键"
                )
            } else {
                format!("保存配置失败：{error}")
            };
            self.last_error = Some(message.clone());
            if rollback_failed.is_some() {
                self.update_tray();
            }
            self.set_toast(format!("快捷键未更新：{message}"));
            return;
        }
        self.config = proposed;
        self.clear_hotkey_capture();
        self.set_toast(success_toast);
    }

    fn reset_hotkeys(&mut self) {
        let mut proposed = self.config.clone();
        proposed.hotkeys.ocr_to_clipboard = config::DEFAULT_OCR_TO_CLIPBOARD.into();
        proposed.hotkeys.ocr_to_translate = config::DEFAULT_OCR_TO_TRANSLATE.into();
        self.clear_hotkey_capture();
        self.apply_hotkey_config(proposed, "已恢复默认键位");
    }

    fn configure_system_hotkeys(&mut self) {
        let Some(service) = self.hotkey_service.as_mut() else {
            return;
        };
        match service.configure() {
            Ok(()) => self.set_toast("已请求系统快捷键配置界面"),
            Err(error) if error.is_cancelled() => {}
            Err(error) => {
                let message = format!("无法打开系统快捷键配置：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
            }
        }
    }

    fn copy_hotkey_snippet(&mut self) {
        let Some(snippet) = self
            .hotkey_external_guide
            .as_ref()
            .map(|guide| guide.config_snippet.clone())
        else {
            return;
        };
        match self.clipboard.set_text(snippet) {
            Ok(()) => self.set_toast("已复制快捷键配置片段"),
            Err(error) => {
                let message = format!("复制配置片段失败：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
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

fn quick_dir_status(path: &std::path::Path) -> ModelStatus {
    if path.join("manifest.json").is_file() {
        ModelStatus::Missing("校验中…".into())
    } else {
        ModelStatus::Missing("manifest.json not found".into())
    }
}

fn build_model_items(
    inventory: &Inventory,
    statuses: &HashMap<PathBuf, ModelStatus>,
    pending_delete: Option<&str>,
) -> Vec<ModelItem> {
    inventory
        .slots
        .iter()
        .map(|slot| {
            let (installed, status) = if slot.installed {
                let summary = statuses
                    .get(&slot.path)
                    .map(ModelStatus::summary)
                    .unwrap_or_else(|| "校验中…".to_string());
                (true, summary)
            } else {
                (false, "未安装".to_string())
            };
            ModelItem {
                tier: slot.spec.tier.into(),
                title: slot.spec.title.into(),
                status: status.into(),
                path: slot.path.display().to_string().into(),
                installed,
                active: slot.active,
                busy: false,
                confirm_delete: pending_delete == Some(slot.spec.tier),
            }
        })
        .collect()
}

fn rgba_to_image(width: u32, height: u32, data: &[u8]) -> Image {
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    let bytes = buffer.make_mut_bytes();
    let copy_len = bytes.len().min(data.len());
    bytes[..copy_len].copy_from_slice(&data[..copy_len]);
    Image::from_rgba8(buffer)
}

fn selection_logical_rect(display: &DisplayInfo, rect: PixelRect) -> LogicalRect {
    let scale = f64::from(display.scale.max(0.5));
    LogicalRect::new(
        display.logical_bounds.x + f64::from(rect.x) / scale,
        display.logical_bounds.y + f64::from(rect.y) / scale,
        f64::from(rect.width) / scale,
        f64::from(rect.height) / scale,
    )
}

fn build_translate_items(
    prepared: &PreparedTranslation,
    geometry: &crate::translate::scene::TranslateGeometry,
) -> Vec<TranslateItem> {
    let factor = geometry.logical_per_pixel;
    let origin_x = geometry.image_x as f32;
    let convert = |rect: crate::translate::RectF| {
        (
            origin_x + rect.x * factor,
            rect.y * factor,
            rect.width * factor,
            rect.height * factor,
        )
    };
    let color = |rgba: [u8; 4]| Color::from_argb_u8(rgba[3], rgba[0], rgba[1], rgba[2]);
    prepared
        .items
        .iter()
        .map(|item| {
            let (box_x, box_y, box_width, box_height) = convert(item.box_rect);
            let (text_x, text_y, text_width, text_height) = convert(item.text_rect);
            TranslateItem {
                box_x,
                box_y,
                box_width,
                box_height,
                has_box: item.has_box,
                background: color(item.background),
                border: color(item.border),
                text_x,
                text_y,
                text_width,
                text_height,
                text: item.text.clone().into(),
                font_size: item.font_size * factor,
                color: color(item.color),
            }
        })
        .collect()
}

fn build_translate_model_items(
    root: &std::path::Path,
    statuses: &HashMap<translate_catalog::TranslatePair, ModelStatus>,
    pending_delete: Option<&str>,
) -> (Vec<ModelItem>, bool, String) {
    let mut all_ready = true;
    let mut status_parts = Vec::new();
    let items = translate_catalog::ALL
        .iter()
        .map(|pair| {
            let path = translate_catalog::model_dir(root, *pair);
            let installed = path.is_dir();
            let (ready, short, status) = if !installed {
                (false, "未安装", "未安装".to_string())
            } else if let Some(verified) = statuses.get(pair) {
                let short = match verified {
                    ModelStatus::Ready { .. } => "已就绪",
                    ModelStatus::Missing(_) => "未安装",
                    ModelStatus::Incomplete(_) => "文件不完整",
                    ModelStatus::Corrupt(_) => "校验失败",
                };
                (verified.is_ready(), short, verified.summary())
            } else {
                (false, "校验中…", "校验中…".to_string())
            };
            all_ready &= ready;
            status_parts.push(format!("{} {short}", pair.code()));
            let title = match (pair.source, pair.target) {
                (Language::En, Language::Zh) => "Opus-MT 英译中（en-zh）",
                _ => "Opus-MT 中译英（zh-en）",
            };
            ModelItem {
                tier: pair.code().into(),
                title: title.into(),
                status: status.into(),
                path: path.display().to_string().into(),
                installed,
                active: false,
                busy: false,
                confirm_delete: pending_delete == Some(pair.code()),
            }
        })
        .collect();
    let summary = if all_ready {
        let pairs = translate_catalog::ALL
            .iter()
            .map(|pair| pair.code())
            .collect::<Vec<_>>()
            .join("、");
        format!("已就绪（{pairs}）")
    } else {
        status_parts.join(" · ")
    };
    (items, all_ready, summary)
}

fn parse_translate_config(config: &Config) -> Result<Language, String> {
    if config.translate.backend != "local" {
        return Err(format!(
            "unsupported [translate] backend `{}`; only `local` is supported",
            config.translate.backend
        ));
    }
    if config.translate.source != "auto" {
        return Err(format!(
            "unsupported [translate] source `{}`; only `auto` is supported",
            config.translate.source
        ));
    }
    match config.translate.target.as_str() {
        "zh" => Ok(Language::Zh),
        "en" => Ok(Language::En),
        other => Err(format!(
            "unsupported [translate] target `{other}`; expected `zh` or `en`"
        )),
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
