//! 全局热键的平台注册与事件分发。

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::thread;

use global_hotkey::hotkey::{Code, HotKey, Modifiers as PlatformModifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use crate::hotkey::{HotkeyAction, HotkeyBindings, Key, KeyChord, Modifiers};

#[derive(Debug, thiserror::Error)]
pub enum HotkeyRegistrationError {
    #[error("failed to initialize global hotkey manager: {0}")]
    Init(#[source] global_hotkey::Error),
    #[error("failed to register hotkey {chord} for `{field}`: {source}")]
    Register {
        field: &'static str,
        chord: KeyChord,
        #[source]
        source: global_hotkey::Error,
    },
}

/// 注册成功的全局热键；管理器在 `Drop` 时注销热键。
pub struct RegisteredHotkeys {
    _manager: GlobalHotKeyManager,
}

impl RegisteredHotkeys {
    pub fn register(bindings: &HotkeyBindings) -> Result<Self, HotkeyRegistrationError> {
        let manager = GlobalHotKeyManager::new().map_err(HotkeyRegistrationError::Init)?;
        for action in HotkeyAction::ALL {
            let chord = bindings.chord(action);
            manager.register(to_hotkey(chord)).map_err(|source| {
                HotkeyRegistrationError::Register {
                    field: action.field_name(),
                    chord,
                    source,
                }
            })?;
        }
        Ok(Self { _manager: manager })
    }
}

/// 把热键 id 映射回应用动作。
#[derive(Clone, Debug)]
pub struct HotkeyActionMap {
    actions: HashMap<u32, HotkeyAction>,
}

impl HotkeyActionMap {
    pub fn from_bindings(bindings: &HotkeyBindings) -> Self {
        let actions = HotkeyAction::ALL
            .into_iter()
            .map(|action| (to_hotkey(bindings.chord(action)).id(), action))
            .collect();
        Self { actions }
    }

    pub fn action_for(&self, event: GlobalHotKeyEvent) -> Option<HotkeyAction> {
        if event.state != HotKeyState::Pressed {
            return None;
        }
        self.actions.get(&event.id).copied()
    }
}

pub fn spawn_event_listener(
    map: Arc<RwLock<HotkeyActionMap>>,
    on_action: impl Fn(HotkeyAction) + Send + 'static,
) -> std::io::Result<()> {
    thread::Builder::new()
        .name("snapflow-hotkeys".into())
        .spawn(move || {
            let receiver = GlobalHotKeyEvent::receiver();
            while let Ok(event) = receiver.recv() {
                let action = map.read().ok().and_then(|map| map.action_for(event));
                if let Some(action) = action {
                    on_action(action);
                }
            }
        })
        .map(|_| ())
}

pub fn to_hotkey(chord: KeyChord) -> HotKey {
    let modifiers = platform_modifiers(chord.modifiers);
    HotKey::new(Some(modifiers), code_for_key(chord.key))
}

fn platform_modifiers(modifiers: Modifiers) -> PlatformModifiers {
    let mut out = PlatformModifiers::empty();
    if modifiers.control {
        out |= PlatformModifiers::CONTROL;
    }
    if modifiers.alt {
        out |= PlatformModifiers::ALT;
    }
    if modifiers.shift {
        out |= PlatformModifiers::SHIFT;
    }
    if modifiers.command {
        out |= PlatformModifiers::META;
    }
    out
}

fn code_for_key(key: Key) -> Code {
    match key {
        Key::Char(ch) => char_code(ch),
        Key::Space => Code::Space,
        Key::Enter => Code::Enter,
        Key::Escape => Code::Escape,
        Key::Tab => Code::Tab,
        Key::Backspace => Code::Backspace,
        Key::Delete => Code::Delete,
        Key::Insert => Code::Insert,
        Key::Home => Code::Home,
        Key::End => Code::End,
        Key::PageUp => Code::PageUp,
        Key::PageDown => Code::PageDown,
        Key::Up => Code::ArrowUp,
        Key::Down => Code::ArrowDown,
        Key::Left => Code::ArrowLeft,
        Key::Right => Code::ArrowRight,
        Key::Function(number) => function_code(number),
    }
}

fn char_code(ch: char) -> Code {
    match ch {
        'a' => Code::KeyA,
        'b' => Code::KeyB,
        'c' => Code::KeyC,
        'd' => Code::KeyD,
        'e' => Code::KeyE,
        'f' => Code::KeyF,
        'g' => Code::KeyG,
        'h' => Code::KeyH,
        'i' => Code::KeyI,
        'j' => Code::KeyJ,
        'k' => Code::KeyK,
        'l' => Code::KeyL,
        'm' => Code::KeyM,
        'n' => Code::KeyN,
        'o' => Code::KeyO,
        'p' => Code::KeyP,
        'q' => Code::KeyQ,
        'r' => Code::KeyR,
        's' => Code::KeyS,
        't' => Code::KeyT,
        'u' => Code::KeyU,
        'v' => Code::KeyV,
        'w' => Code::KeyW,
        'x' => Code::KeyX,
        'y' => Code::KeyY,
        'z' => Code::KeyZ,
        '0' => Code::Digit0,
        '1' => Code::Digit1,
        '2' => Code::Digit2,
        '3' => Code::Digit3,
        '4' => Code::Digit4,
        '5' => Code::Digit5,
        '6' => Code::Digit6,
        '7' => Code::Digit7,
        '8' => Code::Digit8,
        '9' => Code::Digit9,
        other => unreachable!("parser only accepts letters and digits, got {other:?}"),
    }
}

fn function_code(number: u8) -> Code {
    match number {
        1 => Code::F1,
        2 => Code::F2,
        3 => Code::F3,
        4 => Code::F4,
        5 => Code::F5,
        6 => Code::F6,
        7 => Code::F7,
        8 => Code::F8,
        9 => Code::F9,
        10 => Code::F10,
        11 => Code::F11,
        12 => Code::F12,
        13 => Code::F13,
        14 => Code::F14,
        15 => Code::F15,
        16 => Code::F16,
        17 => Code::F17,
        18 => Code::F18,
        19 => Code::F19,
        20 => Code::F20,
        21 => Code::F21,
        22 => Code::F22,
        23 => Code::F23,
        24 => Code::F24,
        other => unreachable!("parser only accepts F1-F24, got F{other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::parse_chord;

    #[test]
    fn maps_default_bindings_to_distinct_actions() {
        let bindings: HotkeyBindings = crate::hotkey::parse_bindings(&Default::default()).unwrap();
        let map = HotkeyActionMap::from_bindings(&bindings);
        let clipboard = to_hotkey(bindings.chord(HotkeyAction::OcrToClipboard));
        let translate = to_hotkey(bindings.chord(HotkeyAction::OcrToTranslate));
        assert_ne!(clipboard.id(), translate.id());
        assert_eq!(
            map.action_for(GlobalHotKeyEvent {
                id: clipboard.id(),
                state: HotKeyState::Pressed,
            }),
            Some(HotkeyAction::OcrToClipboard)
        );
        assert_eq!(
            map.action_for(GlobalHotKeyEvent {
                id: translate.id(),
                state: HotKeyState::Pressed,
            }),
            Some(HotkeyAction::OcrToTranslate)
        );
        assert_eq!(
            map.action_for(GlobalHotKeyEvent {
                id: translate.id(),
                state: HotKeyState::Released,
            }),
            None
        );
        assert_eq!(
            map.action_for(GlobalHotKeyEvent {
                id: 0,
                state: HotKeyState::Pressed,
            }),
            None
        );
    }

    #[test]
    fn maps_modifiers_and_keys() {
        let hotkey = to_hotkey(parse_chord("<C-M-S-D-F12>").unwrap());
        assert!(hotkey.mods.contains(PlatformModifiers::CONTROL));
        assert!(hotkey.mods.contains(PlatformModifiers::ALT));
        assert!(hotkey.mods.contains(PlatformModifiers::SHIFT));
        assert!(hotkey.mods.contains(PlatformModifiers::META));
        assert_eq!(hotkey.key, Code::F12);

        let letters = to_hotkey(parse_chord("<M-S-s>").unwrap());
        assert_eq!(letters.key, Code::KeyS);
        assert!(letters.mods.contains(PlatformModifiers::ALT));
        assert!(letters.mods.contains(PlatformModifiers::SHIFT));

        assert_eq!(
            code_for_key(parse_chord("<C-0>").unwrap().key),
            Code::Digit0
        );
        assert_eq!(
            code_for_key(parse_chord("<C-Left>").unwrap().key),
            Code::ArrowLeft
        );
    }
}
