//! Linux 常驻剪贴板属主服务与一次性独立属主进程实现。
//!
//! - 常驻模式：由 `App` 持有整个会话周期，专用线程持久持有 X11 / Wayland data-control
//!   属主对象，空闲、隐藏、失焦、模型卸载期间均不释放；每次写入替换旧数据源并确认成功。
//! - 一次性模式：通过同二进制子命令 `snapflow clipboard-owner` 经 stdin 管道传入文本，
//!   等待属主确认接管后再返回，不落临时文件、不调用外部程序。
//! - GNOME Wayland：Mutter 不支持 `wlr-data-control`，首选 GNOME Shell 扩展的
//!   `St.Clipboard` 钩子；扩展不可用时仅在存在 `DISPLAY` 时有条件降级到 XWayland X11
//!   桥接并记录提示，否则明确返回 `Unavailable`。

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::platform::contract::{ClipboardError, ClipboardService};
use crate::platform::linux::diag;
use crate::platform::linux::session::{DesktopEnvironment, LinuxSession, SessionKind};

const OWNER_READY_LINE: &str = "SNAPFLOW_CLIPBOARD_READY";
const OWNER_READY_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_OWNER_TIMEOUT_SECS: u64 = 600;

/// GNOME Shell 扩展 `St.Clipboard` 写入挂接点（由阶段 3 GNOME 后端注入）。
pub type GnomeExtensionClipboardWriter =
    Arc<dyn Fn(&str) -> Result<(), ClipboardError> + Send + Sync + 'static>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinuxClipboardStrategy {
    /// X11 会话：持久 X11 selection owner 连接。
    X11Owner,
    /// KDE / Hyprland / sway 等 Wayland 会话：Wayland data-control 属主。
    WaylandDataControl,
    /// GNOME Wayland 且扩展可用：通过扩展调用 `St.Clipboard`。
    GnomeExtension,
    /// GNOME Wayland 无扩展但 `DISPLAY` 可用：有条件降级到 XWayland X11 桥接。
    GnomeXWaylandFallback,
    /// 当前环境不可可靠提供剪贴板写入。
    Unavailable(String),
}

pub fn choose_clipboard_strategy(
    session: &LinuxSession,
    gnome_extension_available: bool,
) -> LinuxClipboardStrategy {
    match session.kind {
        SessionKind::X11 => {
            if session.has_x11_display() {
                LinuxClipboardStrategy::X11Owner
            } else {
                LinuxClipboardStrategy::Unavailable(
                    "X11 会话缺少 DISPLAY，无法建立剪贴板属主连接".into(),
                )
            }
        }
        SessionKind::Wayland => match session.desktop {
            DesktopEnvironment::Gnome => {
                if gnome_extension_available {
                    LinuxClipboardStrategy::GnomeExtension
                } else if session.has_x11_display() {
                    LinuxClipboardStrategy::GnomeXWaylandFallback
                } else {
                    LinuxClipboardStrategy::Unavailable(
                        "GNOME Wayland 不支持 wlr-data-control，请安装并启用 SnapFlow GNOME Shell 扩展（或启用 XWayland）".into(),
                    )
                }
            }
            _ => LinuxClipboardStrategy::WaylandDataControl,
        },
        SessionKind::Unknown => {
            if session.has_x11_display() {
                LinuxClipboardStrategy::X11Owner
            } else {
                LinuxClipboardStrategy::Unavailable(
                    "未检测到 Wayland 或 X11 图形会话，无法写入剪贴板".into(),
                )
            }
        }
    }
}

/// 底层可持有数据源的剪贴板属主后端抽象（便于单元测试注入与生命周期验证）。
pub trait ClipboardOwnerBackend: Send + 'static {
    fn set_text(&mut self, text: String) -> Result<(), ClipboardError>;
}

/// 基于 `arboard`（已启用 `wayland-data-control`）的真实常驻属主后端。
struct ArboardOwnerBackend {
    clipboard: Option<arboard::Clipboard>,
}

impl ArboardOwnerBackend {
    fn new() -> Self {
        Self { clipboard: None }
    }

    fn ensure(&mut self) -> Result<&mut arboard::Clipboard, ClipboardError> {
        if self.clipboard.is_none() {
            let clipboard = arboard::Clipboard::new()
                .map_err(|error| ClipboardError::unavailable(error.to_string()))?;
            self.clipboard = Some(clipboard);
        }
        Ok(self
            .clipboard
            .as_mut()
            .expect("clipboard was just initialized"))
    }
}

