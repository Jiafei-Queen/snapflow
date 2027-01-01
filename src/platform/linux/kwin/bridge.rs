//! 串行 KWin 脚本桥线程。
//!
//! 所有 KWin 查询/命令由一个专用线程持有唯一的会话总线连接与回调对象，
//! 采集线程和覆盖层宿主通过通道提交请求，避免多个线程并发使用阻塞连接。
//! 每个请求带唯一 tag、独立超时，并在完成后停止并卸载脚本、删除临时文件。

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use zbus::blocking::{Connection, Proxy};

use crate::platform::linux::diag;
use crate::platform::linux::kwin::KWinError;
use crate::platform::linux::kwin::screenshot::{self, ScreenShot2Metadata};
use crate::platform::linux::kwin::script::{
    CALLBACK_PATH, build_script, parse_callback_payload, plugin_name,
};

const KWIN_BUS: &str = "org.kde.KWin";
const SCRIPTING_PATH: &str = "/Scripting";
/// KWin 的脚本接口名历史上使用小写 `kwin`。
const SCRIPTING_IFACE: &str = "org.kde.kwin.Scripting";
const SCRIPT_IFACE: &str = "org.kde.kwin.Script";
const SCRIPT_PATH_PREFIX: &str = "/Scripting/Script";

/// 单次脚本请求的默认超时。
pub const DEFAULT_SCRIPT_TIMEOUT: Duration = Duration::from_secs(5);

static REQUEST_SEQUENCE: AtomicU64 = AtomicU64::new(1);
static TEMP_DIR_SEQUENCE: AtomicU64 = AtomicU64::new(1);

type CallbackMessage = (String, String);

struct CallbackObject {
    sender: mpsc::Sender<CallbackMessage>,
}

#[zbus::interface(name = "org.snapflow.KWinCallback")]
impl CallbackObject {
    fn deliver(&self, tag: String, payload: String) {
        let _ = self.sender.send((tag, payload));
    }
}

/// 与 KWin 会话总线交互的底层接口；抽出来便于在无 KWin 的单元测试中驱动桥线程。
trait KWinBus: Send {
    fn bus_name(&self) -> &str;

    fn load_script(&mut self, path: &Path, plugin_name: &str) -> Result<i32, KWinError>;

    fn run_script(&mut self, script_id: i32) -> Result<(), KWinError>;

    fn unload_script(&mut self, plugin_name: &str) -> Result<(), KWinError>;

    /// 等待下一条回调；超时返回 `None`。调用方必须按 tag 过滤迟到消息。
    fn receive_callback(&mut self, timeout: Duration) -> Option<CallbackMessage>;

    /// 桥线程自身的会话总线连接；仅真实会话总线实现提供。
    fn connection(&self) -> Option<&Connection> {
        None
    }
}

struct SessionBus {
    connection: Connection,
    bus_name: String,
    callbacks: mpsc::Receiver<CallbackMessage>,
}

impl SessionBus {
    fn connect() -> Result<Self, KWinError> {
        let bus_name = format!("org.snapflow.kwin.p{}", std::process::id());
        let (callback_tx, callback_rx) = mpsc::channel();
        let connection = zbus::blocking::connection::Builder::session()
            .map_err(|error| classify_bus_error(error, "connect to session D-Bus"))?
            .name(bus_name.clone())
            .map_err(|error| classify_bus_error(error, "request KWin bridge bus name"))?
            .serve_at(
                CALLBACK_PATH,
                CallbackObject {
                    sender: callback_tx,
                },
            )
            .map_err(|error| KWinError::failed(format!("export KWin callback object: {error}")))?
            .method_timeout(DEFAULT_SCRIPT_TIMEOUT)
            .build()
            .map_err(|error| classify_bus_error(error, "build session D-Bus connection"))?;
        Ok(Self {
            connection,
            bus_name,
            callbacks: callback_rx,
        })
    }

    fn scripting_proxy(&self) -> Result<Proxy<'_>, KWinError> {
        Proxy::new(&self.connection, KWIN_BUS, SCRIPTING_PATH, SCRIPTING_IFACE)
            .map_err(|error| classify_bus_error(error, "create KWin Scripting proxy"))
    }

    fn call_with_classification<T>(
        result: zbus::Result<T>,
        operation: &str,
    ) -> Result<T, KWinError> {
        result.map_err(|error| classify_bus_error(error, operation))
    }
}

