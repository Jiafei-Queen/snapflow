//! 框选覆盖层：纯 Rust 状态机、视图投影与 Slint 适配。

pub mod state;
pub mod visual;

pub use state::{OverlayInput, OverlayKey, OverlayOutcome, OverlayPhase, OverlayState};
pub use visual::{
    HINT_IDLE, HINT_SELECTED, OverlayVisual, ReadoutVisual, VisualRect, project, readout_text,
};
