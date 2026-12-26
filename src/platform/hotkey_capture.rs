//! 热键录制时的原始按键捕获。
//!
//! macOS 使用本地 NSEvent 监视器读取物理键码，避免 Option 组合键被转换
//! 成特殊字符；其他平台返回 `None`，由界面层按键事件兜底。

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedKey {
    pub token: String,
    pub alt: bool,
    /// 在 macOS 上已换算为 Slint 的语义：Ctrl 表示 Command。
    pub ctrl: bool,
    pub shift: bool,
    /// 在 macOS 上已换算为 Slint 的语义：Meta 表示 Control。
    pub meta: bool,
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ptr::NonNull;
    use std::sync::Arc;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags};

    use super::CapturedKey;

    pub struct Session {
        monitor: Retained<AnyObject>,
        _block: RcBlock<dyn Fn(NonNull<NSEvent>) -> *mut NSEvent>,
    }

    impl Drop for Session {
        fn drop(&mut self) {
            // SAFETY: monitor 来自本地事件监视器，仍在主线程移除。
            unsafe {
                NSEvent::removeMonitor(&self.monitor);
            }
        }
    }

    pub fn start(on_key: impl Fn(CapturedKey) + 'static) -> Option<Session> {
        let callback = Arc::new(on_key);
        let block = RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit 保证回调中的 NSEvent 指针有效。
            let event = unsafe { event.as_ref() };
            let flags = event.modifierFlags();
            let token = key_token(event.keyCode()).unwrap_or_default();
            let key = CapturedKey {
                token,
                alt: flags.contains(NSEventModifierFlags::Option),
                ctrl: flags.contains(NSEventModifierFlags::Command),
                shift: flags.contains(NSEventModifierFlags::Shift),
                meta: flags.contains(NSEventModifierFlags::Control),
            };
            callback(key);
            std::ptr::null_mut()
        });
        // SAFETY: 只在主线程安装本地事件监视器，block 有效；返回 null 消费该按键。
        let monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
        }?;
        Some(Session {
            monitor,
            _block: block,
        })
    }

    fn key_token(key_code: u16) -> Option<String> {
        let token = match key_code {
            0 => "a",
            1 => "s",
            2 => "d",
            3 => "f",
            4 => "h",
            5 => "g",
            6 => "z",
            7 => "x",
            8 => "c",
            9 => "v",
            11 => "b",
            12 => "q",
            13 => "w",
            14 => "e",
            15 => "r",
            16 => "y",
            17 => "t",
            18 => "1",
            19 => "2",
            20 => "3",
            21 => "4",
            22 => "6",
            23 => "5",
            24 => "=",
            25 => "9",
            26 => "7",
            27 => "-",
            28 => "8",
            29 => "0",
            30 => "]",
            31 => "o",
            32 => "u",
            33 => "[",
            34 => "i",
            35 => "p",
            37 => "l",
            38 => "j",
            39 => "'",
            40 => "k",
            41 => ";",
            42 => "\\",
            43 => ",",
            44 => "/",
            45 => "n",
            46 => "m",
            47 => ".",
            48 => "Tab",
            49 => "Space",
            50 => "`",
            51 => "Backspace",
            36 => "Enter",
            53 => "Escape",
            117 => "Delete",
            114 => "Insert",
            115 => "Home",
            119 => "End",
            116 => "PageUp",
            121 => "PageDown",
            123 => "Left",
            124 => "Right",
            125 => "Down",
            126 => "Up",
            122 => "F1",
            120 => "F2",
            99 => "F3",
            118 => "F4",
            96 => "F5",
            97 => "F6",
            98 => "F7",
            100 => "F8",
            101 => "F9",
            109 => "F10",
            103 => "F11",
            111 => "F12",
            105 => "F13",
            107 => "F14",
            113 => "F15",
            106 => "F16",
            64 => "F17",
            79 => "F18",
            80 => "F19",
            90 => "F20",
            _ => return None,
        };
        Some(token.to_string())
    }

    #[cfg(test)]
    mod tests {
        use super::key_token;

        #[test]
        fn maps_physical_key_codes_independent_of_option_layout() {
            assert_eq!(key_token(1).as_deref(), Some("s"));
            assert_eq!(key_token(53).as_deref(), Some("Escape"));
            assert_eq!(key_token(111).as_deref(), Some("F12"));
            assert_eq!(key_token(29).as_deref(), Some("0"));
            assert_eq!(key_token(250), None);
        }
    }
}

#[cfg(target_os = "macos")]
pub use platform::{Session, start};

#[cfg(not(target_os = "macos"))]
pub struct Session;

#[cfg(not(target_os = "macos"))]
pub fn start(_on_key: impl Fn(CapturedKey) + 'static) -> Option<Session> {
    None
}