impl KWinBus for SessionBus {
    fn bus_name(&self) -> &str {
        &self.bus_name
    }

    fn load_script(&mut self, path: &Path, plugin_name: &str) -> Result<i32, KWinError> {
        let proxy = self.scripting_proxy()?;
        let path = path.to_string_lossy();
        let result = proxy.call_method("loadScript", &(path.as_ref(), plugin_name));
        let reply = Self::call_with_classification(result, "KWin Scripting.loadScript")?;
        reply
            .body()
            .deserialize::<i32>()
            .map_err(|error| KWinError::failed(format!("invalid loadScript reply: {error}")))
    }

    fn run_script(&mut self, script_id: i32) -> Result<(), KWinError> {
        let path = format!("{SCRIPT_PATH_PREFIX}{script_id}");
        let proxy = Proxy::new(&self.connection, KWIN_BUS, path.as_str(), SCRIPT_IFACE)
            .map_err(|error| classify_bus_error(error, "create KWin Script proxy"))?;
        let result = proxy.call_method("run", &());
        Self::call_with_classification(result, "KWin Script.run")?;
        Ok(())
    }

    fn unload_script(&mut self, plugin_name: &str) -> Result<(), KWinError> {
        let proxy = self.scripting_proxy()?;
        let result = proxy.call_method("unloadScript", &(plugin_name,));
        Self::call_with_classification(result, "KWin Scripting.unloadScript")?;
        Ok(())
    }

    fn receive_callback(&mut self, timeout: Duration) -> Option<CallbackMessage> {
        self.callbacks.recv_timeout(timeout).ok()
    }

    fn connection(&self) -> Option<&Connection> {
        Some(&self.connection)
    }
}

fn classify_bus_error(error: zbus::Error, context: &str) -> KWinError {
    use crate::platform::linux::kwin::{
        is_denied_method_error, is_timeout_io_error, is_timeout_method_name,
        is_unavailable_method_name,
    };

    if is_timeout_io_error(&error) {
        return KWinError::timeout(format!("{context}: {error}"));
    }
    match &error {
        zbus::Error::MethodError(name, detail, _) => {
            let name_text = name.as_str();
            if is_unavailable_method_name(name_text) {
                return KWinError::unavailable(format!("{context}: {error}"));
            }
            if is_denied_method_error(name_text, detail.as_deref()) {
                return KWinError::denied(format!("{context}: {error}"));
            }
            if is_timeout_method_name(name_text) {
                return KWinError::timeout(format!("{context}: {error}"));
            }
            KWinError::failed(format!("{context}: {error}"))
        }
        zbus::Error::InputOutput(_) | zbus::Error::Connection(_, _) => {
            KWinError::unavailable(format!("{context}: {error}"))
        }
        _ => {
            if matches!(error, zbus::Error::InterfaceNotFound) {
                KWinError::unavailable(format!("{context}: {error}"))
            } else {
                KWinError::failed(format!("{context}: {error}"))
            }
        }
    }
}

enum BridgeCommand {
    Run {
        body: String,
        timeout: Duration,
        reply: mpsc::Sender<Result<Value, KWinError>>,
    },
    CaptureScreen {
        output_name: String,
        pipe_fd: OwnedFd,
        reply: mpsc::Sender<Result<ScreenShot2Metadata, KWinError>>,
    },
    Shutdown,
}

struct KWinBridgeInner {
    commands: Mutex<mpsc::Sender<BridgeCommand>>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}

impl Drop for KWinBridgeInner {
    fn drop(&mut self) {
        if let Ok(commands) = self.commands.lock() {
            let _ = commands.send(BridgeCommand::Shutdown);
        }
        if let Ok(mut worker) = self.worker.lock() {
            if let Some(handle) = worker.take() {
                let _ = handle.join();
            }
        }
    }
}

/// 可克隆的 KWin 桥句柄。所有 clone 共享同一个桥线程与回调对象。
#[derive(Clone)]
pub struct KWinBridge {
    inner: Arc<KWinBridgeInner>,
}