impl ClipboardOwnerBackend for ArboardOwnerBackend {
    fn set_text(&mut self, text: String) -> Result<(), ClipboardError> {
        let first = self
            .ensure()?
            .set_text(text.clone())
            .map_err(|error| error.to_string());
        if first.is_ok() {
            return Ok(());
        }
        // 会话状态变化时重建句柄重试一次，成功前不返回。
        self.clipboard = None;
        self.ensure()?
            .set_text(text)
            .map_err(|error| ClipboardError::failed(error.to_string()))
    }
}

struct WriteRequest {
    text: String,
    reply: mpsc::Sender<Result<(), ClipboardError>>,
}

/// 常驻剪贴板属主线程封装：仅在服务自身被销毁时退出，应用空闲/隐藏/失焦均不释放属主。
struct ResidentOwnerWorker {
    tx: mpsc::Sender<WriteRequest>,
}

impl ResidentOwnerWorker {
    fn spawn(mut backend: Box<dyn ClipboardOwnerBackend>) -> Result<Self, ClipboardError> {
        let (tx, rx) = mpsc::channel::<WriteRequest>();
        thread::Builder::new()
            .name("snapflow-clipboard".into())
            .spawn(move || {
                while let Ok(request) = rx.recv() {
                    let started = Instant::now();
                    let result = backend.set_text(request.text);
                    match &result {
                        Ok(()) => diag::log_call(
                            "clipboard",
                            "owner.set_text",
                            started.elapsed(),
                            "takeover-confirmed",
                        ),
                        Err(error) => {
                            diag::log_error("clipboard", &format!("owner.set_text failed: {error}"))
                        }
                    }
                    let _ = request.reply.send(result);
                }
            })
            .map_err(|error| {
                ClipboardError::failed(format!("failed to start clipboard owner thread: {error}"))
            })?;
        Ok(Self { tx })
    }

    fn set_text(&self, text: String) -> Result<(), ClipboardError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(WriteRequest {
                text,
                reply: reply_tx,
            })
            .map_err(|_| ClipboardError::unavailable("clipboard owner thread exited"))?;
        reply_rx
            .recv()
            .map_err(|_| ClipboardError::unavailable("clipboard owner thread disconnected"))?
    }
}

enum ClipboardMode {
    Resident {
        worker: Option<ResidentOwnerWorker>,
        backend_factory: Box<dyn Fn() -> Box<dyn ClipboardOwnerBackend> + Send>,
    },
    OneShot {
        exe: PathBuf,
    },
}

pub struct LinuxClipboardService {
    session: LinuxSession,
    gnome_extension: Option<GnomeExtensionClipboardWriter>,
    xwayland_warned: bool,
    mode: ClipboardMode,
}

impl LinuxClipboardService {
    pub fn new_resident() -> Self {
        Self::with_resident_backend(
            LinuxSession::detect(),
            None,
            Box::new(|| Box::new(ArboardOwnerBackend::new())),
        )
    }

    pub fn new_oneshot() -> Self {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("snapflow"));
        Self {
            session: LinuxSession::detect(),
            gnome_extension: None,
            xwayland_warned: false,
            mode: ClipboardMode::OneShot { exe },
        }
    }

    pub fn with_resident_backend(
        session: LinuxSession,
        gnome_extension: Option<GnomeExtensionClipboardWriter>,
        backend_factory: Box<dyn Fn() -> Box<dyn ClipboardOwnerBackend> + Send>,
    ) -> Self {
        Self {
            session,
            gnome_extension,
            xwayland_warned: false,
            mode: ClipboardMode::Resident {
                worker: None,
                backend_factory,
            },
        }
    }

    pub fn set_gnome_extension_writer(&mut self, writer: Option<GnomeExtensionClipboardWriter>) {
        self.gnome_extension = writer;
    }

    fn write_via_owner(&mut self, text: String) -> Result<(), ClipboardError> {
        match &mut self.mode {
            ClipboardMode::Resident {
                worker,
                backend_factory,
            } => {
                if worker.is_none() {
                    let backend = (backend_factory)();
                    *worker = Some(ResidentOwnerWorker::spawn(backend)?);
                }
                worker
                    .as_ref()
                    .expect("resident clipboard worker initialized")
                    .set_text(text)
            }
            ClipboardMode::OneShot { exe } => spawn_clipboard_owner(exe, &text, &[]),
        }
    }
}

