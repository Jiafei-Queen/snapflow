//! 共享 Wayland 协议客户端辅助。
//!
//! 当前提供 `wl_output` + `xdg-output` 输出枚举；后续的 wlroots（sway/Hyprland）
//! 采集阶段复用同一套输出命名与几何模型。

pub mod outputs;

pub use outputs::{
    OutputTransform, WaylandOutput, WaylandOutputError, display_id_from_name, enumerate_outputs,
};
