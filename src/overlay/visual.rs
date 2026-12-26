//! 把框选状态投影成 Slint 视图所需的逻辑几何与文案。

use crate::hotkey::HotkeyAction;
use crate::platform::geometry::pixel_rect_to_logical;

use super::state::{OverlayPhase, OverlayState};

pub const HINT_IDLE: &str = "拖动选择区域 · Esc 取消";
pub const HINT_SELECTED: &str = "方向键微调 1px · Shift 10px · Enter 复制文字 · Esc 取消";
pub const HINT_IDLE_TRANSLATE: &str = "拖动选择区域 · 翻译模式 · Esc 取消";
pub const HINT_SELECTED_TRANSLATE: &str = "方向键微调 1px · Shift 10px · Enter 翻译 · Esc 取消";

const VIEWPORT_MARGIN: f32 = 8.0;
const READOUT_HEIGHT: f32 = 22.0;
const READOUT_GAP: f32 = 8.0;
const READOUT_PADDING: f32 = 8.0;
const READOUT_CHAR_WIDTH: f32 = 8.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VisualRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl VisualRect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn zero() -> Self {
        Self::new(0.0, 0.0, 0.0, 0.0)
    }

    fn right(&self) -> f32 {
        self.x + self.width
    }

    fn bottom(&self) -> f32 {
        self.y + self.height
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReadoutVisual {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OverlayVisual {
    pub phase: OverlayPhase,
    pub has_selection: bool,
    pub mask_top: VisualRect,
    pub mask_bottom: VisualRect,
    pub mask_left: VisualRect,
    pub mask_right: VisualRect,
    pub border_inner: VisualRect,
    pub border_outer: VisualRect,
    pub readout: Option<ReadoutVisual>,
    pub hint: String,
}

impl OverlayVisual {
    fn idle(viewport: (f32, f32), phase: OverlayPhase, hint: &str) -> Self {
        let (width, height) = viewport;
        Self {
            phase,
            has_selection: false,
            mask_top: VisualRect::new(0.0, 0.0, width, height),
            mask_bottom: VisualRect::zero(),
            mask_left: VisualRect::zero(),
            mask_right: VisualRect::zero(),
            border_inner: VisualRect::zero(),
            border_outer: VisualRect::zero(),
            readout: None,
            hint: hint.to_string(),
        }
    }
}

pub fn readout_text(width: u32, height: u32) -> String {
    format!("{width} × {height} px")
}

pub fn readout_width(text: &str) -> f32 {
    READOUT_PADDING * 2.0 + text.chars().count() as f32 * READOUT_CHAR_WIDTH
}

pub fn project(
    state: &OverlayState,
    frame_size: (u32, u32),
    window_size: (f64, f64),
) -> OverlayVisual {
    project_with_action(state, frame_size, window_size, HotkeyAction::OcrToClipboard)
}

pub fn project_with_action(
    state: &OverlayState,
    frame_size: (u32, u32),
    window_size: (f64, f64),
    action: HotkeyAction,
) -> OverlayVisual {
    let width = window_size.0.max(0.0) as f32;
    let height = window_size.1.max(0.0) as f32;
    let viewport = (width, height);

    let Some(pixel_rect) = state.selection() else {
        let hint = match state.phase() {
            OverlayPhase::Idle => idle_hint(action),
            OverlayPhase::Dragging | OverlayPhase::Selected => "",
        };
        return OverlayVisual::idle(viewport, state.phase(), hint);
    };

    let logical = pixel_rect_to_logical(pixel_rect, window_size, frame_size);
    let selection = VisualRect::new(
        logical.x.max(0.0) as f32,
        logical.y.max(0.0) as f32,
        logical.width.max(0.0) as f32,
        logical.height.max(0.0) as f32,
    );

    let mask_top = VisualRect::new(0.0, 0.0, width, selection.y);
    let mask_bottom = VisualRect::new(
        0.0,
        selection.bottom(),
        width,
        (height - selection.bottom()).max(0.0),
    );
    let mask_left = VisualRect::new(0.0, selection.y, selection.x, selection.height);
    let mask_right = VisualRect::new(
        selection.right(),
        selection.y,
        (width - selection.right()).max(0.0),
        selection.height,
    );

    let border_inner = expand(selection, 1.0);
    let border_outer = expand(selection, 2.0);

    let text = readout_text(pixel_rect.width, pixel_rect.height);
    let chip_width = readout_width(&text);
    let (x, y) = place_readout(selection, chip_width, viewport);
    let readout = Some(ReadoutVisual {
        x,
        y,
        width: chip_width,
        text,
    });

    let hint = match state.phase() {
        OverlayPhase::Dragging => "",
        OverlayPhase::Selected => selected_hint(action),
        OverlayPhase::Idle => idle_hint(action),
    };

    OverlayVisual {
        phase: state.phase(),
        has_selection: true,
        mask_top,
        mask_bottom,
        mask_left,
        mask_right,
        border_inner,
        border_outer,
        readout,
        hint: hint.to_string(),
    }
}

fn idle_hint(action: HotkeyAction) -> &'static str {
    match action {
        HotkeyAction::OcrToClipboard => HINT_IDLE,
        HotkeyAction::OcrToTranslate => HINT_IDLE_TRANSLATE,
    }
}

fn selected_hint(action: HotkeyAction) -> &'static str {
    match action {
        HotkeyAction::OcrToClipboard => HINT_SELECTED,
        HotkeyAction::OcrToTranslate => HINT_SELECTED_TRANSLATE,
    }
}

