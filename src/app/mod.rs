//! 主线程应用编排：热键/命令 → 采集 → 冻结帧覆盖窗口 → OCR → 剪贴板 / 翻译窗口 / HUD。

mod capture_service;
mod console_ui;
mod events;
mod hotkeys_ui;
mod model_inspector;
mod model_lifecycle_ui;
mod models_ui;
pub mod permission;
mod permission_ui;
mod session;
mod startup;
mod startup_ui;
pub mod status;
mod translate_ui;
mod ui_wiring;
mod window_visibility;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use slint::Timer;

use crate::capture::{CaptureTarget, LogicalRect};
use crate::config::{self, Config};
use crate::console::{ConsolePage, ModelStatus, OnboardingStep};
use crate::hotkey::{HotkeyAction, HotkeyBindings, parse_bindings};
use crate::model::{
    ModelLifecycleConfig, ModelRuntimeState, StartupLoadPolicy, store as model_store,
};
use crate::ocr::OcrDeviceOverride;
use crate::pipeline::OcrWorker;
use crate::platform;
use crate::platform::contract::{
    APP_ID, AppWindowHost, ClipboardService, DisplaySnapshot, ExternalHotkeyGuide,
    HotkeyCaptureGuard, HotkeyDisplayBindings, HotkeyMode, HotkeyService, HudHost, OverlayHost,
    Readiness, ReadinessService, TrayAction, TrayService, UnavailableHudHost,
    UnavailableOverlayHost,
};
use crate::platform::instance::{self, InstanceCommand};
use crate::translate::{
    Language, TranslatePair, TranslateWorker, catalog as translate_catalog,
    store as translate_store,
};
use crate::ui::{
    ConsoleWindow, ModelItem, PermissionDialog, StartupNoticeDialog, TranslateWindow,
};

use capture_service::CaptureService;
use events::{AppEvent, EventSink, WakeHandle};
use model_inspector::ModelInspector;
use models_ui::{ModelDownloadState, TranslateModelDownloadState};
use permission::{PENDING_NOTE, PermissionStage};
use permission_ui::PermissionUi;
use session::{CaptureWait, OcrWait, OverlaySession, SessionDiag};
use startup::{ConfigLoadState, StartupWarning};
use translate_ui::{TranslateSession, TranslateWait};
use ui_wiring::wire_ui;
use window_visibility::HiddenWindowTracker;

const SUCCESS_HUD_HOLD: Duration = Duration::from_millis(3000);
const EMPTY_HUD_HOLD: Duration = Duration::from_millis(2400);
const ERROR_HUD_HOLD: Duration = Duration::from_millis(4000);
const DIALOG_WIDTH: f32 = 460.0;
const DIALOG_HEIGHT: f32 = 292.0;
const STARTUP_NOTICE_WIDTH: f32 = 500.0;
const STARTUP_NOTICE_HEIGHT: f32 = 340.0;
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
    /// `snapflow desktop start`：按设置决定是否打开控制台。
    Gui,
    /// `snapflow desktop console`：强制打开控制台。
    Console,
    /// `snapflow desktop background`：无界面常驻。
    Headless,
}

struct ResidentOptions {
    config: Config,
    config_path: Option<PathBuf>,
    config_state: ConfigLoadState,
    bindings: HotkeyBindings,
    launch: DesktopLaunch,
    startup_warnings: Vec<StartupWarning>,
}

struct OneShotOptions {
    action: HotkeyAction,
    target: CaptureTarget,
}

struct PlatformServices {
    overlay_host: Box<dyn OverlayHost>,
    window_host: Box<dyn AppWindowHost>,
    hud_host: Box<dyn HudHost>,
    readiness: Box<dyn ReadinessService>,
    clipboard: Box<dyn ClipboardService>,
    hotkey_service: Option<Box<dyn HotkeyService>>,
}

struct UiWindows {
    permission_dialog: PermissionDialog,
    startup_notice_dialog: StartupNoticeDialog,
    translate_window: TranslateWindow,
    console_window: ConsoleWindow,
}

