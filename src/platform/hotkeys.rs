//! 全局热键的平台注册与事件分发。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;

use global_hotkey::hotkey::{Code, HotKey, Modifiers as PlatformModifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use crate::hotkey::{HotkeyAction, HotkeyBindings, Key, KeyChord, Modifiers};
use crate::platform::contract::{
    CapturedHotkey, HotkeyCaptureGuard, HotkeyDisplayBindings, HotkeyError, HotkeyEvent,
    HotkeyEventSink, HotkeyMode, HotkeyService,
};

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
    capture_active: Arc<AtomicBool>,
    on_action: impl Fn(HotkeyAction) + Send + 'static,
) -> std::io::Result<()> {
    thread::Builder::new()
        .name("snapflow-hotkeys".into())
        .spawn(move || {
            let receiver = GlobalHotKeyEvent::receiver();
            while let Ok(event) = receiver.recv() {
                if capture_active.load(Ordering::SeqCst) {
                    continue;
                }
                let action = map.read().ok().and_then(|map| map.action_for(event));
                if let Some(action) = action {
                    on_action(action);
                }
            }
        })
        .map(|_| ())
}

trait RegistrationHandle {}

impl RegistrationHandle for RegisteredHotkeys {}

type RegisterFn = Box<dyn Fn(&HotkeyBindings) -> Result<Box<dyn RegistrationHandle>, HotkeyError>>;

#[derive(Clone, Debug, PartialEq, Eq)]
enum HotkeyActivation {
    Active,
    UserPaused,
    RegistrationFailed(String),
}

struct ManagedHotkeyInner {
    action_map: Arc<RwLock<HotkeyActionMap>>,
    capture_active: Arc<AtomicBool>,
    capture_session_id: u64,
    #[allow(dead_code)]
    native_capture: Option<crate::platform::hotkey_capture::Session>,
    sink: HotkeyEventSink,
    register: RegisterFn,
    registered: Option<Box<dyn RegistrationHandle>>,
    active_bindings: Option<HotkeyBindings>,
    activation: HotkeyActivation,
}

impl ManagedHotkeyInner {
    fn is_user_paused(&self) -> bool {
        matches!(self.activation, HotkeyActivation::UserPaused)
    }

    fn is_active(&self) -> bool {
        matches!(self.activation, HotkeyActivation::Active)
    }

    fn register_bindings(&mut self, bindings: &HotkeyBindings) -> Result<(), HotkeyError> {
        let handle = (self.register)(bindings)?;
        self.registered = Some(handle);
        Ok(())
    }

    fn restore_after_capture(&mut self, session_id: u64) -> Option<(HotkeyEventSink, HotkeyError)> {
        if self.capture_session_id != session_id {
            return None;
        }
        self.native_capture = None;
        self.capture_active.store(false, Ordering::SeqCst);
        if !self.is_active() || self.registered.is_some() {
            return None;
        }
        let bindings = self.active_bindings?;
        match self.register_bindings(&bindings) {
            Ok(()) => None,
            Err(error) => {
                self.activation = HotkeyActivation::RegistrationFailed(error.to_string());
                Some((self.sink.clone(), error))
            }
        }
    }
}

/// 基于 `global-hotkey` 与本地录键监视器的 `Managed` 热键服务（macOS / Windows / X11）。
pub struct ManagedHotkeyService {
    inner: Rc<RefCell<ManagedHotkeyInner>>,
}

impl ManagedHotkeyService {
    pub fn new(
        sink: HotkeyEventSink,
        initial_bindings: &HotkeyBindings,
    ) -> Result<Self, HotkeyError> {
        let action_map = Arc::new(RwLock::new(HotkeyActionMap::from_bindings(
            initial_bindings,
        )));
        let capture_active = Arc::new(AtomicBool::new(false));
        let service = Self::with_registrar(
            sink.clone(),
            action_map.clone(),
            capture_active.clone(),
            Box::new(|bindings| {
                RegisteredHotkeys::register(bindings)
                    .map(|registered| Box::new(registered) as Box<dyn RegistrationHandle>)
                    .map_err(|error| HotkeyError::failed(error.to_string()))
            }),
        );
        service.initialize_bindings(initial_bindings);
        let event_sink = sink.clone();
        spawn_event_listener(action_map, capture_active, move |action| {
            event_sink(HotkeyEvent::Pressed {
                action,
                activation_token: None,
            });
        })
        .map_err(|error| HotkeyError::failed(format!("failed to start hotkey thread: {error}")))?;
        sink(HotkeyEvent::Applied {
            effective: HotkeyDisplayBindings::from_bindings(initial_bindings),
        });
        Ok(service)
    }