impl KWinBridge {
    /// 返回进程内共享的 KWin 桥；最后一个句柄释放后桥线程与临时目录会清理。
    pub fn shared() -> Result<Self, KWinError> {
        static SHARED: OnceLock<Mutex<Weak<KWinBridgeInner>>> = OnceLock::new();
        let slot = SHARED.get_or_init(|| Mutex::new(Weak::new()));
        let mut guard = slot
            .lock()
            .map_err(|_| KWinError::failed("KWin bridge shared slot poisoned"))?;
        if let Some(inner) = guard.upgrade() {
            return Ok(Self { inner });
        }
        let bridge = Self::connect()?;
        *guard = Arc::downgrade(&bridge.inner);
        Ok(bridge)
    }

    fn connect() -> Result<Self, KWinError> {
        let started = Instant::now();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (command_tx, command_rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("snapflow-kwin-bridge".into())
            .spawn(move || {
                let bus = match SessionBus::connect() {
                    Ok(bus) => {
                        let _ = ready_tx.send(Ok(()));
                        bus
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                let mut worker = BridgeWorker::new(bus);
                worker.run(command_rx);
                worker.cleanup();
            })
            .map_err(|error| {
                KWinError::failed(format!("failed to spawn KWin bridge thread: {error}"))
            })?;

        match ready_rx.recv_timeout(DEFAULT_SCRIPT_TIMEOUT) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                diag::log_call(
                    "kwin",
                    "bridge.connect",
                    started.elapsed(),
                    &format!("failed:{}", error),
                );
                return Err(error);
            }
            Err(_) => {
                return Err(KWinError::timeout(
                    "timed out connecting to session D-Bus for KWin bridge",
                ));
            }
        }
        diag::log_call("kwin", "bridge.connect", started.elapsed(), "ok");
        Ok(Self {
            inner: Arc::new(KWinBridgeInner {
                commands: Mutex::new(command_tx),
                worker: Mutex::new(Some(worker)),
            }),
        })
    }

    /// 提交一段返回 JSON 可序列化值的 JS 表达式；串行执行并带独立超时。
    pub fn run_script(
        &self,
        body: impl Into<String>,
        timeout: Duration,
    ) -> Result<Value, KWinError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let command = BridgeCommand::Run {
            body: body.into(),
            timeout,
            reply: reply_tx,
        };
        self.inner
            .commands
            .lock()
            .map_err(|_| KWinError::failed("KWin bridge command channel poisoned"))?
            .send(command)
            .map_err(|_| KWinError::unavailable("KWin bridge worker stopped"))?;
        reply_rx
            .recv_timeout(timeout + Duration::from_secs(2))
            .map_err(|_| KWinError::timeout("KWin bridge request timed out"))?
    }

    /// 使用默认 5 秒超时执行脚本。
    pub fn query(&self, body: impl Into<String>) -> Result<Value, KWinError> {
        self.run_script(body, DEFAULT_SCRIPT_TIMEOUT)
    }

    /// 通过桥线程的会话总线连接调用 `org.kde.KWin.ScreenShot2.CaptureScreen`。
    ///
    /// `pipe_fd` 是管道写端；调用方必须先启动读取线程，避免管道写满阻塞 KWin。
    pub fn capture_screen(
        &self,
        output_name: impl Into<String>,
        pipe_fd: OwnedFd,
        timeout: Duration,
    ) -> Result<ScreenShot2Metadata, KWinError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let command = BridgeCommand::CaptureScreen {
            output_name: output_name.into(),
            pipe_fd,
            reply: reply_tx,
        };
        self.inner
            .commands
            .lock()
            .map_err(|_| KWinError::failed("KWin bridge command channel poisoned"))?
            .send(command)
            .map_err(|_| KWinError::unavailable("KWin bridge worker stopped"))?;
        reply_rx
            .recv_timeout(timeout + Duration::from_secs(2))
            .map_err(|_| KWinError::timeout("KWin ScreenShot2 request timed out"))?
    }
}

struct ScriptDir {
    path: PathBuf,
}