fn expand(rect: VisualRect, by: f32) -> VisualRect {
    VisualRect::new(
        rect.x - by,
        rect.y - by,
        rect.width + by * 2.0,
        rect.height + by * 2.0,
    )
}

fn place_readout(selection: VisualRect, chip_width: f32, viewport: (f32, f32)) -> (f32, f32) {
    let (viewport_width, viewport_height) = viewport;

    let mut x = selection.x;
    if x + chip_width > viewport_width - VIEWPORT_MARGIN {
        x = selection.right() - chip_width;
    }
    let min_x = VIEWPORT_MARGIN.min(viewport_width);
    let max_x = (viewport_width - VIEWPORT_MARGIN - chip_width).max(min_x);
    let x = x.clamp(min_x, max_x);

    let above = selection.y - READOUT_GAP - READOUT_HEIGHT;
    let below = selection.bottom() + READOUT_GAP;
    let max_y = (viewport_height - VIEWPORT_MARGIN - READOUT_HEIGHT).max(VIEWPORT_MARGIN);
    let y = if above >= VIEWPORT_MARGIN {
        above
    } else if below + READOUT_HEIGHT <= viewport_height - VIEWPORT_MARGIN {
        below
    } else {
        VIEWPORT_MARGIN
    };
    let y = y.clamp(VIEWPORT_MARGIN, max_y);

    (x, y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::state::{OverlayInput, OverlayKey};
    use crate::platform::geometry::PixelPoint;

    const FRAME: (u32, u32) = (2000, 1200);
    const WINDOW: (f64, f64) = (1000.0, 600.0);

    fn state_after_drag(from: (u32, u32), to: (u32, u32)) -> OverlayState {
        let mut state = OverlayState::new(FRAME.0, FRAME.1);
        state.handle(OverlayInput::PointerDown(PixelPoint::new(from.0, from.1)));
        state.handle(OverlayInput::PointerMove(PixelPoint::new(to.0, to.1)));
        state.handle(OverlayInput::PointerUp(PixelPoint::new(to.0, to.1)));
        state
    }

    fn assert_rect(actual: VisualRect, expected: (f32, f32, f32, f32)) {
        let (x, y, width, height) = expected;
        assert!(
            (actual.x - x).abs() < 1e-3
                && (actual.y - y).abs() < 1e-3
                && (actual.width - width).abs() < 1e-3
                && (actual.height - height).abs() < 1e-3,
            "实际 {actual:?}，期望 ({x}, {y}, {width}, {height})"
        );
    }

    #[test]
    fn idle_covers_whole_viewport_with_mask() {
        let state = OverlayState::new(FRAME.0, FRAME.1);
        let visual = project(&state, FRAME, WINDOW);
        assert!(!visual.has_selection);
        assert_eq!(visual.phase, OverlayPhase::Idle);
        assert_eq!(visual.hint, HINT_IDLE);
        assert!(visual.readout.is_none());
        assert_rect(visual.mask_top, (0.0, 0.0, 1000.0, 600.0));
        assert_rect(visual.mask_bottom, (0.0, 0.0, 0.0, 0.0));
        assert_rect(visual.mask_left, (0.0, 0.0, 0.0, 0.0));
        assert_rect(visual.mask_right, (0.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn dragging_selection_partitions_masks_and_has_no_hint() {
        let mut state = OverlayState::new(FRAME.0, FRAME.1);
        state.handle(OverlayInput::PointerDown(PixelPoint::new(200, 100)));
        state.handle(OverlayInput::PointerMove(PixelPoint::new(599, 299)));
        let visual = project(&state, FRAME, WINDOW);

        assert_eq!(visual.phase, OverlayPhase::Dragging);
        assert!(visual.has_selection);
        assert_eq!(visual.hint, "");
        // 物理 (200,100)-(599,299) → 逻辑 (100,50) 起，宽 200、高 100 区域
        assert_rect(visual.border_inner, (99.0, 49.0, 202.0, 102.0));
        assert_rect(visual.border_outer, (98.0, 48.0, 204.0, 104.0));
        assert_rect(visual.mask_top, (0.0, 0.0, 1000.0, 50.0));
        assert_rect(visual.mask_bottom, (0.0, 150.0, 1000.0, 450.0));
        assert_rect(visual.mask_left, (0.0, 50.0, 100.0, 100.0));
        assert_rect(visual.mask_right, (300.0, 50.0, 700.0, 100.0));

        let readout = visual.readout.unwrap();
        assert_eq!(readout.text, "400 × 200 px");
        assert_eq!(readout.x, 100.0);
        assert_eq!(readout.y, 20.0);
        assert_eq!(readout.width, readout_width("400 × 200 px"));
    }

    #[test]
    fn selected_hint_mentions_keys() {
        let state = state_after_drag((10, 10), (20, 20));
        let visual = project(&state, FRAME, WINDOW);
        assert_eq!(visual.phase, OverlayPhase::Selected);
        assert_eq!(visual.hint, HINT_SELECTED);
    }

    #[test]
    fn readout_flips_below_when_selection_touches_top() {
        let state = state_after_drag((10, 0), (110, 40));
        let visual = project(&state, FRAME, WINDOW);
        let readout = visual.readout.unwrap();
        assert_eq!(readout.y, 20.5 + READOUT_GAP);
        assert_eq!(readout.x, VIEWPORT_MARGIN);
    }

    #[test]
    fn readout_right_aligns_when_selection_touches_right_edge() {
        let state = state_after_drag((1900, 1100), (1999, 1199));
        let visual = project(&state, FRAME, WINDOW);
        let readout = visual.readout.unwrap();
        assert_eq!(readout.text, "100 × 100 px");
        // 右对齐到选区右边缘 1000，再钳制到 1000-8-width
        let expected_x = 1000.0 - VIEWPORT_MARGIN - readout.width;
        assert!((readout.x - expected_x).abs() < 1e-3);
        assert!(readout.y >= VIEWPORT_MARGIN);
        assert!(readout.y + READOUT_HEIGHT <= 600.0 - VIEWPORT_MARGIN);
    }

    #[test]
    fn readout_stays_within_viewport_for_full_frame_selection() {
        let state = state_after_drag((0, 0), (1999, 1199));
        let visual = project(&state, FRAME, WINDOW);
        let readout = visual.readout.unwrap();
        assert_eq!(readout.text, "2000 × 1200 px");
        assert_eq!(readout.x, VIEWPORT_MARGIN);
        assert_eq!(readout.y, VIEWPORT_MARGIN);
        assert!(readout.x + readout.width <= 1000.0 - VIEWPORT_MARGIN);
        assert!(visual.border_outer.x < 0.0);
    }

    #[test]
    fn single_pixel_selection_projects_to_half_logical_pixel_at_two_x() {
        let state = state_after_drag((3, 5), (3, 5));
        let visual = project(&state, FRAME, WINDOW);
        assert_rect(visual.border_inner, (0.5, 1.5, 2.5, 2.5));
        assert_eq!(visual.readout.unwrap().text, "1 × 1 px");
    }

    #[test]
    fn arrow_nudge_updates_projection() {
        let mut state = state_after_drag((200, 200), (299, 299));
        state.handle(OverlayInput::Key {
            key: OverlayKey::Right,
            shift: false,
        });
        state.handle(OverlayInput::Key {
            key: OverlayKey::Down,
            shift: true,
        });
        let visual = project(&state, FRAME, WINDOW);
        assert_rect(visual.border_inner, (99.5, 104.0, 52.0, 52.0));
    }
}

#[cfg(test)]
mod translate_hint_tests {
    use super::*;
    use crate::overlay::state::OverlayInput;
    use crate::platform::geometry::PixelPoint;

    const FRAME: (u32, u32) = (2000, 1200);
    const WINDOW: (f64, f64) = (1000.0, 600.0);

    #[test]
    fn translate_mode_shows_mode_specific_hints() {
        let mut state = OverlayState::new(FRAME.0, FRAME.1);
        let idle = project_with_action(&state, FRAME, WINDOW, HotkeyAction::OcrToTranslate);
        assert_eq!(idle.hint, HINT_IDLE_TRANSLATE);

        state.handle(OverlayInput::PointerDown(PixelPoint::new(100, 100)));
        let dragging = project_with_action(&state, FRAME, WINDOW, HotkeyAction::OcrToTranslate);
        assert_eq!(dragging.hint, "");

        state.handle(OverlayInput::PointerMove(PixelPoint::new(300, 260)));
        state.handle(OverlayInput::PointerUp(PixelPoint::new(300, 260)));
        let selected = project_with_action(&state, FRAME, WINDOW, HotkeyAction::OcrToTranslate);
        assert_eq!(selected.hint, HINT_SELECTED_TRANSLATE);
    }
}
