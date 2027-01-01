//! 通过 `wl_output` + `xdg-output` 枚举 Wayland 输出。
//!
//! 每次调用都建立新的 Wayland 客户端连接并重新枚举，不缓存热插拔前的输出列表。
//! 枚举阶段只提供逻辑几何、缩放提示和输出名称；`DisplayInfo.pixel_size` 保持
//! `None`，由实际采集帧回填，不能用逻辑尺寸乘缩放推算。

use std::fmt;

use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};

use crate::capture::{DisplayId, DisplayInfo, LogicalRect};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaylandOutputError {
    Unavailable(String),
    Unsupported(String),
    Failed(String),
}

impl fmt::Display for WaylandOutputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(message) => write!(f, "Wayland unavailable: {message}"),
            Self::Unsupported(message) => write!(f, "Wayland unsupported: {message}"),
            Self::Failed(message) => write!(f, "Wayland output enumeration failed: {message}"),
        }
    }
}

impl std::error::Error for WaylandOutputError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputTransform {
    Normal,
    Rotate90,
    Rotate180,
    Rotate270,
    Flipped,
    Flipped90,
    Flipped180,
    Flipped270,
    Unknown,
}

impl OutputTransform {
    fn from_wl(transform: wl_output::Transform) -> Self {
        match transform {
            wl_output::Transform::Normal => Self::Normal,
            wl_output::Transform::_90 => Self::Rotate90,
            wl_output::Transform::_180 => Self::Rotate180,
            wl_output::Transform::_270 => Self::Rotate270,
            wl_output::Transform::Flipped => Self::Flipped,
            wl_output::Transform::Flipped90 => Self::Flipped90,
            wl_output::Transform::Flipped180 => Self::Flipped180,
            wl_output::Transform::Flipped270 => Self::Flipped270,
            _ => Self::Unknown,
        }
    }

    fn swaps_axes(self) -> bool {
        matches!(
            self,
            Self::Rotate90 | Self::Rotate270 | Self::Flipped90 | Self::Flipped270
        )
    }
}

/// 一次枚举得到的输出描述。
#[derive(Clone, Debug, PartialEq)]
pub struct WaylandOutput {
    /// 输出名称原样保留（如 `DP-1`、`HDMI-A-1`），用作稳定 `DisplayId` 与 `ScreenShot2` 参数。
    pub name: String,
    pub description: Option<String>,
    pub logical_bounds: LogicalRect,
    pub scale: f32,
    pub mode: Option<(u32, u32)>,
    pub transform: OutputTransform,
}

impl WaylandOutput {
    pub fn display_id(&self) -> DisplayId {
        display_id_from_name(&self.name)
    }

    pub fn to_display_info(&self) -> DisplayInfo {
        DisplayInfo {
            id: self.display_id(),
            name: Some(self.name.clone()),
            logical_bounds: self.logical_bounds,
            pixel_size: None,
            scale: self.scale,
            primary: false,
        }
    }
}

/// FNV-1a 64 位散列，保证同一输出名称跨进程/重启得到相同的 `DisplayId`。
pub fn display_id_from_name(name: &str) -> DisplayId {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for byte in name.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    DisplayId(hash)
}

#[derive(Default)]
struct EnumerateState {
    globals: Vec<GlobalEntry>,
    outputs: Vec<OutputState>,
    manager_version: u32,
}

struct GlobalEntry {
    name: u32,
    interface: String,
    version: u32,
}

#[derive(Default)]
struct OutputState {
    // 持有协议对象直到枚举完成，避免提前销毁客户端代理。
    #[allow(dead_code)]
    proxy: Option<WlOutput>,
    #[allow(dead_code)]
    xdg_proxy: Option<ZxdgOutputV1>,
    wl_version: u32,
    wl_done: bool,
    xdg_done: bool,
    name_wl: Option<String>,
    name_xdg: Option<String>,
    description: Option<String>,
    current_mode: Option<(u32, u32)>,
    current_mode_flags: Option<wl_output::Mode>,
    wl_scale: i32,
    logical_position: Option<(i32, i32)>,
    logical_size: Option<(i32, i32)>,
    transform: OutputTransform,
}

