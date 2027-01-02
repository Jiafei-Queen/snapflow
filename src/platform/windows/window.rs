//! Windows 原生窗口行为：置顶覆盖窗口、焦点、呈现回调与自身窗口排除。

use std::cell::{Cell, RefCell};
use std::os::windows::io::IntoRawHandle;
use std::ptr::null_mut;
use std::time::Duration;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::System::Console::{
    FreeConsole, GetConsoleProcessList, GetConsoleWindow, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    SetStdHandle,
};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EVENT_SYSTEM_FOREGROUND, GWL_EXSTYLE, GetCursorPos, GetForegroundWindow,
    GetWindowLongPtrW, GetWindowThreadProcessId, HWND_TOPMOST, IsIconic, IsWindow, SW_HIDE,
    SW_RESTORE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow,
    SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE,
    WDA_MONITOR, WINEVENT_OUTOFCONTEXT, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT,
};

use super::coords::{self, ensure_per_monitor_dpi_awareness};
use crate::capture::LogicalRect;
use crate::platform::window::{ConsoleAttachment, WindowError};

/// Slint 的窗口首次 `show()` 时可能只是登记为待激活，winit 要到下一次事件循环
/// 才真正创建 HWND；`WindowHandle` 持有窗口适配器引用，可以在创建后重新查询句柄。
const MAX_PRESENT_ATTEMPTS: u32 = 100;
const PRESENT_RETRY_DELAY: Duration = Duration::from_millis(5);

/// 覆盖窗口在屏幕物理像素中的目标矩形。
#[derive(Clone, Copy, Debug)]
struct PhysicalRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl PhysicalRect {
    fn from_logical(bounds: LogicalRect, scale: f32) -> Self {
        let scale = f64::from(scale.max(0.5));
        Self {
            x: (bounds.x * scale).round() as i32,
            y: (bounds.y * scale).round() as i32,
            width: (bounds.width * scale).round().max(1.0) as i32,
            height: (bounds.height * scale).round().max(1.0) as i32,
        }
    }
}

enum PresentationTarget {
    Overlay { rect: PhysicalRect },
    Dialog,
    Console,
    Hud,
}

struct PendingPresentation {
    token: u64,
    window: slint::WindowHandle,
    target: PresentationTarget,
    on_presented: Option<Box<dyn FnOnce(Result<(), WindowError>)>>,
    attempts: u32,
}

thread_local! {
    static PENDING: RefCell<Option<PendingPresentation>> = const { RefCell::new(None) };
    /// HUD 独立呈现槽，避免其异步等待 HWND 期间阻塞紧随其后的控制台/对话框/覆盖层呈现。
    static PENDING_HUD: RefCell<Option<PendingPresentation>> = const { RefCell::new(None) };
    static NEXT_TOKEN: Cell<u64> = const { Cell::new(0) };
    /// 覆盖窗口或 HUD 展示前位于前台的窗口，用于关闭后把焦点还给用户。
    static PREVIOUS_FOREGROUND: Cell<HWND> = const { Cell::new(null_mut()) };
    static FOCUS: RefCell<Option<FocusState>> = const { RefCell::new(None) };
    static NEXT_FOCUS_ID: Cell<u64> = const { Cell::new(0) };
}

struct FocusState {
    id: u64,
    hwnd: HWND,
    active: bool,
    fired: bool,
    callback: Option<Box<dyn Fn()>>,
}

fn hwnd_of(window: &slint::Window) -> Result<HWND, WindowError> {
    hwnd_of_handle(&window.window_handle())
}

fn hwnd_of_handle(handle: &slint::WindowHandle) -> Result<HWND, WindowError> {
    match handle
        .window_handle()
        .map_err(|error| WindowError::Handle(error.to_string()))?
        .as_raw()
    {
        RawWindowHandle::Win32(win32) => Ok(win32.hwnd.get() as HWND),
        _ => Err(WindowError::Handle("not a Win32 window handle".into())),
    }
}

pub fn prepare_app() -> Result<(), WindowError> {
    ensure_per_monitor_dpi_awareness();
    Ok(())
}

pub fn console_attachment() -> ConsoleAttachment {
    let mut processes = [0u32; 4];
    // SAFETY: 传入有效数组指针与容量；返回值是附加到当前控制台的进程数。
    let count = unsafe { GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) };
    match count {
        0 => ConsoleAttachment::NoConsole,
        1 => ConsoleAttachment::DetachedOwned,
        _ => ConsoleAttachment::SharedConsole,
    }
}

