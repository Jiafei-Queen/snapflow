//! 跨平台的 Slint 覆盖层宿主（`SlintOverlayHost`）及其平台适配接口。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use slint::{ComponentHandle, Image, RenderingState};

use crate::capture::{DisplayInfo, LogicalPoint};
use crate::overlay::state::OverlayKey;
use crate::overlay::visual::{OverlayVisual, VisualRect};
use crate::platform::contract::{
    DismissFocus, OverlayError, OverlayEvent, OverlayEventSink, OverlayHost, OverlayPixelFormat,
    OverlayPixels, OverlayRequest, PointerPhase, WindowGeometry,
};
use crate::ui::{InputKey, Overlay, UiRect};

use super::runtime::{FocusGuard, SlintWindowRuntime, window_to_overlay_error};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OverlayActivation {
    Activated,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Pending,
}

/// 覆盖层宿主的平台操作适配接口。
///
/// macOS 与 Windows 适配器复用共享的 `SlintWindowRuntime`；后续 Linux 桌面后端
/// 各自实现此接口以补齐目标显示器几何、激活、焦点观察与关闭收尾。
pub(crate) trait SlintOverlayPlatform {
    fn initial_cursor_position(&self, display: &DisplayInfo) -> Option<(f32, f32)>;

    fn configure_geometry(&mut self, window: &slint::Window, display: &DisplayInfo);

    fn prepare_present(
        &mut self,
        window: &slint::Window,
        display: &DisplayInfo,
        on_presented: Box<dyn FnOnce(Result<(), OverlayError>)>,
    ) -> Result<(), OverlayError>;

    fn cancel_presentation(&mut self);

    /// 平台在每次覆盖层关闭后需要销毁并重建窗口（如 Wayland 隐藏会销毁 xdg-toplevel）。
    fn recreate_window_on_present(&self) -> bool {
        false
    }

    /// 是否由 Slint 自绘十字光标。仅在平台隐藏系统光标的会话中启用，
    /// 避免与系统或合成器光标同时出现。
    fn uses_custom_cursor(&self) -> bool {
        false
    }

    fn activate_window(
        &mut self,
        window: &slint::Window,
    ) -> Result<OverlayActivation, OverlayError>;

    fn focus_lost_observer(
        &mut self,
        window: &slint::Window,
        on_lost: Box<dyn Fn() + 'static>,
    ) -> Result<FocusGuard, OverlayError>;

    fn finish_dismiss(&mut self, focus: DismissFocus);
}

/// 基于共享 `SlintWindowRuntime` 的默认平台适配器（macOS / Windows）。
pub(crate) struct RuntimeOverlayPlatform {
    runtime: SlintWindowRuntime,
}

impl RuntimeOverlayPlatform {
    pub(crate) fn new(runtime: SlintWindowRuntime) -> Self {
        Self { runtime }
    }
}

impl SlintOverlayPlatform for RuntimeOverlayPlatform {
    fn initial_cursor_position(&self, display: &DisplayInfo) -> Option<(f32, f32)> {
        self.runtime
            .initial_cursor_position(display.logical_bounds, display.scale)
    }

    fn configure_geometry(&mut self, window: &slint::Window, display: &DisplayInfo) {
        self.runtime.set_window_geometry(
            window,
            WindowGeometry::new(display.logical_bounds, display.scale),
        );
    }

    fn prepare_present(
        &mut self,
        window: &slint::Window,
        display: &DisplayInfo,
        on_presented: Box<dyn FnOnce(Result<(), OverlayError>)>,
    ) -> Result<(), OverlayError> {
        self.runtime
            .queue_overlay_presentation(window, display.logical_bounds, display.scale, move |res| {
                on_presented(res.map_err(window_to_overlay_error));
            })
            .map_err(window_to_overlay_error)
    }

    fn cancel_presentation(&mut self) {
        self.runtime.cancel_queued_presentation();
    }

    fn uses_custom_cursor(&self) -> bool {
        self.runtime.uses_custom_overlay_cursor()
    }

    fn activate_window(
        &mut self,
        window: &slint::Window,
    ) -> Result<OverlayActivation, OverlayError> {
        self.runtime
            .focus_window(window)
            .map_err(window_to_overlay_error)?;
        Ok(OverlayActivation::Activated)
    }