impl Default for OutputTransform {
    fn default() -> Self {
        Self::Normal
    }
}

#[derive(Default)]
struct RawOutput {
    name: Option<String>,
    description: Option<String>,
    logical_position: Option<(i32, i32)>,
    logical_size: Option<(i32, i32)>,
    mode: Option<(u32, u32)>,
    wl_scale: i32,
    transform: OutputTransform,
}

fn raw_to_output(raw: RawOutput) -> Result<WaylandOutput, WaylandOutputError> {
    let name = raw
        .name
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| WaylandOutputError::Failed("output did not advertise a name".into()))?;
    let (x, y) = raw.logical_position.ok_or_else(|| {
        WaylandOutputError::Failed(format!("output {name} missing logical_position"))
    })?;
    let (width, height) = raw
        .logical_size
        .ok_or_else(|| WaylandOutputError::Failed(format!("output {name} missing logical_size")))?;
    if width <= 0 || height <= 0 {
        return Err(WaylandOutputError::Failed(format!(
            "output {name} has invalid logical size {width}x{height}"
        )));
    }

    let scale = match raw.mode {
        Some((mode_width, mode_height)) if mode_width > 0 && mode_height > 0 => {
            let oriented_width = if raw.transform.swaps_axes() {
                mode_height
            } else {
                mode_width
            };
            let ratio = oriented_width as f32 / width as f32;
            if ratio.is_finite() && ratio > 0.0 {
                ratio
            } else {
                f32::from(raw.wl_scale.max(1) as u16)
            }
        }
        _ => f32::from(raw.wl_scale.max(1) as u16),
    };

    Ok(WaylandOutput {
        name,
        description: raw.description,
        logical_bounds: LogicalRect::new(
            f64::from(x),
            f64::from(y),
            f64::from(width),
            f64::from(height),
        ),
        scale,
        mode: raw.mode,
        transform: raw.transform,
    })
}

impl EnumerateState {
    fn all_outputs_ready(&self) -> bool {
        !self.outputs.is_empty()
            && self.outputs.iter().all(|output| {
                if output.logical_position.is_none() || output.logical_size.is_none() {
                    return false;
                }
                let has_name = output.name_wl.is_some() || output.name_xdg.is_some();
                if !has_name {
                    return false;
                }
                if output.wl_version >= 2 {
                    output.wl_done
                } else {
                    // 没有 wl_output.done 的旧输出依赖 xdg_output v2 的 done；
                    // v3 xdg-output 本身不再发送 done，必须伴随 wl_output v4。
                    self.manager_version < 3 && output.xdg_done
                }
            })
    }

    fn into_outputs(self) -> Result<Vec<WaylandOutput>, WaylandOutputError> {
        let mut outputs = Vec::with_capacity(self.outputs.len());
        for output in self.outputs {
            let raw = RawOutput {
                name: output.name_wl.or(output.name_xdg),
                description: output.description,
                logical_position: output.logical_position,
                logical_size: output.logical_size,
                mode: output.current_mode,
                wl_scale: output.wl_scale,
                transform: output.transform,
            };
            outputs.push(raw_to_output(raw)?);
        }
        outputs.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(outputs)
    }
}

