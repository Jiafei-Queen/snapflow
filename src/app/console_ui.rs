//! 控制台窗口展示、页面导航、首次引导流程、诊断信息与通用设置。

use std::fs;
use std::path::PathBuf;

use slint::{ComponentHandle, ModelRc, Timer, VecModel};

use crate::capture::LogicalRect;
use crate::config;
use crate::console::{
    ConsolePage, DiagnosticsInfo, OnboardingContext, OnboardingStep, diagnostics_text,
    onboarding_view,
};
use crate::hotkey::HotkeyAction;
use crate::model::store as model_store;
use crate::platform::contract::{
    HotkeyMode, PresentationKind, Readiness, SetupRequirement, WindowGeometry, WindowRole,
    readiness::describe_requirement,
};
use crate::platform::{self, autostart};
use crate::translate::Language;

use super::events::AppEvent;
use super::{App, CONSOLE_HEIGHT, CONSOLE_WIDTH, TOAST_HOLD, dialog_position};

impl App {
    pub(super) fn show_console(&mut self) {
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

    pub(super) fn close_console(&mut self) {
        self.hidden_windows.clear_console();
        self.clear_hotkey_capture();
        if self.console_visible {
            let _ = self.console_window.hide();
            self.console_visible = false;
        }
    }

    pub(super) fn hide_console_without_restore(&mut self) {
        self.clear_hotkey_capture();
        if self.console_visible {
            let _ = self.console_window.hide();
            self.console_visible = false;
        }
    }

    pub(super) fn console_navigate(&mut self, page: i32) {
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

    pub(super) fn sync_console(&self) {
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

    pub(super) fn refresh_checks(&mut self) {
        let _ = self.refresh_capture_readiness();
        self.refresh_models();
        if self.mode.is_resident() {
            self.config.general.launch_at_login = autostart::is_enabled();
        }
    }

    pub(super) fn console_refresh_checks(&mut self) {
        self.model_download_error = None;
        self.refresh_checks();
        self.set_toast("已重新检查权限与模型状态");
    }

    pub(super) fn set_toast(&mut self, text: impl Into<String>) {
        self.toast = Some(text.into());
        self.toast_token = self.toast_token.wrapping_add(1);
        let token = self.toast_token;
        let sink = self.sink.clone();
        Timer::single_shot(TOAST_HOLD, move || {
            sink.emit(AppEvent::DismissToast { token });
        });
        self.sync_console();
    }

    pub(super) fn diagnostics_content(&self) -> String {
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

    pub(super) fn copy_diagnostics(&mut self) {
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

    pub(super) fn open_folder(&mut self, path: PathBuf, label: &str) {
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

    pub(super) fn open_model_folder(&mut self) {
        self.refresh_checks();
        let path = self.models_root.clone();
        self.open_folder(path, "模型文件夹");
    }

    pub(super) fn open_config_folder(&mut self) {
        let path = self
            .config_path
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        self.open_folder(path, "配置文件夹");
    }

    pub(super) fn console_capture(&mut self, action: HotkeyAction) {
        self.clear_hotkey_capture();
        self.trigger_hotkey(action);
    }

    pub(super) fn toggle_pause(&mut self) {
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

    pub(super) fn update_tray(&mut self) {
        if let Some(tray) = self.tray.as_mut() {
            tray.set_paused(self.hotkeys_paused);
        }
    }

    pub(super) fn save_config(&mut self) -> Result<(), String> {
        config::save_to(&self.config_path, &self.config).map_err(|error| error.to_string())
    }

    pub(super) fn toggle_open_console_on_launch(&mut self) {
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

    pub(super) fn toggle_launch_at_login(&mut self) {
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

    pub(super) fn copy_autostart_snippet(&mut self) {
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

    pub(super) fn primary_setup_requirement(&mut self) -> SetupRequirement {
        self.readiness
            .requirements()
            .into_iter()
            .next()
            .unwrap_or(SetupRequirement::ScreenRecordingPermission)
    }

    pub(super) fn console_permission_request(&mut self) {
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

    pub(super) fn console_permission_settings(&mut self) {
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

    pub(super) fn console_permission_recheck(&mut self) {
        self.refresh_checks();
        if self.permission_granted {
            self.set_toast("屏幕录制权限已授予");
        } else {
            self.set_toast("权限仍未生效：请确认已在系统设置中允许 SnapFlow");
        }
    }

    pub(super) fn set_onboarding(&mut self, step: Option<OnboardingStep>) {
        self.console_onboarding = step;
        self.clear_hotkey_capture();
        self.sync_console();
        self.console_window.invoke_grab_focus();
    }

    pub(super) fn onboarding_primary(&mut self) {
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
                    self.set_toast(
                        "模型仍未就绪：请确认 SNAPFLOW_MODEL_DIR 指向有效模型目录后重新检查",
                    );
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

    pub(super) fn onboarding_secondary(&mut self) {
        match self.console_onboarding {
            Some(OnboardingStep::Permission) => self.console_permission_settings(),
            Some(OnboardingStep::Model) => self.open_model_folder(),

            Some(OnboardingStep::Hotkeys) => self.reset_hotkeys(),
            Some(OnboardingStep::TryIt) => self.set_onboarding(Some(OnboardingStep::Done)),
            _ => {}
        }
    }

    pub(super) fn onboarding_back(&mut self) {
        let Some(step) = self.console_onboarding else {
            return;
        };
        if let Some(previous) = step.previous() {
            self.set_onboarding(Some(previous));
        }
    }

    pub(super) fn onboarding_back_to(&mut self, target: i32) {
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

    pub(super) fn onboarding_skip(&mut self) {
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

    pub(super) fn complete_onboarding(&mut self) {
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

    pub(super) fn replay_onboarding(&mut self) {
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
}
