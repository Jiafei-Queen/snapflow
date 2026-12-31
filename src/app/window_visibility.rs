//! 自身窗口排除协调状态机（用于 `CaptureCapabilities::excludes_own_windows == false` 的 Linux 后端）。
//!
//! 规则：
//! - 提交采集前记录可见普通窗口快照并仅做临时隐藏，不改变业务状态；
//! - 拿到采集帧后不立刻恢复，避免遮挡覆盖层或抢走焦点；
//! - 在覆盖层结束、取消、采集失败或确认不再显示时，按代次与当前业务状态延迟恢复；
//! - 新采集覆盖旧代次时合并原可见性快照，确保多次触发不丢失最初可见的窗口。

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RestorePlan {
    pub restore_console: bool,
    pub restore_translate: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Snapshot {
    generation: u64,
    console_was_visible: bool,
    translate_was_visible: bool,
}

#[derive(Clone, Debug, Default)]
pub struct HiddenWindowTracker {
    active: Option<Snapshot>,
}

impl HiddenWindowTracker {
    /// 开始新一轮采集前记录可见普通窗口；若已有未收尾的隐藏快照，合并保留最初可见标记。
    /// 返回是否至少隐藏了一个窗口（调用方据此决定是否需要执行隐藏同步屏障）。
    pub fn begin_capture(
        &mut self,
        generation: u64,
        console_visible: bool,
        translate_visible: bool,
    ) -> bool {
        let prev = self.active.take();
        let console_was_visible =
            console_visible || prev.is_some_and(|snapshot| snapshot.console_was_visible);
        let translate_was_visible =
            translate_visible || prev.is_some_and(|snapshot| snapshot.translate_was_visible);

        if console_was_visible || translate_was_visible {
            self.active = Some(Snapshot {
                generation,
                console_was_visible,
                translate_was_visible,
            });
        }
        console_visible || translate_visible
    }

    /// 显式打开或关闭控制台时更新待恢复标记，避免覆盖用户显式操作。
    pub fn clear_console(&mut self) {
        if let Some(snapshot) = self.active.as_mut() {
            snapshot.console_was_visible = false;
            if !snapshot.console_was_visible && !snapshot.translate_was_visible {
                self.active = None;
            }
        }
    }

    /// 显式关闭翻译窗口或开启新翻译会话时清除旧翻译窗口恢复标记。
    pub fn clear_translate(&mut self) {
        if let Some(snapshot) = self.active.as_mut() {
            snapshot.translate_was_visible = false;
            if !snapshot.console_was_visible && !snapshot.translate_was_visible {
                self.active = None;
            }
        }
    }

    /// 按代次收尾并计算应恢复的窗口集合。
    ///
    /// - `allow_translate`: 若即将弹出新翻译窗口覆盖旧会话，传 `false` 避免恢复旧翻译窗；
    /// - `translate_session_alive`: 仅当翻译业务状态仍存活时才允许恢复翻译窗。
    pub fn finish_generation(
        &mut self,
        generation: u64,
        allow_translate: bool,
        console_currently_visible: bool,
        translate_currently_visible: bool,
        translate_session_alive: bool,
    ) -> RestorePlan {
        let Some(snapshot) = self.active else {
            return RestorePlan::default();
        };
        if snapshot.generation != generation {
            return RestorePlan::default();
        }
        self.active = None;
        RestorePlan {
            restore_console: snapshot.console_was_visible && !console_currently_visible,
            restore_translate: allow_translate
                && snapshot.translate_was_visible
                && translate_session_alive
                && !translate_currently_visible,
        }
    }

    #[cfg(test)]
    pub fn has_pending(&self) -> bool {
        self.active.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_previously_visible_windows_on_cancel_or_failure() {
        let mut tracker = HiddenWindowTracker::default();
        assert!(tracker.begin_capture(1, true, true));
        assert!(tracker.has_pending());

        // 过期代次不得提前恢复。
        assert_eq!(
            tracker.finish_generation(99, true, false, false, true),
            RestorePlan::default()
        );
        assert!(tracker.has_pending());

        assert_eq!(
            tracker.finish_generation(1, true, false, false, true),
            RestorePlan {
                restore_console: true,
                restore_translate: true,
            }
        );
        assert!(!tracker.has_pending());
    }

    #[test]
    fn skips_restoring_translate_when_new_translation_replaces_it_or_session_gone() {
        let mut tracker = HiddenWindowTracker::default();
        assert!(tracker.begin_capture(2, true, true));
        assert_eq!(
            tracker.finish_generation(2, false, false, false, true),
            RestorePlan {
                restore_console: true,
                restore_translate: false,
            }
        );

        assert!(tracker.begin_capture(3, false, true));
        assert_eq!(
            tracker.finish_generation(3, true, false, false, false),
            RestorePlan::default()
        );
    }

    #[test]
    fn merges_visibility_across_superseded_capture_generations() {
        let mut tracker = HiddenWindowTracker::default();
        // 第 1 次触发隐藏了控制台和翻译窗；尚未恢复时第 2 次触发（此时两者已隐藏）。
        assert!(tracker.begin_capture(1, true, true));
        assert!(!tracker.begin_capture(2, false, false));

        // 旧代次 1 收尾忽略。
        assert_eq!(
            tracker.finish_generation(1, true, false, false, true),
            RestorePlan::default()
        );
        // 新代次 2 结束时仍能完整恢复最初可见的窗口。
        assert_eq!(
            tracker.finish_generation(2, true, false, false, true),
            RestorePlan {
                restore_console: true,
                restore_translate: true,
            }
        );
    }

    #[test]
    fn explicit_user_close_prevents_resurrecting_window() {
        let mut tracker = HiddenWindowTracker::default();
        assert!(tracker.begin_capture(5, true, true));
        tracker.clear_translate();
        assert_eq!(
            tracker.finish_generation(5, true, false, false, true),
            RestorePlan {
                restore_console: true,
                restore_translate: false,
            }
        );
    }
}