impl ClipboardService for LinuxClipboardService {
    fn set_text(&mut self, text: String) -> Result<(), ClipboardError> {
        let strategy = choose_clipboard_strategy(&self.session, self.gnome_extension.is_some());
        match strategy {
            LinuxClipboardStrategy::GnomeExtension => {
                let started = Instant::now();
                let writer = self.gnome_extension.as_ref().ok_or_else(|| {
                    ClipboardError::unavailable("GNOME extension clipboard writer not registered")
                })?;
                let result = writer(&text);
                match &result {
                    Ok(()) => diag::log_call(
                        "gnome-extension",
                        "St.Clipboard.set_text",
                        started.elapsed(),
                        "ok",
                    ),
                    Err(error) => diag::log_error("gnome-extension", &error.to_string()),
                }
                result
            }
            LinuxClipboardStrategy::GnomeXWaylandFallback => {
                if !self.xwayland_warned {
                    self.xwayland_warned = true;
                    diag::log_error(
                        "clipboard",
                        "GNOME Wayland lacks wlr-data-control and GNOME extension is unavailable; falling back to XWayland X11 clipboard bridge",
                    );
                }
                self.write_via_owner(text)
            }
            LinuxClipboardStrategy::X11Owner | LinuxClipboardStrategy::WaylandDataControl => {
                self.write_via_owner(text)
            }
            LinuxClipboardStrategy::Unavailable(reason) => {
                diag::log_error("clipboard", &reason);
                Err(ClipboardError::unavailable(reason))
            }
        }
    }
}

/// 启动轻量独立属主子进程 `snapflow clipboard-owner`，经 stdin 传入文本并等待接管确认。
pub fn spawn_clipboard_owner(
    exe: &std::path::Path,
    text: &str,
    extra_args: &[&str],
) -> Result<(), ClipboardError> {
    let started = Instant::now();
    let mut child = Command::new(exe)
        .arg("clipboard-owner")
        .args(extra_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            ClipboardError::failed(format!("failed to spawn clipboard-owner: {error}"))
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes()).map_err(|error| {
            let _ = child.kill();
            let _ = child.wait();
            ClipboardError::failed(format!("failed to pipe text to clipboard-owner: {error}"))
        })?;
        stdin.flush().map_err(|error| {
            let _ = child.kill();
            let _ = child.wait();
            ClipboardError::failed(format!("failed to flush clipboard-owner stdin: {error}"))
        })?;
    }

    let stdout = child.stdout.take().ok_or_else(|| {
        let _ = child.kill();
        let _ = child.wait();
        ClipboardError::failed("clipboard-owner missing stdout handshake pipe")
    })?;

    let (ready_tx, ready_rx) = mpsc::channel();
    thread::Builder::new()
        .name("snapflow-clip-handshake".into())
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let read = reader.read_line(&mut line);
            let _ = ready_tx.send(read.map(|_| line));
        })
        .map_err(|error| {
            let _ = child.kill();
            let _ = child.wait();
            ClipboardError::failed(format!("failed to start handshake reader: {error}"))
        })?;

    match ready_rx.recv_timeout(OWNER_READY_TIMEOUT) {
        Ok(Ok(line)) if line.trim() == OWNER_READY_LINE => {
            diag::log_call(
                "clipboard",
                "clipboard-owner.takeover",
                started.elapsed(),
                "confirmed",
            );
            // 属主子进程已确认接管，脱离当前一次性进程继续持有内容直至被替换、超时或收到信号。
            let _ = child.stderr.take();
            Ok(())
        }
        Ok(Ok(line)) => {
            let _ = child.kill();
            let output = child.wait_with_output().ok();
            let detail = output
                .map(|out| String::from_utf8_lossy(&out.stderr).trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("unexpected handshake `{}`", line.trim()));
            Err(ClipboardError::failed(format!(
                "clipboard-owner failed to take ownership: {detail}"
            )))
        }
        Ok(Err(error)) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(ClipboardError::failed(format!(
                "clipboard-owner handshake I/O error: {error}"
            )))
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(ClipboardError::failed(
                "timed out waiting for clipboard-owner takeover confirmation",
            ))
        }
    }
}

static OWNER_STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_owner_signal(_sig: libc::c_int) {
    OWNER_STOP.store(true, Ordering::SeqCst);
}

