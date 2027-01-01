//! macOS 菜单栏图标（NSStatusItem）：左键打开控制台，右键/Control-点击弹出菜单，
//! 自定义菜单项通过 tag 映射到 TrayAction。

use std::cell::RefCell;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSCellImagePosition, NSEventMask, NSEventModifierFlags, NSEventType, NSImage,
    NSMenu, NSMenuItem, NSStatusBar, NSStatusBarButton, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{
    MainThreadMarker, NSData, NSObject, NSObjectProtocol, NSPoint, NSSize, NSString,
};

use super::super::tray::{TrayAction, TrayError};

const TAG_OPEN_CONSOLE: isize = 1;
const TAG_CAPTURE_CLIPBOARD: isize = 2;
const TAG_CAPTURE_TRANSLATE: isize = 3;
const TAG_TOGGLE_PAUSE: isize = 4;
const TAG_QUIT: isize = 5;

/// 36 px (@2x) template PNG rendered from `assets/icons/src/snapflow-tray-template.svg`.
/// The tray button displays it at 18 pt; template images let AppKit recolor the
/// glyph for light, dark, and tinted menu bars automatically.
const TRAY_TEMPLATE_2X: &[u8] =
    include_bytes!("../../../assets/icons/tray/macos/tray-template@2x.png");

fn tray_template_image() -> Option<Retained<NSImage>> {
    // SAFETY: the byte pointer is valid for `TRAY_TEMPLATE_2X.len()` bytes.
    let data = unsafe {
        NSData::dataWithBytes_length(TRAY_TEMPLATE_2X.as_ptr().cast(), TRAY_TEMPLATE_2X.len())
    };
    let image = NSImage::initWithData(NSImage::alloc(), &data)?;
    image.setSize(NSSize {
        width: 18.0,
        height: 18.0,
    });
    image.setTemplate(true);
    Some(image)
}

type TrayCallback = Box<dyn Fn(TrayAction)>;

thread_local! {
    static TRAY_CALLBACK: RefCell<Option<TrayCallback>> = const { RefCell::new(None) };
    /// 右键时从按钮弹出菜单；不把菜单挂到 status item 上，否则 AppKit 会拦截左键。
    static TRAY_MENU: RefCell<Option<Retained<NSMenu>>> = const { RefCell::new(None) };
}

fn invoke_action(action: TrayAction) {
    TRAY_CALLBACK.with(|slot| {
        if let Some(callback) = slot.borrow().as_ref() {
            callback(action);
        }
    });
}

fn show_menu(button: &NSStatusBarButton) {
    let menu = TRAY_MENU.with(|slot| slot.borrow().clone());
    let Some(menu) = menu else {
        return;
    };
    button.highlight(true);
    menu.popUpMenuPositioningItem_atLocation_inView(
        None,
        NSPoint {
            x: 0.0,
            y: button.bounds().size.height,
        },
        Some(button),
    );
    button.highlight(false);
}

fn action_for_tag(tag: isize) -> Option<TrayAction> {
    match tag {
        TAG_OPEN_CONSOLE => Some(TrayAction::OpenConsole),
        TAG_CAPTURE_CLIPBOARD => Some(TrayAction::CaptureClipboard),
        TAG_CAPTURE_TRANSLATE => Some(TrayAction::CaptureTranslate),
        TAG_TOGGLE_PAUSE => Some(TrayAction::TogglePause),
        TAG_QUIT => Some(TrayAction::Quit),
        _ => None,
    }
}

define_class!(
    // SAFETY: NSObject 没有子类约束；target 只由 AppKit 主线程调用。
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct TrayMenuTarget;

    unsafe impl NSObjectProtocol for TrayMenuTarget {}

    impl TrayMenuTarget {
        #[unsafe(method(handleMenuItem:))]
        fn handle_menu_item(&self, sender: &NSMenuItem) {
            let Some(action) = action_for_tag(sender.tag()) else {
                return;
            };
            invoke_action(action);
        }

        #[unsafe(method(handleButtonClick:))]
        fn handle_button_click(&self, sender: &NSStatusBarButton) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let event = NSApplication::sharedApplication(mtm).currentEvent();
            let secondary = event.is_some_and(|event| {
                let kind = event.r#type();
                let control =
                    (event.modifierFlags().0 & NSEventModifierFlags::Control.0) != 0;
                matches!(
                    kind,
                    NSEventType::RightMouseUp
                        | NSEventType::RightMouseDown
                        | NSEventType::RightMouseDragged
                ) || (control
                    && matches!(kind, NSEventType::LeftMouseUp | NSEventType::LeftMouseDown))
            });
            if secondary {
                show_menu(sender);
            } else {
                invoke_action(TrayAction::OpenConsole);
            }
        }
    }
);