    fn focus_lost_observer(
        &mut self,
        window: &slint::Window,
        on_lost: Box<dyn Fn() + 'static>,
    ) -> Result<FocusGuard, OverlayError> {
        self.runtime
            .observe_focus_loss(window, on_lost)
            .map_err(window_to_overlay_error)
    }

    fn finish_dismiss(&mut self, focus: DismissFocus) {
        self.runtime.finish_overlay_dismiss(focus);
    }
}

/// 跟踪单代次覆盖层的呈现门槛：必须同时完成激活尝试与首帧渲染后才发出 `Presented`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PresentationGate {
    generation: u64,
    activated: bool,
    first_frame_rendered: bool,
    emitted: bool,
}

impl PresentationGate {
    fn new(generation: u64, wait_for_render_probe: bool) -> Self {
        Self {
            generation,
            activated: false,
            first_frame_rendered: !wait_for_render_probe,
            emitted: false,
        }
    }

    fn mark_activated(&mut self) -> bool {
        self.activated = true;
        self.try_emit()
    }

    fn mark_rendered(&mut self) -> bool {
        self.first_frame_rendered = true;
        self.try_emit()
    }

    fn try_emit(&mut self) -> bool {
        if self.activated && self.first_frame_rendered && !self.emitted {
            self.emitted = true;
            true
        } else {
            false
        }
    }
}

struct SharedOverlayState {
    active_generation: Option<u64>,
    gate: Option<PresentationGate>,
    focus_guard: Option<FocusGuard>,
    platform_present_pending: Option<Rc<Cell<bool>>>,
    needs_recreate: bool,
    platform: Box<dyn SlintOverlayPlatform>,
    sink: OverlayEventSink,
}

fn overlay_recreation_required(
    recreate_window: bool,
    was_active: bool,
    has_overlay: bool,
    needs_recreate: bool,
) -> bool {
    recreate_window && (was_active || !has_overlay || needs_recreate)
}

impl SharedOverlayState {
    fn has_pending_platform_presentation(&self) -> bool {
        self.platform_present_pending
            .as_ref()
            .is_some_and(|pending| pending.get())
    }

    fn cancel_own_presentation(&mut self) {
        if let Some(pending) = self.platform_present_pending.take()
            && pending.replace(false)
        {
            self.platform.cancel_presentation();
        }
    }
}

pub struct SlintOverlayHost {
    overlay: Option<Overlay>,
    state: Rc<RefCell<SharedOverlayState>>,
    target_id: u64,
    pending_render_generation: Arc<Mutex<Option<u64>>>,
    render_probe_installed: bool,
}

impl SlintOverlayHost {
    pub fn new(sink: OverlayEventSink) -> Result<Self, OverlayError> {
        let runtime = SlintWindowRuntime::current();
        Self::with_platform(sink, Box::new(RuntimeOverlayPlatform::new(runtime)))
    }

    pub(crate) fn with_platform(
        sink: OverlayEventSink,
        platform: Box<dyn SlintOverlayPlatform>,
    ) -> Result<Self, OverlayError> {
        let overlay = Overlay::new().map_err(|error| OverlayError::failed(error.to_string()))?;
        let state = Rc::new(RefCell::new(SharedOverlayState {
            active_generation: None,
            gate: None,
            focus_guard: None,
            platform_present_pending: None,
            needs_recreate: false,
            platform,
            sink,
        }));
        let target_id = register_render_target(Rc::downgrade(&state));
        let pending_render_generation = Arc::new(Mutex::new(None));
        let mut host = Self {
            overlay: Some(overlay),
            state,
            target_id,
            pending_render_generation,
            render_probe_installed: false,
        };
        host.configure_cursor();
        host.wire_callbacks();
        host.install_render_probe();
        Ok(host)
    }

    fn overlay(&self) -> &Overlay {
        self.overlay
            .as_ref()
            .expect("overlay component initialized")
    }

    fn create_overlay_component(&mut self) -> Result<(), OverlayError> {
        let overlay = Overlay::new().map_err(|error| OverlayError::failed(error.to_string()))?;
        self.overlay = Some(overlay);
        self.configure_cursor();
        self.wire_callbacks();
        self.render_probe_installed = false;
        self.install_render_probe();
        Ok(())
    }

