//! Linux 通用窗口能力：启动准备、自定义标题栏拖动、激活令牌与隐藏同步屏障。
//!
//! Wayland 上 `winit` 的 `focus_window()` 为无操作，各桌面后端（KWin 脚本、GNOME 扩展、
//! X11 EWMH、Hyprland/sway IPC）在后续阶段通过本模块注册平台激活与隐藏同步屏障挂接点。

use std::cell::RefCell;
use std::time::{Duration, Instant};

use slint::winit_030::WinitWindowAccessor;

use crate::platform::contract::WindowError;
use crate::platform::linux::diag;
use crate::platform::linux::session::LinuxSession;

/// 可插拔的平台窗口激活挂接点（由 KDE/GNOME/X11/Hyprland/sway 后端注入）。
pub type WindowActivatorFn =
    Box<dyn Fn(&slint::Window, Option<&str>) -> Result<(), WindowError> + 'static>;

/// 可插拔的隐藏窗口同步屏障（确认 X11/Wayland 隐藏已在显示服务器侧生效）。
pub type HiddenSyncBarrierFn = Box<dyn Fn() -> Result<bool, WindowError> + 'static>;

/// 隐藏自身窗口前的平台准备钩子（例如要求合成器跳过关闭动画）。
pub type PrepareHideWindowsFn = Box<dyn Fn() -> Result<(), WindowError> + 'static>;

thread_local! {
    static PENDING_ACTIVATION_TOKEN: RefCell<Option<String>> = const { RefCell::new(None) };
    static CUSTOM_ACTIVATOR: RefCell<Option<WindowActivatorFn>> = const { RefCell::new(None) };
    static HIDDEN_SYNC_BARRIER: RefCell<Option<HiddenSyncBarrierFn>> = const { RefCell::new(None) };
    static PREPARE_HIDE_WINDOWS: RefCell<Option<PrepareHideWindowsFn>> = const { RefCell::new(None) };
}

pub fn prepare_app() -> Result<(), WindowError> {
    let session = LinuxSession::detect();
    diag::log_info("window", &format!("prepare_app session={}", session.summary()));
    if session.is_wayland() && session.desktop == crate::platform::linux::session::DesktopEnvironment::Kde {
        register_window_activator(Some(Box::new(kde_activate_window)));
        register_hidden_sync_barrier(Some(Box::new(kde_sync_hidden_windows)));
        register_prepare_hide_windows(Some(Box::new(kde_prepare_hide_own_windows)));
    }
    Ok(())
}

/// KDE Wayland 普通窗口激活：通过 KWin 桥按 PID + app_id + 角色标题激活自己的窗口；
/// 失败时记录并降级为 winit 的普通窗口激活，不阻断结果展示。
fn kde_activate_window(
    window: &slint::Window,
    _activation_token: Option<&str>,
) -> Result<(), WindowError> {
    let title = window
        .with_winit_window(|winit_window| winit_window.title())
        .unwrap_or_default();
    if !title.trim().is_empty() {
        match crate::platform::linux::kwin::window::activate_own_window(std::process::id(), &title) {
            Ok(()) => return Ok(()),
            Err(error) => {
                diag::log_info(
                    "window",
                    &format!("KDE window activation for {title:?} failed ({error}); falling back to winit focus"),
                );
            }
        }
    } else {
        diag::log_info(
            "window",
            "KDE window activation skipped: winit window title unavailable; falling back to winit focus",
        );
    }
    window.with_winit_window(|winit_window| winit_window.focus_window());
    Ok(())
}

/// 缓存由 GlobalShortcuts 门户或外部环境提供的 `xdg-activation` 令牌。
pub fn set_activation_token(token: Option<String>) {
    let normalized = token.filter(|value| !value.trim().is_empty());
    PENDING_ACTIVATION_TOKEN.with(|slot| {
        *slot.borrow_mut() = normalized;
    });
}

/// 取出当前待消费的 `xdg-activation` 令牌；若未显式注入则尝试读取环境变量 `XDG_ACTIVATION_TOKEN`。
pub fn take_activation_token() -> Option<String> {
    let stored = PENDING_ACTIVATION_TOKEN.with(|slot| slot.borrow_mut().take());
    stored.or_else(|| {
        std::env::var("XDG_ACTIVATION_TOKEN")
            .ok()
            .filter(|value| !value.trim().is_empty())
    })
}