/// 当 GUI / 常驻进程由资源管理器或登录自启单独拉起时，释放系统为 console 子系统
/// 创建的终端窗口；从已有终端启动时保持终端不变，便于查看日志与输出。
pub fn detach_owned_console() -> ConsoleAttachment {
    let mut processes = [0u32; 4];
    // SAFETY: 传入有效数组指针与容量；返回值是附加到当前控制台的进程数。
    let count = unsafe { GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) };
    if count == 0 {
        return ConsoleAttachment::NoConsole;
    }
    if count != 1 {
        return ConsoleAttachment::SharedConsole;
    }

    // FreeConsole 后原控制台句柄会失效；先把 stdout/stderr 指向 NUL，避免后续
    // println!/eprintln! 写失败触发 panic（Rust 标准库每次写入都会重新取句柄）。
    if redirect_std_streams_to_nul() {
        // SAFETY: 当前进程是该控制台唯一附加进程，释放后对应 Console Host 窗口
        // 或 Windows Terminal 标签页会随之关闭。
        if unsafe { FreeConsole() } != 0 {
            return ConsoleAttachment::DetachedOwned;
        }
    }

    // 兜底：无法释放控制台时至少隐藏它，避免终端窗口常驻桌面。
    // SAFETY: GetConsoleWindow 返回当前进程控制台窗口句柄，没有控制台时为空。
    let window = unsafe { GetConsoleWindow() };
    if !window.is_null() {
        // SAFETY: window 是当前进程的控制台窗口，隐藏不关闭控制台。
        unsafe {
            ShowWindow(window, SW_HIDE);
        }
    }
    ConsoleAttachment::DetachedOwned
}

fn redirect_std_streams_to_nul() -> bool {
    let Ok(nul) = std::fs::OpenOptions::new().write(true).open("NUL") else {
        return false;
    };
    // 句柄故意泄漏到进程结束：SetStdHandle 不接管所有权，关闭后标准流会失效。
    let handle = nul.into_raw_handle();
    // SAFETY: handle 是有效的 NUL 写句柄，标准输出/错误句柄槽位由系统维护。
    let out = unsafe { SetStdHandle(STD_OUTPUT_HANDLE, handle) };
    let err = unsafe { SetStdHandle(STD_ERROR_HANDLE, handle) };
    out != 0 && err != 0
}

pub fn queue_overlay_presentation(
    window: &slint::Window,
    bounds: LogicalRect,
    scale: f32,
    on_presented: impl FnOnce(Result<(), WindowError>) + 'static,
) -> Result<(), WindowError> {
    remember_previous_foreground();
    queue(
        window,
        PresentationTarget::Overlay {
            rect: PhysicalRect::from_logical(bounds, scale),
        },
        Some(Box::new(on_presented)),
    )
}

pub fn queue_dialog_presentation(
    window: &slint::Window,
    on_presented: impl FnOnce(Result<(), WindowError>) + 'static,
) -> Result<(), WindowError> {
    queue(
        window,
        PresentationTarget::Dialog,
        Some(Box::new(on_presented)),
    )
}

pub fn queue_console_presentation(
    window: &slint::Window,
    on_presented: impl FnOnce(Result<(), WindowError>) + 'static,
) -> Result<(), WindowError> {
    queue(
        window,
        PresentationTarget::Console,
        Some(Box::new(on_presented)),
    )
}

pub fn queue_hud_presentation(window: &slint::Window) -> Result<(), WindowError> {
    remember_previous_foreground();
    let token = NEXT_TOKEN.get().wrapping_add(1);
    NEXT_TOKEN.set(token);
    PENDING_HUD.with(|slot| {
        *slot.borrow_mut() = Some(PendingPresentation {
            token,
            window: window.window_handle(),
            target: PresentationTarget::Hud,
            on_presented: None,
            attempts: 0,
        });
    });
    slint::Timer::single_shot(Duration::ZERO, move || dispatch_pending_hud(token));
    Ok(())
}

fn queue(
    window: &slint::Window,
    target: PresentationTarget,
    on_presented: Option<Box<dyn FnOnce(Result<(), WindowError>)>>,
) -> Result<(), WindowError> {
    let token = NEXT_TOKEN.get().wrapping_add(1);
    PENDING.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_some() {
            return Err(WindowError::Native(
                "a window presentation is already pending".into(),
            ));
        }
        NEXT_TOKEN.set(token);
        *slot = Some(PendingPresentation {
            token,
            window: window.window_handle(),
            target,
            on_presented,
            attempts: 0,
        });
        Ok(())
    })?;
    // `show()` 在 queue 返回后同步执行；延后到事件循环下一轮，等 winit 真正创建
    // 窗口后再配置样式、位置并触发呈现回调。
    slint::Timer::single_shot(Duration::ZERO, move || dispatch_pending(token));
    Ok(())
}

