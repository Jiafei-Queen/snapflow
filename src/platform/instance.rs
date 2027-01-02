//! 单实例命令通道：再次启动时把控制台显示等命令转给已运行实例。
//!
//! Unix 使用用户私有目录中的 socket 并校验文件与对端归属；其他平台暂未实现，
//! 绑定总是成功、转发返回不支持。

use std::fmt;
use std::path::Path;

use crate::hotkey::HotkeyAction;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstanceCommand {
    ShowConsole,
    Quit,
    CaptureClipboard { display: Option<String> },
    CaptureTranslate { display: Option<String> },
}

impl InstanceCommand {
    pub fn capture(action: HotkeyAction, display: Option<String>) -> Self {
        let display = display.and_then(sanitize_display_target);
        match action {
            HotkeyAction::OcrToClipboard => Self::CaptureClipboard { display },
            HotkeyAction::OcrToTranslate => Self::CaptureTranslate { display },
        }
    }

    fn write_wire(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ShowConsole => f.write_str("show-console"),
            Self::Quit => f.write_str("quit"),
            Self::CaptureClipboard { display: None } => f.write_str("capture-clipboard"),
            Self::CaptureClipboard {
                display: Some(display),
            } => write!(f, "capture-clipboard\t{display}"),
            Self::CaptureTranslate { display: None } => f.write_str("capture-translate"),
            Self::CaptureTranslate {
                display: Some(display),
            } => write!(f, "capture-translate\t{display}"),
        }
    }

    #[cfg(unix)]
    fn parse(value: &str) -> Option<Self> {
        let trimmed = value.trim_matches(['\r', '\n']);
        let (verb, target) = match trimmed.split_once('\t') {
            Some((verb, rest)) => (
                verb.trim(),
                Some(sanitize_display_target(rest.to_string())?),
            ),
            None => (trimmed.trim(), None),
        };
        match (verb, target) {
            ("show-console", None) => Some(Self::ShowConsole),
            ("quit", None) => Some(Self::Quit),
            ("capture-clipboard", display) => Some(Self::CaptureClipboard { display }),
            ("capture-translate", display) => Some(Self::CaptureTranslate { display }),
            _ => None,
        }
    }
}

fn sanitize_display_target(value: String) -> Option<String> {
    if value
        .chars()
        .any(|ch| matches!(ch, '\n' | '\r' | '\t' | '\0'))
    {
        return None;
    }
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_string())
}

impl fmt::Display for InstanceCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_wire(f)
    }
}

#[cfg(unix)]
mod platform {
    use std::fs;
    use std::io::{self, BufRead, BufReader, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use super::{InstanceCommand, InstanceError};

    const MAX_SOCKET_PATH: usize = 100;
    const ACCEPT_POLL: Duration = Duration::from_millis(50);

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct FileId {
        dev: u64,
        ino: u64,
    }

    impl FileId {
        fn from_meta(meta: &fs::Metadata) -> Self {
            Self {
                dev: meta.dev(),
                ino: meta.ino(),
            }
        }
    }

    enum Existing {
        Running,
        Stale(Option<FileId>),
    }

    fn current_uid() -> u32 {
        unsafe { libc::getuid() }
    }

    fn env_non_empty(name: &str) -> Option<std::ffi::OsString> {
        std::env::var_os(name).filter(|value| !value.is_empty())
    }

    fn is_private_dir(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|meta| {
            meta.file_type().is_dir() && meta.uid() == current_uid() && meta.mode() & 0o077 == 0
        })
    }