struct AppWorkers {
    events: mpsc::Receiver<AppEvent>,
    sink: Arc<EventSink>,
    capture_service: CaptureService,
    ocr_worker: OcrWorker,
    translate_worker: TranslateWorker,
}

struct AppStartup {
    process_started: Instant,
    mode: RunMode,
    config: Config,
    config_path: Option<PathBuf>,
    config_state: ConfigLoadState,
    startup_warnings: Vec<StartupWarning>,
    ocr_device_override: OcrDeviceOverride,
}

pub fn run_capture(
    process_started: Instant,
    ocr_device: OcrDeviceOverride,
) -> Result<i32, Box<dyn std::error::Error>> {
    run_capture_with(
        process_started,
        HotkeyAction::OcrToClipboard,
        None,
        ocr_device,
    )
}

pub fn run_capture_with(
    process_started: Instant,
    action: HotkeyAction,
    display: Option<String>,
    ocr_device: OcrDeviceOverride,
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
        ocr_device,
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
    ocr_device: OcrDeviceOverride,
) -> Result<i32, Box<dyn std::error::Error>> {
    platform::window::detach_owned_console();
    launch_desktop(process_started, DesktopLaunch::Headless, ocr_device)
}

pub fn run_gui(
    process_started: Instant,
    ocr_device: OcrDeviceOverride,
) -> Result<i32, Box<dyn std::error::Error>> {
    platform::window::detach_owned_console();
    launch_desktop(process_started, DesktopLaunch::Gui, ocr_device)
}

