//! Windows 系统托盘（`Shell_NotifyIconW`）：左键打开控制台，右键弹出菜单。
//!
//! 托盘图标运行在独立线程中，拥有隐藏的顶层窗口和消息循环，不与 Slint/winit
//! 事件循环耦合；动作通过回调发送到应用事件通道。图标由嵌入的 `.ico` 资源按系统
//! 浅色/深色任务栏主题选择，Explorer 重启后通过 `TaskbarCreated` 广播自动重新添加。

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::{
    ERROR_SUCCESS, GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT,
    NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CREATESTRUCTW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetCursorPos, GetMessageW, GetWindowLongPtrW, HICON, HMENU, MF_SEPARATOR, MF_STRING, MSG,
    PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SM_CXSMICON,
    SetForegroundWindow, SetWindowLongPtrW, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenuEx, TranslateMessage, UnregisterClassW, WM_APP, WM_CLOSE, WM_CONTEXTMENU,
    WM_DESTROY, WM_LBUTTONUP, WM_NCCREATE, WM_NCDESTROY, WM_NULL, WM_RBUTTONUP, WM_SETTINGCHANGE,
    WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};

use super::super::tray::{TrayAction, TrayError};

/// 托盘图标（深色符号，用于浅色任务栏）。
const TRAY_DARK_ICO: &[u8] = include_bytes!("../../../assets/icons/tray/windows/tray-dark.ico");
/// 托盘图标（浅色符号，用于深色任务栏）。
const TRAY_LIGHT_ICO: &[u8] = include_bytes!("../../../assets/icons/tray/windows/tray-light.ico");

const WINDOW_CLASS_NAME: &str = "SnapFlowTrayWindow";
const WINDOW_TITLE: &str = "SnapFlow Tray";
const TRAY_ICON_ID: u32 = 1;
const TRAY_CALLBACK_MESSAGE: u32 = WM_APP + 1;
const TRAY_REFRESH_MESSAGE: u32 = WM_APP + 2;
/// `NIN_KEYSELECT`（`WM_USER + 1`）；windows-sys 仅导出了 `NIN_SELECT`。
const NIN_KEYSELECT: u32 = 1025;

const MENU_OPEN_CONSOLE: u32 = 1;
const MENU_CAPTURE_CLIPBOARD: u32 = 2;
const MENU_CAPTURE_TRANSLATE: u32 = 3;
const MENU_TOGGLE_PAUSE: u32 = 4;
const MENU_QUIT: u32 = 5;

const TOOLTIP_ACTIVE: &str = "SnapFlow — 监听中";
const TOOLTIP_PAUSED: &str = "SnapFlow — 已暂停";

const ICON_DIR_HEADER_LEN: usize = 6;
const ICON_DIR_ENTRY_LEN: usize = 16;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn lock_state(state: &Mutex<TrayState>) -> MutexGuard<'_, TrayState> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct TrayState {
    paused: bool,
    tooltip: String,
}

impl TrayState {
    fn new() -> Self {
        Self {
            paused: false,
            tooltip: TOOLTIP_ACTIVE.to_string(),
        }
    }
}

/// 暂停状态对悬停提示的统一文案。
fn tooltip_for_paused(paused: bool) -> &'static str {
    if paused {
        TOOLTIP_PAUSED
    } else {
        TOOLTIP_ACTIVE
    }
}

/// 暂停状态对菜单项标签的统一文案。
fn pause_menu_label(paused: bool) -> &'static str {
    if paused {
        "恢复热键"
    } else {
        "暂停热键"
    }
}

/// 将提示文本截断到 `szTip` 的容量（最多 127 个 UTF-16 单元加结尾 NUL），
/// 且不拆分代理对。
fn encode_tooltip(text: &str) -> Vec<u16> {
    let mut units = Vec::new();
    for character in text.chars() {
        let mut buffer = [0u16; 2];
        let encoded = character.encode_utf16(&mut buffer);
        if units.len() + encoded.len() >= 128 {
            break;
        }
        units.extend_from_slice(encoded);
    }
    units
}