    fn configure_cursor(&self) {
        let uses_custom_cursor = self.state.borrow().platform.uses_custom_cursor();
        self.overlay().set_custom_cursor(uses_custom_cursor);
    }

    fn wire_callbacks(&self) {
        let emit_pointer =
            |state: &Rc<RefCell<SharedOverlayState>>, phase: PointerPhase, x: f32, y: f32| {
                let event = {
                    let state = state.borrow();
                    state.active_generation.map(|generation| {
                        (
                            state.sink.clone(),
                            OverlayEvent::Pointer {
                                generation,
                                phase,
                                position: LogicalPoint::new(f64::from(x), f64::from(y)),
                            },
                        )
                    })
                };
                if let Some((sink, event)) = event {
                    sink(event);
                }
            };

        self.overlay().on_pointer_down({
            let state = self.state.clone();
            move |x, y| emit_pointer(&state, PointerPhase::Down, x, y)
        });
        self.overlay().on_pointer_move({
            let state = self.state.clone();
            move |x, y| emit_pointer(&state, PointerPhase::Move, x, y)
        });
        self.overlay().on_pointer_up({
            let state = self.state.clone();
            move |x, y| emit_pointer(&state, PointerPhase::Up, x, y)
        });
        self.overlay().on_pointer_cancel({
            let state = self.state.clone();
            move || emit_pointer(&state, PointerPhase::Cancel, 0.0, 0.0)
        });

        let weak_overlay = self.overlay().as_weak();
        self.overlay().on_pointer_hover(move |x, y| {
            if let Some(ui) = weak_overlay.upgrade()
                && ui.get_custom_cursor()
            {
                ui.set_cursor_x(x);
                ui.set_cursor_y(y);
                ui.set_has_cursor(true);
            }
        });

        self.overlay().on_key_input({
            let state = self.state.clone();
            move |key, shift| {
                let event = {
                    let state = state.borrow();
                    state.active_generation.map(|generation| {
                        (
                            state.sink.clone(),
                            OverlayEvent::Key {
                                generation,
                                key: map_input_key(key),
                                shift,
                            },
                        )
                    })
                };
                if let Some((sink, event)) = event {
                    sink(event);
                }
            }
        });
    }

    fn install_render_probe(&mut self) {
        let pending_for_callback = self.pending_render_generation.clone();
        let target_id = self.target_id;
        // Slint 的 rendering notifier 在渲染回调中触发；用 `invoke_from_event_loop`
        // 切回事件循环再访问主线程状态，避免渲染期重入借用。
        let result = self
            .overlay()
            .window()
            .set_rendering_notifier(move |render_state, _| {
                if matches!(render_state, RenderingState::AfterRendering)
                    && let Some(generation) = pending_for_callback
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .take()
                {
                    let _ = slint::invoke_from_event_loop(move || {
                        notify_first_frame_rendered(target_id, generation);
                    });
                }
            });
        self.render_probe_installed = result.is_ok();
    }

    fn set_pending_render_generation(&self, generation: Option<u64>) {
        *self
            .pending_render_generation
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = generation;
    }

    fn apply_visual(&self, visual: &OverlayVisual) {
        let overlay = self.overlay();
        overlay.set_has_selection(visual.has_selection);
        overlay.set_mask_top(to_ui_rect(visual.mask_top));
        overlay.set_mask_bottom(to_ui_rect(visual.mask_bottom));
        overlay.set_mask_left(to_ui_rect(visual.mask_left));
        overlay.set_mask_right(to_ui_rect(visual.mask_right));
        overlay.set_border_inner(to_ui_rect(visual.border_inner));
        overlay.set_border_outer(to_ui_rect(visual.border_outer));
        if let Some(readout) = &visual.readout {
            overlay.set_has_readout(true);
            overlay.set_readout_rect(UiRect {
                x: readout.x,
                y: readout.y,
                width: readout.width,
                height: 22.0,
            });
            overlay.set_readout_text(readout.text.as_str().into());
        } else {
            overlay.set_has_readout(false);
            overlay.set_readout_rect(UiRect {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            });
            overlay.set_readout_text("".into());
        }
        overlay.set_hint_text(visual.hint.as_str().into());
    }

