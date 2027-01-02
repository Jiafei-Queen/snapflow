//! 启动降级提示卡片的状态与交互处理。

use slint::ComponentHandle;

use crate::capture::LogicalRect;
use crate::platform::contract::{PresentationKind, WindowGeometry, WindowRole};
use crate::platform::fatal_alert;

use super::events::AppEvent;
use super::startup::{self, StartupWarningKind};
use super::{App, STARTUP_NOTICE_HEIGHT, STARTUP_NOTICE_WIDTH, dialog_position};

impl App {
    pub(super) fn show_startup_notice(&mut self) -> Result<(), String> {
        if self.startup_warnings.is_empty() {
            return self.show_console();
        }
        let view = startup::format_startup_notice(&self.startup_warnings);
        let dialog = &self.startup_notice_dialog;
        dialog.set_title_text(view.title.into());
        dialog.set_body_text(view.body.into());
        dialog.set_note_text(view.note.into());
        dialog.set_has_note(true);
        dialog.set_focused_action(0);

        if !self.startup_notice_visible {
            let display = self.cached_display_geometry();
            let (x, y) = dialog_position(
                display.bounds,
                STARTUP_NOTICE_WIDTH,
                STARTUP_NOTICE_HEIGHT,
            );
            let geometry = WindowGeometry::new(
                LogicalRect::new(
                    x,
                    y,
                    f64::from(STARTUP_NOTICE_WIDTH),
                    f64::from(STARTUP_NOTICE_HEIGHT),
                ),
                display.scale,
            );
            let sink = self.sink.clone();
            if let Err(error) = self.window_host.queue_presentation(
                self.startup_notice_dialog.window(),
                PresentationKind::Dialog,
                Some(geometry),
                Box::new(move || {
                    sink.emit(AppEvent::WindowPresented(WindowRole::StartupNotice));
                }),
            ) {
                let message = format!("Failed to prepare startup notice dialog: {error}");
                eprintln!("{message}");
                return Err(message);
            }
            if let Err(error) = self.startup_notice_dialog.show() {
                self.window_host.cancel_queued_presentation();
                let message = format!("Failed to show startup notice dialog: {error}");
                eprintln!("{message}");
                return Err(message);
            }
            self.startup_notice_presentation_pending = true;
            self.startup_notice_visible = true;
        } else {
            if let Err(error) = self.window_host.focus(self.startup_notice_dialog.window()) {
                eprintln!("Failed to focus startup notice dialog: {error}");
            }
            self.startup_notice_dialog.invoke_grab_focus();
        }
        Ok(())
    }

    pub(super) fn hide_startup_notice(&mut self) {
        if self.startup_notice_presentation_pending {
            self.window_host.cancel_queued_presentation();
            self.startup_notice_presentation_pending = false;
        }
        if self.startup_notice_visible {
            let _ = self.startup_notice_dialog.hide();
            self.startup_notice_visible = false;
        }
    }

    pub(super) fn confirm_startup_notice(&mut self) {
        self.hide_startup_notice();
        if let Err(error) = self.show_console() {
            eprintln!("Failed to open console after startup notice: {error}");
            let shown = fatal_alert::report_ui_display_failure(
                "SnapFlow could not show the console",
                &error,
            );
            if self.tray.is_none() {
                self.exit_code = if shown {
                    fatal_alert::EXIT_CODE_REPORTED
                } else {
                    1
                };
                let _ = slint::quit_event_loop();
            }
        }
    }

    pub(super) fn quit_from_startup_notice(&mut self) {
        self.hide_startup_notice();
        self.quit_app();
    }

    pub(super) fn dismiss_startup_banner(&mut self) {
        self.startup_banner_dismissed = true;
        self.sync_console();
    }

    pub(super) fn clear_startup_warnings_of_kind(&mut self, kind: StartupWarningKind) {
        let before = self.startup_warnings.len();
        self.startup_warnings.retain(|warning| warning.kind != kind);
        if self.startup_warnings.len() != before {
            self.sync_console();
        }
    }
}