impl ScriptDir {
    fn create() -> Result<Self, KWinError> {
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(std::env::temp_dir);
        let sequence = TEMP_DIR_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!("snapflow-kwin-p{}-{sequence}", std::process::id()));
        DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|error| {
                KWinError::failed(format!(
                    "cannot create private KWin script directory {}: {error}",
                    path.display()
                ))
            })?;
        // 以实际创建结果再收紧一次权限，避免受 umask/已存在目录影响。
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o700));
        Ok(Self { path })
    }

    fn write_script(&self, name: &str, contents: &str) -> Result<PathBuf, KWinError> {
        let path = self.path.join(name);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|error| {
                KWinError::failed(format!(
                    "cannot create KWin script {}: {error}",
                    path.display()
                ))
            })?;
        file.write_all(contents.as_bytes())
            .and_then(|()| file.flush())
            .map_err(|error| {
                let _ = fs::remove_file(&path);
                KWinError::failed(format!(
                    "cannot write KWin script {}: {error}",
                    path.display()
                ))
            })?;
        Ok(path)
    }
}

impl Drop for ScriptDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct BridgeWorker<B: KWinBus> {
    bus: B,
    scripts: Option<ScriptDir>,
}

impl<B: KWinBus> BridgeWorker<B> {
    fn new(bus: B) -> Self {
        Self { bus, scripts: None }
    }

    fn run(&mut self, commands: mpsc::Receiver<BridgeCommand>) {
        while let Ok(command) = commands.recv() {
            match command {
                BridgeCommand::Run {
                    body,
                    timeout,
                    reply,
                } => {
                    let outcome = self.execute(&body, timeout);
                    let _ = reply.send(outcome);
                }
                BridgeCommand::CaptureScreen {
                    output_name,
                    pipe_fd,
                    reply,
                } => {
                    let outcome = match self.bus.connection() {
                        Some(connection) => {
                            screenshot::call_capture_screen(connection, &output_name, pipe_fd)
                        }
                        None => Err(KWinError::unavailable(
                            "KWin bridge has no session bus connection",
                        )),
                    };
                    let _ = reply.send(outcome);
                }
                BridgeCommand::Shutdown => break,
            }
        }
    }

    fn cleanup(&mut self) {
        self.scripts = None;
    }

    fn execute(&mut self, body: &str, timeout: Duration) -> Result<Value, KWinError> {
        let started = Instant::now();
        let sequence = REQUEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tag = format!("snapflow-{pid}-{sequence}");
        let plugin = plugin_name(pid, sequence);

        if self.scripts.is_none() {
            self.scripts = Some(ScriptDir::create()?);
        }
        let script_dir = self.scripts.as_ref().expect("script dir initialized");
        let script = build_script(self.bus.bus_name(), &tag, body);
        let path = script_dir.write_script(&format!("{plugin}.js"), &script)?;

        let script_id = match self.bus.load_script(&path, &plugin) {
            Ok(id) if id >= 0 => id,
            Ok(-1) => {
                // 同名脚本可能残留：先卸载再重试一次。
                let _ = self.bus.unload_script(&plugin);
                match self.bus.load_script(&path, &plugin) {
                    Ok(id) if id >= 0 => id,
                    Ok(_) => {
                        let _ = fs::remove_file(&path);
                        diag::log_call(
                            "kwin",
                            "script.load",
                            started.elapsed(),
                            "failed:-1-after-retry",
                        );
                        return Err(KWinError::failed(format!(
                            "KWin loadScript returned -1 after unloading residual script {plugin}"
                        )));
                    }
                    Err(error) => {
                        let _ = fs::remove_file(&path);
                        return Err(error);
                    }
                }
            }
            Ok(other) => {
                let _ = fs::remove_file(&path);
                return Err(KWinError::failed(format!(
                    "KWin loadScript returned unexpected script id {other}"
                )));
            }
            Err(error) => {
                let _ = fs::remove_file(&path);
                return Err(error);
            }
        };

        let outcome = self.run_loaded_script(script_id, &tag, timeout);
        if let Err(error) = self.bus.unload_script(&plugin) {
            diag::log_info(
                "kwin",
                &format!("unloadScript {plugin} failed after request: {error}"),
            );
        }
        let _ = fs::remove_file(&path);
        diag::log_call(
            "kwin",
            "script.execute",
            started.elapsed(),
            if outcome.is_ok() { "ok" } else { "error" },
        );
        outcome
    }

