//! 屏幕录制权限引导弹窗的状态与操作处理。

use slint::ComponentHandle;

use crate::capture::LogicalRect;
use crate::platform::contract::{
    PresentationKind, SetupRequirement, WindowGeometry, WindowRole,
};

use super::events::AppEvent;
use super::permission::{
    self, PENDING_NOTE, PermissionAction, PermissionStage, PermissionView, RECHECK_FAILED_NOTE,
    SETTINGS_OPENED_NOTE,
};
use super::{App, DIALOG_HEIGHT, DIALOG_WIDTH, dialog_position};

pub(super) struct PermissionUi {
    pub(super) stage: PermissionStage,
    pub(super) focus: PermissionAction,
    pub(super) note: Option<String>,
    pub(super) view: PermissionView,
}

impl App {
    pub(super) fn show_permission(&mut self, stage: PermissionStage, note: Option<&str>) {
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

    pub(super) fn apply_permission_ui(&self, view: &PermissionView) {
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

    pub(super) fn refresh_permission(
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

    pub(super) fn permission_navigate(&mut self, delta: i32) {
        let Some(permission) = self.permission.as_ref() else {
            return;
        };
        let next = permission::navigate(&permission.view.actions, permission.focus, delta);
        let stage = permission.stage;
        let note = permission.note.clone();
        self.refresh_permission(stage, next, note);
    }

    pub(super) fn permission_activate(&mut self) {
        let Some(permission) = self.permission.as_ref() else {
            return;
        };
        let action = permission.focus;
        self.execute_permission_action(action);
    }

    pub(super) fn permission_click_index(&mut self, index: usize) {
        let Some(action) = self
            .permission
            .as_ref()
            .and_then(|permission| permission.view.actions.get(index).copied().flatten())
        else {
            return;
        };
        self.execute_permission_action(action);
    }

    pub(super) fn execute_permission_action(&mut self, action: PermissionAction) {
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

    pub(super) fn close_permission(&mut self) {
        let _ = self.permission_dialog.hide();
        self.permission_visible = false;
        self.permission = None;
    }

}
