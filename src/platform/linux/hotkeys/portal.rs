//! XDG Desktop Portal `GlobalShortcuts` 快捷键后端（KDE / GNOME / Hyprland Wayland）。
//!
//! 全部阻塞 D-Bus 调用运行在专用线程上，不引入 tokio；
//! 门户接口或后端缺失时返回 `HotkeyError::Unavailable` 供平台层回退，不弹出空白对话框。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{MatchRule, message::Type as MessageType};

use crate::hotkey::{HotkeyAction, HotkeyBindings, Key, KeyChord};
use crate::platform::contract::{
    APP_ID, CapturedHotkey, HotkeyCaptureGuard, HotkeyDisplayBindings, HotkeyError, HotkeyEvent,
    HotkeyEventSink, HotkeyMode, HotkeyService,
};
use crate::platform::linux::diag;
use crate::platform::linux::session::DesktopEnvironment;

const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const GLOBAL_SHORTCUTS_IFACE: &str = "org.freedesktop.portal.GlobalShortcuts";
const HOST_REGISTRY_IFACE: &str = "org.freedesktop.host.portal.Registry";
const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
const SESSION_IFACE: &str = "org.freedesktop.portal.Session";

const ACTION_CLIPBOARD_ID: &str = "ocr_to_clipboard";
const ACTION_TRANSLATE_ID: &str = "ocr_to_translate";

const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

static TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

enum WorkerCommand {
    Bind(HotkeyBindings),
    Configure,
    Close,
}

/// 将 SnapFlow 键位转为 XDG Shortcuts 规范的 `preferred_trigger` 字符串（如 `ALT+SHIFT+s`）。
pub fn format_portal_trigger(chord: KeyChord) -> String {
    let mut parts: Vec<String> = Vec::new();
    if chord.modifiers.control {
        parts.push("CTRL".into());
    }
    if chord.modifiers.alt {
        parts.push("ALT".into());
    }
    if chord.modifiers.shift {
        parts.push("SHIFT".into());
    }
    if chord.modifiers.command {
        parts.push("LOGO".into());
    }
    parts.push(portal_key_name(chord.key));
    parts.join("+")
}

fn portal_key_name(key: Key) -> String {
    match key {
        Key::Char(ch) => ch.to_ascii_lowercase().to_string(),
        Key::Space => "space".into(),
        Key::Enter => "Return".into(),
        Key::Escape => "Escape".into(),
        Key::Tab => "Tab".into(),
        Key::Backspace => "BackSpace".into(),
        Key::Delete => "Delete".into(),
        Key::Insert => "Insert".into(),
        Key::Home => "Home".into(),
        Key::End => "End".into(),
        Key::PageUp => "Page_Up".into(),
        Key::PageDown => "Page_Down".into(),
        Key::Up => "Up".into(),
        Key::Down => "Down".into(),
        Key::Left => "Left".into(),
        Key::Right => "Right".into(),
        Key::Function(number) => format!("F{number}"),
    }
}

/// 解析门户返回的 shortcuts 列表 `a(sa{sv})` 中的实际生效快捷键描述。
pub fn parse_effective_shortcuts(
    entries: &[(String, HashMap<String, String>)],
) -> HotkeyDisplayBindings {
    let mut clipboard = None;
    let mut translate = None;
    for (id, props) in entries {
        let description = props
            .get("trigger_description")
            .map(String::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(ToString::to_string);
        match id.as_str() {
            ACTION_CLIPBOARD_ID => clipboard = description,
            ACTION_TRANSLATE_ID => translate = description,
            _ => {}
        }
    }
    HotkeyDisplayBindings {
        ocr_to_clipboard: clipboard.unwrap_or_else(|| "未绑定".into()),
        ocr_to_translate: translate.unwrap_or_else(|| "未绑定".into()),
    }
}

fn action_from_id(id: &str) -> Option<HotkeyAction> {
    match id {
        ACTION_CLIPBOARD_ID => Some(HotkeyAction::OcrToClipboard),
        ACTION_TRANSLATE_ID => Some(HotkeyAction::OcrToTranslate),
        _ => None,
    }
}

/// 门户返回码分类（0 成功，1 用户取消，2 其他错误）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortalResponseCode {
    Success,
    Cancelled,
    Other(u32),
}

