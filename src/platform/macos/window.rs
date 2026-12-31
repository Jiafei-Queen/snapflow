//! 原生窗口行为：启动策略、首次呈现、层级、激活、焦点观察与返回此前应用。
//!
//! winit 在收到 `show()` 后先把窗口按默认属性显示到当前空间，再轮到应用层修改窗口，
//! 从别的全屏空间触发时会先播放切屏动画。这里在窗口第一次 `makeKeyAndOrderFront:`
//! 之前应用目标属性，再交给 AppKit 显示。

use std::cell::RefCell;
use std::ffi::{CStr, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use block2::RcBlock;
use objc2::Message;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSApplicationActivationPolicy, NSCursor,
    NSEvent, NSFloatingWindowLevel, NSNormalWindowLevel, NSRunningApplication,
    NSScreenSaverWindowLevel, NSWindow, NSWindowCollectionBehavior,
    NSWindowDidBecomeKeyNotification, NSWindowDidResignKeyNotification, NSWindowStyleMask,
    NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGDisplayBounds, CGMainDisplayID};
use objc2_foundation::{MainThreadMarker, NSNotification, NSNotificationCenter, NSURL};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::super::window::WindowError;
use crate::capture::LogicalRect;

type MakeKeyAndOrderFrontFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject);

thread_local! {
    static PREVIOUS_APP: RefCell<Option<objc2::rc::Retained<NSRunningApplication>>> =
        const { RefCell::new(None) };
    static PENDING_PRESENTATION: RefCell<Option<PendingPresentation>> =
        const { RefCell::new(None) };
}

static ORIGINAL_MAKE_KEY_AND_ORDER_FRONT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PRESENTATION_HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);
static CURSOR_HIDDEN: AtomicBool = AtomicBool::new(false);

enum PendingPresentation {
    Overlay {
        bounds: LogicalRect,
        on_presented: Box<dyn FnOnce(Result<(), WindowError>)>,
    },
    Dialog {
        on_presented: Box<dyn FnOnce(Result<(), WindowError>)>,
    },
    Console {
        on_presented: Box<dyn FnOnce(Result<(), WindowError>)>,
    },
    Hud,
}

fn with_window<R>(
    window: &slint::Window,
    f: impl FnOnce(&NSWindow) -> R,
) -> Result<R, WindowError> {
    let _mtm = MainThreadMarker::new()
        .ok_or_else(|| WindowError::Native("window operation not on main thread".into()))?;
    let handle = window.window_handle();
    let raw = handle
        .window_handle()
        .map_err(|error| WindowError::Handle(error.to_string()))?;
    let RawWindowHandle::AppKit(appkit) = raw.as_raw() else {
        return Err(WindowError::Handle("not an AppKit window handle".into()));
    };
    // SAFETY: AppKit 句柄指向有效 NSView，且当前在主线程。
    let view = unsafe { objc2::rc::Retained::retain(appkit.ns_view.as_ptr().cast()) }
        .ok_or_else(|| WindowError::Handle("NSView is null".into()))?;
    let ns_window = objc2_app_kit::NSView::window(&view)
        .ok_or_else(|| WindowError::Native("NSView is not attached to an NSWindow".into()))?;
    Ok(f(&ns_window))
}

fn remember_front_application() {
    let workspace = NSWorkspace::sharedWorkspace();
    let Some(front) = workspace.frontmostApplication() else {
        return;
    };
    if front.processIdentifier() == std::process::id() as i32 {
        return;
    }
    PREVIOUS_APP.with(|slot| {
        *slot.borrow_mut() = Some(front);
    });
}

pub fn prepare_app() -> Result<(), WindowError> {
    ensure_accessory_policy()?;
    install_presentation_hook()
}

fn ensure_accessory_policy() -> Result<(), WindowError> {
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| WindowError::Native("app initialization not on main thread".into()))?;
    let app = NSApplication::sharedApplication(mtm);
    if app.activationPolicy() != NSApplicationActivationPolicy::Accessory {
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }
    Ok(())
}

fn activate_app() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

