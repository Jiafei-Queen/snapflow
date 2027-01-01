//! Linux 首版状态提示 HUD：基于 `org.freedesktop.Notifications` 桌面通知实现。
//!
//! 通知服务器缺失或不可用时返回 `HudError::Unavailable`，由上层退回控制台与日志，
//! 不阻塞 OCR 和剪贴板主流程；关闭通知失败不视为错误。

use std::collections::HashMap;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::Value;

use crate::platform::contract::{HudError, HudHost, HudKind, HudRequest};
use crate::platform::linux::diag;

const NOTIFY_BUS: &str = "org.freedesktop.Notifications";
const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";
const NOTIFY_IFACE: &str = "org.freedesktop.Notifications";
const APP_NAME: &str = "SnapFlow";
const APP_ICON: &str = "snapflow";
const MAX_BODY_CHARS: usize = 240;
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationPayload {
    pub app_name: String,
    pub replaces_id: u32,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub urgency: u8,
    pub desktop_entry: String,
    pub expire_timeout: i32,
}

/// 将 `HudRequest` 映射为简洁的桌面通知载荷；不设置提示音相关 hints，沿用桌面策略。
pub fn build_payload(request: &HudRequest, replaces_id: u32) -> NotificationPayload {
    let (summary, urgency) = match request.kind {
        HudKind::Success => ("SnapFlow".to_string(), 1u8),
        HudKind::Empty => ("SnapFlow".to_string(), 0u8),
        HudKind::Error => ("SnapFlow — 提示".to_string(), 1u8),
    };
    let body = sanitize_notification_body(&request.message);
    NotificationPayload {
        app_name: APP_NAME.to_string(),
        replaces_id,
        app_icon: APP_ICON.to_string(),
        summary,
        body,
        urgency,
        desktop_entry: APP_ICON.to_string(),
        // 交由桌面通知服务管理存活时长。
        expire_timeout: -1,
    }
}