impl From<u32> for PortalResponseCode {
    fn from(code: u32) -> Self {
        match code {
            0 => Self::Success,
            1 => Self::Cancelled,
            other => Self::Other(other),
        }
    }
}

pub struct PortalHotkeyService {
    version: u32,
    paused: Arc<AtomicBool>,
    effective: Arc<Mutex<HotkeyDisplayBindings>>,
    commands: mpsc::Sender<WorkerCommand>,
    desired: HotkeyBindings,
}

fn should_bind_on_startup(desktop: &DesktopEnvironment, has_persisted: bool) -> bool {
    !has_persisted || *desktop == DesktopEnvironment::Kde
}

impl PortalHotkeyService {
    pub fn connect(
        sink: HotkeyEventSink,
        initial_bindings: &HotkeyBindings,
        desktop: &DesktopEnvironment,
    ) -> Result<Self, HotkeyError> {
        let started = Instant::now();
        let (init_tx, init_rx) = mpsc::channel();
        let init_bindings = *initial_bindings;
        thread::Builder::new()
            .name("snapflow-portal-probe".into())
            .spawn(move || {
                let result = create_portal_session();
                let _ = init_tx.send(result);
            })
            .map_err(|error| {
                HotkeyError::failed(format!("failed to spawn portal probe: {error}"))
            })?;

        let (conn, version, session_handle, existing_effective) =
            match init_rx.recv_timeout(PROBE_TIMEOUT) {
                Ok(Ok(info)) => info,
                Ok(Err(error)) => {
                    diag::log_call(
                        "portal",
                        "GlobalShortcuts.CreateSession",
                        started.elapsed(),
                        "unavailable",
                    );
                    return Err(error);
                }
                Err(_) => {
                    diag::log_call(
                        "portal",
                        "GlobalShortcuts.CreateSession",
                        started.elapsed(),
                        "timeout",
                    );
                    return Err(HotkeyError::unavailable(
                        "xdg-desktop-portal GlobalShortcuts timed out during session setup",
                    ));
                }
            };

        diag::log_call(
            "portal",
            "GlobalShortcuts.CreateSession",
            started.elapsed(),
            &format!("ok v{version}"),
        );

        let initial_effective =
            existing_effective
                .clone()
                .unwrap_or_else(|| HotkeyDisplayBindings {
                    ocr_to_clipboard: "等待桌面确认…".into(),
                    ocr_to_translate: "等待桌面确认…".into(),
                });
        let paused = Arc::new(AtomicBool::new(false));
        let effective = Arc::new(Mutex::new(initial_effective.clone()));

        spawn_signal_listener(
            conn.clone(),
            session_handle.clone(),
            paused.clone(),
            effective.clone(),
            sink.clone(),
        )?;

        let (cmd_tx, cmd_rx) = mpsc::channel();
        spawn_command_worker(
            conn,
            version,
            session_handle,
            effective.clone(),
            sink.clone(),
            cmd_rx,
        )?;

        let has_persisted = existing_effective.is_some();
        if let Some(existing) = existing_effective {
            sink(HotkeyEvent::Applied {
                effective: existing,
            });
        }
        // xdg-desktop-portal-kde 在新会话里只有 BindShortcuts 才会重新激活
        // KGlobalAccel 动作；其他门户已有持久化绑定时不主动重绑，避免重复弹窗。
        if should_bind_on_startup(desktop, has_persisted) {
            let _ = cmd_tx.send(WorkerCommand::Bind(init_bindings));
        }

        Ok(Self {
            version,
            paused,
            effective,
            commands: cmd_tx,
            desired: init_bindings,
        })
    }
}

impl Drop for PortalHotkeyService {
    fn drop(&mut self) {
        let _ = self.commands.send(WorkerCommand::Close);
    }
}

impl HotkeyService for PortalHotkeyService {
    fn mode(&self) -> HotkeyMode {
        HotkeyMode::Managed
    }

    fn effective_bindings(&self) -> Option<HotkeyDisplayBindings> {
        self.effective.lock().ok().map(|guard| guard.clone())
    }