impl TrayMenuTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject 的 init 签名固定。
        unsafe { msg_send![super(this), init] }
    }
}

pub struct MacosTray {
    status_item: Retained<NSStatusItem>,
    button: Retained<NSStatusBarButton>,
    pause_item: Retained<NSMenuItem>,
    _target: Retained<TrayMenuTarget>,
}

impl MacosTray {
    pub fn install(on_action: impl Fn(TrayAction) + 'static) -> Result<Self, TrayError> {
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| TrayError::Native("not on main thread".into()))?;

        let target = TrayMenuTarget::new(mtm);
        let menu = NSMenu::new(mtm);
        let empty = NSString::from_str("");

        let add_item =
            |title: &str, action: Sel, tag: isize, enabled: bool| -> Retained<NSMenuItem> {
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(title),
                        Some(action),
                        &empty,
                    )
                };
                item.setTag(tag);
                item.setEnabled(enabled);
                unsafe {
                    item.setTarget(Some(target.as_ref()));
                    item.setAction(Some(action));
                }
                menu.addItem(&item);
                item
            };
        let action = sel!(handleMenuItem:);

        add_item("打开控制台", action, TAG_OPEN_CONSOLE, true);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item("OCR 到剪贴板", action, TAG_CAPTURE_CLIPBOARD, true);
        add_item("OCR 到翻译窗口", action, TAG_CAPTURE_TRANSLATE, true);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let pause_item = add_item("暂停热键", action, TAG_TOGGLE_PAUSE, true);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add_item("退出 SnapFlow", action, TAG_QUIT, true);

        let status_item =
            NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        let button = status_item
            .button(mtm)
            .ok_or_else(|| TrayError::Native("status item has no button".into()))?;
        // 优先使用图形化模板图标；图片解码失败时回退到文本占位，保证托盘仍可用。
        if let Some(image) = tray_template_image() {
            button.setImage(Some(&image));
            button.setImagePosition(NSCellImagePosition::ImageOnly);
            button.setTitle(&NSString::from_str(""));
        } else {
            button.setTitle(&NSString::from_str("SF"));
        }
        button.setToolTip(Some(&NSString::from_str("SnapFlow — 监听中")));

        // 不设置 `status_item.menu`，由按钮 action 区分左键（打开控制台）与
        // 右键 / Control-点击（弹出菜单）。
        button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
        // SAFETY: target 是有效的 Objective-C 对象，action 是已定义的方法选择器。
        unsafe {
            button.setTarget(Some(target.as_ref()));
            button.setAction(Some(sel!(handleButtonClick:)));
        }
        TRAY_CALLBACK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(on_action));
        });
        TRAY_MENU.with(|slot| {
            *slot.borrow_mut() = Some(menu);
        });

        Ok(Self {
            status_item,
            button,
            pause_item,
            _target: target,
        })
    }

    pub fn set_paused(&self, paused: bool) {
        let title = if paused {
            "恢复热键"
        } else {
            "暂停热键"
        };
        self.pause_item.setTitle(&NSString::from_str(title));
        self.set_tooltip(if paused {
            "SnapFlow — 已暂停"
        } else {
            "SnapFlow — 监听中"
        });
    }

    pub fn set_tooltip(&self, text: &str) {
        self.button.setToolTip(Some(&NSString::from_str(text)));
    }
}

impl Drop for MacosTray {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.status_item);
        TRAY_CALLBACK.with(|slot| {
            *slot.borrow_mut() = None;
        });
        TRAY_MENU.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}