    fn teardown_active(&mut self, focus: DismissFocus) {
        self.set_pending_render_generation(None);
        {
            let mut state = self.state.borrow_mut();
            state.active_generation = None;
            state.gate = None;
            state.focus_guard = None;
            state.needs_recreate = false;
            state.cancel_own_presentation();
        }
        if let Some(overlay) = &self.overlay {
            let _ = overlay.hide();
            overlay.set_frame(Image::default());
        }
        let recreate = self.state.borrow().platform.recreate_window_on_present();
        if recreate {
            // Wayland 上隐藏窗口会销毁底层 xdg-toplevel，Slint/winit 无法复用该窗口对象；
            // 释放组件，下次呈现时创建全新的顶层窗口。
            self.overlay = None;
        }
        self.state.borrow_mut().platform.finish_dismiss(focus);
    }
}

impl Drop for SlintOverlayHost {
    fn drop(&mut self) {
        let should_teardown = {
            let state = self.state.borrow();
            state.active_generation.is_some() || state.has_pending_platform_presentation()
        };
        if should_teardown {
            self.teardown_active(DismissFocus::KeepCurrent);
        }
        unregister_render_target(self.target_id);
    }
}

impl OverlayHost for SlintOverlayHost {
    fn preferred_pixels(&self) -> OverlayPixelFormat {
        OverlayPixelFormat::Rgba8
    }

    fn present(&mut self, request: OverlayRequest) -> Result<(), OverlayError> {
        let OverlayRequest {
            generation,
            display,
            pixels,
            initial_visual,
        } = request;

        // 新请求覆盖旧代次：先清理旧观察者、仅取消覆盖层自身的挂起呈现，并在已显示时
        // 先隐藏窗口，确保后续 `show()` 会重新触发 macOS/winit 呈现钩子。
        self.set_pending_render_generation(None);
        let (was_active, needs_recreate) = {
            let mut state = self.state.borrow_mut();
            state.focus_guard = None;
            state.gate = None;
            state.cancel_own_presentation();
            let was_active = state.active_generation.take().is_some();
            (was_active, state.needs_recreate)
        };
        if was_active && let Some(overlay) = &self.overlay {
            let _ = overlay.hide();
        }
        let recreate_window = self.state.borrow().platform.recreate_window_on_present();
        if overlay_recreation_required(
            recreate_window,
            was_active,
            self.overlay.is_some(),
            needs_recreate,
        ) {
            self.overlay = None;
            self.state.borrow_mut().needs_recreate = false;
            self.create_overlay_component()?;
        }

        let image = match pixels {
            OverlayPixels::Rgba(frame) => Image::from_rgba8(frame.to_slint_buffer()),
        };
        self.overlay().set_frame(image);

        let uses_custom_cursor = self.state.borrow().platform.uses_custom_cursor();
        self.overlay().set_custom_cursor(uses_custom_cursor);
        if uses_custom_cursor {
            self.overlay().set_has_cursor(true);
            let bounds = display.logical_bounds;
            let (cursor_x, cursor_y) = self
                .state
                .borrow()
                .platform
                .initial_cursor_position(&display)
                .unwrap_or((bounds.width as f32 / 2.0, bounds.height as f32 / 2.0));
            self.overlay().set_cursor_x(cursor_x);
            self.overlay().set_cursor_y(cursor_y);
        } else {
            self.overlay().set_has_cursor(false);
        }

        self.state
            .borrow_mut()
            .platform
            .configure_geometry(self.overlay().window(), &display);
        self.apply_visual(&initial_visual);

        if !self.render_probe_installed {
            self.install_render_probe();
        }

        {
            let mut state = self.state.borrow_mut();
            state.active_generation = Some(generation);
            state.gate = Some(PresentationGate::new(
                generation,
                self.render_probe_installed,
            ));
        }

        if self.render_probe_installed {
            self.set_pending_render_generation(Some(generation));
        }

        let weak_overlay = self.overlay().as_weak();
        let target_id = self.target_id;
        let present_pending = Rc::new(Cell::new(true));
        let pending_for_callback = present_pending.clone();
        let prepare_result = self.state.borrow_mut().platform.prepare_present(
            self.overlay().window(),
            &display,
            Box::new(move |outcome| {
                // 平台已消费本次待呈现槽位，后续覆盖层销毁不得误取消其他窗口的待呈现任务。
                pending_for_callback.set(false);
                // 延迟到下一轮事件循环执行激活与焦点监听，避免在 macOS
                // `makeKeyAndOrderFront:` 钩子内部重入窗口操作或状态借用。
                let _ = slint::invoke_from_event_loop(move || {
                    complete_platform_presentation(target_id, weak_overlay, generation, outcome);
                });
            }),
        );
        if let Err(error) = prepare_result {
            present_pending.set(false);
            self.teardown_active(DismissFocus::KeepCurrent);
            return Err(error);
        }
        self.state.borrow_mut().platform_present_pending = Some(present_pending);

        if let Err(error) = self.overlay().show() {
            self.teardown_active(DismissFocus::KeepCurrent);
            return Err(OverlayError::failed(error.to_string()));
        }
        self.overlay().window().request_redraw();

        Ok(())
    }