    fn backend_label(&self) -> &'static str {
        "portal"
    }

    fn request_bindings(&mut self, desired: &HotkeyBindings) -> Result<(), HotkeyError> {
        self.desired = *desired;
        self.commands
            .send(WorkerCommand::Bind(*desired))
            .map_err(|_| HotkeyError::unavailable("GlobalShortcuts portal worker stopped"))
    }

    fn configure_supported(&self) -> bool {
        true
    }

    fn configure(&mut self) -> Result<(), HotkeyError> {
        if self.version >= 2 {
            self.commands
                .send(WorkerCommand::Configure)
                .map_err(|_| HotkeyError::unavailable("GlobalShortcuts portal worker stopped"))
        } else {
            self.commands
                .send(WorkerCommand::Bind(self.desired))
                .map_err(|_| HotkeyError::unavailable("GlobalShortcuts portal worker stopped"))
        }
    }

    fn pause_supported(&self) -> bool {
        true
    }

    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    fn set_paused(&mut self, paused: bool) -> Result<(), HotkeyError> {
        self.paused.store(paused, Ordering::SeqCst);
        Ok(())
    }

    fn capture_supported(&self) -> bool {
        false
    }

    fn begin_capture(
        &mut self,
        _action: HotkeyAction,
        _on_key: Box<dyn Fn(CapturedHotkey) + Send + 'static>,
    ) -> Result<HotkeyCaptureGuard, HotkeyError> {
        Err(HotkeyError::unsupported(
            "GlobalShortcuts portal manages key binding through the desktop dialog",
        ))
    }
}

fn next_token(prefix: &str) -> String {
    let seq = TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("snapflow_{}_{}_{}", prefix, std::process::id(), seq)
}

fn request_object_path(conn: &Connection, handle_token: &str) -> Result<String, HotkeyError> {
    let unique = conn
        .unique_name()
        .ok_or_else(|| HotkeyError::unavailable("D-Bus connection has no unique name"))?;
    let sender = unique.as_str().trim_start_matches(':').replace('.', "_");
    Ok(format!(
        "/org/freedesktop/portal/desktop/request/{sender}/{handle_token}"
    ))
}

fn register_host_app_id(conn: &Connection) {
    let started = Instant::now();
    let result = (|| -> Result<(), zbus::Error> {
        let registry = Proxy::new(conn, PORTAL_BUS, PORTAL_PATH, HOST_REGISTRY_IFACE)?;
        let options: HashMap<&str, Value<'_>> = HashMap::new();
        registry.call_method("Register", &(APP_ID, options))?;
        Ok(())
    })();
    match result {
        Ok(()) => diag::log_call("portal", "host.Registry.Register", started.elapsed(), "ok"),
        Err(error) => diag::log_info(
            "portal",
            &format!(
                "host app registry unavailable or already set ({error}); continuing with portal session"
            ),
        ),
    }
}

fn create_portal_session() -> Result<
    (
        Connection,
        u32,
        OwnedObjectPath,
        Option<HotkeyDisplayBindings>,
    ),
    HotkeyError,