    fn initialize_bindings(&self, initial_bindings: &HotkeyBindings) {
        let mut inner = self.inner.borrow_mut();
        inner.active_bindings = Some(*initial_bindings);
        if let Err(error) = inner.register_bindings(initial_bindings) {
            inner.activation = HotkeyActivation::RegistrationFailed(error.to_string());
        } else {
            inner.activation = HotkeyActivation::Active;
        }
    }

    fn with_registrar(
        sink: HotkeyEventSink,
        action_map: Arc<RwLock<HotkeyActionMap>>,
        capture_active: Arc<AtomicBool>,
        register: RegisterFn,
    ) -> Self {
        Self {
            inner: Rc::new(RefCell::new(ManagedHotkeyInner {
                action_map,
                capture_active,
                capture_session_id: 0,
                native_capture: None,
                sink,
                register,
                registered: None,
                active_bindings: None,
                activation: HotkeyActivation::Active,
            })),
        }
    }
}

impl HotkeyService for ManagedHotkeyService {
    fn mode(&self) -> HotkeyMode {
        HotkeyMode::Managed
    }

    fn effective_bindings(&self) -> Option<HotkeyDisplayBindings> {
        self.inner
            .borrow()
            .active_bindings
            .as_ref()
            .map(HotkeyDisplayBindings::from_bindings)
    }

