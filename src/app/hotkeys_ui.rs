//! 控制台中的全局热键录制、保存校验、恢复默认与外部快捷键配置引导。

use crate::config::{self, Config};
use crate::console;
use crate::hotkey::{HotkeyAction, parse_bindings, parse_chord};
use crate::platform::contract::HotkeyMode;

use super::App;
use super::events::AppEvent;
use super::startup::StartupWarningKind;

impl App {
    pub(super) fn clear_hotkey_capture(&mut self) {
        self.hotkey_capture = None;
        self.hotkey_capture_guard = None;
        self.hotkey_message = None;
    }

    pub(super) fn begin_hotkey_capture(&mut self, action: i32) {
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
            self.hotkey_message = Some("全局快捷键服务当前不可用，请查看「诊断」页排查原因".into());
            self.sync_console();
            return;
        };
        self.hotkey_capture = Some(action);
        self.hotkey_capture_guard = capture_guard;
        self.hotkey_message = None;
        self.toast = None;
        self.sync_console();
        self.console_window.invoke_grab_focus();
    }

    pub(super) fn cancel_hotkey_capture(&mut self) {
        let captured = self.hotkey_capture.is_some();
        self.clear_hotkey_capture();
        if captured {
            self.sync_console();
        }
        self.console_window.invoke_grab_focus();
    }

    pub(super) fn hotkey_key_input(
        &mut self,
        token: &str,
        alt: bool,
        ctrl: bool,
        shift: bool,
        meta: bool,
    ) {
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
        let current = match action {
            HotkeyAction::OcrToClipboard => &self.config.hotkeys.ocr_to_clipboard,
            HotkeyAction::OcrToTranslate => &self.config.hotkeys.ocr_to_translate,
        };
        if parse_chord(current).ok() == Some(chord) {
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

    pub(super) fn apply_hotkey_config(&mut self, proposed: Config, success_toast: &str) {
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
        if let Err(error) = self.save_config_value(&proposed) {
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
        if let Some(service) = self.hotkey_service.as_ref() {
            self.hotkeys_paused = service.is_paused();
            if !self.hotkeys_paused && service.startup_error().is_none() {
                self.clear_startup_warnings_of_kind(StartupWarningKind::Hotkey);
            }
            self.update_tray();
        }
        self.set_toast(success_toast);
    }

    pub(super) fn reset_hotkeys(&mut self) {
        let mut proposed = self.config.clone();
        proposed.hotkeys.ocr_to_clipboard = config::DEFAULT_OCR_TO_CLIPBOARD.into();
        proposed.hotkeys.ocr_to_translate = config::DEFAULT_OCR_TO_TRANSLATE.into();
        self.clear_hotkey_capture();
        self.apply_hotkey_config(proposed, "已恢复默认键位");
    }

    pub(super) fn configure_system_hotkeys(&mut self) {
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

    pub(super) fn copy_hotkey_snippet(&mut self) {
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
}
