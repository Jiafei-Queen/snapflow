//! 框选覆盖层：纯 Rust 状态机、视图投影与 Slint 适配。

pub mod state;
pub mod visual;

pub use state::{OverlayInput, OverlayKey, OverlayOutcome, OverlayPhase, OverlayState};
pub use visual::{
    HINT_IDLE, HINT_IDLE_TRANSLATE, HINT_SELECTED, HINT_SELECTED_TRANSLATE, OverlayVisual,
    ReadoutVisual, VisualRect, project, project_with_action, readout_text,
};