fn install_presentation_hook() -> Result<(), WindowError> {
    if PRESENTATION_HOOK_INSTALLED.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let class = AnyClass::get(c"NSWindow")
        .ok_or_else(|| WindowError::Native("NSWindow class not found".into()))?;
    let selector = objc2::sel!(makeKeyAndOrderFront:);
    // SAFETY: 只在 winit 窗口类上拦截首次呈现入口，其他窗口直接转交原实现。
    unsafe {
        let method = objc2::ffi::class_getInstanceMethod(class, selector);
        if method.is_null() {
            return Err(WindowError::Native(
                "winit window is missing presentation method".into(),
            ));
        }
        let original = objc2::ffi::method_getImplementation(method).ok_or_else(|| {
            WindowError::Native("failed to read winit presentation method".into())
        })?;
        ORIGINAL_MAKE_KEY_AND_ORDER_FRONT
            .store(original as *const () as *mut c_void, Ordering::SeqCst);
        let hook: Imp =
            std::mem::transmute::<MakeKeyAndOrderFrontFn, Imp>(gated_make_key_and_order_front);
        objc2::ffi::method_setImplementation(method, hook);
    }
    Ok(())
}

unsafe extern "C-unwind" fn gated_make_key_and_order_front(
    this: *mut AnyObject,
    cmd: Sel,
    sender: *mut AnyObject,
) {
    // SAFETY: `this` 是有效的 NSWindow 实例，类名在调用期间有效。
    let class_name = unsafe { CStr::from_ptr(objc2::ffi::object_getClassName(this)) }.to_bytes();
    if !class_name.ends_with(b"WinitWindow") {
        unsafe { call_original_make_key_and_order_front(this, cmd, sender) };
        return;
    }
    let pending = PENDING_PRESENTATION.with(|slot| slot.borrow_mut().take());
    let Some(pending) = pending else {
        unsafe { call_original_make_key_and_order_front(this, cmd, sender) };
        return;
    };

    let ns_window = unsafe { &*(this as *const NSWindow) };
    match pending {
        PendingPresentation::Overlay {
            bounds,
            on_presented,
        } => {
            configure_overlay(ns_window, bounds);
            remember_front_application();
            activate_app();
            unsafe { call_original_make_key_and_order_front(this, cmd, sender) };
            if std::env::var_os("SNAPFLOW_DIAG").is_some() {
                let app_active = MainThreadMarker::new()
                    .map(|mtm| NSApplication::sharedApplication(mtm).isActive())
                    .unwrap_or(false);
                eprintln!(
                    "[win] overlay active_space={} key={} app_active={}",
                    ns_window.isOnActiveSpace(),
                    ns_window.isKeyWindow(),
                    app_active
                );
            }
            hide_system_cursor();
            on_presented(Ok(()));
        }
        PendingPresentation::Dialog { on_presented } => {
            configure_dialog(ns_window);
            remember_front_application();
            activate_app();
            unsafe { call_original_make_key_and_order_front(this, cmd, sender) };
            on_presented(Ok(()));
        }
        PendingPresentation::Console { on_presented } => {
            configure_console(ns_window);
            remember_front_application();
            activate_app();
            unsafe { call_original_make_key_and_order_front(this, cmd, sender) };
            on_presented(Ok(()));
        }
        PendingPresentation::Hud => {
            configure_hud_window(ns_window);
            ns_window.orderFrontRegardless();
        }
    }
}

unsafe fn call_original_make_key_and_order_front(
    this: *mut AnyObject,
    cmd: Sel,
    sender: *mut AnyObject,
) {
    let original = ORIGINAL_MAKE_KEY_AND_ORDER_FRONT.load(Ordering::SeqCst);
    if original.is_null() {
        return;
    }
    let original = unsafe { std::mem::transmute::<*mut c_void, MakeKeyAndOrderFrontFn>(original) };
    unsafe { original(this, cmd, sender) };
}