    fn verify_private_dir(path: &Path, meta: &fs::Metadata) -> io::Result<()> {
        if !meta.file_type().is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} is not a private directory", path.display()),
            ));
        }
        if meta.uid() != current_uid() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} is owned by another user", path.display()),
            ));
        }
        if meta.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} is accessible by other users", path.display()),
            ));
        }
        Ok(())
    }

    fn ensure_private_dir(dir: &Path) -> io::Result<()> {
        match fs::symlink_metadata(dir) {
            Ok(meta) => verify_private_dir(dir, &meta),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if let Some(grand) = dir.parent() {
                    fs::create_dir_all(grand)?;
                }
                match fs::create_dir(dir) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error),
                }
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
                let meta = fs::symlink_metadata(dir)?;
                verify_private_dir(dir, &meta)
            }
            Err(error) => Err(error),
        }
    }

    fn ensure_private_parent(path: &Path) -> io::Result<()> {
        let parent = path.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("socket path {} has no parent directory", path.display()),
            )
        })?;
        ensure_private_dir(parent)
    }

    pub fn candidate_socket_paths() -> Vec<PathBuf> {
        let uid = current_uid();
        let mut raw = Vec::new();
        if let Some(runtime) = env_non_empty("XDG_RUNTIME_DIR") {
            let runtime = PathBuf::from(runtime);
            if is_private_dir(&runtime) {
                raw.push(runtime.join("snapflow").join("snapflow.sock"));
            }
        }
        if let Some(home) = env_non_empty("HOME") {
            raw.push(
                PathBuf::from(home)
                    .join(".local")
                    .join("run")
                    .join("snapflow")
                    .join("snapflow.sock"),
            );
        }
        raw.push(
            PathBuf::from("/tmp")
                .join(format!("snapflow-{uid}"))
                .join("snapflow.sock"),
        );

        let mut filtered: Vec<PathBuf> = raw
            .iter()
            .filter(|path| path.as_os_str().as_bytes().len() <= MAX_SOCKET_PATH)
            .cloned()
            .collect();
        if filtered.is_empty()
            && let Some(last) = raw.pop()
        {
            filtered.push(last);
        }
        filtered
    }

    fn verify_peer(stream: &UnixStream) -> io::Result<()> {
        let fd = stream.as_raw_fd();
        #[cfg(target_os = "macos")]
        {
            let mut euid: libc::uid_t = 0;
            let mut egid: libc::gid_t = 0;
            if unsafe { libc::getpeereid(fd, &mut euid, &mut egid) } != 0 {
                return Err(io::Error::last_os_error());
            }
            if euid != current_uid() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "instance socket peer belongs to another user",
                ));
            }
            Ok(())
        }
        #[cfg(target_os = "linux")]
        {
            let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            if unsafe {
                libc::getsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_PEERCRED,
                    (&mut cred as *mut libc::ucred).cast(),
                    &mut len,
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
            if cred.uid != current_uid() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "instance socket peer belongs to another user",
                ));
            }
            Ok(())
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = fd;
            Ok(())
        }
    }

    fn checked_connect(path: &Path) -> io::Result<UnixStream> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.file_type().is_socket() {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                "instance path is not a socket",
            ));
        }
        if meta.uid() != current_uid() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "instance socket belongs to another user",
            ));
        }
        let stream = UnixStream::connect(path)?;
        verify_peer(&stream)?;
        Ok(stream)
    }

    pub fn send_to(path: &Path, command: InstanceCommand) -> Result<(), InstanceError> {
        let mut stream = checked_connect(path).map_err(|source| InstanceError::Connect {
            path: path.to_path_buf(),
            source,
        })?;
        stream
            .set_write_timeout(Some(Duration::from_secs(1)))
            .map_err(InstanceError::Io)?;
        writeln!(stream, "{command}").map_err(InstanceError::Io)?;
        stream.flush().map_err(InstanceError::Io)?;
        Ok(())
    }

    pub fn probe(path: &Path) -> Result<bool, InstanceError> {
        match checked_connect(path) {
            Ok(_) => Ok(true),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                Ok(false)
            }
            Err(source) => Err(InstanceError::Connect {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    pub struct Guard {
        path: PathBuf,
        identity: FileId,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            if let Err(error) = remove_socket_identity(&self.path, self.identity)
                && error.kind() != io::ErrorKind::NotFound
            {
                eprintln!(
                    "Warning: failed to remove instance socket {}: {error}",
                    self.path.display()
                );
            }
        }
    }

    fn remove_socket_identity(path: &Path, identity: FileId) -> io::Result<()> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if meta.file_type().is_socket()
            && meta.uid() == current_uid()
            && FileId::from_meta(&meta) == identity
        {
            match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error),
            }
        } else {
            Ok(())
        }
    }

    fn probe_existing(path: &Path) -> Result<Existing, InstanceError> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Existing::Stale(None));
            }
            Err(error) => return Err(InstanceError::Io(error)),
        };
        if !meta.file_type().is_socket() {
            return Err(InstanceError::Io(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} exists and is not an instance socket", path.display()),
            )));
        }
        if meta.uid() != current_uid() {
            return Err(InstanceError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} is owned by another user", path.display()),
            )));
        }
        let identity = FileId::from_meta(&meta);
        match UnixStream::connect(path) {
            Ok(stream) => {
                verify_peer(&stream).map_err(|source| InstanceError::Connect {
                    path: path.to_path_buf(),
                    source,
                })?;
                Ok(Existing::Running)
            }
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                Ok(Existing::Stale(Some(identity)))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Existing::Stale(None)),
            Err(source) => Err(InstanceError::Connect {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    fn remove_stale(path: &Path, identity: Option<FileId>) -> Result<(), InstanceError> {
        let Some(identity) = identity else {
            return Ok(());
        };
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(InstanceError::Io(error)),
        };
        if !meta.file_type().is_socket()
            || meta.uid() != current_uid()
            || FileId::from_meta(&meta) != identity
        {
            return Ok(());
        }
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(InstanceError::Io(error)),
        }
    }

    pub fn acquire(
        path: &Path,
        on_command: impl Fn(InstanceCommand) + Send + Sync + 'static,
    ) -> Result<Option<Guard>, InstanceError> {
        ensure_private_parent(path).map_err(InstanceError::Io)?;
        let on_command: Arc<dyn Fn(InstanceCommand) + Send + Sync> = Arc::new(on_command);
        for _ in 0..4 {
            match UnixListener::bind(path) {
                Ok(listener) => {
                    if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(0o600))
                    {
                        let _ = fs::remove_file(path);
                        return Err(InstanceError::Io(error));
                    }
                    if let Err(error) = listener.set_nonblocking(true) {
                        let _ = fs::remove_file(path);
                        return Err(InstanceError::Io(error));
                    }
                    let meta = match fs::symlink_metadata(path) {
                        Ok(meta) => meta,
                        Err(error) => {
                            let _ = fs::remove_file(path);
                            return Err(InstanceError::Io(error));
                        }
                    };
                    let identity = FileId::from_meta(&meta);
                    let stop = Arc::new(AtomicBool::new(false));
                    let thread_stop = stop.clone();
                    let thread_commands = on_command.clone();
                    let thread = match thread::Builder::new()
                        .name("snapflow-instance".into())
                        .spawn(move || accept_loop(listener, thread_commands, thread_stop))
                    {
                        Ok(thread) => thread,
                        Err(error) => {
                            let _ = remove_socket_identity(path, identity);
                            return Err(InstanceError::Io(error));
                        }
                    };
                    return Ok(Some(Guard {
                        path: path.to_path_buf(),
                        identity,
                        stop,
                        thread: Some(thread),
                    }));
                }
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                    match probe_existing(path)? {
                        Existing::Running => return Ok(None),
                        Existing::Stale(identity) => remove_stale(path, identity)?,
                    }
                }
                Err(source) => {
                    return Err(InstanceError::Bind {
                        path: path.to_path_buf(),
                        source,
                    });
                }
            }
        }
        Err(InstanceError::Bind {
            path: path.to_path_buf(),
            source: io::Error::new(
                io::ErrorKind::AlreadyExists,
                "cannot acquire instance socket after retries",
            ),
        })
    }

    fn accept_loop(
        listener: UnixListener,
        on_command: Arc<dyn Fn(InstanceCommand) + Send + Sync>,
        stop: Arc<AtomicBool>,
    ) {
        while !stop.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, _)) => handle_client(stream, &on_command),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(ACCEPT_POLL);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error)
                    if matches!(
                        error.raw_os_error(),
                        Some(code) if code == libc::EMFILE || code == libc::ENFILE
                    ) =>
                {
                    thread::sleep(Duration::from_millis(100));
                }
                Err(_) => thread::sleep(ACCEPT_POLL),
            }
        }
    }

    fn handle_client(stream: UnixStream, on_command: &Arc<dyn Fn(InstanceCommand) + Send + Sync>) {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut line = String::new();
        let mut reader = BufReader::new(&stream);
        if reader.read_line(&mut line).is_err() {
            return;
        }
        if let Some(command) = InstanceCommand::parse(line.trim()) {
            on_command(command);
        }
    }
}