/// 由各桌面后端注册平台级窗口激活实现。
pub fn register_window_activator(activator: Option<WindowActivatorFn>) {
    CUSTOM_ACTIVATOR.with(|slot| {
        *slot.borrow_mut() = activator;
    });
}

/// 由各桌面后端注册隐藏自身窗口的显示服务器同步屏障。
pub fn register_hidden_sync_barrier(barrier: Option<HiddenSyncBarrierFn>) {
    HIDDEN_SYNC_BARRIER.with(|slot| {
        *slot.borrow_mut() = barrier;
    });
}

/// 由各桌面后端注册隐藏自身窗口前的准备钩子。
pub fn register_prepare_hide_windows(hook: Option<PrepareHideWindowsFn>) {
    PREPARE_HIDE_WINDOWS.with(|slot| {
        *slot.borrow_mut() = hook;
    });
}

/// 通知平台即将隐藏自身普通窗口。
pub fn prepare_hide_own_windows() -> Result<(), WindowError> {
    let hook_result = PREPARE_HIDE_WINDOWS.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|hook| hook())
    });
    match hook_result {
        Some(result) => result,
        None => Ok(()),
    }
}

/// 自定义无边框标题栏拖动：通过 winit `drag_window()` 交给显示服务器处理。
pub fn begin_window_drag(window: &slint::Window) -> Result<(), WindowError> {
    window
        .with_winit_window(|winit_window| winit_window.drag_window())
        .ok_or_else(|| WindowError::failed("window is not ready for dragging"))?
        .map_err(|error| WindowError::failed(error.to_string()))
}

/// 聚焦普通窗口：优先走桌面激活后端（带 xdg-activation token），否则回退到 winit `focus_window()`。
pub fn focus_window(window: &slint::Window) -> Result<(), WindowError> {
    let token = take_activation_token();
    let custom_result = CUSTOM_ACTIVATOR.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|activator| activator(window, token.as_deref()))
    });
    if let Some(result) = custom_result {
        return result;
    }

    let session = LinuxSession::detect();
    if session.is_wayland() {
        diag::log_info(
            "window",
            &format!(
                "focus_window on {} without compositor activator (activation_token={})",
                session.summary(),
                token.is_some()
            ),
        );
    }
    window
        .with_winit_window(|winit_window| {
            winit_window.focus_window();
        })
        .ok_or_else(|| WindowError::failed("window is not ready for focusing"))?;
    Ok(())
}