impl Dispatch<WlRegistry, ()> for EnumerateState {
    fn event(
        state: &mut Self,
        _proxy: &WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => {
                state.globals.push(GlobalEntry {
                    name,
                    interface,
                    version,
                });
            }
            wl_registry::Event::GlobalRemove { .. } => {}
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, usize> for EnumerateState {
    fn event(
        state: &mut Self,
        _proxy: &WlOutput,
        event: wl_output::Event,
        data: &usize,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.get_mut(*data) else {
            return;
        };
        match event {
            wl_output::Event::Geometry { transform, .. } => {
                if let Ok(transform) = transform.into_result() {
                    output.transform = OutputTransform::from_wl(transform);
                }
            }
            wl_output::Event::Mode {
                flags,
                width,
                height,
                refresh: _,
            } => {
                let Ok(flags) = flags.into_result() else {
                    return;
                };
                if width <= 0 || height <= 0 {
                    return;
                }
                let has_current = flags.contains(wl_output::Mode::Current);
                let was_current = output
                    .current_mode_flags
                    .is_some_and(|old| old.contains(wl_output::Mode::Current));
                if output.current_mode.is_none()
                    || has_current
                    || (!was_current && flags.contains(wl_output::Mode::Preferred))
                {
                    output.current_mode = Some((width as u32, height as u32));
                    output.current_mode_flags = Some(flags);
                }
            }
            wl_output::Event::Scale { factor } => {
                output.wl_scale = factor;
            }
            wl_output::Event::Name { name } => {
                output.name_wl = Some(name);
            }
            wl_output::Event::Description { description } => {
                output.description = Some(description);
            }
            wl_output::Event::Done => {
                output.wl_done = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, usize> for EnumerateState {
    fn event(
        state: &mut Self,
        _proxy: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        data: &usize,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.get_mut(*data) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                output.logical_position = Some((x, y));
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                output.logical_size = Some((width, height));
            }
            zxdg_output_v1::Event::Done => {
                output.xdg_done = true;
            }
            zxdg_output_v1::Event::Name { name } => {
                output.name_xdg = Some(name);
            }
            zxdg_output_v1::Event::Description { description } => {
                output.description = Some(description);
            }
            _ => {}
        }
    }
}

delegate_noop!(EnumerateState: ignore ZxdgOutputManagerV1);

/// 重新连接 Wayland 显示并枚举当前所有输出。
pub fn enumerate_outputs() -> Result<Vec<WaylandOutput>, WaylandOutputError> {
    let conn = Connection::connect_to_env().map_err(|error| match error {
        wayland_client::ConnectError::NoCompositor => WaylandOutputError::Unavailable(
            "WAYLAND_DISPLAY is not set or no Wayland compositor is reachable".into(),
        ),
        wayland_client::ConnectError::NoWaylandLib => {
            WaylandOutputError::Unavailable("libwayland-client is not available".into())
        }
        other => WaylandOutputError::Unavailable(format!(
            "cannot connect to Wayland compositor: {other}"
        )),
    })?;

    let mut queue = conn.new_event_queue::<EnumerateState>();
    let qh = queue.handle();
    let registry = conn.display().get_registry(&qh, ());
    let mut state = EnumerateState::default();
    queue.roundtrip(&mut state).map_err(|error| {
        WaylandOutputError::Failed(format!("initial registry roundtrip: {error}"))
    })?;

    let manager_entry = state
        .globals
        .iter()
        .find(|global| global.interface == ZxdgOutputManagerV1::interface().name)
        .ok_or_else(|| {
            WaylandOutputError::Unsupported(
                "compositor does not advertise zxdg_output_manager_v1; cannot map output names and logical geometry".into(),
            )
        })?;
    let manager_version = manager_entry.version.clamp(1, 3);
    state.manager_version = manager_version;
    let manager: ZxdgOutputManagerV1 = registry.bind(manager_entry.name, manager_version, &qh, ());

    let output_globals: Vec<(u32, u32)> = state
        .globals
        .iter()
        .filter(|global| global.interface == WlOutput::interface().name)
        .map(|global| (global.name, global.version))
        .collect();
    if output_globals.is_empty() {
        return Err(WaylandOutputError::Failed(
            "compositor advertised no wl_output globals".into(),
        ));
    }

    state.outputs.reserve(output_globals.len());
    for (global_name, advertised_version) in output_globals {
        let version = advertised_version.clamp(1, 4);
        let index = state.outputs.len();
        let output: WlOutput = registry.bind(global_name, version, &qh, index);
        let xdg = manager.get_xdg_output(&output, &qh, index);
        state.outputs.push(OutputState {
            proxy: Some(output),
            xdg_proxy: Some(xdg),
            wl_version: version,
            ..OutputState::default()
        });
    }

    let mut last_dispatch_error = None;
    for _ in 0..4 {
        match queue.roundtrip(&mut state) {
            Ok(_) => {}
            Err(error) => {
                last_dispatch_error = Some(error.to_string());
                break;
            }
        }
        if state.all_outputs_ready() {
            break;
        }
    }
    if let Some(error) = last_dispatch_error {
        return Err(WaylandOutputError::Failed(format!(
            "Wayland event dispatch failed: {error}"
        )));
    }
    if !state.all_outputs_ready() {
        return Err(WaylandOutputError::Failed(
            "timed out waiting for wl_output/xdg-output initial events".into(),
        ));
    }

    let outputs = std::mem::take(&mut state).into_outputs()?;
    drop(manager);
    Ok(outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(
        name: &str,
        logical: (i32, i32),
        size: (i32, i32),
        mode: Option<(u32, u32)>,
        scale: i32,
        transform: OutputTransform,
    ) -> RawOutput {
        RawOutput {
            name: Some(name.into()),
            description: None,
            logical_position: Some(logical),
            logical_size: Some(size),
            mode,
            wl_scale: scale,
            transform,
        }
    }

    #[test]
    fn display_id_is_stable_and_derived_from_name() {
        assert_eq!(display_id_from_name("DP-1"), display_id_from_name("DP-1"));
        assert_ne!(display_id_from_name("DP-1"), display_id_from_name("DP-2"));
        assert_eq!(display_id_from_name(""), DisplayId(0xcbf29ce484222325));
    }

    #[test]
    fn fractional_scale_uses_logical_size_and_physical_mode() {
        let output = raw_to_output(raw(
            "DP-1",
            (0, 0),
            (2560, 1440),
            Some((3840, 2160)),
            2,
            OutputTransform::Normal,
        ))
        .unwrap();
        assert!((output.scale - 1.5).abs() < 0.001);
        assert_eq!(
            output.logical_bounds,
            LogicalRect::new(0.0, 0.0, 2560.0, 1440.0)
        );
        let info = output.to_display_info();
        assert_eq!(info.pixel_size, None);
        assert_eq!(info.name.as_deref(), Some("DP-1"));
        assert!(!info.primary);
    }

    #[test]
    fn rotated_output_uses_swapped_mode_dimensions_for_scale() {
        let output = raw_to_output(raw(
            "DP-2",
            (-1080, 0),
            (1080, 1920),
            Some((1920, 1080)),
            1,
            OutputTransform::Rotate90,
        ))
        .unwrap();
        assert!((output.scale - 1.0).abs() < 0.001);
        assert_eq!(
            output.logical_bounds,
            LogicalRect::new(-1080.0, 0.0, 1080.0, 1920.0)
        );
    }

    #[test]
    fn falls_back_to_wl_scale_without_mode_and_rejects_missing_name() {
        let output = raw_to_output(raw(
            "HDMI-A-1",
            (0, 0),
            (1920, 1080),
            None,
            2,
            OutputTransform::Normal,
        ))
        .unwrap();
        assert_eq!(output.scale, 2.0);

        let missing = raw_to_output(RawOutput {
            name: None,
            logical_position: Some((0, 0)),
            logical_size: Some((1920, 1080)),
            ..RawOutput::default()
        });
        assert!(matches!(missing, Err(WaylandOutputError::Failed(_))));
    }

    #[test]
    fn negative_origin_and_half_open_sorting_are_preserved() {
        let left = raw_to_output(raw(
            "DP-2",
            (-1920, 100),
            (1920, 1080),
            Some((1920, 1080)),
            1,
            OutputTransform::Normal,
        ))
        .unwrap();
        assert_eq!(
            left.logical_bounds,
            LogicalRect::new(-1920.0, 100.0, 1920.0, 1080.0)
        );
    }
}