fn install_owner_signal_handlers() {
    OWNER_STOP.store(false, Ordering::SeqCst);
    // SAFETY: `handle_owner_signal` 仅执行异步信号安全的原子写。
    unsafe {
        libc::signal(
            libc::SIGTERM,
            handle_owner_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            handle_owner_signal as *const () as libc::sighandler_t,
        );
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardOwnerOptions {
    pub timeout_secs: u64,
    /// 测试用选项：跳过真实图形会话写入，仅验证管道读取、握手确认与驻留退出生命周期。
    pub dry_run: bool,
}

pub fn parse_owner_options(
    args: impl Iterator<Item = String>,
) -> Result<ClipboardOwnerOptions, String> {
    let mut timeout_secs = DEFAULT_OWNER_TIMEOUT_SECS;
    let mut dry_run = false;
    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        if let Some(value) = arg.strip_prefix("--timeout-secs=") {
            timeout_secs = value
                .parse()
                .map_err(|_| format!("invalid --timeout-secs value `{value}`"))?;
            continue;
        }
        match arg.as_str() {
            "--timeout-secs" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--timeout-secs requires an integer value".to_string())?;
                timeout_secs = value
                    .parse()
                    .map_err(|_| format!("invalid --timeout-secs value `{value}`"))?;
            }
            "--dry-run" => dry_run = true,
            other => return Err(format!("clipboard-owner does not accept argument: {other}")),
        }
    }
    Ok(ClipboardOwnerOptions {
        timeout_secs,
        dry_run,
    })
}

