//! Slint 窗口回调绑定：将权限弹窗、译画面板和控制台事件路由回 `App`。

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use slint::ComponentHandle;

use crate::hotkey::HotkeyAction;

use super::App;

pub(super) fn wire_ui(app: &Rc<RefCell<App>>) {
    let weak = Rc::downgrade(app);
    wire_permission_dialog(app, &weak);
    wire_startup_notice_dialog(app, &weak);
    wire_translate_window(app, &weak);
    wire_console_window(app, &weak);
}

fn wire_startup_notice_dialog(app: &Rc<RefCell<App>>, weak: &Weak<RefCell<App>>) {
    app.borrow().startup_notice_dialog.on_confirm_clicked({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().confirm_startup_notice();
            }
        }
    });
    app.borrow().startup_notice_dialog.on_quit_clicked({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().quit_from_startup_notice();
            }
        }
    });
    app.borrow()
        .startup_notice_dialog
        .window()
        .on_close_requested({
            let weak = weak.clone();
            move || {
                if let Some(app) = weak.upgrade() {
                    app.borrow_mut().confirm_startup_notice();
                }
                slint::CloseRequestResponse::HideWindow
            }
        });
}

fn wire_permission_dialog(app: &Rc<RefCell<App>>, weak: &Weak<RefCell<App>>) {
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
}

fn wire_translate_window(app: &Rc<RefCell<App>>, weak: &Weak<RefCell<App>>) {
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
}

fn wire_console_window(app: &Rc<RefCell<App>>, weak: &Weak<RefCell<App>>) {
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
    app.borrow().console_window.on_dismiss_startup_banner({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().dismiss_startup_banner();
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
    app.borrow().console_window.on_select_models_tab({
        let weak = weak.clone();
        move |index| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().select_models_tab(index);
            }
        }
    });
    app.borrow().console_window.on_set_ocr_load_eager({
        let weak = weak.clone();
        move |eager| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().set_ocr_load_eager(eager);
            }
        }
    });
    app.borrow().console_window.on_set_ocr_retention({
        let weak = weak.clone();
        move |policy| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().set_ocr_retention(&policy);
            }
        }
    });
    app.borrow().console_window.on_set_ocr_idle_timeout({
        let weak = weak.clone();
        move |secs| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().set_ocr_idle_timeout_secs(secs);
            }
        }
    });
    app.borrow().console_window.on_preload_ocr_now({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().preload_ocr_now();
            }
        }
    });
    app.borrow().console_window.on_unload_ocr_now({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().unload_ocr_now();
            }
        }
    });
    app.borrow().console_window.on_set_translate_load_eager({
        let weak = weak.clone();
        move |eager| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().set_translate_load_eager(eager);
            }
        }
    });
    app.borrow().console_window.on_set_translate_retention({
        let weak = weak.clone();
        move |policy| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().set_translate_retention(&policy);
            }
        }
    });
    app.borrow().console_window.on_set_translate_idle_timeout({
        let weak = weak.clone();
        move |secs| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().set_translate_idle_timeout_secs(secs);
            }
        }
    });
    app.borrow().console_window.on_preload_translate_now({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().preload_translate_now();
            }
        }
    });
    app.borrow().console_window.on_unload_translate_now({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().unload_translate_now();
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
    app.borrow().console_window.on_toggle_ocr_use_gpu({
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().toggle_ocr_use_gpu();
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
    app.borrow().console_window.on_set_inference_threads({
        let weak = weak.clone();
        move |threads| {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().set_inference_threads(threads);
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