pub fn run_console(
    process_started: Instant,
    ocr_device: OcrDeviceOverride,
) -> Result<i32, Box<dyn std::error::Error>> {
    platform::window::detach_owned_console();
    launch_desktop(process_started, DesktopLaunch::Console, ocr_device)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopOutcome {
    Stopped,
    NotRunning,
}

pub fn stop_instance() -> Result<StopOutcome, Box<dyn std::error::Error>> {
    match instance::send(InstanceCommand::Quit) {
        Ok(()) => {}
        Err(instance::InstanceError::Connect { source, .. })
            if matches!(
                source.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(StopOutcome::NotRunning);
        }
        Err(error) => return Err(error.into()),
    }

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if !instance::probe()? {
            return Ok(StopOutcome::Stopped);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Err("timed out waiting for SnapFlow to stop".into())
}

fn launch_desktop(
    process_started: Instant,
    launch: DesktopLaunch,
    ocr_device: OcrDeviceOverride,
) -> Result<i32, Box<dyn std::error::Error>> {
    if matches!(launch, DesktopLaunch::Headless)
        && matches!(instance::probe(), Ok(true))
    {
        return Ok(0);
    }
    let loaded = startup::load_config_for_desktop();
    if !matches!(launch, DesktopLaunch::Headless) {
        let show_console = matches!(launch, DesktopLaunch::Console)
            || (matches!(launch, DesktopLaunch::Gui)
                && loaded.config.general.open_console_on_launch);
        if show_console {
            if instance::send(InstanceCommand::ShowConsole).is_ok() {
                return Ok(0);
            }
        } else if matches!(instance::probe(), Ok(true)) {
            return Ok(0);
        }
    }
    run(
        process_started,
        RunMode::Resident,
        Some(ResidentOptions {
            config: loaded.config,
            config_path: loaded.config_path,
            config_state: loaded.state,
            bindings: loaded.bindings,
            launch,
            startup_warnings: loaded.warnings,
        }),
        None,
        ocr_device,
    )
}

fn run(
    process_started: Instant,
    mode: RunMode,
    resident: Option<ResidentOptions>,
    oneshot: Option<OneShotOptions>,
    ocr_device: OcrDeviceOverride,
) -> Result<i32, Box<dyn std::error::Error>> {
    select_backend()?;
    slint::set_xdg_app_id(APP_ID).map_err(slint_error)?;
    platform::window::prepare_app()?;
    let permission_dialog = PermissionDialog::new().map_err(slint_error)?;
    let startup_notice_dialog = StartupNoticeDialog::new().map_err(slint_error)?;
    let translate_window = TranslateWindow::new().map_err(slint_error)?;
    let console_window = ConsoleWindow::new().map_err(slint_error)?;

    let (config, config_path, config_state, launch, bindings, mut startup_warnings) = match resident
    {
        Some(options) => (
            options.config,
            options.config_path,
            options.config_state,
            options.launch,
            Some(options.bindings),
            options.startup_warnings,
        ),
        None => match config::config_path() {
            Ok(path) => (
                config::load_from(&path)?,
                Some(path),
                ConfigLoadState::Loaded,
                DesktopLaunch::Headless,
                None,
                Vec::new(),
            ),
            Err(config::ConfigError::NoConfigDir) => (
                Config::default(),
                None,
                ConfigLoadState::NoConfigDir {
                    detail: config::ConfigError::NoConfigDir.to_string(),
                },
                DesktopLaunch::Headless,
                None,
                Vec::new(),
            ),
            Err(error) => return Err(error.into()),
        },
    };

    let (event_tx, event_rx) = mpsc::channel();
    let wake = WakeHandle::slint_event_loop();
    let sink = EventSink::new(event_tx, wake.clone());
    let window_host = platform::create_app_window_host();
    let hud_host: Box<dyn HudHost> = match platform::create_hud_host() {
        Ok(host) => host,
        Err(error) if mode.is_resident() => {
            startup_warnings.push(StartupWarning::window_host_degraded(
                "状态提示浮层",
                error.to_string(),
            ));
            Box::new(UnavailableHudHost::new(error.to_string()))
        }
        Err(error) => return Err(error.into()),
    };
    let readiness = platform::create_readiness_service();
    let clipboard = platform::create_clipboard_service_for_mode(mode.is_resident());
    let overlay_host: Box<dyn OverlayHost> = match platform::create_overlay_host({
        let overlay_sink = sink.clone();
        Arc::new(move |event| overlay_sink.emit(AppEvent::Overlay(event)))
    }) {
        Ok(host) => host,
        Err(error) if mode.is_resident() => {
            startup_warnings.push(StartupWarning::window_host_degraded(
                "截屏选区覆盖层",
                error.to_string(),
            ));
            Box::new(UnavailableOverlayHost::new(error.to_string()))
        }
        Err(error) => return Err(error.into()),
    };
    let preferred_pixels = overlay_host.preferred_pixels();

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
            Err(error) => {
                startup_warnings.push(StartupWarning::instance_ipc_failed(error.to_string()));
                None
            }
        }
    } else {
        None
    };

    let hotkey_service = if let Some(bindings) = bindings {
        let hotkey_sink = sink.clone();
        match platform::create_hotkey_service(
            Arc::new(move |event| hotkey_sink.emit(AppEvent::Hotkey(event))),
            &bindings,
        ) {
            Ok(service) => {
                if let Some(reason) = service.startup_error() {
                    if service.mode() == HotkeyMode::External {
                        startup_warnings.push(StartupWarning::hotkey_external_fallback(reason));
                    } else {
                        startup_warnings.push(StartupWarning::hotkey_registration_failed(reason));
                    }
                }
                Some(service)
            }
            Err(error) => {
                startup_warnings.push(StartupWarning::hotkey_unavailable(error.to_string()));
                None
            }
        }
    } else {
        None
    };

    let capture_service = match CaptureService::spawn(sink.clone(), preferred_pixels) {
        Ok(service) => service,
        Err(error) if mode.is_resident() => {
            startup_warnings.push(StartupWarning::capture_unavailable(error.to_string()));
            CaptureService::unavailable(error.to_string())
        }
        Err(error) => return Err(error.into()),
    };

    let inference_threads = config.general.effective_threads();
    let ocr_lifecycle = if mode.is_resident() {
        config.models.ocr
    } else {
        ModelLifecycleConfig::default()
    };
    let ocr_model_dir = if let Some(override_dir) = model_store::override_dir() {
        Some(override_dir)
    } else if let Some(path) = config_path.as_deref() {
        match model_store::active_dir(&config, path) {
            Ok(dir) => Some(dir),
            Err(error) if mode.is_resident() => {
                startup_warnings.push(StartupWarning {
                    kind: startup::StartupWarningKind::Config,
                    title: "OCR 模型目录不可用".into(),
                    detail: error.to_string(),
                    hint: "请前往「模型」页重新选择或下载模型，或检查「诊断」页中的路径信息。"
                        .into(),
                });
                None
            }
            Err(error) => return Err(error.into()),
        }
    } else if mode.is_resident() {
        None
    } else {
        return Err(config::ConfigError::NoConfigDir.into());
    };
    let ocr_sink = sink.clone();
    let ocr_state_sink = sink.clone();
    let initial_use_gpu = ocr_device.resolve(config.general.ocr_use_gpu);
    let ocr_worker = OcrWorker::spawn_with_lifecycle(
        ocr_model_dir,
        inference_threads,
        initial_use_gpu,
        ocr_lifecycle,
        move |ready| {
            ocr_sink.emit(AppEvent::OcrReady(ready));
        },
        move |state| {
            ocr_state_sink.emit(AppEvent::OcrRuntimeState(state));
        },
    )?;

    if !mode.is_resident() {
        parse_translate_config(&config).map_err(|message| {
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                message,
            )) as Box<dyn std::error::Error>
        })?;
    }
    let translate_root = if let Some(override_root) = translate_store::override_root() {
        Some(override_root)
    } else if let Some(path) = config_path.as_deref() {
        match translate_store::models_root(path) {
            Ok(root) => Some(root),
            Err(error) if mode.is_resident() => {
                startup_warnings.push(StartupWarning {
                    kind: startup::StartupWarningKind::Config,
                    title: "翻译模型目录不可用".into(),
                    detail: error.to_string(),
                    hint: "请查看「诊断」页检查系统配置目录权限或环境变量。".into(),
                });
                None
            }
            Err(error) => return Err(error.into()),
        }
    } else if mode.is_resident() {
        None
    } else {
        return Err(config::ConfigError::NoConfigDir.into());
    };
    let translate_lifecycle = if mode.is_resident() {
        config.models.translate
    } else {
        ModelLifecycleConfig::default()
    };
    let translate_sink = sink.clone();
    let translate_state_sink = sink.clone();
    let translate_worker = TranslateWorker::spawn_with_lifecycle(
        translate_root,
        inference_threads,
        translate_lifecycle,
        move |ready| translate_sink.emit(AppEvent::TranslateReady(ready)),
        move |state| translate_state_sink.emit(AppEvent::TranslateRuntimeState(state)),
    )?;

    let app = Rc::new(RefCell::new(App::new(
        PlatformServices {
            overlay_host,
            window_host,
            hud_host,
            readiness,
            clipboard,
            hotkey_service,
        },
        UiWindows {
            permission_dialog,
            startup_notice_dialog,
            translate_window,
            console_window,
        },
        AppWorkers {
            events: event_rx,
            sink: sink.clone(),
            capture_service,
            ocr_worker,
            translate_worker,
        },
        AppStartup {
            process_started,
            mode,
            config,
            config_path,
            config_state,
            startup_warnings,
            ocr_device_override: ocr_device,
        },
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

    let mut should_run_event_loop = true;
    if mode.is_resident() {
        let tray_sink = sink.clone();
        match platform::create_tray_service(move |action| tray_sink.emit(AppEvent::Tray(action))) {
            Ok(tray) => app.borrow_mut().tray = Some(tray),
            Err(error) => {
                eprintln!("Warning: system tray unavailable: {error}");
                app.borrow_mut()
                    .startup_warnings
                    .push(StartupWarning::tray_unavailable(error.to_string()));
            }
        }
        should_run_event_loop = app.borrow_mut().initialize_desktop(launch);
        if should_run_event_loop && std::env::var_os("SNAPFLOW_DIAG").is_some() {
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
    let loop_result = if should_run_event_loop {
        slint::run_event_loop_until_quit()
    } else {
        Ok(())
    };
    let exit_code = {
        let mut app = app.borrow_mut();
        if let Some(ocr) = app.awaiting_ocr.take() {
            ocr.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(translate) = app.awaiting_translate.take() {
            translate
                .cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        app.capture_service.close();
        app.model_inspector.close();
        app.ocr_worker.close();
        app.translate_worker.close();
        app.exit_code
    };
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
    #[cfg(target_os = "windows")]
    {
        // 所有 Slint 窗口都是不透明表面，创建前显式关闭透明，避免启用 DWM blur-behind。
        // Windows 上使用软件渲染器：FemtoVG/OpenGL 的全屏覆盖窗口在部分物理 GPU/驱动
        // 组合上重绘或隐藏时会短暂闪黑，软件渲染器经 GDI 表面呈现没有该问题。
        slint::BackendSelector::new()
            .with_winit_window_attributes_hook(|attributes| attributes.with_transparent(false))
            .renderer_name("software".into())
            .select()?;
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        slint::BackendSelector::new().select()?;
    }
    Ok(())
}

fn slint_error(error: slint::PlatformError) -> Box<dyn std::error::Error> {
    Box::new(error)
}

struct App {
    overlay_host: Box<dyn OverlayHost>,
    window_host: Box<dyn AppWindowHost>,
    hud_host: Box<dyn HudHost>,
    readiness: Box<dyn ReadinessService>,
    clipboard: Box<dyn ClipboardService>,
    hotkey_service: Option<Box<dyn HotkeyService>>,
    permission_dialog: PermissionDialog,
    startup_notice_dialog: StartupNoticeDialog,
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
    startup_notice_visible: bool,
    startup_notice_presentation_pending: bool,
    startup_warnings: Vec<StartupWarning>,
    startup_banner_dismissed: bool,
    status_visible: bool,
    status_token: u64,
    pending_hud_hide_sync: bool,
    diag: SessionDiag,
    console_visible: bool,
    console_page: ConsolePage,
    models_tab: i32,
    ocr_runtime_state: ModelRuntimeState,
    translate_runtime_state: ModelRuntimeState,
    console_onboarding: Option<OnboardingStep>,
    onboarding_offered: bool,
    hotkey_capture: Option<HotkeyAction>,
    hotkey_capture_guard: Option<HotkeyCaptureGuard>,
    hotkey_message: Option<String>,
    effective_hotkeys: HotkeyDisplayBindings,
    hotkey_external_guide: Option<ExternalHotkeyGuide>,
    pending_activation_token: Option<String>,
    config: Config,
    config_path: Option<PathBuf>,
    config_state: ConfigLoadState,
    pending_backup_note: Option<String>,
    ocr_device_override: OcrDeviceOverride,
    hotkeys_paused: bool,
    capture_readiness: Readiness,
    permission_granted: bool,
    permission_requested: bool,
    model_status: ModelStatus,
    model_path: Option<PathBuf>,
    models_root: Option<PathBuf>,
    model_overridden: bool,
    model_items: Vec<ModelItem>,
    model_download: Option<ModelDownloadState>,
    model_download_error: Option<String>,
    pending_model_delete: Option<String>,
    translate_target: Language,
    translate_models_root: Option<PathBuf>,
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
    fn new(
        mut services: PlatformServices,
        windows: UiWindows,
        workers: AppWorkers,
        startup: AppStartup,
    ) -> Self {
        let capture_readiness = if let Some(reason) = workers.capture_service.unavailable_reason() {
            Readiness::Unavailable(reason.to_string())
        } else {
            services.readiness.screen_capture()
        };
        let permission_granted = capture_readiness.is_ready();
        let translate_target = parse_translate_config(&startup.config).unwrap_or(Language::Zh);
        let hotkeys_paused = services
            .hotkey_service
            .as_ref()
            .is_some_and(|service| service.is_paused());
        let hotkey_message = services
            .hotkey_service
            .as_ref()
            .filter(|service| {
                service.mode() == HotkeyMode::Managed && service.startup_error().is_some()
            })
            .map(|_| {
                "全局快捷键启动注册失败（可能已被其他应用占用），请更换组合键或先关闭冲突软件后恢复热键"
                    .to_string()
            });
        let onboarding_offered = startup.config_state.suppresses_onboarding();
        let effective_hotkeys = services
            .hotkey_service
            .as_ref()
            .and_then(|service| service.effective_bindings())
            .unwrap_or_else(|| {
                parse_bindings(&startup.config.hotkeys)
                    .map(|bindings| HotkeyDisplayBindings::from_bindings(&bindings))
                    .unwrap_or_else(|_| HotkeyDisplayBindings {
                        ocr_to_clipboard: startup.config.hotkeys.ocr_to_clipboard.clone(),
                        ocr_to_translate: startup.config.hotkeys.ocr_to_translate.clone(),
                    })
            });
        let hotkey_external_guide = services
            .hotkey_service
            .as_ref()
            .and_then(|service| service.external_guide());
        let model_inspector = ModelInspector::spawn(workers.sink.clone());
        let mut app = Self {
            overlay_host: services.overlay_host,
            window_host: services.window_host,
            hud_host: services.hud_host,
            readiness: services.readiness,
            clipboard: services.clipboard,
            hotkey_service: services.hotkey_service,
            permission_dialog: windows.permission_dialog,
            startup_notice_dialog: windows.startup_notice_dialog,
            translate_window: windows.translate_window,
            console_window: windows.console_window,
            display_snapshot: None,
            events: workers.events,
            sink: workers.sink,
            capture_service: workers.capture_service,
            model_inspector,
            model_inspect_generation: 0,
            ocr_model_statuses: HashMap::new(),
            translate_model_statuses: HashMap::new(),
            ocr_worker: workers.ocr_worker,
            translate_worker: workers.translate_worker,
            process_started: startup.process_started,
            mode: startup.mode,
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
            startup_notice_visible: false,
            startup_notice_presentation_pending: false,
            startup_warnings: startup.startup_warnings,
            startup_banner_dismissed: false,
            status_visible: false,
            status_token: 0,
            pending_hud_hide_sync: false,
            diag: SessionDiag::default(),
            console_visible: false,
            console_page: ConsolePage::Overview,
            models_tab: 0,
            ocr_runtime_state: ModelRuntimeState::Unloaded,
            translate_runtime_state: ModelRuntimeState::Unloaded,
            console_onboarding: None,
            onboarding_offered,
            hotkey_capture: None,
            hotkey_capture_guard: None,
            hotkey_message,
            effective_hotkeys,
            hotkey_external_guide,
            pending_activation_token: None,
            config: startup.config,
            config_path: startup.config_path,
            config_state: startup.config_state,
            pending_backup_note: None,
            ocr_device_override: startup.ocr_device_override,
            hotkeys_paused,
            capture_readiness,
            permission_granted,
            permission_requested: false,
            model_status: ModelStatus::Missing("尚未检查".into()),
            model_path: None,
            models_root: None,
            model_overridden: false,
            model_items: Vec::new(),
            model_download: None,
            model_download_error: None,
            pending_model_delete: None,
            translate_target,
            translate_models_root: None,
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
            AppEvent::OcrRuntimeState(state) => {
                self.handle_ocr_runtime_state(state);
            }
            AppEvent::TranslateRuntimeState(state) => {
                self.handle_translate_runtime_state(state);
            }
        }
    }

    fn quit_if_oneshot(&self) {
        if !self.mode.is_resident() {
            let _ = slint::quit_event_loop();
        }
    }

    fn initialize_desktop(&mut self, launch: DesktopLaunch) -> bool {
        if !self.startup_warnings.is_empty() {
            self.refresh_checks();
            self.sync_console();
            if let Err(notice_err) = self.show_startup_notice() {
                if let Err(console_err) = self.show_console() {
                    let warnings =
                        startup::format_warnings_for_diagnostics(&self.startup_warnings).join("\n");
                    let detail = format!(
                        "{notice_err}\nFallback console also failed: {console_err}\n\nStartup warnings:\n{warnings}"
                    );
                    let shown =
                        platform::fatal_alert::report_fatal_error("ui_show_failed", &detail);
                    self.exit_code = if shown {
                        platform::fatal_alert::EXIT_CODE_REPORTED
                    } else {
                        1
                    };
                    return false;
                }
            }
            self.trigger_startup_preloads();
            self.update_tray();
            return true;
        }
        let show = match launch {
            DesktopLaunch::Console => true,
            DesktopLaunch::Gui => self.config.general.open_console_on_launch,
            DesktopLaunch::Headless => false,
        };
        if show {
            if let Err(console_err) = self.show_console() {
                let shown =
                    platform::fatal_alert::report_fatal_error("ui_show_failed", &console_err);
                self.exit_code = if shown {
                    platform::fatal_alert::EXIT_CODE_REPORTED
                } else {
                    1
                };
                return false;
            }
        } else {
            self.refresh_checks();
            self.sync_console();
        }
        self.trigger_startup_preloads();
        self.update_tray();
        true
    }

    fn trigger_startup_preloads(&self) {
        if !self.mode.is_resident() {
            return;
        }
        if self.config.models.ocr.load == StartupLoadPolicy::Eager {
            let _ = self.ocr_worker.preload(true);
        }
        if self.config.models.translate.load == StartupLoadPolicy::Eager {
            let pair = TranslatePair::new(self.translate_target.other(), self.translate_target);
            let _ = self.translate_worker.preload(pair, true);
        }
    }

    fn handle_instance_command(&mut self, command: InstanceCommand) {
        match command {
            InstanceCommand::ShowConsole => self.show_console_or_report(),
            InstanceCommand::Quit => self.quit_app(),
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
            TrayAction::OpenConsole => self.show_console_or_report(),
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
}

fn parse_translate_config(config: &Config) -> Result<Language, String> {
    startup::validate_translate_config(config)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_translate_config_accepts_zh_and_en_and_rejects_invalid() {
        let mut cfg = Config::default();
        assert_eq!(parse_translate_config(&cfg), Ok(Language::Zh));

        cfg.translate.target = "en".into();
        assert_eq!(parse_translate_config(&cfg), Ok(Language::En));

        cfg.translate.target = "ja".into();
        assert!(parse_translate_config(&cfg).is_err());

        cfg.translate.target = "zh".into();
        cfg.translate.backend = "remote".into();
        assert!(parse_translate_config(&cfg).is_err());

        cfg.translate.backend = "local".into();
        cfg.translate.source = "en".into();
        assert!(parse_translate_config(&cfg).is_err());
    }

    #[test]
    fn dialog_position_centers_and_clamps_within_negative_origin_display() {
        let bounds = LogicalRect::new(-1920.0, 100.0, 1920.0, 1080.0);
        assert_eq!(dialog_position(bounds, 400.0, 200.0), (-1160.0, 540.0));

        // 窗口大于显示器时钳制到左上角。
        let small = LogicalRect::new(10.0, 20.0, 300.0, 200.0);
        assert_eq!(dialog_position(small, 500.0, 400.0), (10.0, 20.0));
    }

    #[test]
    fn capture_target_maps_named_and_auto() {
        assert_eq!(capture_target_from_display(None), CaptureTarget::Auto);
        assert_eq!(
            capture_target_from_display(Some("DP-1".into())),
            CaptureTarget::Named("DP-1".into())
        );
    }
}