/// 提交截屏前等待自身窗口隐藏生效的同步屏障。
///
/// 若当前桌面后端已注册协议级同步屏障（如 X11 roundtrip / Wayland 合成器确认），
/// 则调用并确认结果；否则记录诊断限制并交由上层保持窗口隐藏至覆盖层会话结束。
pub fn sync_hidden_windows() -> Result<(), WindowError> {
    let started = std::time::Instant::now();
    let barrier_result = HIDDEN_SYNC_BARRIER.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|barrier| barrier())
    });
    match barrier_result {
        Some(Ok(confirmed)) => {
            diag::log_call(
                "window",
                "sync_hidden_windows",
                started.elapsed(),
                if confirmed { "confirmed" } else { "unconfirmed-hold" },
            );
            Ok(())
        }
        Some(Err(error)) => {
            diag::log_error("window", &format!("sync_hidden_windows failed: {error}"));
            Err(error)
        }
        None => {
            diag::log_info(
                "window",
                "sync_hidden_windows: no protocol roundtrip barrier registered; keeping own windows hidden until overlay session ends",
            );
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn activation_token_is_consumed_once_and_ignores_blank_values() {
        set_activation_token(Some("   ".into()));
        assert_eq!(
            PENDING_ACTIVATION_TOKEN.with(|slot| slot.borrow().clone()),
            None
        );

        set_activation_token(Some("tok-123".into()));
        assert_eq!(take_activation_token().as_deref(), Some("tok-123"));
        assert_eq!(
            PENDING_ACTIVATION_TOKEN.with(|slot| slot.borrow().clone()),
            None
        );
    }

    #[test]
    fn prepare_hide_hook_invokes_and_propagates_errors() {
        let called = Rc::new(Cell::new(0usize));
        let called_clone = called.clone();
        register_prepare_hide_windows(Some(Box::new(move || {
            called_clone.set(called_clone.get() + 1);
            Ok(())
        })));
        prepare_hide_own_windows().unwrap();
        assert_eq!(called.get(), 1);

        register_prepare_hide_windows(Some(Box::new(|| {
            Err(WindowError::failed("kwin script failed"))
        })));
        assert!(prepare_hide_own_windows().is_err());

        register_prepare_hide_windows(None);
        prepare_hide_own_windows().unwrap();
    }

    #[test]
    fn hidden_sync_barrier_invokes_registered_hook_and_propagates_errors() {
        let called = Rc::new(Cell::new(0usize));
        let called_clone = called.clone();
        register_hidden_sync_barrier(Some(Box::new(move || {
            called_clone.set(called_clone.get() + 1);
            Ok(true)
        })));
        sync_hidden_windows().unwrap();
        assert_eq!(called.get(), 1);

        register_hidden_sync_barrier(Some(Box::new(|| {
            Err(WindowError::failed("roundtrip timed out"))
        })));
        assert!(sync_hidden_windows().is_err());

        register_hidden_sync_barrier(None);
        sync_hidden_windows().unwrap();
    }
}

/// KDE Wayland 隐藏前准备：对 SnapFlow 自己的可见普通窗口设置
/// `skipsCloseAnimation = true`，避免 Slint 隐藏销毁 xdg-toplevel 时 KWin
/// 的关闭动画在紧接着的截屏中留下残影。属性随窗口销毁，不写全局配置。
fn kde_prepare_hide_own_windows() -> Result<(), WindowError> {
    use crate::platform::contract::APP_ID;
    use crate::platform::linux::kwin::bridge::KWinBridge;
    use crate::platform::linux::kwin::window::build_prepare_hide_script;

    let started = Instant::now();
    let bridge = KWinBridge::shared()
        .map_err(|error| WindowError::failed(error.to_string()))?;
    let script = build_prepare_hide_script(std::process::id(), APP_ID);
    let value = bridge
        .run_script(script, Duration::from_millis(1000))
        .map_err(|error| WindowError::failed(error.to_string()))?;
    let prepared = value
        .get("prepared")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    diag::log_call(
        "window",
        "prepare_hide_own_windows",
        started.elapsed(),
        &format!("prepared={prepared}"),
    );
    Ok(())
}

/// KDE Wayland 隐藏同步屏障：Wayland 上 Slint 隐藏窗口会销毁对应 xdg-toplevel，
/// 但在 KWin 处理完成前仍可能出现在 stackingOrder 中。这里通过 KWin 脚本确认
/// 已没有可见的 SnapFlow 自身窗口；超时则返回 `Ok(false)` 保持窗口隐藏到会话结束。
fn kde_sync_hidden_windows() -> Result<bool, WindowError> {
    use crate::platform::linux::kwin::bridge::KWinBridge;
    use crate::platform::linux::kwin::window::{
        build_hidden_windows_check_script, hidden_windows_confirmed,
    };
    use crate::platform::contract::APP_ID;

    let deadline = Instant::now() + Duration::from_millis(600);
    loop {
        let bridge = match KWinBridge::shared() {
            Ok(bridge) => bridge,
            Err(error) => {
                diag::log_info(
                    "window",
                    &format!("KDE hidden-window barrier unavailable: {error}"),
                );
                return Ok(false);
            }
        };
        let script = build_hidden_windows_check_script(std::process::id(), APP_ID);
        match bridge.run_script(script, Duration::from_millis(800)) {
            Ok(value) => {
                if hidden_windows_confirmed(&value) {
                    return Ok(true);
                }
                if Instant::now() >= deadline {
                    diag::log_info(
                        "window",
                        "KDE hidden-window barrier timed out; keeping own windows hidden until overlay session ends",
                    );
                    return Ok(false);
                }
            }
            Err(error) => {
                diag::log_info(
                    "window",
                    &format!("KDE hidden-window barrier query failed: {error}"),
                );
                return Ok(false);
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}