> {
    let conn = Connection::session().map_err(|error| {
        HotkeyError::unavailable(format!("cannot connect to session D-Bus: {error}"))
    })?;
    // 从终端直接启动时 xdg-desktop-portal 无法从 systemd/desktop 启动上下文推导 app id，
    // 需要在同一连接上先注册宿主 app id，否则 GlobalShortcuts.CreateSession 返回 NotAllowed。
    register_host_app_id(&conn);
    let portal =
        Proxy::new(&conn, PORTAL_BUS, PORTAL_PATH, GLOBAL_SHORTCUTS_IFACE).map_err(|error| {
            HotkeyError::unavailable(format!("GlobalShortcuts portal proxy failed: {error}"))
        })?;
    let version: u32 = portal.get_property("version").map_err(|error| {
        HotkeyError::unavailable(format!(
            "xdg-desktop-portal GlobalShortcuts interface not available: {error}"
        ))
    })?;
    if version == 0 {
        return Err(HotkeyError::unavailable(
            "xdg-desktop-portal GlobalShortcuts reported version 0",
        ));
    }

    let handle_token = next_token("req");
    let session_token = next_token("sess");
    let req_path = request_object_path(&conn, &handle_token)?;
    let req_proxy = Proxy::new(&conn, PORTAL_BUS, req_path.as_str(), REQUEST_IFACE)
        .map_err(|error| HotkeyError::failed(format!("request proxy failed: {error}")))?;
    let mut responses = req_proxy
        .receive_signal("Response")
        .map_err(|error| HotkeyError::failed(format!("subscribe Response failed: {error}")))?;

    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from(handle_token.as_str()));
    options.insert("session_handle_token", Value::from(session_token.as_str()));

    portal
        .call_method("CreateSession", &(options,))
        .map_err(|error| {
            HotkeyError::unavailable(format!("GlobalShortcuts.CreateSession failed: {error}"))
        })?;

    let signal = responses.next().ok_or_else(|| {
        HotkeyError::unavailable("GlobalShortcuts.CreateSession response stream closed")
    })?;
    let (code, results): (u32, HashMap<String, OwnedValue>) = signal
        .body()
        .deserialize()
        .map_err(|error| HotkeyError::failed(format!("invalid CreateSession response: {error}")))?;
    match PortalResponseCode::from(code) {
        PortalResponseCode::Success => {}
        PortalResponseCode::Cancelled => {
            return Err(HotkeyError::cancelled(
                "user cancelled GlobalShortcuts session",
            ));
        }
        PortalResponseCode::Other(other) => {
            return Err(HotkeyError::unavailable(format!(
                "GlobalShortcuts.CreateSession returned code {other}"
            )));
        }
    }
    let session_handle = extract_session_handle(&results)?;
    let existing = list_shortcuts(&conn, &portal, &session_handle)
        .ok()
        .flatten();
    Ok((conn, version, session_handle, existing))
}

fn extract_session_handle(
    results: &HashMap<String, OwnedValue>,
) -> Result<OwnedObjectPath, HotkeyError> {
    let value = results
        .get("session_handle")
        .ok_or_else(|| HotkeyError::failed("CreateSession response missing session_handle"))?;
    if let Ok(path) = OwnedObjectPath::try_from(value.clone()) {
        return Ok(path);
    }
    if let Ok(text) = String::try_from(value.clone()) {
        return OwnedObjectPath::try_from(text)
            .map_err(|error| HotkeyError::failed(format!("invalid session_handle path: {error}")));
    }
    Err(HotkeyError::failed(
        "CreateSession response session_handle has unexpected type",
    ))
}

fn list_shortcuts(
    conn: &Connection,
    portal: &Proxy<'_>,
    session_handle: &OwnedObjectPath,
) -> Result<Option<HotkeyDisplayBindings>, HotkeyError> {
    let handle_token = next_token("list");
    let req_path = request_object_path(conn, &handle_token)?;
    let req_proxy = Proxy::new(conn, PORTAL_BUS, req_path.as_str(), REQUEST_IFACE)
        .map_err(|error| HotkeyError::failed(error.to_string()))?;
    let mut responses = req_proxy
        .receive_signal("Response")
        .map_err(|error| HotkeyError::failed(error.to_string()))?;

    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from(handle_token.as_str()));

    portal
        .call_method("ListShortcuts", &(session_handle, options))
        .map_err(|error| HotkeyError::failed(format!("ListShortcuts failed: {error}")))?;

    let Some(signal) = responses.next() else {
        return Ok(None);
    };
    let (code, results): (u32, HashMap<String, OwnedValue>) = signal
        .body()
        .deserialize()
        .map_err(|error| HotkeyError::failed(format!("invalid ListShortcuts response: {error}")))?;
    if PortalResponseCode::from(code) != PortalResponseCode::Success {
        return Ok(None);
    }
    let entries = extract_shortcuts_from_results(&results);
    let has_both = entries.iter().any(|(id, _)| id == ACTION_CLIPBOARD_ID)
        && entries.iter().any(|(id, _)| id == ACTION_TRANSLATE_ID);
    if has_both {
        Ok(Some(parse_effective_shortcuts(&entries)))
    } else {
        Ok(None)
    }
}