fn sanitize_notification_body(message: &str) -> String {
    let first_line_clean = message
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = String::new();
    for (index, ch) in first_line_clean.chars().enumerate() {
        if index >= MAX_BODY_CHARS {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

pub trait NotificationTransport: Send + 'static {
    fn notify(&mut self, payload: &NotificationPayload) -> Result<u32, HudError>;
    fn close(&mut self, notification_id: u32) -> Result<(), HudError>;
}

struct ZbusNotificationTransport {
    conn: Option<Connection>,
}

impl ZbusNotificationTransport {
    fn new() -> Self {
        Self { conn: None }
    }

    fn connection(&mut self) -> Result<&Connection, HudError> {
        if self.conn.is_none() {
            let conn = Connection::session().map_err(|error| {
                HudError::unavailable(format!("session D-Bus unavailable: {error}"))
            })?;
            self.conn = Some(conn);
        }
        Ok(self.conn.as_ref().expect("connection initialized"))
    }
}

impl NotificationTransport for ZbusNotificationTransport {
    fn notify(&mut self, payload: &NotificationPayload) -> Result<u32, HudError> {
        let conn = self.connection()?;
        let proxy = Proxy::new(conn, NOTIFY_BUS, NOTIFY_PATH, NOTIFY_IFACE).map_err(|error| {
            HudError::unavailable(format!("notification daemon unavailable: {error}"))
        })?;
        let actions: Vec<&str> = Vec::new();
        let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
        hints.insert("urgency", Value::U8(payload.urgency));
        hints.insert(
            "desktop-entry",
            Value::from(payload.desktop_entry.as_str()),
        );
        let reply = proxy
            .call_method(
                "Notify",
                &(
                    payload.app_name.as_str(),
                    payload.replaces_id,
                    payload.app_icon.as_str(),
                    payload.summary.as_str(),
                    payload.body.as_str(),
                    actions,
                    hints,
                    payload.expire_timeout,
                ),
            )
            .map_err(classify_dbus_error)?;
        let id: u32 = reply
            .body()
            .deserialize()
            .map_err(|error| HudError::failed(format!("invalid Notify response: {error}")))?;
        Ok(id)
    }

    fn close(&mut self, notification_id: u32) -> Result<(), HudError> {
        let conn = self.connection()?;
        let proxy = Proxy::new(conn, NOTIFY_BUS, NOTIFY_PATH, NOTIFY_IFACE)
            .map_err(|error| HudError::unavailable(error.to_string()))?;
        proxy
            .call_method("CloseNotification", &(notification_id,))
            .map_err(classify_dbus_error)?;
        Ok(())
    }
}

fn classify_dbus_error(error: zbus::Error) -> HudError {
    let text = error.to_string();
    if text.contains("ServiceUnknown")
        || text.contains("NameHasNoOwner")
        || text.contains("NoReply")
        || text.contains("org.freedesktop.Notifications")
    {
        HudError::unavailable(format!("notification server unavailable: {text}"))
    } else {
        HudError::failed(format!("notification call failed: {text}"))
    }
}

enum WorkerCommand {
    Show {
        request: HudRequest,
        reply: mpsc::Sender<Result<(), HudError>>,
    },
    Dismiss {
        token: u64,
    },
}

pub struct LinuxNotificationHudHost {
    commands: mpsc::Sender<WorkerCommand>,
}

impl LinuxNotificationHudHost {
    pub fn new() -> Result<Self, HudError> {
        Self::with_transport(Box::new(ZbusNotificationTransport::new()))
    }

    pub fn with_transport(mut transport: Box<dyn NotificationTransport>) -> Result<Self, HudError> {
        let (tx, rx) = mpsc::channel::<WorkerCommand>();
        thread::Builder::new()
            .name("snapflow-notify".into())
            .spawn(move || {
                let mut active: Option<(u64, u32)> = None;
                while let Ok(command) = rx.recv() {
                    match command {
                        WorkerCommand::Show { request, reply } => {
                            let started = Instant::now();
                            let replaces_id = active.map(|(_, id)| id).unwrap_or(0);
                            let payload = build_payload(&request, replaces_id);
                            let outcome = match transport.notify(&payload) {
                                Ok(id) => {
                                    active = Some((request.token, id));
                                    diag::log_call(
                                        "notify",
                                        "Notifications.Notify",
                                        started.elapsed(),
                                        "ok",
                                    );
                                    Ok(())
                                }
                                Err(error) => {
                                    diag::log_call(
                                        "notify",
                                        "Notifications.Notify",
                                        started.elapsed(),
                                        &format!("{:?}", error.kind()),
                                    );
                                    diag::log_error("notify", &error.to_string());
                                    Err(error)
                                }
                            };
                            let _ = reply.send(outcome);
                        }
                        WorkerCommand::Dismiss { token } => {
                            if let Some((active_token, id)) = active
                                && active_token == token
                            {
                                active = None;
                                // 桌面管理通知生命周期，关闭调用失败不视为错误。
                                let _ = transport.close(id);
                            }
                        }
                    }
                }
            })
            .map_err(|error| {
                HudError::failed(format!("failed to start notification worker thread: {error}"))
            })?;
        Ok(Self { commands: tx })
    }
}

impl HudHost for LinuxNotificationHudHost {
    fn show(&mut self, request: HudRequest) -> Result<(), HudError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.commands
            .send(WorkerCommand::Show {
                request,
                reply: reply_tx,
            })
            .map_err(|_| HudError::unavailable("notification worker stopped"))?;
        match reply_rx.recv_timeout(NOTIFY_TIMEOUT) {
            Ok(result) => result,
            Err(_) => Err(HudError::unavailable(
                "notification server timed out responding to Notify",
            )),
        }
    }

    fn dismiss(&mut self, token: u64) {
        let _ = self.commands.send(WorkerCommand::Dismiss { token });
    }

    fn dismiss_on_timeout(&mut self, _token: u64) {
        // 桌面通知由通知服务管理展示时长，不在应用计时到期时主动关闭。
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct FakeNotifyState {
        shown: Vec<NotificationPayload>,
        closed: Vec<u32>,
        next_id: u32,
        fail_unavailable: bool,
        fail_close: bool,
    }

    struct FakeTransport {
        state: Arc<Mutex<FakeNotifyState>>,
    }

    impl NotificationTransport for FakeTransport {
        fn notify(&mut self, payload: &NotificationPayload) -> Result<u32, HudError> {
            let mut state = self.state.lock().unwrap();
            if state.fail_unavailable {
                return Err(HudError::unavailable("no notification daemon"));
            }
            state.next_id += 1;
            let id = state.next_id;
            state.shown.push(payload.clone());
            Ok(id)
        }

        fn close(&mut self, notification_id: u32) -> Result<(), HudError> {
            let mut state = self.state.lock().unwrap();
            state.closed.push(notification_id);
            if state.fail_close {
                return Err(HudError::failed("close ignored"));
            }
            Ok(())
        }
    }

    #[test]
    fn builds_concise_payload_and_truncates_overlong_messages() {
        let long = "错误详情 ".repeat(100);
        let req = HudRequest {
            token: 1,
            kind: HudKind::Error,
            message: format!("第一行\n{long}"),
            display_bounds: None,
        };
        let payload = build_payload(&req, 7);
        assert_eq!(payload.app_name, "SnapFlow");
        assert_eq!(payload.app_icon, "snapflow");
        assert_eq!(payload.replaces_id, 7);
        assert_eq!(payload.expire_timeout, -1);
        assert!(payload.body.chars().count() <= MAX_BODY_CHARS + 1);
        assert!(payload.body.ends_with('…'));
    }

    #[test]
    fn notification_host_replaces_active_dismisses_and_ignores_close_errors() {
        let state = Arc::new(Mutex::new(FakeNotifyState {
            fail_close: true,
            ..FakeNotifyState::default()
        }));
        let mut host = LinuxNotificationHudHost::with_transport(Box::new(FakeTransport {
            state: state.clone(),
        }))
        .unwrap();

        host.show(HudRequest {
            token: 10,
            kind: HudKind::Success,
            message: "已复制 3 行文字".into(),
            display_bounds: None,
        })
        .unwrap();
        host.show(HudRequest {
            token: 11,
            kind: HudKind::Empty,
            message: "未识别到文字".into(),
            display_bounds: None,
        })
        .unwrap();

        // 过期 token 不触发关闭，当前 token 触发关闭且忽略关闭失败。
        host.dismiss(10);
        host.dismiss(11);
        // 发一次同步 show 确保后台线程处理完前面的 dismiss。
        host.show(HudRequest {
            token: 12,
            kind: HudKind::Success,
            message: "完成".into(),
            display_bounds: None,
        })
        .unwrap();

        let state = state.lock().unwrap();
        assert_eq!(state.shown.len(), 3);
        assert_eq!(state.shown[0].replaces_id, 0);
        assert_eq!(state.shown[1].replaces_id, 1);
        assert_eq!(state.shown[2].replaces_id, 0);
        assert_eq!(state.closed, vec![2]);
    }

    #[test]
    fn timeout_keeps_notification_until_server_or_explicit_dismiss() {
        let state = Arc::new(Mutex::new(FakeNotifyState::default()));
        let mut host = LinuxNotificationHudHost::with_transport(Box::new(FakeTransport {
            state: state.clone(),
        }))
        .unwrap();

        host.show(HudRequest {
            token: 20,
            kind: HudKind::Success,
            message: "已复制".into(),
            display_bounds: None,
        })
        .unwrap();
        host.dismiss_on_timeout(20);
        host.show(HudRequest {
            token: 21,
            kind: HudKind::Success,
            message: "已复制".into(),
            display_bounds: None,
        })
        .unwrap();
        host.dismiss(21);
        host.show(HudRequest {
            token: 22,
            kind: HudKind::Success,
            message: "已复制".into(),
            display_bounds: None,
        })
        .unwrap();

        let state = state.lock().unwrap();
        assert_eq!(state.shown.len(), 3);
        assert_eq!(state.shown[0].replaces_id, 0);
        // 超时未关闭通知，下一次展示仍复用同一通知 ID。
        assert_eq!(state.shown[1].replaces_id, 1);
        assert_eq!(state.shown[2].replaces_id, 0);
        // 只有显式 dismiss 才关闭桌面通知。
        assert_eq!(state.closed, vec![2]);
    }

    #[test]
    fn missing_notification_server_returns_unavailable() {
        let state = Arc::new(Mutex::new(FakeNotifyState {
            fail_unavailable: true,
            ..FakeNotifyState::default()
        }));
        let mut host = LinuxNotificationHudHost::with_transport(Box::new(FakeTransport {
            state,
        }))
        .unwrap();
        let err = host
            .show(HudRequest {
                token: 1,
                kind: HudKind::Success,
                message: "ok".into(),
                display_bounds: None,
            })
            .unwrap_err();
        assert!(err.is_unavailable());
    }
}