#[cfg(not(unix))]
mod platform {
    use std::path::{Path, PathBuf};

    use super::{InstanceCommand, InstanceError};

    pub fn candidate_socket_paths() -> Vec<PathBuf> {
        vec![PathBuf::new()]
    }

    pub fn send_to(_path: &Path, _command: InstanceCommand) -> Result<(), InstanceError> {
        Err(InstanceError::Unsupported)
    }

    pub fn probe(_path: &Path) -> Result<bool, InstanceError> {
        Ok(false)
    }

    pub struct Guard;

    pub fn acquire(
        _path: &Path,
        _on_command: impl Fn(InstanceCommand) + Send + Sync + 'static,
    ) -> Result<Option<Guard>, InstanceError> {
        Ok(Some(Guard))
    }
}

pub struct InstanceGuard {
    _inner: platform::Guard,
}

/// 尝试成为主实例；若已有实例在运行则返回 `Ok(None)`。
///
/// 按候选路径顺序尝试，避免单一运行目录权限异常直接阻断单实例通道。
pub fn bind_or_probe(
    on_command: impl Fn(InstanceCommand) + Send + Sync + 'static,
) -> Result<Option<InstanceGuard>, InstanceError> {
    let paths = platform::candidate_socket_paths();
    bind_or_probe_candidates(&paths, on_command)
}