fn bind_shortcuts(
    conn: &Connection,
    portal: &Proxy<'_>,
    session_handle: &OwnedObjectPath,
    bindings: &HotkeyBindings,
) -> Result<Option<HotkeyDisplayBindings>, HotkeyError> {
    let started = Instant::now();
    let handle_token = next_token("bind");
    let req_path = request_object_path(conn, &handle_token)?;
    let req_proxy = Proxy::new(conn, PORTAL_BUS, req_path.as_str(), REQUEST_IFACE)
        .map_err(|error| HotkeyError::failed(error.to_string()))?;
    let mut responses = req_proxy
        .receive_signal("Response")
        .map_err(|error| HotkeyError::failed(error.to_string()))?;

    let clip_trigger = format_portal_trigger(bindings.ocr_to_clipboard);
    let trans_trigger = format_portal_trigger(bindings.ocr_to_translate);
    let mut clip_props: HashMap<&str, Value<'_>> = HashMap::new();
    clip_props.insert("description", Value::from("SnapFlow OCR 到剪贴板"));
    clip_props.insert("preferred_trigger", Value::from(clip_trigger.as_str()));

    let mut trans_props: HashMap<&str, Value<'_>> = HashMap::new();
    trans_props.insert("description", Value::from("SnapFlow OCR 到翻译窗口"));
    trans_props.insert("preferred_trigger", Value::from(trans_trigger.as_str()));

    let shortcuts: Vec<(&str, HashMap<&str, Value<'_>>)> = vec![
        (ACTION_CLIPBOARD_ID, clip_props),
        (ACTION_TRANSLATE_ID, trans_props),
    ];

    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from(handle_token.as_str()));

    portal
        .call_method("BindShortcuts", &(session_handle, shortcuts, "", options))
        .map_err(|error| HotkeyError::failed(format!("BindShortcuts failed: {error}")))?;

    let signal = responses
        .next()
        .ok_or_else(|| HotkeyError::failed("BindShortcuts response stream closed"))?;
    let (code, results): (u32, HashMap<String, OwnedValue>) = signal
        .body()
        .deserialize()
        .map_err(|error| HotkeyError::failed(format!("invalid BindShortcuts response: {error}")))?;
    match PortalResponseCode::from(code) {
        PortalResponseCode::Success => {
            diag::log_call(
                "portal",
                "GlobalShortcuts.BindShortcuts",
                started.elapsed(),
                "ok",
            );
            let entries = extract_shortcuts_from_results(&results);
            Ok(Some(parse_effective_shortcuts(&entries)))
        }
        PortalResponseCode::Cancelled => {
            diag::log_call(
                "portal",
                "GlobalShortcuts.BindShortcuts",
                started.elapsed(),
                "cancelled",
            );
            Ok(None)
        }
        PortalResponseCode::Other(other) => {
            diag::log_call(
                "portal",
                "GlobalShortcuts.BindShortcuts",
                started.elapsed(),
                &format!("error:{other}"),
            );
            Err(HotkeyError::failed(format!(
                "GlobalShortcuts.BindShortcuts failed with portal code {other}"
            )))
        }
    }
}

fn configure_shortcuts(
    portal: &Proxy<'_>,
    session_handle: &OwnedObjectPath,
) -> Result<(), HotkeyError> {
    let started = Instant::now();
    let options: HashMap<&str, Value<'_>> = HashMap::new();
    portal
        .call_method("ConfigureShortcuts", &(session_handle, "", options))
        .map_err(|error| HotkeyError::failed(format!("ConfigureShortcuts failed: {error}")))?;
    diag::log_call(
        "portal",
        "GlobalShortcuts.ConfigureShortcuts",
        started.elapsed(),
        "ok",
    );
    Ok(())
}

fn extract_shortcuts_from_results(
    results: &HashMap<String, OwnedValue>,
) -> Vec<(String, HashMap<String, String>)> {
    let Some(value) = results.get("shortcuts") else {
        return Vec::new();
    };
    let Ok(raw) = Vec::<(String, HashMap<String, OwnedValue>)>::try_from(value.clone()) else {
        return Vec::new();
    };
    raw.into_iter()
        .map(|(id, map)| {
            let props = map
                .into_iter()
                .filter_map(|(k, v)| String::try_from(v).ok().map(|s| (k, s)))
                .collect();
            (id, props)
        })
        .collect()
}