fn write_tooltip(destination: &mut [u16; 128], text: &str) {
    destination.fill(0);
    let encoded = encode_tooltip(text);
    destination[..encoded.len()].copy_from_slice(&encoded);
}

fn taskbar_uses_light_theme() -> bool {
    let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let value = wide("SystemUsesLightTheme");
    let mut data: u32 = 0;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: 字符串以 NUL 结尾，data/size 指向本栈帧内的有效存储。
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut data as *mut u32).cast::<c_void>(),
            &mut size,
        )
    };
    status == ERROR_SUCCESS && data != 0
}

/// 按 `SystemUsesLightTheme` 选择托盘图标资源：
/// 浅色任务栏（值 1）使用深色符号 `tray-dark.ico`，深色任务栏使用浅色符号 `tray-light.ico`。
fn icon_bytes_for_taskbar(light_taskbar: bool) -> &'static [u8] {
    if light_taskbar {
        TRAY_DARK_ICO
    } else {
        TRAY_LIGHT_ICO
    }
}

/// 从 `.ico` 目录中挑出与期望小图标尺寸最接近的帧，返回帧字节及宽高。
fn select_icon_frame(ico: &[u8], desired: i32) -> Option<(&[u8], i32, i32)> {
    if ico.len() < ICON_DIR_HEADER_LEN {
        return None;
    }
    let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
    let mut best: Option<(u32, i32, i32, &[u8])> = None;
    for index in 0..count {
        let entry_start = ICON_DIR_HEADER_LEN + index * ICON_DIR_ENTRY_LEN;
        let entry = ico.get(entry_start..entry_start + ICON_DIR_ENTRY_LEN)?;
        let width = if entry[0] == 0 {
            256
        } else {
            i32::from(entry[0])
        };
        let height = if entry[1] == 0 {
            256
        } else {
            i32::from(entry[1])
        };
        let size = u32::from_le_bytes(entry[8..12].try_into().ok()?) as usize;
        let image_offset = u32::from_le_bytes(entry[12..16].try_into().ok()?) as usize;
        let frame = ico.get(image_offset..image_offset.checked_add(size)?)?;
        let distance = (width - desired).unsigned_abs() + (height - desired).unsigned_abs();
        if best.is_none_or(|(best_distance, _, _, _)| distance < best_distance) {
            best = Some((distance, width, height, frame));
        }
    }
    best.map(|(_, width, height, frame)| (frame, width, height))
}

fn system_small_icon_size() -> i32 {
    // SAFETY: 两个查询均无指针参数；失败时回退到 96 DPI 的 16 px。
    let dpi = unsafe { GetDpiForSystem() };
    let size = if dpi == 0 {
        0
    } else {
        // SAFETY: dpi 来自系统查询，SM_CXSMICON 为常量。
        unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) }
    };
    if size > 0 { size } else { 16 }
}

fn load_icon(light_taskbar: bool) -> Result<HICON, String> {
    let ico = icon_bytes_for_taskbar(light_taskbar);
    let desired = system_small_icon_size();
    let (frame, _, _) = select_icon_frame(ico, desired)
        .ok_or_else(|| "tray icon resource contains no valid frame".to_string())?;
    // SAFETY: frame 指向嵌入的只读字节，生命周期覆盖调用；帧为 DIB 格式。
    let icon = unsafe {
        CreateIconFromResourceEx(
            frame.as_ptr(),
            frame.len() as u32,
            1,
            0x0003_0000,
            desired,
            desired,
            0,
        )
    };
    if icon.is_null() {
        // SAFETY: GetLastError 无前置条件。
        let error = unsafe { GetLastError() };
        return Err(format!("CreateIconFromResourceEx failed (error {error})"));
    }
    Ok(icon)
}

