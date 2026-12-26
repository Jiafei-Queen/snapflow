//! 权限说明卡的视图模型与焦点循环。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionStage {
    Explain,
    Pending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionAction {
    Request,
    OpenSettings,
    Recheck,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionView {
    pub title: String,
    pub body: String,
    pub note: String,
    pub has_note: bool,
    pub primary_label: String,
    pub secondary_label: String,
    pub has_secondary: bool,
    pub cancel_label: String,
    pub actions: [Option<PermissionAction>; 3],
    pub focused_action: PermissionAction,
    pub focused_index: i32,
}

pub const DEFAULT_EXPLAIN_NOTE: &str = "";
pub const PENDING_NOTE: &str =
    "如果刚才没有看到系统提示，请打开系统设置手动允许；授权后可能需要重新打开应用。";
pub const SETTINGS_OPENED_NOTE: &str =
    "已打开系统设置。允许 SnapFlow 后回到这里点击「重新检查」，必要时重新打开应用。";
pub const RECHECK_FAILED_NOTE: &str =
    "权限仍未生效。请确认已允许 SnapFlow，必要时重新打开应用后再试。";
pub const RESTART_REQUIRED_NOTE: &str =
    "屏幕录制权限尚未生效。请在系统设置中允许 SnapFlow，然后重新打开应用。";

pub fn view(
    stage: PermissionStage,
    focused: Option<PermissionAction>,
    note: Option<&str>,
) -> PermissionView {
    let (title, body, primary_label, secondary_label, cancel_label, actions, default_focus) =
        match stage {
            PermissionStage::Explain => (
                "允许 SnapFlow 截取屏幕",
                "框选文字前需要先截取当前屏幕。只有在你触发截图后，SnapFlow 才会采集光标所在显示器的一帧，并在本机完成文字识别；截图内容不会上传。",
                "继续",
                "",
                "取消",
                [
                    Some(PermissionAction::Request),
                    None,
                    Some(PermissionAction::Cancel),
                ],
                PermissionAction::Request,
            ),
            PermissionStage::Pending => (
                "等待屏幕录制权限",
                "macOS 需要你明确允许 SnapFlow 录制屏幕。请到 系统设置 → 隐私与安全性 → 屏幕录制 中允许 SnapFlow；授权后可能需要重新打开应用。",
                "打开系统设置",
                "重新检查",
                "取消",
                [
                    Some(PermissionAction::OpenSettings),
                    Some(PermissionAction::Recheck),
                    Some(PermissionAction::Cancel),
                ],
                PermissionAction::OpenSettings,
            ),
        };

    let focused_action = if actions.contains(&Some(focused.unwrap_or(default_focus))) {
        focused.unwrap_or(default_focus)
    } else {
        default_focus
    };
    let focused_index = actions
        .iter()
        .position(|action| *action == Some(focused_action))
        .unwrap_or(0) as i32;
    let note = note.unwrap_or(DEFAULT_EXPLAIN_NOTE);

    PermissionView {
        title: title.to_string(),
        body: body.to_string(),
        note: note.to_string(),
        has_note: !note.is_empty(),
        primary_label: primary_label.to_string(),
        secondary_label: secondary_label.to_string(),
        has_secondary: !secondary_label.is_empty(),
        cancel_label: cancel_label.to_string(),
        actions,
        focused_action,
        focused_index,
    }
}

pub fn navigate(
    actions: &[Option<PermissionAction>; 3],
    current: PermissionAction,
    delta: i32,
) -> PermissionAction {
    // 槽位按主按钮、次按钮、取消排列，界面从左到右正好相反。
    let visible: Vec<PermissionAction> = actions.iter().rev().flatten().copied().collect();
    let Some(position) = visible.iter().position(|action| *action == current) else {
        return visible.last().copied().unwrap_or(PermissionAction::Cancel);
    };
    let len = visible.len() as i32;
    let next = (position as i32 + delta).rem_euclid(len.max(1)) as usize;
    visible[next]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explain_stage_exposes_request_and_cancel() {
        let view = view(PermissionStage::Explain, None, None);
        assert_eq!(view.primary_label, "继续");
        assert!(!view.has_secondary);
        assert!(!view.has_note);
        assert_eq!(
            view.actions,
            [
                Some(PermissionAction::Request),
                None,
                Some(PermissionAction::Cancel)
            ]
        );
        assert_eq!(view.focused_action, PermissionAction::Request);
        assert!(!view.has_secondary);
        assert_eq!(view.focused_index, 0);
    }

    #[test]
    fn pending_stage_exposes_three_actions_and_note() {
        let view = view(PermissionStage::Pending, None, Some(PENDING_NOTE));
        assert_eq!(view.title, "等待屏幕录制权限");
        assert_eq!(view.primary_label, "打开系统设置");
        assert_eq!(view.secondary_label, "重新检查");
        assert!(view.has_secondary);
        assert!(view.has_note);
        assert_eq!(view.focused_action, PermissionAction::OpenSettings);
        assert_eq!(view.focused_index, 0);
    }

    #[test]
    fn focus_cycles_left_to_right_over_visible_actions() {
        let explain = view(PermissionStage::Explain, None, None).actions;
        assert_eq!(
            navigate(&explain, PermissionAction::Request, 1),
            PermissionAction::Cancel
        );
        assert_eq!(
            navigate(&explain, PermissionAction::Request, -1),
            PermissionAction::Cancel
        );
        assert_eq!(
            navigate(&explain, PermissionAction::Cancel, 1),
            PermissionAction::Request
        );
        assert_eq!(
            navigate(&explain, PermissionAction::Cancel, -1),
            PermissionAction::Request
        );

        let pending = view(PermissionStage::Pending, None, None).actions;
        assert_eq!(
            navigate(&pending, PermissionAction::OpenSettings, 1),
            PermissionAction::Cancel
        );
        assert_eq!(
            navigate(&pending, PermissionAction::OpenSettings, -1),
            PermissionAction::Recheck
        );
        assert_eq!(
            navigate(&pending, PermissionAction::Cancel, 1),
            PermissionAction::Recheck
        );
        assert_eq!(
            navigate(&pending, PermissionAction::Cancel, -1),
            PermissionAction::OpenSettings
        );
        assert_eq!(
            navigate(&pending, PermissionAction::Recheck, 1),
            PermissionAction::OpenSettings
        );
        assert_eq!(
            navigate(&pending, PermissionAction::Recheck, -1),
            PermissionAction::Cancel
        );
    }

    #[test]
    fn invalid_focus_falls_back_to_primary() {
        let view = view(
            PermissionStage::Explain,
            Some(PermissionAction::OpenSettings),
            None,
        );
        assert_eq!(view.focused_action, PermissionAction::Request);
        assert_eq!(view.focused_index, 0);
    }
}