fn dispatch_pending(token: u64) {
    dispatch_pending_in(&PENDING, token, dispatch_pending);
}

fn dispatch_pending_hud(token: u64) {
    dispatch_pending_in(&PENDING_HUD, token, dispatch_pending_hud);
}

fn dispatch_pending_in(
    slot_key: &'static std::thread::LocalKey<RefCell<Option<PendingPresentation>>>,
    token: u64,
    retry: fn(u64),
) {
    let ready = slot_key.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(pending) = slot.as_mut() else {
            return None;
        };
        if pending.token != token {
            return None;
        }
        match hwnd_of_handle(&pending.window) {
            Ok(hwnd) => Some((slot.take(), Ok(hwnd))),
            Err(error) if pending.attempts < MAX_PRESENT_ATTEMPTS => {
                pending.attempts += 1;
                Some((None, Err(error)))
            }
            // 窗口始终没有创建：放弃原生配置，但仍执行回调让上层报错或继续。
            Err(_) => Some((
                slot.take(),
                Err(WindowError::Handle("window was not created".into())),
            )),
        }
    });
    let Some((pending, hwnd)) = ready else {
        return;
    };
    let Some(PendingPresentation {
        target,
        mut on_presented,
        ..
    }) = pending
    else {
        // HWND 尚未就绪，稍后重试。
        slint::Timer::single_shot(PRESENT_RETRY_DELAY, move || retry(token));
        return;
    };
    let outcome = match hwnd {
        Ok(hwnd) => {
            match target {
                PresentationTarget::Overlay { rect } => configure_overlay(hwnd, rect),
                PresentationTarget::Dialog => configure_dialog(hwnd),
                PresentationTarget::Console => configure_console(hwnd),
                PresentationTarget::Hud => configure_hud(hwnd),
            }
            Ok(())
        }
        Err(error) => Err(error),
    };
    if let Some(callback) = on_presented.take() {
        callback(outcome);
    }
}

pub fn cancel_queued_presentation() {
    PENDING.with(|slot| {
        slot.borrow_mut().take();
    });
    PENDING_HUD.with(|slot| {
        slot.borrow_mut().take();
    });
}

fn configure_overlay(hwnd: HWND, rect: PhysicalRect) {
    add_ex_style(hwnd, WS_EX_TOOLWINDOW as isize, WS_EX_APPWINDOW as isize);
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            rect.x,
            rect.y,
            rect.width,
            rect.height,
            SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

fn configure_dialog(hwnd: HWND) {
    add_ex_style(hwnd, WS_EX_TOOLWINDOW as isize, WS_EX_APPWINDOW as isize);
    exclude_from_capture(hwnd);
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

fn configure_console(_hwnd: HWND) {
    // 控制台在截屏期间不隐藏也不排除出截图，保持所见即所得并避免关闭动画残影。
}

fn configure_hud(hwnd: HWND) {
    add_ex_style(hwnd, WS_EX_TOOLWINDOW as isize, WS_EX_APPWINDOW as isize);
    add_ex_style(hwnd, (WS_EX_NOACTIVATE | WS_EX_TRANSPARENT) as isize, 0);
    exclude_from_capture(hwnd);
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

/// 把自身窗口从截图结果中移除；系统不支持时退回把窗口区域涂黑的旧行为。
fn exclude_from_capture(hwnd: HWND) {
    unsafe {
        if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) == 0 {
            SetWindowDisplayAffinity(hwnd, WDA_MONITOR);
        }
    }
}

fn add_ex_style(hwnd: HWND, add: isize, remove: isize) {
    unsafe {
        let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let updated = (current | add) & !remove;
        if updated != current {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, updated);
        }
    }
}

pub fn focus_window(window: &slint::Window) -> Result<(), WindowError> {
    let hwnd = hwnd_of(window)?;
    foreground(hwnd)
}

/// 激活目标窗口。`SetForegroundWindow` 会拒绝未持有前台的本进程请求，
/// 先附加到当前前台线程的输入队列再提升窗口，和 `windowctl` 的做法一致。
fn foreground(hwnd: HWND) -> Result<(), WindowError> {
    // SAFETY: 所有调用只传入本进程内有效的 HWND，附加的线程输入在返回前解除。
    unsafe {
        if IsWindow(hwnd) == 0 {
            return Err(WindowError::Native(
                "window handle is no longer valid".into(),
            ));
        }
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        let current = GetForegroundWindow();
        if current == hwnd {
            return Ok(());
        }

        let mut target_pid = 0u32;
        let target_thread = GetWindowThreadProcessId(hwnd, &mut target_pid);
        if target_thread == 0 {
            return Err(WindowError::Native("failed to query window thread".into()));
        }
        let foreground_thread = if current.is_null() {
            0
        } else {
            let mut foreground_pid = 0u32;
            GetWindowThreadProcessId(current, &mut foreground_pid)
        };
        let our_thread = GetCurrentThreadId();

        let mut attached: Vec<u32> = Vec::new();
        for thread in [foreground_thread, target_thread] {
            if thread != 0 && thread != our_thread && !attached.contains(&thread) {
                if AttachThreadInput(our_thread, thread, 1) != 0 {
                    attached.push(thread);
                }
            }
        }
        BringWindowToTop(hwnd);
        let ok = SetForegroundWindow(hwnd);
        for thread in attached {
            AttachThreadInput(our_thread, thread, 0);
        }
        if ok == 0 {
            return Err(WindowError::Native(
                "SetForegroundWindow was refused".into(),
            ));
        }
    }
    Ok(())
}

pub fn initial_cursor_position(bounds: LogicalRect, scale: f32) -> Option<(f32, f32)> {
    let mut point = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut point) } == 0 {
        return None;
    }
    Some(coords::local_cursor_position(
        bounds, scale, point.x, point.y,
    ))
}

