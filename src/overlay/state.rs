//! 框选覆盖层的纯 Rust 状态机。
//!
//! 所有几何量都是显示器本地物理像素；坐标换算在进入状态机前完成。

use crate::capture::PixelRect;
use crate::platform::geometry::PixelPoint;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayPhase {
    Idle,
    Dragging,
    Selected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayKey {
    Left,
    Right,
    Up,
    Down,
    Enter,
    Escape,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayInput {
    PointerDown(PixelPoint),
    PointerMove(PixelPoint),
    PointerUp(PixelPoint),
    PointerCancel,
    Key { key: OverlayKey, shift: bool },
    FocusLost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayOutcome {
    None,
    Selection(PixelRect),
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Dragging {
        anchor: PixelPoint,
        current: PixelPoint,
    },
    Selected(PixelRect),
}

#[derive(Clone, Debug)]
pub struct OverlayState {
    frame_width: u32,
    frame_height: u32,
    phase: Phase,
}

impl OverlayState {
    pub fn new(frame_width: u32, frame_height: u32) -> Self {
        Self {
            frame_width: frame_width.max(1),
            frame_height: frame_height.max(1),
            phase: Phase::Idle,
        }
    }

    pub fn phase(&self) -> OverlayPhase {
        match self.phase {
            Phase::Idle => OverlayPhase::Idle,
            Phase::Dragging { .. } => OverlayPhase::Dragging,
            Phase::Selected(_) => OverlayPhase::Selected,
        }
    }

    /// 当前可选区域；拖拽中返回实时预览，尚未框选时为 `None`。
    pub fn selection(&self) -> Option<PixelRect> {
        match self.phase {
            Phase::Idle => None,
            Phase::Dragging { anchor, current } => Some(rect_between(anchor, current)),
            Phase::Selected(rect) => Some(rect),
        }
    }

    pub fn handle(&mut self, input: OverlayInput) -> OverlayOutcome {
        match input {
            OverlayInput::PointerDown(point) => {
                let point = self.clamp(point);
                self.phase = Phase::Dragging {
                    anchor: point,
                    current: point,
                };
                OverlayOutcome::None
            }
            OverlayInput::PointerMove(point) => {
                if let Phase::Dragging { anchor, .. } = self.phase {
                    self.phase = Phase::Dragging {
                        anchor,
                        current: self.clamp(point),
                    };
                }
                OverlayOutcome::None
            }
            OverlayInput::PointerUp(point) => {
                if let Phase::Dragging { anchor, .. } = self.phase {
                    let current = self.clamp(point);
                    self.phase = Phase::Selected(rect_between(anchor, current));
                }
                OverlayOutcome::None
            }
            OverlayInput::PointerCancel => {
                if let Phase::Dragging { anchor, current } = self.phase {
                    self.phase = Phase::Selected(rect_between(anchor, current));
                }
                OverlayOutcome::None
            }
            OverlayInput::Key { key, shift } => self.handle_key(key, shift),
            OverlayInput::FocusLost => self.cancel(),
        }
    }

    fn handle_key(&mut self, key: OverlayKey, shift: bool) -> OverlayOutcome {
        match key {
            OverlayKey::Escape => self.cancel(),
            OverlayKey::Enter => match self.phase {
                Phase::Selected(rect) => OverlayOutcome::Selection(rect),
                _ => OverlayOutcome::None,
            },
            OverlayKey::Left => self.nudge_selected(-1, 0, shift),
            OverlayKey::Right => self.nudge_selected(1, 0, shift),
            OverlayKey::Up => self.nudge_selected(0, -1, shift),
            OverlayKey::Down => self.nudge_selected(0, 1, shift),
            OverlayKey::Other => OverlayOutcome::None,
        }
    }

    fn cancel(&mut self) -> OverlayOutcome {
        self.phase = Phase::Idle;
        OverlayOutcome::Cancelled
    }

    fn nudge_selected(&mut self, dx: i64, dy: i64, shift: bool) -> OverlayOutcome {
        let Phase::Selected(rect) = self.phase else {
            return OverlayOutcome::None;
        };
        let step = if shift { 10 } else { 1 };
        let max_x = i64::from(self.frame_width - rect.width);
        let max_y = i64::from(self.frame_height - rect.height);
        let x = (i64::from(rect.x) + dx * step).clamp(0, max_x) as u32;
        let y = (i64::from(rect.y) + dy * step).clamp(0, max_y) as u32;
        self.phase = Phase::Selected(PixelRect::new(x, y, rect.width, rect.height));
        OverlayOutcome::None
    }

    fn clamp(&self, point: PixelPoint) -> PixelPoint {
        PixelPoint::new(
            point.x.min(self.frame_width - 1),
            point.y.min(self.frame_height - 1),
        )
    }
}

fn rect_between(a: PixelPoint, b: PixelPoint) -> PixelRect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    let right = a.x.max(b.x);
    let bottom = a.y.max(b.y);
    PixelRect::new(x, y, right - x + 1, bottom - y + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: (u32, u32) = (100, 80);

    fn state() -> OverlayState {
        OverlayState::new(FRAME.0, FRAME.1)
    }

    fn drag(state: &mut OverlayState, from: (u32, u32), to: (u32, u32)) {
        assert_eq!(
            state.handle(OverlayInput::PointerDown(PixelPoint::new(from.0, from.1))),
            OverlayOutcome::None
        );
        assert_eq!(
            state.handle(OverlayInput::PointerMove(PixelPoint::new(to.0, to.1))),
            OverlayOutcome::None
        );
        assert_eq!(
            state.handle(OverlayInput::PointerUp(PixelPoint::new(to.0, to.1))),
            OverlayOutcome::None
        );
    }

    #[test]
    fn drag_in_both_directions_is_inclusive() {
        let mut s = state();
        drag(&mut s, (10, 20), (30, 40));
        assert_eq!(s.phase(), OverlayPhase::Selected);
        assert_eq!(s.selection(), Some(PixelRect::new(10, 20, 21, 21)));

        drag(&mut s, (30, 40), (10, 20));
        assert_eq!(s.selection(), Some(PixelRect::new(10, 20, 21, 21)));
    }

    #[test]
    fn click_selects_one_pixel() {
        let mut s = state();
        drag(&mut s, (7, 9), (7, 9));
        assert_eq!(s.selection(), Some(PixelRect::new(7, 9, 1, 1)));
        s.handle(OverlayInput::PointerUp(PixelPoint::new(7, 9)));
        assert_eq!(s.selection(), Some(PixelRect::new(7, 9, 1, 1)));
    }

    #[test]
    fn drag_is_clamped_to_frame() {
        let mut s = state();
        s.handle(OverlayInput::PointerDown(PixelPoint::new(90, 70)));
        s.handle(OverlayInput::PointerMove(PixelPoint::new(500, 500)));
        assert_eq!(s.selection(), Some(PixelRect::new(90, 70, 10, 10)));
        s.handle(OverlayInput::PointerMove(PixelPoint::new(0, 0)));
        assert_eq!(s.selection(), Some(PixelRect::new(0, 0, 91, 71)));
        s.handle(OverlayInput::PointerUp(PixelPoint::new(999, 999)));
        assert_eq!(s.selection(), Some(PixelRect::new(90, 70, 10, 10)));
    }

    #[test]
    fn pointer_cancel_finishes_drag_and_is_ignored_when_idle() {
        let mut s = state();
        assert_eq!(s.handle(OverlayInput::PointerCancel), OverlayOutcome::None);
        assert_eq!(s.phase(), OverlayPhase::Idle);

        s.handle(OverlayInput::PointerDown(PixelPoint::new(5, 5)));
        s.handle(OverlayInput::PointerMove(PixelPoint::new(8, 9)));
        s.handle(OverlayInput::PointerCancel);
        assert_eq!(s.phase(), OverlayPhase::Selected);
        assert_eq!(s.selection(), Some(PixelRect::new(5, 5, 4, 5)));
    }

    #[test]
    fn moves_are_ignored_outside_drag_and_up_without_down_does_nothing() {
        let mut s = state();
        s.handle(OverlayInput::PointerMove(PixelPoint::new(5, 5)));
        s.handle(OverlayInput::PointerUp(PixelPoint::new(5, 5)));
        assert_eq!(s.phase(), OverlayPhase::Idle);

        drag(&mut s, (2, 2), (8, 8));
        s.handle(OverlayInput::PointerMove(PixelPoint::new(50, 50)));
        assert_eq!(s.selection(), Some(PixelRect::new(2, 2, 7, 7)));
        s.handle(OverlayInput::PointerUp(PixelPoint::new(50, 50)));
        assert_eq!(s.selection(), Some(PixelRect::new(2, 2, 7, 7)));
    }

    #[test]
    fn new_press_after_selection_starts_a_fresh_selection() {
        let mut s = state();
        drag(&mut s, (2, 2), (8, 8));
        s.handle(OverlayInput::PointerDown(PixelPoint::new(40, 40)));
        assert_eq!(s.phase(), OverlayPhase::Dragging);
        assert_eq!(s.selection(), Some(PixelRect::new(40, 40, 1, 1)));
        s.handle(OverlayInput::PointerUp(PixelPoint::new(45, 46)));
        assert_eq!(s.selection(), Some(PixelRect::new(40, 40, 6, 7)));
    }

    #[test]
    fn arrow_keys_nudge_selected_rect_in_one_and_ten_pixels() {
        let mut s = state();
        drag(&mut s, (10, 10), (19, 19));
        let key = |key| OverlayInput::Key { key, shift: false };
        let shift = |key| OverlayInput::Key { key, shift: true };

        s.handle(key(OverlayKey::Right));
        s.handle(key(OverlayKey::Down));
        assert_eq!(s.selection(), Some(PixelRect::new(11, 11, 10, 10)));

        s.handle(shift(OverlayKey::Left));
        s.handle(shift(OverlayKey::Up));
        assert_eq!(s.selection(), Some(PixelRect::new(1, 1, 10, 10)));
    }

    #[test]
    fn arrow_keys_clamp_at_all_edges() {
        let mut s = state();
        drag(&mut s, (85, 65), (94, 74));
        assert_eq!(s.selection(), Some(PixelRect::new(85, 65, 10, 10)));
        for _ in 0..20 {
            s.handle(OverlayInput::Key {
                key: OverlayKey::Right,
                shift: true,
            });
            s.handle(OverlayInput::Key {
                key: OverlayKey::Down,
                shift: true,
            });
        }
        assert_eq!(s.selection(), Some(PixelRect::new(90, 70, 10, 10)));
        for _ in 0..100 {
            s.handle(OverlayInput::Key {
                key: OverlayKey::Left,
                shift: false,
            });
            s.handle(OverlayInput::Key {
                key: OverlayKey::Up,
                shift: false,
            });
        }
        assert_eq!(s.selection(), Some(PixelRect::new(0, 0, 10, 10)));
    }

    #[test]
    fn full_frame_selection_does_not_move() {
        let mut s = state();
        drag(&mut s, (0, 0), (99, 79));
        assert_eq!(s.selection(), Some(PixelRect::new(0, 0, 100, 80)));
        s.handle(OverlayInput::Key {
            key: OverlayKey::Right,
            shift: true,
        });
        assert_eq!(s.selection(), Some(PixelRect::new(0, 0, 100, 80)));
    }

    #[test]
    fn arrows_are_ignored_before_selection_completes() {
        let mut s = state();
        s.handle(OverlayInput::Key {
            key: OverlayKey::Right,
            shift: false,
        });
        assert_eq!(s.phase(), OverlayPhase::Idle);
        s.handle(OverlayInput::PointerDown(PixelPoint::new(10, 10)));
        s.handle(OverlayInput::PointerMove(PixelPoint::new(20, 20)));
        s.handle(OverlayInput::Key {
            key: OverlayKey::Right,
            shift: false,
        });
        assert_eq!(s.selection(), Some(PixelRect::new(10, 10, 11, 11)));
    }

    #[test]
    fn enter_confirms_only_a_finished_selection() {
        let mut s = state();
        let enter = OverlayInput::Key {
            key: OverlayKey::Enter,
            shift: false,
        };
        assert_eq!(s.handle(enter), OverlayOutcome::None);

        s.handle(OverlayInput::PointerDown(PixelPoint::new(3, 4)));
        s.handle(OverlayInput::PointerMove(PixelPoint::new(9, 9)));
        assert_eq!(s.handle(enter), OverlayOutcome::None);
        s.handle(OverlayInput::PointerUp(PixelPoint::new(9, 9)));
        assert_eq!(
            s.handle(enter),
            OverlayOutcome::Selection(PixelRect::new(3, 4, 7, 6))
        );
    }

    #[test]
    fn escape_cancels_in_every_phase() {
        let escape = OverlayInput::Key {
            key: OverlayKey::Escape,
            shift: false,
        };
        let mut s = state();
        assert_eq!(s.handle(escape), OverlayOutcome::Cancelled);

        s.handle(OverlayInput::PointerDown(PixelPoint::new(1, 1)));
        s.handle(OverlayInput::PointerMove(PixelPoint::new(5, 5)));
        assert_eq!(s.handle(escape), OverlayOutcome::Cancelled);
        assert_eq!(s.phase(), OverlayPhase::Idle);

        drag(&mut s, (1, 1), (5, 5));
        assert_eq!(s.handle(escape), OverlayOutcome::Cancelled);
        assert_eq!(s.selection(), None);
    }

    #[test]
    fn focus_loss_cancels_in_every_phase() {
        let mut s = state();
        assert_eq!(s.handle(OverlayInput::FocusLost), OverlayOutcome::Cancelled);

        s.handle(OverlayInput::PointerDown(PixelPoint::new(1, 1)));
        assert_eq!(s.handle(OverlayInput::FocusLost), OverlayOutcome::Cancelled);

        drag(&mut s, (1, 1), (5, 5));
        assert_eq!(s.handle(OverlayInput::FocusLost), OverlayOutcome::Cancelled);
        assert_eq!(s.selection(), None);
    }
}