fn configure_overlay(ns_window: &NSWindow, bounds: LogicalRect) {
    disable_system_frame_constraint(ns_window);
    ns_window.setStyleMask(NSWindowStyleMask::Borderless);
    ns_window.setLevel(NSScreenSaverWindowLevel);
    ns_window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    ns_window.setHasShadow(false);
    ns_window.setOpaque(true);
    ns_window.setHidesOnDeactivate(false);
    ns_window.setIgnoresMouseEvents(false);
    let main_height = CGDisplayBounds(CGMainDisplayID()).size.height;
    let frame = CGRect::new(
        CGPoint::new(bounds.x, main_height - (bounds.y + bounds.height)),
        CGSize::new(bounds.width, bounds.height),
    );
    ns_window.setFrame_display(frame, true);
}

fn configure_dialog(ns_window: &NSWindow) {
    ns_window.setLevel(NSFloatingWindowLevel);
    ns_window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    ns_window.setHasShadow(true);
    ns_window.setOpaque(true);
    ns_window.setHidesOnDeactivate(false);
    ns_window.setIgnoresMouseEvents(false);
    ns_window.setMovable(true);
    ns_window.setMovableByWindowBackground(true);
}

fn configure_console(ns_window: &NSWindow) {
    ns_window.setLevel(NSNormalWindowLevel);
    ns_window.setHasShadow(true);
    ns_window.setOpaque(true);
    ns_window.setHidesOnDeactivate(false);
    ns_window.setIgnoresMouseEvents(false);
    ns_window.setMovable(true);
}

fn configure_hud_window(ns_window: &NSWindow) {
    ns_window.setLevel(NSScreenSaverWindowLevel);
    ns_window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle
            | NSWindowCollectionBehavior::CanJoinAllApplications,
    );
    ns_window.setHasShadow(true);
    ns_window.setOpaque(true);
    ns_window.setHidesOnDeactivate(false);
    ns_window.setIgnoresMouseEvents(true);
}

/// 覆盖窗口需要铺满包含菜单栏与 Dock 的整个显示器；winit 的 `is_zoomed`
/// 会临时恢复标题栏样式，NSWindow 默认约束会把窗口压回可见区域。
fn disable_system_frame_constraint(ns_window: &NSWindow) {
    static INSTALLED: AtomicBool = AtomicBool::new(false);
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    let any: &AnyObject = ns_window.as_ref();
    let class = any.class();
    let selector = objc2::sel!(constrainFrameRect:toScreen:);
    // SAFETY: 仅替换 winit 窗口子类的约束方法，类型编码沿用原方法。
    unsafe {
        let method = objc2::ffi::class_getInstanceMethod(class, selector);
        if method.is_null() {
            return;
        }
        let types = objc2::ffi::method_getTypeEncoding(method);
        if types.is_null() {
            return;
        }
        let imp: Imp = std::mem::transmute::<*const (), Imp>(unconstrained_frame_rect as *const ());
        objc2::ffi::class_replaceMethod(
            class as *const AnyClass as *mut AnyClass,
            selector,
            imp,
            types,
        );
    }
}

unsafe extern "C-unwind" fn unconstrained_frame_rect(
    _this: *mut AnyObject,
    _cmd: Sel,
    frame_rect: CGRect,
    _screen: *mut AnyObject,
) -> CGRect {
    frame_rect
}

fn hide_system_cursor() {
    if !CURSOR_HIDDEN.swap(true, Ordering::SeqCst) {
        NSCursor::hide();
    }
}

pub fn restore_cursor() {
    if CURSOR_HIDDEN.swap(false, Ordering::SeqCst) {
        NSCursor::unhide();
    }
}

/// 当前指针在覆盖窗口内的逻辑位置，用于首帧绘制自绘十字光标。
pub fn initial_cursor_position(bounds: LogicalRect, _scale: f32) -> Option<(f32, f32)> {
    let location = NSEvent::mouseLocation();
    let main_height = CGDisplayBounds(CGMainDisplayID()).size.height;
    let x = location.x - bounds.x;
    let y = main_height - location.y - bounds.y;
    Some((x as f32, y as f32))
}

pub fn queue_overlay_presentation(
    _window: &slint::Window,
    bounds: LogicalRect,
    _scale: f32,
    on_presented: impl FnOnce(Result<(), WindowError>) + 'static,
) -> Result<(), WindowError> {
    queue_pending(PendingPresentation::Overlay {
        bounds,
        on_presented: Box::new(on_presented),
    })
}