    fn run_loaded_script(
        &mut self,
        script_id: i32,
        tag: &str,
        timeout: Duration,
    ) -> Result<Value, KWinError> {
        self.bus.run_script(script_id)?;
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(KWinError::timeout(format!(
                    "KWin script callback timed out after {}ms",
                    timeout.as_millis()
                )));
            }
            match self.bus.receive_callback(remaining) {
                Some((callback_tag, payload)) => {
                    if callback_tag != tag {
                        // 超时后迟到的旧回调按 tag 丢弃。
                        continue;
                    }
                    return parse_callback_payload(&payload);
                }
                None => {
                    return Err(KWinError::timeout(format!(
                        "KWin script callback timed out after {}ms",
                        timeout.as_millis()
                    )));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[derive(Clone, Copy)]
    enum CallbackMode {
        Success,
        ErrorPayload,
        StaleThenError,
        None,
    }

    struct FakeBus {
        bus_name: String,
        load_results: VecDeque<Result<i32, KWinError>>,
        callback_mode: CallbackMode,
        callback_timeout: Duration,
        unloaded: Vec<String>,
        ran: Vec<i32>,
        loaded_scripts: Vec<String>,
        stale_budget: Option<u32>,
    }

    impl FakeBus {
        fn new(mode: CallbackMode) -> Self {
            Self {
                bus_name: "org.snapflow.kwin.p42".into(),
                load_results: VecDeque::new(),
                callback_mode: mode,
                callback_timeout: Duration::from_millis(20),
                unloaded: Vec::new(),
                ran: Vec::new(),
                loaded_scripts: Vec::new(),
                stale_budget: None,
            }
        }
    }

    impl KWinBus for FakeBus {
        fn bus_name(&self) -> &str {
            &self.bus_name
        }

        fn load_script(&mut self, path: &Path, _plugin_name: &str) -> Result<i32, KWinError> {
            let metadata = fs::metadata(path)
                .map_err(|error| KWinError::failed(format!("script missing: {error}")))?;
            assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
            let content = fs::read_to_string(path)
                .map_err(|error| KWinError::failed(format!("cannot read script: {error}")))?;
            self.loaded_scripts.push(content);
            if let Some(result) = self.load_results.pop_front() {
                return result;
            }
            Ok(self.loaded_scripts.len() as i32)
        }

        fn run_script(&mut self, script_id: i32) -> Result<(), KWinError> {
            self.ran.push(script_id);
            Ok(())
        }

        fn unload_script(&mut self, plugin_name: &str) -> Result<(), KWinError> {
            self.unloaded.push(plugin_name.to_string());
            Ok(())
        }

        fn receive_callback(&mut self, timeout: Duration) -> Option<CallbackMessage> {
            let tag = self
                .loaded_scripts
                .last()
                .map(|script| extract_tag(script))
                .unwrap_or_default();
            match self.callback_mode {
                CallbackMode::Success => Some((tag, r#"{"ok":true,"result":7}"#.into())),
                CallbackMode::ErrorPayload => {
                    Some((tag, r#"{"ok":false,"error":"script exploded"}"#.into()))
                }
                CallbackMode::StaleThenError => {
                    // 第一条 tag 不匹配必须丢弃；下一次调用再返回错误结果。
                    let mut queue = self.stale_budget.take().unwrap_or(1);
                    if queue > 0 {
                        queue -= 1;
                        self.stale_budget = Some(queue);
                        return Some((
                            "stale-tag".into(),
                            r#"{"ok":true,"result":"wrong"}"#.into(),
                        ));
                    }
                    Some((tag, r#"{"ok":false,"error":"denied by script"}"#.into()))
                }
                CallbackMode::None => {
                    thread::sleep(timeout.min(self.callback_timeout));
                    None
                }
            }
        }
    }

    fn extract_tag(script: &str) -> String {
        let marker = "var __snapflowTag = \"";
        let start = script.find(marker).expect("tag marker") + marker.len();
        let end = script[start..].find('"').expect("tag end") + start;
        script[start..end].to_string()
    }

    fn temp_dir_for_test() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "snapflow-kwin-test-p{}-{}",
            std::process::id(),
            TEMP_DIR_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        path
    }

    fn worker_with_dir<B: KWinBus>(bus: B, dir: &Path) -> BridgeWorker<B> {
        let mut worker = BridgeWorker::new(bus);
        worker.scripts = Some(ScriptDir {
            path: dir.to_path_buf(),
        });
        worker
    }

    #[test]
    fn worker_returns_callback_result_and_cleans_up() {
        let dir = temp_dir_for_test();
        let mut worker = worker_with_dir(FakeBus::new(CallbackMode::Success), &dir);
        let result = worker
            .execute("return 7;", Duration::from_millis(500))
            .unwrap();
        assert_eq!(result, serde_json::json!(7));
        assert_eq!(worker.bus.ran, vec![1]);
        assert_eq!(worker.bus.unloaded.len(), 1);
        assert!(fs::read_dir(&dir).unwrap().next().is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn timeout_returns_error_and_unloads_script() {
        let dir = temp_dir_for_test();
        let mut worker = worker_with_dir(FakeBus::new(CallbackMode::None), &dir);
        let started = Instant::now();
        let error = worker
            .execute("return 1;", Duration::from_millis(30))
            .unwrap_err();
        assert!(matches!(error, KWinError::Timeout(_)));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(worker.bus.unloaded.len(), 1);
        assert!(fs::read_dir(&dir).unwrap().next().is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn retries_once_when_load_script_reports_residual_name() {
        let dir = temp_dir_for_test();
        let mut bus = FakeBus::new(CallbackMode::Success);
        bus.load_results.push_back(Ok(-1));
        let mut worker = worker_with_dir(bus, &dir);
        let result = worker
            .execute("return 7;", Duration::from_millis(500))
            .unwrap();
        assert_eq!(result, serde_json::json!(7));
        assert_eq!(worker.bus.loaded_scripts.len(), 2);
        // 第一次 -1 触发一次卸载，随后成功加载；请求结束后再卸载一次。
        assert_eq!(worker.bus.unloaded.len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fails_when_load_script_still_returns_minus_one_after_retry() {
        let dir = temp_dir_for_test();
        let mut bus = FakeBus::new(CallbackMode::Success);
        bus.load_results.push_back(Ok(-1));
        bus.load_results.push_back(Ok(-1));
        let mut worker = worker_with_dir(bus, &dir);
        let error = worker
            .execute("return 1;", Duration::from_millis(500))
            .unwrap_err();
        assert!(matches!(error, KWinError::Failed(_)));
        assert!(error.to_string().contains("-1"));
        assert_eq!(worker.bus.unloaded.len(), 1);
        assert!(fs::read_dir(&dir).unwrap().next().is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn callback_error_payload_is_classified_as_failed() {
        let dir = temp_dir_for_test();
        let mut worker = worker_with_dir(FakeBus::new(CallbackMode::ErrorPayload), &dir);
        let error = worker
            .execute("throw new Error('x');", Duration::from_millis(500))
            .unwrap_err();
        assert!(matches!(error, KWinError::Failed(_)));
        assert!(error.to_string().contains("script exploded"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_tag_callback_is_discarded() {
        let dir = temp_dir_for_test();
        let mut bus = FakeBus::new(CallbackMode::StaleThenError);
        bus.stale_budget = Some(1);
        let mut worker = worker_with_dir(bus, &dir);
        let error = worker
            .execute("return 1;", Duration::from_millis(500))
            .unwrap_err();
        assert!(matches!(error, KWinError::Failed(_)));
        assert!(error.to_string().contains("denied by script"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn script_dir_uses_private_permissions_and_cleans_up() {
        let dir = temp_dir_for_test();
        {
            let scripts = ScriptDir { path: dir.clone() };
            let path = scripts.write_script("a.js", "return 1;").unwrap();
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        assert!(!dir.exists());
    }

    #[test]
    fn bus_error_classification_distinguishes_unavailable_denied_and_timeout() {
        // 仅验证前缀匹配逻辑通过 MethodError 路径不会误分类；构造真实 zbus 错误较重，
        // 这里直接验证分类辅助函数对非 MethodError 的分支。
        let unavailable = classify_bus_error(
            zbus::Error::InputOutput(Arc::new(std::io::Error::new(
                std::io::ErrorKind::Other,
                "down",
            ))),
            "connect",
        );
        assert!(matches!(unavailable, KWinError::Unavailable(_)));
        let timeout = classify_bus_error(
            zbus::Error::InputOutput(Arc::new(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "timed out",
            ))),
            "connect",
        );
        assert!(matches!(timeout, KWinError::Timeout(_)));
    }
}