    fn update(&mut self, generation: u64, visual: &OverlayVisual) {
        if self.state.borrow().active_generation != Some(generation) {
            return;
        }
        self.apply_visual(visual);
    }

    fn dismiss(&mut self, generation: u64, focus: DismissFocus) {
        if self.state.borrow().active_generation != Some(generation) {
            return;
        }
        self.teardown_active(focus);
    }
}

fn complete_platform_presentation(
    state_id: u64,
    weak_overlay: slint::Weak<Overlay>,
    generation: u64,
    outcome: Result<(), OverlayError>,
) {
    let Some(state_rc) = lookup_render_target(state_id) else {
        return;
    };
    let Some(overlay) = weak_overlay.upgrade() else {
        return;
    };

    if state_rc.borrow().active_generation != Some(generation) {
        return;
    }

    if let Err(error) = outcome {
        fail_presentation(&state_rc, &overlay, generation, error);
        return;
    }

    continue_platform_activation(state_id, weak_overlay, generation);
}

const ACTIVATION_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(25);

fn continue_platform_activation(
    state_id: u64,
    weak_overlay: slint::Weak<Overlay>,
    generation: u64,
) {
    let Some(state_rc) = lookup_render_target(state_id) else {
        return;
    };
    let Some(overlay) = weak_overlay.upgrade() else {
        return;
    };
    let activation_result = {
        let mut state = state_rc.borrow_mut();
        if state.active_generation != Some(generation) {
            return;
        }
        state.platform.activate_window(overlay.window())
    };
    match activation_result {
        Ok(OverlayActivation::Activated) => {
            finish_platform_activation(&state_rc, &overlay, generation);
        }
        Ok(OverlayActivation::Pending) => {
            let weak_overlay = weak_overlay.clone();
            slint::Timer::single_shot(ACTIVATION_RETRY_INTERVAL, move || {
                continue_platform_activation(state_id, weak_overlay, generation);
            });
        }
        Err(error) => fail_presentation(&state_rc, &overlay, generation, error),
    }
}

fn finish_platform_activation(
    state_rc: &Rc<RefCell<SharedOverlayState>>,
    overlay: &Overlay,
    generation: u64,
) {
    overlay.invoke_grab_focus();

    let observer_result = {
        let mut state = state_rc.borrow_mut();
        // 先释放旧观察者再安装新观察者，避免 Windows 单槽焦点钩子互相覆盖。
        state.focus_guard = None;
        let sink = state.sink.clone();
        state.platform.focus_lost_observer(
            overlay.window(),
            Box::new(move || {
                sink(OverlayEvent::FocusLost { generation });
            }),
        )
    };
    let guard = match observer_result {
        Ok(guard) => guard,
        Err(error) => {
            fail_presentation(state_rc, overlay, generation, error);
            return;
        }
    };

    let emit = {
        let mut state = state_rc.borrow_mut();
        if state.active_generation != Some(generation) {
            return;
        }
        state.focus_guard = Some(guard);
        let should_emit = state
            .gate
            .as_mut()
            .filter(|gate| gate.generation == generation)
            .is_some_and(PresentationGate::mark_activated);
        if should_emit {
            Some(state.sink.clone())
        } else {
            None
        }
    };
    if let Some(sink) = emit {
        sink(OverlayEvent::Presented { generation });
    }
}