pub fn queue_dialog_presentation(
    _window: &slint::Window,
    on_presented: impl FnOnce(Result<(), WindowError>) + 'static,
) -> Result<(), WindowError> {
    queue_pending(PendingPresentation::Dialog {
        on_presented: Box::new(on_presented),
    })
}

pub fn queue_console_presentation(
    _window: &slint::Window,
    on_presented: impl FnOnce(Result<(), WindowError>) + 'static,
) -> Result<(), WindowError> {
    queue_pending(PendingPresentation::Console {
        on_presented: Box::new(on_presented),
    })
}

pub fn queue_hud_presentation(_window: &slint::Window) -> Result<(), WindowError> {
    queue_pending(PendingPresentation::Hud)
}

fn queue_pending(presentation: PendingPresentation) -> Result<(), WindowError> {
    PENDING_PRESENTATION.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_some() {
            return Err(WindowError::Native(
                "a window presentation is already pending".into(),
            ));
        }
        *slot = Some(presentation);
        Ok(())
    })
}

pub fn cancel_queued_presentation() {
    PENDING_PRESENTATION.with(|slot| {
        slot.borrow_mut().take();
    });
}

pub fn focus_window(window: &slint::Window) -> Result<(), WindowError> {
    ensure_accessory_policy()?;
    activate_app();
    with_window(window, |ns_window| {
        ns_window.makeKeyAndOrderFront(None);
    })
}

pub fn begin_window_drag(window: &slint::Window) -> Result<(), WindowError> {
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| WindowError::Native("drag is not on main thread".into()))?;
    let event = NSApplication::sharedApplication(mtm)
        .currentEvent()
        .ok_or_else(|| WindowError::Native("no current mouse event".into()))?;
    with_window(window, |ns_window| {
        ns_window.performWindowDragWithEvent(&event);
    })
}

pub fn restore_previous_app() {
    let previous = PREVIOUS_APP.with(|slot| slot.borrow_mut().take());
    if let Some(app) = previous {
        #[allow(deprecated)]
        {
            app.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
        }
    }
}

pub fn open_screen_recording_settings() -> Result<(), WindowError> {
    let url = NSURL::URLWithString(&objc2_foundation::NSString::from_str(
        "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
    ))
    .ok_or_else(|| WindowError::Native("failed to construct System Settings URL".into()))?;
    NSWorkspace::sharedWorkspace().openURL(&url);
    Ok(())
}

pub struct FocusObserver {
    center: objc2::rc::Retained<NSNotificationCenter>,
    observers: Vec<objc2::rc::Retained<AnyObject>>,
}

impl Drop for FocusObserver {
    fn drop(&mut self) {
        // SAFETY: 观察者由同一个通知中心创建，仍在主线程。
        unsafe {
            for observer in &self.observers {
                self.center.removeObserver(observer);
            }
        }
    }
}

pub fn observe_focus_loss(
    window: &slint::Window,
    callback: impl Fn() + 'static,
) -> Result<FocusObserver, WindowError> {
    let ns_window = with_window(window, |ns_window| ns_window.retain())?;
    let center = NSNotificationCenter::defaultCenter();
    let was_key = Arc::new(AtomicBool::new(ns_window.isKeyWindow()));

    let became_key = was_key.clone();
    let did_become = RcBlock::new(move |_note: std::ptr::NonNull<NSNotification>| {
        became_key.store(true, Ordering::SeqCst);
    });
    let resign_state = was_key;
    let callback = Arc::new(callback);
    let did_resign = RcBlock::new(move |_note: std::ptr::NonNull<NSNotification>| {
        if resign_state.swap(false, Ordering::SeqCst) {
            callback();
        }
    });

    // SAFETY: 观察对象是当前主线程的 NSWindow，block 在调用期间有效，通知在主队列回调。
    let observers = unsafe {
        [
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWindowDidBecomeKeyNotification),
                Some(ns_window.as_ref()),
                None,
                &did_become,
            ),
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWindowDidResignKeyNotification),
                Some(ns_window.as_ref()),
                None,
                &did_resign,
            ),
        ]
        .into_iter()
        .map(Into::into)
        .collect()
    };
    Ok(FocusObserver { center, observers })
}