/// 内部子命令 `snapflow clipboard-owner` 入口：从 stdin 读取文本并作为剪贴板属主驻留。
pub fn run_clipboard_owner(options: ClipboardOwnerOptions) -> Result<(), String> {
    install_owner_signal_handlers();

    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .map_err(|error| format!("failed to read clipboard text from stdin: {error}"))?;

    let _held_clipboard = if options.dry_run {
        None
    } else {
        let mut backend = ArboardOwnerBackend::new();
        backend.set_text(text).map_err(|error| error.to_string())?;
        Some(backend)
    };

    {
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "{OWNER_READY_LINE}")
            .and_then(|()| stdout.flush())
            .map_err(|error| format!("failed to confirm clipboard takeover: {error}"))?;
    }

    let deadline = Instant::now() + Duration::from_secs(options.timeout_secs);
    while !OWNER_STOP.load(Ordering::Acquire) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::linux::session::EnvSnapshot;
    use std::sync::Mutex;

    struct FakeOwnerState {
        current_text: Mutex<Option<String>>,
        alive: AtomicBool,
        writes: Mutex<Vec<String>>,
    }

    struct FakeOwnerBackend {
        state: Arc<FakeOwnerState>,
    }

    impl Drop for FakeOwnerBackend {
        fn drop(&mut self) {
            self.state.alive.store(false, Ordering::SeqCst);
        }
    }

    impl ClipboardOwnerBackend for FakeOwnerBackend {
        fn set_text(&mut self, text: String) -> Result<(), ClipboardError> {
            self.state.writes.lock().unwrap().push(text.clone());
            *self.state.current_text.lock().unwrap() = Some(text);
            Ok(())
        }
    }

    #[test]
    fn selects_clipboard_strategy_including_gnome_constraints() {
        let x11 = LinuxSession::detect_from(&EnvSnapshot {
            xdg_session_type: Some("x11".into()),
            display: Some(":0".into()),
            ..EnvSnapshot::default()
        });
        assert_eq!(
            choose_clipboard_strategy(&x11, false),
            LinuxClipboardStrategy::X11Owner
        );

        for desktop in ["KDE", "Hyprland", "sway"] {
            let wayland = LinuxSession::detect_from(&EnvSnapshot {
                xdg_session_type: Some("wayland".into()),
                wayland_display: Some("wayland-0".into()),
                xdg_current_desktop: Some(desktop.into()),
                ..EnvSnapshot::default()
            });
            assert_eq!(
                choose_clipboard_strategy(&wayland, false),
                LinuxClipboardStrategy::WaylandDataControl
            );
        }

        let gnome_with_xwayland = LinuxSession::detect_from(&EnvSnapshot {
            xdg_session_type: Some("wayland".into()),
            wayland_display: Some("wayland-0".into()),
            display: Some(":1".into()),
            xdg_current_desktop: Some("GNOME".into()),
            ..EnvSnapshot::default()
        });
        assert_eq!(
            choose_clipboard_strategy(&gnome_with_xwayland, true),
            LinuxClipboardStrategy::GnomeExtension
        );
        assert_eq!(
            choose_clipboard_strategy(&gnome_with_xwayland, false),
            LinuxClipboardStrategy::GnomeXWaylandFallback
        );

        let gnome_pure_wayland = LinuxSession::detect_from(&EnvSnapshot {
            xdg_session_type: Some("wayland".into()),
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("GNOME".into()),
            ..EnvSnapshot::default()
        });
        assert!(matches!(
            choose_clipboard_strategy(&gnome_pure_wayland, false),
            LinuxClipboardStrategy::Unavailable(_)
        ));
    }

    #[test]
    fn resident_owner_persists_across_writes_and_unrelated_handle_drops() {
        let state = Arc::new(FakeOwnerState {
            current_text: Mutex::new(None),
            alive: AtomicBool::new(true),
            writes: Mutex::new(Vec::new()),
        });
        let session = LinuxSession::detect_from(&EnvSnapshot {
            xdg_session_type: Some("wayland".into()),
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("KDE".into()),
            ..EnvSnapshot::default()
        });
        let state_for_factory = state.clone();
        let mut service = LinuxClipboardService::with_resident_backend(
            session,
            None,
            Box::new(move || {
                Box::new(FakeOwnerBackend {
                    state: state_for_factory.clone(),
                })
            }),
        );

        service.set_text("first ocr result".into()).unwrap();
        assert_eq!(
            state.current_text.lock().unwrap().as_deref(),
            Some("first ocr result")
        );
        assert!(state.alive.load(Ordering::SeqCst));

        // 模拟临时句柄创建与释放，不影响常驻服务的剪贴板属主生命周期。
        {
            let ephemeral = FakeOwnerState {
                current_text: Mutex::new(Some("ephemeral".into())),
                alive: AtomicBool::new(true),
                writes: Mutex::new(Vec::new()),
            };
            let _temp_handle = FakeOwnerBackend {
                state: Arc::new(ephemeral),
            };
        }
        assert!(state.alive.load(Ordering::SeqCst));
        assert_eq!(
            state.current_text.lock().unwrap().as_deref(),
            Some("first ocr result")
        );

        // 再次写入替换旧数据源并确认写入顺序。
        service.set_text("second ocr result".into()).unwrap();
        assert_eq!(
            state.current_text.lock().unwrap().as_deref(),
            Some("second ocr result")
        );
        assert_eq!(
            *state.writes.lock().unwrap(),
            vec!["first ocr result", "second ocr result"]
        );
        assert!(state.alive.load(Ordering::SeqCst));
    }

    #[test]
    fn gnome_extension_writer_takes_precedence_and_pure_wayland_fails_explicitly() {
        let written = Arc::new(Mutex::new(Vec::<String>::new()));
        let written_for_hook = written.clone();
        let gnome_pure = LinuxSession::detect_from(&EnvSnapshot {
            xdg_session_type: Some("wayland".into()),
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("GNOME".into()),
            ..EnvSnapshot::default()
        });

        let mut service = LinuxClipboardService::with_resident_backend(
            gnome_pure.clone(),
            None,
            Box::new(|| unreachable!("must not use plain Wayland owner on GNOME")),
        );
        let err = service.set_text("hello".into()).unwrap_err();
        assert!(err.is_unavailable());

        service.set_gnome_extension_writer(Some(Arc::new(move |text| {
            written_for_hook.lock().unwrap().push(text.to_string());
            Ok(())
        })));
        service.set_text("hello gnome".into()).unwrap();
        assert_eq!(*written.lock().unwrap(), vec!["hello gnome"]);
    }

    #[test]
    fn parses_clipboard_owner_cli_options() {
        assert_eq!(
            parse_owner_options([].into_iter()).unwrap(),
            ClipboardOwnerOptions {
                timeout_secs: DEFAULT_OWNER_TIMEOUT_SECS,
                dry_run: false,
            }
        );
        assert_eq!(
            parse_owner_options(
                ["--timeout-secs".into(), "30".into(), "--dry-run".into()].into_iter()
            )
            .unwrap(),
            ClipboardOwnerOptions {
                timeout_secs: 30,
                dry_run: true,
            }
        );
        assert!(parse_owner_options(["--unknown".into()].into_iter()).is_err());
    }
}