fn spawn_command_worker(
    conn: Connection,
    version: u32,
    session_handle: OwnedObjectPath,
    effective: Arc<Mutex<HotkeyDisplayBindings>>,
    sink: HotkeyEventSink,
    commands: mpsc::Receiver<WorkerCommand>,
) -> Result<(), HotkeyError> {
    thread::Builder::new()
        .name("snapflow-portal-hotkeys".into())
        .spawn(move || {
            let Ok(portal) = Proxy::new(&conn, PORTAL_BUS, PORTAL_PATH, GLOBAL_SHORTCUTS_IFACE)
            else {
                return;
            };
            while let Ok(command) = commands.recv() {
                match command {
                    WorkerCommand::Bind(bindings) => {
                        match bind_shortcuts(&conn, &portal, &session_handle, &bindings) {
                            Ok(Some(applied)) => {
                                if let Ok(mut guard) = effective.lock() {
                                    *guard = applied.clone();
                                }
                                sink(HotkeyEvent::Applied { effective: applied });
                            }
                            Ok(None) => {
                                // 用户取消绑定不属于故障，不弹出错误红屏。
                            }
                            Err(error) => {
                                diag::log_error("portal", &error.to_string());
                                sink(HotkeyEvent::Failed { error });
                            }
                        }
                    }
                    WorkerCommand::Configure => {
                        if version >= 2
                            && let Err(error) = configure_shortcuts(&portal, &session_handle)
                        {
                            diag::log_error("portal", &error.to_string());
                            sink(HotkeyEvent::Failed { error });
                        }
                    }
                    WorkerCommand::Close => {
                        if let Ok(session) =
                            Proxy::new(&conn, PORTAL_BUS, session_handle.as_str(), SESSION_IFACE)
                        {
                            let _ = session.call_method("Close", &());
                        }
                        break;
                    }
                }
            }
        })
        .map(|_| ())
        .map_err(|error| HotkeyError::failed(format!("failed to start portal worker: {error}")))
}