    fn backend_label(&self) -> &'static str {
        "global-hotkey"
    }

    fn request_bindings(&mut self, desired: &HotkeyBindings) -> Result<(), HotkeyError> {
        let (sink, effective) = {
            let mut inner = self.inner.borrow_mut();
            if !inner.is_user_paused() {
                if inner.capture_active.load(Ordering::SeqCst) {
                    // 录键期间只验证新键位可被系统接受，保持挂起态由守卫结束时统一注册。
                    let _probe = (inner.register)(desired)?;
                    inner.activation = HotkeyActivation::Active;
                } else {
                    let previous = inner.active_bindings;
                    let was_active = inner.is_active();
                    inner.registered = None;
                    if let Err(error) = inner.register_bindings(desired) {
                        let failed = if was_active {
                            previous.and_then(|previous| {
                                inner
                                    .register_bindings(&previous)
                                    .err()
                                    .map(|rollback_error| {
                                        inner.activation = HotkeyActivation::RegistrationFailed(
                                            rollback_error.to_string(),
                                        );
                                        (inner.sink.clone(), rollback_error)
                                    })
                            })
                        } else {
                            None
                        };
                        drop(inner);
                        if let Some((sink, rollback_error)) = failed {
                            sink(HotkeyEvent::Failed {
                                error: rollback_error,
                            });
                        }
                        return Err(error);
                    }
                    inner.activation = HotkeyActivation::Active;
                }
            }
            if let Ok(mut guard) = inner.action_map.write() {
                *guard = HotkeyActionMap::from_bindings(desired);
            }
            inner.active_bindings = Some(*desired);
            (inner.sink.clone(), *desired)
        };
        sink(HotkeyEvent::Applied {
            effective: HotkeyDisplayBindings::from_bindings(&effective),
        });
        Ok(())
    }

    fn configure(&mut self) -> Result<(), HotkeyError> {
        Err(HotkeyError::unsupported(
            "system hotkey configuration UI is not used in Managed mode",
        ))
    }

    fn pause_supported(&self) -> bool {
        true
    }

    fn set_paused(&mut self, paused: bool) -> Result<(), HotkeyError> {
        let mut inner = self.inner.borrow_mut();
        if paused {
            inner.registered = None;
            inner.activation = HotkeyActivation::UserPaused;
            return Ok(());
        }
        if inner.is_active() && inner.registered.is_some() {
            return Ok(());
        }
        if !inner.capture_active.load(Ordering::SeqCst)
            && let Some(bindings) = inner.active_bindings
        {
            inner.register_bindings(&bindings)?;
        }
        inner.activation = HotkeyActivation::Active;
        Ok(())
    }

    fn is_paused(&self) -> bool {
        !self.inner.borrow().is_active()
    }

    fn startup_error(&self) -> Option<String> {
        match &self.inner.borrow().activation {
            HotkeyActivation::RegistrationFailed(reason) => Some(reason.clone()),
            HotkeyActivation::Active | HotkeyActivation::UserPaused => None,
        }
    }

    fn capture_supported(&self) -> bool {
        true
    }

    fn begin_capture(
        &mut self,
        _action: HotkeyAction,
        on_key: Box<dyn Fn(CapturedHotkey) + Send + 'static>,
    ) -> Result<HotkeyCaptureGuard, HotkeyError> {
        let session_id = {
            let mut inner = self.inner.borrow_mut();
            inner.capture_session_id = inner.capture_session_id.wrapping_add(1).max(1);
            // 先释放旧的本地监听器，避免 macOS 同时存在两个 NSEvent 监听。
            inner.native_capture = None;
            inner.capture_active.store(true, Ordering::SeqCst);
            if inner.is_active() {
                inner.registered = None;
            }
            inner.capture_session_id
        };
        let native_session = crate::platform::hotkey_capture::start(move |key| {
            on_key(CapturedHotkey {
                token: key.token,
                alt: key.alt,
                ctrl: key.ctrl,
                shift: key.shift,
                meta: key.meta,
            });
        });
        {
            let mut inner = self.inner.borrow_mut();
            if inner.capture_session_id == session_id {
                inner.native_capture = native_session;
            }
        }
        let weak = Rc::downgrade(&self.inner);
        Ok(HotkeyCaptureGuard::new(move || {
            let failed = weak
                .upgrade()
                .and_then(|inner| inner.borrow_mut().restore_after_capture(session_id));
            if let Some((sink, error)) = failed {
                sink(HotkeyEvent::Failed { error });
            }
        }))
    }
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

    struct DummyHandle;
    impl RegistrationHandle for DummyHandle {}

    #[test]
    fn managed_hotkey_service_handles_pause_capture_and_rollback() {
        use std::sync::Mutex;

        let default_bindings = crate::hotkey::parse_bindings(&Default::default()).unwrap();
        let alt_bindings = crate::hotkey::parse_bindings(&crate::config::HotkeysConfig {
            ocr_to_clipboard: "<C-M-1>".into(),
            ocr_to_translate: "<C-M-2>".into(),
        })
        .unwrap();

        let events: Arc<Mutex<Vec<HotkeyEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let fail_next = Arc::new(AtomicBool::new(false));
        let register_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let events_sink = events.clone();
        let fail_for_reg = fail_next.clone();
        let count_for_reg = register_count.clone();
        let mut service = ManagedHotkeyService::with_registrar(
            Arc::new(move |event| events_sink.lock().unwrap().push(event)),
            Arc::new(RwLock::new(HotkeyActionMap::from_bindings(
                &default_bindings,
            ))),
            Arc::new(AtomicBool::new(false)),
            Box::new(move |_| {
                if fail_for_reg.swap(false, Ordering::SeqCst) {
                    return Err(HotkeyError::failed("already in use"));
                }
                count_for_reg.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(DummyHandle) as Box<dyn RegistrationHandle>)
            }),
        );

        assert_eq!(service.mode(), HotkeyMode::Managed);
        assert!(service.pause_supported());
        assert!(service.capture_supported());

        // 首次应用绑定成功并发出 Applied。
        service.request_bindings(&default_bindings).unwrap();
        assert_eq!(register_count.load(Ordering::SeqCst), 1);
        assert!(matches!(
            events.lock().unwrap().last(),
            Some(HotkeyEvent::Applied { .. })
        ));

        // 录键期间挂起热键，守卫释放后自动恢复。
        {
            let _guard = service
                .begin_capture(HotkeyAction::OcrToClipboard, Box::new(|_| {}))
                .unwrap();
            assert!(service.inner.borrow().registered.is_none());
            assert!(service.inner.borrow().capture_active.load(Ordering::SeqCst));
        }
        assert!(service.inner.borrow().registered.is_some());
        assert!(!service.inner.borrow().capture_active.load(Ordering::SeqCst));
        assert_eq!(register_count.load(Ordering::SeqCst), 2);

        // 注册新键位失败时回滚到原绑定。
        fail_next.store(true, Ordering::SeqCst);
        assert!(service.request_bindings(&alt_bindings).is_err());
        assert!(service.inner.borrow().registered.is_some());
        assert_eq!(
            service.inner.borrow().active_bindings,
            Some(default_bindings)
        );

        // 暂停与恢复。
        service.set_paused(true).unwrap();
        assert!(service.inner.borrow().registered.is_none());
        service.set_paused(false).unwrap();
        assert!(service.inner.borrow().registered.is_some());
    }

    #[test]
    fn switching_capture_guard_does_not_restore_hotkeys_early() {
        let default_bindings = crate::hotkey::parse_bindings(&Default::default()).unwrap();
        let register_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count_for_reg = register_count.clone();
        let mut service = ManagedHotkeyService::with_registrar(
            Arc::new(|_| {}),
            Arc::new(RwLock::new(HotkeyActionMap::from_bindings(
                &default_bindings,
            ))),
            Arc::new(AtomicBool::new(false)),
            Box::new(move |_| {
                count_for_reg.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(DummyHandle) as Box<dyn RegistrationHandle>)
            }),
        );
        service.request_bindings(&default_bindings).unwrap();
        assert_eq!(register_count.load(Ordering::SeqCst), 1);

        let guard_a = service
            .begin_capture(HotkeyAction::OcrToClipboard, Box::new(|_| {}))
            .unwrap();
        let guard_b = service
            .begin_capture(HotkeyAction::OcrToTranslate, Box::new(|_| {}))
            .unwrap();
        // 旧守卫在新守卫之后释放，不得关闭新会话的录制保护或重新注册热键。
        drop(guard_a);
        assert!(service.inner.borrow().capture_active.load(Ordering::SeqCst));
        assert!(service.inner.borrow().registered.is_none());
        assert_eq!(register_count.load(Ordering::SeqCst), 1);

        drop(guard_b);
        assert!(!service.inner.borrow().capture_active.load(Ordering::SeqCst));
        assert!(service.inner.borrow().registered.is_some());
        assert_eq!(register_count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn request_bindings_during_capture_keeps_hotkeys_suspended_until_guard_drops() {
        use std::sync::Mutex;

        let default_bindings = crate::hotkey::parse_bindings(&Default::default()).unwrap();
        let alt_bindings = crate::hotkey::parse_bindings(&crate::config::HotkeysConfig {
            ocr_to_clipboard: "<C-M-1>".into(),
            ocr_to_translate: "<C-M-2>".into(),
        })
        .unwrap();

        let fail_all = Arc::new(AtomicBool::new(false));
        let fail_for_reg = fail_all.clone();
        let events: Arc<Mutex<Vec<HotkeyEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_sink = events.clone();

        let mut service = ManagedHotkeyService::with_registrar(
            Arc::new(move |event| events_sink.lock().unwrap().push(event)),
            Arc::new(RwLock::new(HotkeyActionMap::from_bindings(
                &default_bindings,
            ))),
            Arc::new(AtomicBool::new(false)),
            Box::new(move |_| {
                if fail_for_reg.load(Ordering::SeqCst) {
                    return Err(HotkeyError::failed("in use"));
                }
                Ok(Box::new(DummyHandle) as Box<dyn RegistrationHandle>)
            }),
        );
        service.request_bindings(&default_bindings).unwrap();

        {
            let _guard = service
                .begin_capture(HotkeyAction::OcrToClipboard, Box::new(|_| {}))
                .unwrap();

            // 录键期新键位失败时，不得提前把旧热键注册回系统。
            fail_all.store(true, Ordering::SeqCst);
            assert!(service.request_bindings(&alt_bindings).is_err());
            assert!(service.inner.borrow().registered.is_none());
            assert!(!service.is_paused());
            assert_eq!(
                service.inner.borrow().active_bindings,
                Some(default_bindings)
            );

            // 录键期新键位通过探测后仍保持挂起，等守卫释放时再正式注册。
            fail_all.store(false, Ordering::SeqCst);
            service.request_bindings(&alt_bindings).unwrap();
            assert!(service.inner.borrow().registered.is_none());
            assert_eq!(service.inner.borrow().active_bindings, Some(alt_bindings));
        }

        assert!(service.inner.borrow().registered.is_some());
        assert_eq!(service.inner.borrow().active_bindings, Some(alt_bindings));

        // 非录键期若新键位和回滚原键位均失败，必须进入 RegistrationFailed 并发射 Failed 事件。
        fail_all.store(true, Ordering::SeqCst);
        assert!(service.request_bindings(&default_bindings).is_err());
        assert!(service.is_paused());
        assert!(service.startup_error().is_some());
        assert!(matches!(
            events.lock().unwrap().last(),
            Some(HotkeyEvent::Failed { .. })
        ));
    }

    #[test]
    fn startup_registration_failure_degrades_and_recovers_on_rebind_or_resume() {
        let default_bindings = crate::hotkey::parse_bindings(&Default::default()).unwrap();
        let alt_bindings = crate::hotkey::parse_bindings(&crate::config::HotkeysConfig {
            ocr_to_clipboard: "<C-M-1>".into(),
            ocr_to_translate: "<C-M-2>".into(),
        })
        .unwrap();

        let occupied = Arc::new(AtomicBool::new(true));
        let occupied_for_reg = occupied.clone();
        let register_attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempts_for_reg = register_attempts.clone();

        let mut service = ManagedHotkeyService::with_registrar(
            Arc::new(|_| {}),
            Arc::new(RwLock::new(HotkeyActionMap::from_bindings(
                &default_bindings,
            ))),
            Arc::new(AtomicBool::new(false)),
            Box::new(move |bindings| {
                attempts_for_reg.fetch_add(1, Ordering::SeqCst);
                if occupied_for_reg.load(Ordering::SeqCst) && *bindings == default_bindings {
                    return Err(HotkeyError::failed("Alt+Shift+S already registered"));
                }
                Ok(Box::new(DummyHandle) as Box<dyn RegistrationHandle>)
            }),
        );

        service.initialize_bindings(&default_bindings);
        assert!(service.is_paused());
        assert!(
            service
                .startup_error()
                .is_some_and(|err| err.contains("already registered"))
        );
        assert!(service.inner.borrow().registered.is_none());

        // 启动注册失败后，在设置页更换未冲突键位必须真实尝试注册并恢复为 Active。
        service.request_bindings(&alt_bindings).unwrap();
        assert!(!service.is_paused());
        assert!(service.startup_error().is_none());
        assert!(service.inner.borrow().registered.is_some());
        assert_eq!(service.inner.borrow().active_bindings, Some(alt_bindings));

        // 用户手动暂停期间修改键位不触发 OS 注册（保留保存失败回滚语义）。
        service.set_paused(true).unwrap();
        let before = register_attempts.load(Ordering::SeqCst);
        service.request_bindings(&default_bindings).unwrap();
        assert_eq!(register_attempts.load(Ordering::SeqCst), before);
        assert!(service.is_paused());
        assert!(service.startup_error().is_none());

        // 重新进入注册失败态后，冲突解除时通过 set_paused(false) 也可恢复。
        service.initialize_bindings(&default_bindings);
        assert!(service.startup_error().is_some());
        occupied.store(false, Ordering::SeqCst);
        service.set_paused(false).unwrap();
        assert!(!service.is_paused());
        assert!(service.startup_error().is_none());
        assert!(service.inner.borrow().registered.is_some());
    }
}