fn bind_or_probe_candidates(
    paths: &[std::path::PathBuf],
    on_command: impl Fn(InstanceCommand) + Send + Sync + 'static,
) -> Result<Option<InstanceGuard>, InstanceError> {
    if matches!(probe_candidates(paths), Ok(true)) {
        return Ok(None);
    }
    let on_command: std::sync::Arc<dyn Fn(InstanceCommand) + Send + Sync> =
        std::sync::Arc::new(on_command);
    let mut first_error = None;
    for path in paths {
        let callback = on_command.clone();
        match bind_or_probe_at(path, move |command| callback(command)) {
            Ok(outcome) => return Ok(outcome),
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    Err(first_error.unwrap_or(InstanceError::Unsupported))
}

fn bind_or_probe_at(
    path: &Path,
    on_command: impl Fn(InstanceCommand) + Send + Sync + 'static,
) -> Result<Option<InstanceGuard>, InstanceError> {
    let inner = platform::acquire(path, on_command)?;
    Ok(inner.map(|inner| InstanceGuard { _inner: inner }))
}

/// 把命令发送给已运行实例；没有实例时返回连接错误。
pub fn send(command: InstanceCommand) -> Result<(), InstanceError> {
    let paths = platform::candidate_socket_paths();
    send_candidates(&paths, command)
}

fn send_candidates(
    paths: &[std::path::PathBuf],
    command: InstanceCommand,
) -> Result<(), InstanceError> {
    let mut clean_absent_error = None;
    let mut first_error = None;
    for path in paths {
        match send_to(path, command.clone()) {
            Ok(()) => return Ok(()),
            Err(error @ InstanceError::Io(_)) => return Err(error),
            Err(error)
                if matches!(
                    &error,
                    InstanceError::Connect { source, .. }
                        if matches!(
                            source.kind(),
                            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                        )
                ) =>
            {
                if clean_absent_error.is_none() {
                    clean_absent_error = Some(error);
                }
            }
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    Err(clean_absent_error
        .or(first_error)
        .unwrap_or(InstanceError::Unsupported))
}

pub fn send_to(path: &Path, command: InstanceCommand) -> Result<(), InstanceError> {
    platform::send_to(path, command)
}

pub fn probe() -> Result<bool, InstanceError> {
    let paths = platform::candidate_socket_paths();
    probe_candidates(&paths)
}

fn probe_candidates(paths: &[std::path::PathBuf]) -> Result<bool, InstanceError> {
    let mut any_clean = false;
    let mut first_error = None;
    for path in paths {
        match platform::probe(path) {
            Ok(true) => return Ok(true),
            Ok(false) => any_clean = true,
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    if any_clean {
        Ok(false)
    } else {
        Err(first_error.unwrap_or(InstanceError::Unsupported))
    }
}

pub type Guard = InstanceGuard;

pub fn bind_at(
    path: &Path,
    on_command: impl Fn(InstanceCommand) + Send + Sync + 'static,
) -> Result<InstanceGuard, InstanceError> {
    bind_or_probe_at(path, on_command)?.ok_or(InstanceError::AlreadyRunning)
}

mod instance_error {
    use std::io;
    use std::path::PathBuf;

    #[derive(Debug, thiserror::Error)]
    pub enum InstanceError {
        #[error("single-instance channel is not implemented on this platform")]
        Unsupported,
        #[error("single-instance channel is already owned by another running instance")]
        AlreadyRunning,
        #[error("failed to bind instance socket {}: {source}", path.display())]
        Bind {
            path: PathBuf,
            #[source]
            source: io::Error,
        },
        #[error("failed to connect to instance socket {}: {source}", path.display())]
        Connect {
            path: PathBuf,
            #[source]
            source: io::Error,
        },
        #[error("instance channel I/O failed: {0}")]
        Io(#[from] io::Error),
    }
}

pub use instance_error::InstanceError;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn temp_socket(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let short = if name.len() > 6 { &name[..6] } else { name };
        let dir = std::env::temp_dir().join(format!("sf-{short}-{nonce}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        dir.join("sock")
    }

    fn cleanup(path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::remove_dir_all(parent);
        }
    }

    #[test]
    fn forwards_commands_and_cleans_up_socket() {
        let path = temp_socket("forward");
        let (tx, rx) = mpsc::channel();
        let guard = bind_at(&path, move |command| {
            let _ = tx.send(command);
        })
        .unwrap();
        assert!(probe_path(&path));
        assert!(bind_or_probe_at(&path, |_| {}).unwrap().is_none());

        send_to(&path, InstanceCommand::ShowConsole).unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            InstanceCommand::ShowConsole
        );
        send_to(&path, InstanceCommand::Quit).unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            InstanceCommand::Quit
        );
        send_to(&path, InstanceCommand::CaptureTranslate { display: None }).unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            InstanceCommand::CaptureTranslate { display: None }
        );
        send_to(
            &path,
            InstanceCommand::CaptureClipboard {
                display: Some("DP-1".into()),
            },
        )
        .unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            InstanceCommand::CaptureClipboard {
                display: Some("DP-1".into()),
            }
        );

        // 旧协议字符串继续兼容。
        assert_eq!(
            InstanceCommand::parse("capture-clipboard\n"),
            Some(InstanceCommand::CaptureClipboard { display: None })
        );
        assert_eq!(
            InstanceCommand::parse("capture-translate\n"),
            Some(InstanceCommand::CaptureTranslate { display: None })
        );
        assert_eq!(
            InstanceCommand::parse("capture-clipboard\tDP-1\n"),
            Some(InstanceCommand::CaptureClipboard {
                display: Some("DP-1".into())
            })
        );
        assert_eq!(InstanceCommand::parse("capture-clipboard\t\n"), None);
        assert_eq!(InstanceCommand::parse("show-console\tDP-1\n"), None);
        assert_eq!(
            InstanceCommand::parse("quit\n"),
            Some(InstanceCommand::Quit)
        );
        assert_eq!(InstanceCommand::parse("quit\tDP-1\n"), None);

        drop(guard);
        assert!(!path.exists());
        cleanup(&path);
    }

    #[test]
    fn removes_stale_socket_before_binding() {
        let path = temp_socket("stale");
        {
            let _ = std::os::unix::net::UnixListener::bind(&path).unwrap();
        }
        let guard = bind_at(&path, |_| {}).unwrap();
        assert!(probe_path(&path));
        drop(guard);
        cleanup(&path);
    }

    #[test]
    fn probe_treats_missing_socket_as_not_running() {
        let path = temp_socket("missing");
        assert!(!platform::probe(&path).unwrap());
        cleanup(&path);
    }

    #[test]
    fn bind_or_probe_detects_existing_instance_on_fallback_candidate() {
        let primary = temp_socket("prim");
        let fallback = temp_socket("fall");
        let guard = bind_at(&fallback, |_| {}).unwrap();

        let second = bind_or_probe_candidates(&[primary.clone(), fallback.clone()], |_| {}).unwrap();
        assert!(second.is_none());
        assert!(!primary.exists());

        drop(guard);
        cleanup(&primary);
        cleanup(&fallback);
    }

    #[test]
    fn send_prefers_clean_absent_error_over_earlier_permission_denied() {
        let blocked = temp_socket("block");
        let blocked_dir = blocked.parent().unwrap().to_path_buf();
        let clean = temp_socket("clean");
        std::fs::set_permissions(&blocked_dir, std::fs::Permissions::from_mode(0o000)).unwrap();

        let err = send_candidates(&[blocked.clone(), clean.clone()], InstanceCommand::Quit)
            .expect_err("no instance should be reachable");
        assert!(matches!(
            err,
            InstanceError::Connect { ref source, .. }
                if source.kind() == std::io::ErrorKind::NotFound
        ));
        assert!(!probe_candidates(&[blocked.clone(), clean.clone()]).unwrap());

        std::fs::set_permissions(&blocked_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        cleanup(&blocked);
        cleanup(&clean);
    }

    fn probe_path(path: &Path) -> bool {
        std::os::unix::net::UnixStream::connect(path).is_ok()
    }
}