fn spawn_signal_listener(
    conn: Connection,
    session_handle: OwnedObjectPath,
    paused: Arc<AtomicBool>,
    effective: Arc<Mutex<HotkeyDisplayBindings>>,
    sink: HotkeyEventSink,
) -> Result<(), HotkeyError> {
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(GLOBAL_SHORTCUTS_IFACE)
        .map_err(|error| HotkeyError::failed(error.to_string()))?
        .path(PORTAL_PATH)
        .map_err(|error| HotkeyError::failed(error.to_string()))?
        .build();
    let stream = MessageIterator::for_match_rule(rule, &conn, None).map_err(|error| {
        HotkeyError::failed(format!("portal signal subscription failed: {error}"))
    })?;

    thread::Builder::new()
        .name("snapflow-portal-signals".into())
        .spawn(move || {
            for message in stream {
                let Ok(message) = message else {
                    continue;
                };
                let header = message.header();
                let Some(member) = header.member() else {
                    continue;
                };
                match member.as_str() {
                    "Activated" => {
                        let Ok((handle, shortcut_id, _timestamp, options)) =
                            message.body().deserialize::<(
                                OwnedObjectPath,
                                String,
                                u64,
                                HashMap<String, OwnedValue>,
                            )>()
                        else {
                            continue;
                        };
                        if handle != session_handle || paused.load(Ordering::SeqCst) {
                            continue;
                        }
                        let Some(action) = action_from_id(&shortcut_id) else {
                            continue;
                        };
                        let activation_token = options
                            .get("activation_token")
                            .and_then(|value| String::try_from(value.clone()).ok())
                            .filter(|token| !token.is_empty());
                        diag::log_info(
                            "portal",
                            &format!(
                                "Activated {} (activation_token={})",
                                shortcut_id,
                                activation_token.is_some()
                            ),
                        );
                        sink(HotkeyEvent::Pressed {
                            action,
                            activation_token,
                        });
                    }
                    "ShortcutsChanged" => {
                        let Ok((handle, raw_shortcuts)) = message.body().deserialize::<(
                            OwnedObjectPath,
                            Vec<(String, HashMap<String, OwnedValue>)>,
                        )>(
                        ) else {
                            continue;
                        };
                        if handle != session_handle {
                            continue;
                        }
                        let entries: Vec<(String, HashMap<String, String>)> = raw_shortcuts
                            .into_iter()
                            .map(|(id, map)| {
                                let props = map
                                    .into_iter()
                                    .filter_map(|(k, v)| String::try_from(v).ok().map(|s| (k, s)))
                                    .collect();
                                (id, props)
                            })
                            .collect();
                        let applied = parse_effective_shortcuts(&entries);
                        if let Ok(mut guard) = effective.lock() {
                            *guard = applied.clone();
                        }
                        sink(HotkeyEvent::Applied { effective: applied });
                    }
                    _ => {}
                }
            }
        })
        .map(|_| ())
        .map_err(|error| {
            HotkeyError::failed(format!("failed to start portal signal thread: {error}"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::parse_chord;

    #[test]
    fn formats_vim_chords_into_xdg_shortcuts_triggers() {
        assert_eq!(
            format_portal_trigger(parse_chord("<M-S-s>").unwrap()),
            "ALT+SHIFT+s"
        );
        assert_eq!(
            format_portal_trigger(parse_chord("<C-M-D-F12>").unwrap()),
            "CTRL+ALT+LOGO+F12"
        );
        assert_eq!(
            format_portal_trigger(parse_chord("<C-Space>").unwrap()),
            "CTRL+space"
        );
        assert_eq!(
            format_portal_trigger(parse_chord("<M-Enter>").unwrap()),
            "ALT+Return"
        );
    }

    #[test]
    fn parses_effective_shortcut_descriptions_with_unbound_fallback() {
        let mut clip = HashMap::new();
        clip.insert("trigger_description".into(), "Alt+Shift+S".into());
        let mut trans = HashMap::new();
        trans.insert("trigger_description".into(), "   ".into());

        let effective = parse_effective_shortcuts(&[
            (ACTION_CLIPBOARD_ID.into(), clip),
            (ACTION_TRANSLATE_ID.into(), trans),
        ]);
        assert_eq!(effective.ocr_to_clipboard, "Alt+Shift+S");
        assert_eq!(effective.ocr_to_translate, "未绑定");
    }

    #[test]
    fn maps_portal_response_codes_and_action_ids() {
        assert_eq!(PortalResponseCode::from(0), PortalResponseCode::Success);
        assert_eq!(PortalResponseCode::from(1), PortalResponseCode::Cancelled);
        assert_eq!(PortalResponseCode::from(2), PortalResponseCode::Other(2));
        assert_eq!(
            action_from_id(ACTION_CLIPBOARD_ID),
            Some(HotkeyAction::OcrToClipboard)
        );
        assert_eq!(
            action_from_id(ACTION_TRANSLATE_ID),
            Some(HotkeyAction::OcrToTranslate)
        );
        assert_eq!(action_from_id("unknown"), None);
    }

    #[test]
    fn startup_rebind_policy_keeps_kde_active_without_rebinding_other_persisted_portals() {
        assert!(should_bind_on_startup(&DesktopEnvironment::Kde, false));
        assert!(should_bind_on_startup(&DesktopEnvironment::Kde, true));
        assert!(should_bind_on_startup(&DesktopEnvironment::Gnome, false));
        assert!(!should_bind_on_startup(&DesktopEnvironment::Gnome, true));
        assert!(should_bind_on_startup(&DesktopEnvironment::Hyprland, false));
        assert!(!should_bind_on_startup(&DesktopEnvironment::Hyprland, true));
    }

    #[test]
    fn tracks_paused_state_through_hotkey_service_trait() {
        let (tx, _rx) = mpsc::channel();
        let mut service = PortalHotkeyService {
            version: 2,
            paused: Arc::new(AtomicBool::new(false)),
            effective: Arc::new(Mutex::new(HotkeyDisplayBindings {
                ocr_to_clipboard: "Alt+Shift+S".into(),
                ocr_to_translate: "Alt+Shift+T".into(),
            })),
            commands: tx,
            desired: crate::hotkey::parse_bindings(&crate::config::HotkeysConfig::default())
                .unwrap(),
        };
        assert!(!service.is_paused());
        service.set_paused(true).unwrap();
        assert!(service.is_paused());
        service.set_paused(false).unwrap();
        assert!(!service.is_paused());
    }
}