fn fail_presentation(
    state_rc: &Rc<RefCell<SharedOverlayState>>,
    overlay: &Overlay,
    generation: u64,
    error: OverlayError,
) {
    let sink = {
        let mut state = state_rc.borrow_mut();
        if state.active_generation != Some(generation) {
            return;
        }
        state.active_generation = None;
        state.gate = None;
        state.focus_guard = None;
        state.cancel_own_presentation();
        if state.platform.recreate_window_on_present() {
            state.needs_recreate = true;
        }
        state.sink.clone()
    };
    let _ = overlay.hide();
    overlay.set_frame(Image::default());
    state_rc
        .borrow_mut()
        .platform
        .finish_dismiss(DismissFocus::KeepCurrent);
    sink(OverlayEvent::Failed { generation, error });
}

fn notify_first_frame_rendered(state_id: u64, generation: u64) {
    let Some(state_rc) = lookup_render_target(state_id) else {
        return;
    };
    let emit = {
        let mut state = state_rc.borrow_mut();
        if state.active_generation != Some(generation) {
            return;
        }
        let should_emit = state
            .gate
            .as_mut()
            .filter(|gate| gate.generation == generation)
            .is_some_and(PresentationGate::mark_rendered);
        if should_emit {
            Some(state.sink.clone())
        } else {
            None
        }
    };
    if let Some(sink) = emit {
        sink(OverlayEvent::Presented { generation });
    }
}

thread_local! {
    static NEXT_TARGET_ID: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static RENDER_TARGETS: RefCell<Vec<(u64, std::rc::Weak<RefCell<SharedOverlayState>>)>> =
        const { RefCell::new(Vec::new()) };
}

fn register_render_target(weak: std::rc::Weak<RefCell<SharedOverlayState>>) -> u64 {
    let id = NEXT_TARGET_ID.with(|cell| {
        let next = cell.get().wrapping_add(1).max(1);
        cell.set(next);
        next
    });
    RENDER_TARGETS.with(|targets| {
        let mut targets = targets.borrow_mut();
        targets.retain(|(_, existing)| existing.strong_count() > 0);
        targets.push((id, weak));
    });
    id
}

fn lookup_render_target(id: u64) -> Option<Rc<RefCell<SharedOverlayState>>> {
    RENDER_TARGETS.with(|targets| {
        targets
            .borrow()
            .iter()
            .find(|(entry_id, _)| *entry_id == id)
            .and_then(|(_, weak)| weak.upgrade())
    })
}

fn unregister_render_target(id: u64) {
    RENDER_TARGETS.with(|targets| {
        targets.borrow_mut().retain(|(entry_id, _)| *entry_id != id);
    });
}

fn map_input_key(key: InputKey) -> OverlayKey {
    match key {
        InputKey::Left => OverlayKey::Left,
        InputKey::Right => OverlayKey::Right,
        InputKey::Up => OverlayKey::Up,
        InputKey::Down => OverlayKey::Down,
        InputKey::Enter => OverlayKey::Enter,
        InputKey::Escape => OverlayKey::Escape,
        _ => OverlayKey::Other,
    }
}