pub fn restore_cursor() {
    // 覆盖窗口只保留系统 crosshair 光标，Windows 不全局隐藏系统光标。
}

fn remember_previous_foreground() {
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.is_null() {
        return;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(foreground, &mut pid);
    }
    if pid != 0 && pid != unsafe { GetCurrentProcessId() } {
        PREVIOUS_FOREGROUND.set(foreground);
    }
}

pub fn restore_previous_app() {
    let previous = PREVIOUS_FOREGROUND.replace(null_mut());
    if previous.is_null() {
        return;
    }
    if unsafe { IsWindow(previous) } != 0 {
        let _ = foreground(previous);
    }
}

pub fn open_screen_recording_settings() -> Result<(), WindowError> {
    // Windows 没有屏幕录制权限，不需要跳转系统设置。
    Ok(())
}

pub struct FocusObserver {
    id: u64,
    hook: HWINEVENTHOOK,
}

impl Drop for FocusObserver {
    fn drop(&mut self) {
        unsafe {
            UnhookWinEvent(self.hook);
        }
        FOCUS.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.as_ref().is_some_and(|state| state.id == self.id) {
                *slot = None;
            }
        });
    }
}

pub fn observe_focus_loss(
    window: &slint::Window,
    callback: impl Fn() + 'static,
) -> Result<FocusObserver, WindowError> {
    let hwnd = hwnd_of(window)?;
    let active = unsafe { GetForegroundWindow() == hwnd };
    let id = NEXT_FOCUS_ID.with(|cell| {
        let next = cell.get().wrapping_add(1).max(1);
        cell.set(next);
        next
    });
    FOCUS.with(|slot| {
        *slot.borrow_mut() = Some(FocusState {
            id,
            hwnd,
            active,
            fired: false,
            callback: Some(Box::new(callback)),
        });
    });
    // out-of-context 钩子的事件投递到安装线程的消息队列，Slint 的事件循环会泵消息。
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            null_mut(),
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    if hook.is_null() {
        FOCUS.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.as_ref().is_some_and(|state| state.id == id) {
                *slot = None;
            }
        });
        return Err(WindowError::Native(
            "SetWinEventHook failed to install foreground observer".into(),
        ));
    }
    Ok(FocusObserver { id, hook })
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if event != EVENT_SYSTEM_FOREGROUND {
        return;
    }
    let foreground = unsafe { GetForegroundWindow() };
    let callback = FOCUS.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(state) = slot.as_mut() else {
            return None;
        };
        if foreground == state.hwnd {
            state.active = true;
            return None;
        }
        if state.active && !state.fired {
            state.fired = true;
            return state.callback.take();
        }
        None
    });
    if let Some(callback) = callback {
        callback();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_rect_uses_target_display_scale() {
        let bounds = LogicalRect::new(-1280.0, -120.0, 1280.0, 720.0);
        let rect = PhysicalRect::from_logical(bounds, 1.5);
        assert_eq!((rect.x, rect.y), (-1920, -180));
        assert_eq!((rect.width, rect.height), (1920, 1080));
    }

    #[test]
    fn fractional_scale_rounds_to_whole_physical_pixels() {
        let bounds = LogicalRect::new(0.0, 0.0, 2048.0, 1152.0);
        let rect = PhysicalRect::from_logical(bounds, 1.25);
        assert_eq!(
            (rect.x, rect.y, rect.width, rect.height),
            (0, 0, 2560, 1440)
        );
    }
}