fn base_notification(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW::default();
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = TRAY_ICON_ID;
    data
}

fn remove_icon(hwnd: HWND) {
    let data = base_notification(hwnd);
    // SAFETY: hwnd 是当前托盘线程拥有的有效窗口句柄。
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

fn add_icon(hwnd: HWND, context: &TrayContext) -> Result<(), String> {
    let mut data = base_notification(hwnd);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = TRAY_CALLBACK_MESSAGE;
    data.hIcon = context.icon.get();
    let tooltip = lock_state(&context.state).tooltip.clone();
    write_tooltip(&mut data.szTip, &tooltip);
    // SAFETY: data 字段完整初始化，句柄属于当前线程。
    if unsafe { Shell_NotifyIconW(NIM_ADD, &data) } == 0 {
        // SAFETY: GetLastError 无前置条件。
        let error = unsafe { GetLastError() };
        return Err(format!("Shell_NotifyIconW(NIM_ADD) failed (error {error})"));
    }

    let mut version = base_notification(hwnd);
    version.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    // SAFETY: version 仅使用 cbSize/hWnd/uID/uVersion 字段。
    if unsafe { Shell_NotifyIconW(NIM_SETVERSION, &version) } == 0 {
        // SAFETY: GetLastError 无前置条件。
        let error = unsafe { GetLastError() };
        remove_icon(hwnd);
        return Err(format!(
            "Shell_NotifyIconW(NIM_SETVERSION) failed (error {error})"
        ));
    }
    Ok(())
}

fn update_tooltip(hwnd: HWND, context: &TrayContext) {
    let mut data = base_notification(hwnd);
    data.uFlags = NIF_TIP;
    let tooltip = lock_state(&context.state).tooltip.clone();
    write_tooltip(&mut data.szTip, &tooltip);
    // SAFETY: hwnd 有效，data 携带 NUL 结尾的提示文本。
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

fn refresh_theme_icon(hwnd: HWND, context: &TrayContext) {
    let light_taskbar = taskbar_uses_light_theme();
    if light_taskbar == context.light_taskbar.get() {
        return;
    }
    match load_icon(light_taskbar) {
        Ok(icon) => {
            let previous = context.icon.replace(icon);
            context.light_taskbar.set(light_taskbar);
            let mut data = base_notification(hwnd);
            data.uFlags = NIF_ICON;
            data.hIcon = icon;
            // SAFETY: hwnd 有效，icon 归 context 所有并在替换后释放旧句柄。
            unsafe {
                Shell_NotifyIconW(NIM_MODIFY, &data);
                if !previous.is_null() {
                    DestroyIcon(previous);
                }
            }
        }
        Err(error) => eprintln!("Warning: failed to update system tray icon: {error}"),
    }
}

fn append_menu_item(menu: HMENU, id: u32, label: &str) {
    let label = wide(label);
    // SAFETY: menu 有效，label 在调用期间存活。
    unsafe {
        AppendMenuW(menu, MF_STRING, id as usize, label.as_ptr());
    }
}

fn append_menu_separator(menu: HMENU) {
    // SAFETY: 分隔符不读取文本指针。
    unsafe {
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
    }
}

fn action_for_menu_id(id: u32) -> Option<TrayAction> {
    match id {
        MENU_OPEN_CONSOLE => Some(TrayAction::OpenConsole),
        MENU_CAPTURE_CLIPBOARD => Some(TrayAction::CaptureClipboard),
        MENU_CAPTURE_TRANSLATE => Some(TrayAction::CaptureTranslate),
        MENU_TOGGLE_PAUSE => Some(TrayAction::TogglePause),
        MENU_QUIT => Some(TrayAction::Quit),
        _ => None,
    }
}

fn show_menu(hwnd: HWND, context: &TrayContext) {
    // SAFETY: CreatePopupMenu 无前置条件，失败返回空句柄。
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }
    let paused = lock_state(&context.state).paused;
    append_menu_item(menu, MENU_OPEN_CONSOLE, "打开控制台");
    append_menu_separator(menu);
    append_menu_item(menu, MENU_CAPTURE_CLIPBOARD, "OCR 到剪贴板");
    append_menu_item(menu, MENU_CAPTURE_TRANSLATE, "OCR 到翻译窗口");
    append_menu_separator(menu);
    append_menu_item(menu, MENU_TOGGLE_PAUSE, pause_menu_label(paused));
    append_menu_separator(menu);
    append_menu_item(menu, MENU_QUIT, "退出 SnapFlow");

    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: point 为有效输出存储。
    if unsafe { GetCursorPos(&mut point) } == 0 {
        point = POINT { x: 0, y: 0 };
    }
    // SAFETY: menu 与 hwnd 均有效；TPM_RETURNCMD 让返回值直接携带菜单项 ID。
    // 弹出前设置前台窗口、关闭后补发 WM_NULL，避免点击菜单外区域时菜单不消失。
    let command = unsafe {
        SetForegroundWindow(hwnd);
        let command = TrackPopupMenuEx(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            point.x,
            point.y,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        command
    };
    // SAFETY: menu 由本函数创建且未交给其他所有者。
    unsafe {
        DestroyMenu(menu);
    }
    if let Some(action) = action_for_menu_id(command as u32) {
        (context.on_action)(action);
    }
}

struct TrayContext {
    state: Arc<Mutex<TrayState>>,
    on_action: Box<dyn Fn(TrayAction) + Send>,
    taskbar_created_message: u32,
    icon: Cell<HICON>,
    light_taskbar: Cell<bool>,
}

impl Drop for TrayContext {
    fn drop(&mut self) {
        let icon = self.icon.replace(null_mut());
        if !icon.is_null() {
            // SAFETY: icon 由 CreateIconFromResourceEx 创建且仅由本上下文持有。
            unsafe {
                DestroyIcon(icon);
            }
        }
    }
}

unsafe extern "system" fn tray_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        // SAFETY: WM_NCCREATE 的 lParam 指向 CreateWindowExW 传入的 CREATESTRUCTW。
        let create = unsafe { &*(lparam as *const CREATESTRUCTW) };
        // SAFETY: 在当前窗口的 GWLP_USERDATA 槽保存上下文指针。
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        // SAFETY: 继续交给默认窗口过程处理 WM_NCCREATE。
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }

    // SAFETY: GWLP_USERDATA 由 WM_NCCREATE 写入，WM_NCDESTROY 清除。
    let context_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayContext };
    if context_ptr.is_null() {
        // SAFETY: 默认窗口过程无额外前置条件。
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }
    if message == WM_NCDESTROY {
        // SAFETY: 窗口即将销毁，清空槽位，之后不再解引用上下文。
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        }
        // SAFETY: 默认窗口过程负责清理。
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }
    // SAFETY: 上下文由托盘线程的 Box 持有，且窗口消息只在同一线程处理；
    // 使用共享引用以允许弹出菜单的模态循环安全重入窗口过程。
    let context = unsafe { &*context_ptr };

    match message {
        WM_CLOSE => {
            // SAFETY: hwnd 属于当前线程。
            unsafe {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            remove_icon(hwnd);
            // SAFETY: 结束托盘线程的消息循环。
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        TRAY_CALLBACK_MESSAGE => {
            // NOTIFYICON_VERSION_4：lParam 低字为通知码，wParam 为光标坐标。
            let event = (lparam & 0xFFFF) as u32;
            if event == WM_CONTEXTMENU || event == WM_RBUTTONUP {
                show_menu(hwnd, context);
            } else if event == NIN_SELECT || event == NIN_KEYSELECT || event == WM_LBUTTONUP {
                (context.on_action)(TrayAction::OpenConsole);
            }
            0
        }
        TRAY_REFRESH_MESSAGE => {
            update_tooltip(hwnd, context);
            0
        }
        WM_SETTINGCHANGE => {
            refresh_theme_icon(hwnd, context);
            // SAFETY: 继续交给默认窗口过程。
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        _ if context.taskbar_created_message != 0 && message == context.taskbar_created_message => {
            if let Err(error) = add_icon(hwnd, context) {
                eprintln!("Warning: failed to re-add system tray icon: {error}");
            }
            0
        }
        // SAFETY: 其余消息交给默认窗口过程。
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn run_tray_thread(
    state: Arc<Mutex<TrayState>>,
    on_action: Box<dyn Fn(TrayAction) + Send>,
    ready: SyncSender<Result<isize, String>>,
) {
    let class_name = wide(WINDOW_CLASS_NAME);
    let window_title = wide(WINDOW_TITLE);
    let taskbar_created_name = wide("TaskbarCreated");
    // SAFETY: 空模块名获取当前可执行模块句柄。
    let hinstance = unsafe { GetModuleHandleW(null()) };

    let mut window_class: WNDCLASSEXW = unsafe { zeroed() };
    window_class.cbSize = size_of::<WNDCLASSEXW>() as u32;
    window_class.lpfnWndProc = Some(tray_window_proc);
    window_class.hInstance = hinstance;
    window_class.lpszClassName = class_name.as_ptr();

    // SAFETY: window_class 字段已初始化，class_name 在本函数周期内存活。
    let atom = unsafe { RegisterClassExW(&window_class) };
    if atom == 0 {
        // SAFETY: GetLastError 无前置条件。
        let error = unsafe { GetLastError() };
        let _ = ready.send(Err(format!("RegisterClassExW failed (error {error})")));
        return;
    }

    // SAFETY: 名称以 NUL 结尾并在调用期间存活。
    let taskbar_created_message = unsafe { RegisterWindowMessageW(taskbar_created_name.as_ptr()) };

    let light_taskbar = taskbar_uses_light_theme();
    let icon = match load_icon(light_taskbar) {
        Ok(icon) => icon,
        Err(error) => {
            // SAFETY: 窗口类刚由本线程注册。
            unsafe {
                UnregisterClassW(class_name.as_ptr(), hinstance);
            }
            let _ = ready.send(Err(error));
            return;
        }
    };
    let context_ptr = Box::into_raw(Box::new(TrayContext {
        state,
        on_action,
        taskbar_created_message,
        icon: Cell::new(icon),
        light_taskbar: Cell::new(light_taskbar),
    }));

    // SAFETY: 创建隐藏的顶层工具窗口以接收广播消息；创建失败不保留 lpCreateParams。
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name.as_ptr(),
            window_title.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinstance,
            context_ptr.cast::<c_void>(),
        )
    };
    if hwnd.is_null() {
        // SAFETY: GetLastError 无前置条件。
        let error = unsafe { GetLastError() };
        // SAFETY: CreateWindowExW 失败，上下文所有权回到本函数。
        unsafe {
            drop(Box::from_raw(context_ptr));
            UnregisterClassW(class_name.as_ptr(), hinstance);
        }
        let _ = ready.send(Err(format!("CreateWindowExW failed (error {error})")));
        return;
    }
    // SAFETY: 上下文在整个消息循环期间保持存活，且在窗口销毁后才回收。
    let context = unsafe { &*context_ptr };
    if let Err(error) = add_icon(hwnd, context) {
        // SAFETY: DestroyWindow 同步派发 WM_DESTROY/WM_NCDESTROY，不保留上下文。
        unsafe {
            DestroyWindow(hwnd);
            drop(Box::from_raw(context_ptr));
            UnregisterClassW(class_name.as_ptr(), hinstance);
        }
        let _ = ready.send(Err(error));
        return;
    }
    let _ = ready.send(Ok(hwnd as isize));

    let mut message: MSG = unsafe { zeroed() };
    loop {
        // SAFETY: message 是有效输出缓冲区，窗口属于当前线程。
        let result = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
        if result <= 0 {
            break;
        }
        // SAFETY: result > 0 表示消息已填充。
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }

    // SAFETY: 窗口已销毁且 GWLP_USERDATA 已清空，这里回收上下文唯一所有权。
    unsafe {
        drop(Box::from_raw(context_ptr));
        UnregisterClassW(class_name.as_ptr(), hinstance);
    }
}

pub struct WindowsTray {
    hwnd: isize,
    state: Arc<Mutex<TrayState>>,
    thread: Option<JoinHandle<()>>,
}

impl WindowsTray {
    pub fn install(on_action: impl Fn(TrayAction) + Send + 'static) -> Result<Self, TrayError> {
        let state = Arc::new(Mutex::new(TrayState::new()));
        let thread_state = state.clone();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<isize, String>>(1);
        let thread = thread::Builder::new()
            .name("snapflow-tray".into())
            .spawn(move || {
                run_tray_thread(thread_state, Box::new(on_action), ready_tx);
            })
            .map_err(|error| TrayError::Native(format!("failed to spawn tray thread: {error}")))?;

        match ready_rx.recv() {
            Ok(Ok(hwnd)) => Ok(Self {
                hwnd,
                state,
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(TrayError::Native(error))
            }
            Err(_) => {
                let _ = thread.join();
                Err(TrayError::Native(
                    "tray thread exited before creating the icon".into(),
                ))
            }
        }
    }

    pub fn set_paused(&self, paused: bool) {
        {
            let mut state = lock_state(&self.state);
            state.paused = paused;
            state.tooltip = tooltip_for_paused(paused).to_string();
        }
        self.request_refresh();
    }

    pub fn set_tooltip(&self, text: &str) {
        lock_state(&self.state).tooltip = text.to_string();
        self.request_refresh();
    }

    fn request_refresh(&self) {
        // SAFETY: hwnd 由托盘线程创建并保持有效直到 Drop 关闭窗口。
        unsafe {
            PostMessageW(self.hwnd as HWND, TRAY_REFRESH_MESSAGE, 0, 0);
        }
    }
}

impl Drop for WindowsTray {
    fn drop(&mut self) {
        // SAFETY: 向托盘线程的隐藏窗口发送关闭消息；窗口销毁后消息循环退出。
        unsafe {
            PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_taskbar_theme_to_icon_variant() {
        assert_eq!(icon_bytes_for_taskbar(true), TRAY_DARK_ICO);
        assert_eq!(icon_bytes_for_taskbar(false), TRAY_LIGHT_ICO);
    }

    #[test]
    fn selects_nearest_ico_frame_without_truncation() {
        let (frame, width, height) = select_icon_frame(TRAY_DARK_ICO, 24).unwrap();
        assert_eq!((width, height), (24, 24));
        let header_width = u32::from_le_bytes(frame[4..8].try_into().unwrap());
        assert_eq!(header_width, 24);
    }

    #[test]
    fn tooltip_is_truncated_without_splitting_surrogate_pairs() {
        let text = "a".repeat(126) + "😀";
        let encoded = encode_tooltip(&text);
        assert_eq!(encoded.len(), 126);
        let mut storage = [0u16; 128];
        write_tooltip(&mut storage, &text);
        assert_eq!(storage[126], 0);
        assert_eq!(storage[127], 0);
    }

    #[test]
    fn paused_state_updates_tooltip_and_menu_label() {
        assert_eq!(tooltip_for_paused(true), TOOLTIP_PAUSED);
        assert_eq!(tooltip_for_paused(false), TOOLTIP_ACTIVE);
        assert_eq!(pause_menu_label(true), "恢复热键");
        assert_eq!(pause_menu_label(false), "暂停热键");
    }
}