fn to_ui_rect(rect: VisualRect) -> UiRect {
    UiRect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presentation_gate_requires_both_activation_and_first_frame_in_either_order() {
        let mut activated_first = PresentationGate::new(1, true);
        assert!(!activated_first.mark_activated());
        assert!(activated_first.mark_rendered());
        // 只发出一次 Presented。
        assert!(!activated_first.mark_rendered());
        assert!(!activated_first.mark_activated());

        let mut rendered_first = PresentationGate::new(2, true);
        assert!(!rendered_first.mark_rendered());
        assert!(rendered_first.mark_activated());
        assert!(!rendered_first.mark_activated());
    }

    #[test]
    fn presentation_gate_emits_immediately_on_activation_without_render_probe() {
        let mut gate = PresentationGate::new(3, false);
        assert!(gate.mark_activated());
        assert!(!gate.mark_activated());
    }

    #[test]
    fn presentation_gate_accepts_generation_zero() {
        let mut gate = PresentationGate::new(0, true);
        assert!(!gate.mark_activated());
        assert!(gate.mark_rendered());
        assert!(!gate.mark_rendered());
    }

    #[test]
    fn cancel_own_presentation_skips_when_slot_already_consumed_or_idle() {
        struct CountingPlatform {
            cancels: Rc<Cell<usize>>,
        }

        impl SlintOverlayPlatform for CountingPlatform {
            fn initial_cursor_position(&self, _display: &DisplayInfo) -> Option<(f32, f32)> {
                None
            }
            fn configure_geometry(&mut self, _window: &slint::Window, _display: &DisplayInfo) {}
            fn prepare_present(
                &mut self,
                _window: &slint::Window,
                _display: &DisplayInfo,
                _on_presented: Box<dyn FnOnce(Result<(), OverlayError>)>,
            ) -> Result<(), OverlayError> {
                Ok(())
            }
            fn cancel_presentation(&mut self) {
                self.cancels.set(self.cancels.get() + 1);
            }
            fn activate_window(
                &mut self,
                _window: &slint::Window,
            ) -> Result<OverlayActivation, OverlayError> {
                Ok(OverlayActivation::Activated)
            }
            fn focus_lost_observer(
                &mut self,
                _window: &slint::Window,
                _on_lost: Box<dyn Fn() + 'static>,
            ) -> Result<FocusGuard, OverlayError> {
                Ok(FocusGuard::noop())
            }
            fn finish_dismiss(&mut self, _focus: DismissFocus) {}
        }

        let cancels = Rc::new(Cell::new(0));
        let mut state = SharedOverlayState {
            active_generation: Some(1),
            gate: None,
            focus_guard: None,
            platform_present_pending: None,
            needs_recreate: false,
            platform: Box::new(CountingPlatform {
                cancels: cancels.clone(),
            }),
            sink: Arc::new(|_| {}),
        };

        // 未持有挂起呈现时不得误取消共享槽位。
        state.cancel_own_presentation();
        assert_eq!(cancels.get(), 0);

        // 挂起呈现已被平台回调消费（flag == false）时不得误取消其他窗口的槽位。
        let consumed = Rc::new(Cell::new(false));
        state.platform_present_pending = Some(consumed);
        state.cancel_own_presentation();
        assert_eq!(cancels.get(), 0);

        // 覆盖层自身仍有挂起呈现时仅取消一次。
        let pending = Rc::new(Cell::new(true));
        state.platform_present_pending = Some(pending);
        state.cancel_own_presentation();
        state.cancel_own_presentation();
        assert_eq!(cancels.get(), 1);
    }

    #[test]
    fn failed_presentation_marks_recreate_platform_for_window_recreation() {
        assert!(overlay_recreation_required(true, false, true, true));
        assert!(overlay_recreation_required(true, true, true, false));
        assert!(overlay_recreation_required(true, false, false, false));
        assert!(!overlay_recreation_required(true, false, true, false));
        assert!(!overlay_recreation_required(false, false, true, true));
    }

    #[test]
    fn runtime_overlay_platform_uses_custom_cursor_only_on_macos() {
        let platform = RuntimeOverlayPlatform::new(SlintWindowRuntime::current());
        assert_eq!(platform.uses_custom_cursor(), cfg!(target_os = "macos"));
    }

    #[test]
    fn input_key_mapping_covers_navigation_and_confirm_cancel() {
        assert_eq!(map_input_key(InputKey::Left), OverlayKey::Left);
        assert_eq!(map_input_key(InputKey::Right), OverlayKey::Right);
        assert_eq!(map_input_key(InputKey::Up), OverlayKey::Up);
        assert_eq!(map_input_key(InputKey::Down), OverlayKey::Down);
        assert_eq!(map_input_key(InputKey::Enter), OverlayKey::Enter);
        assert_eq!(map_input_key(InputKey::Escape), OverlayKey::Escape);
        assert_eq!(map_input_key(InputKey::Other), OverlayKey::Other);
    }
}
