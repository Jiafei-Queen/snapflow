//! macOS 菜单栏图标（NSStatusItem）：自定义菜单项通过 tag 映射到 TrayAction。

use std::cell::RefCell;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSCellImagePosition, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusBarButton, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{MainThreadMarker, NSData, NSObject, NSObjectProtocol, NSSize, NSString};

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
    static TRAY_CALLBACK: RefCell<Option<TrayCallback>> = RefCell::new(None);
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
            TRAY_CALLBACK.with(|slot| {
                if let Some(callback) = slot.borrow().as_ref() {
                    callback(action);
                }
            });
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
        TRAY_CALLBACK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(on_action));
        });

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
        status_item.setMenu(Some(&menu));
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
    }
}
