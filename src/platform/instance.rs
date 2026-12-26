//! 单实例命令通道：再次启动时把控制台显示等命令转给已运行实例。
//!
//! Unix 使用临时目录下的用户私有 socket；其他平台暂未实现，绑定总是成功、
//! 转发返回不支持。

use std::fmt;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstanceCommand {
    ShowConsole,
    CaptureClipboard,
    CaptureTranslate,
}

impl InstanceCommand {
    fn as_wire(self) -> &'static str {
        match self {
            Self::ShowConsole => "show-console",
            Self::CaptureClipboard => "capture-clipboard",
            Self::CaptureTranslate => "capture-translate",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "show-console" => Some(Self::ShowConsole),
            "capture-clipboard" => Some(Self::CaptureClipboard),
            "capture-translate" => Some(Self::CaptureTranslate),
            _ => None,
        }
    }
}

impl fmt::Display for InstanceCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_wire())
    }
}

#[cfg(unix)]
mod platform {
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use super::{InstanceCommand, InstanceError};

    const SHUTDOWN: &str = "shutdown";

    pub fn default_socket_path() -> PathBuf {
        let uid = unsafe { getuid() };
        std::env::temp_dir().join(format!("snapflow-{uid}.sock"))
    }

    unsafe extern "C" {
        fn getuid() -> u32;
    }

    pub fn send_to(path: &Path, command: InstanceCommand) -> Result<(), InstanceError> {
        let mut stream = UnixStream::connect(path).map_err(|source| InstanceError::Connect {
            path: path.to_path_buf(),
            source,
        })?;
        stream
            .set_write_timeout(Some(Duration::from_secs(1)))
            .map_err(|source| InstanceError::Io(source))?;
        writeln!(stream, "{command}").map_err(InstanceError::Io)?;
        stream.flush().map_err(InstanceError::Io)?;
        Ok(())
    }

    pub fn probe(path: &Path) -> bool {
        UnixStream::connect(path).is_ok()
    }

    pub struct Guard {
        path: PathBuf,
        thread: Option<JoinHandle<()>>,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = send_shutdown(&self.path);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            let _ = fs::remove_file(&self.path);
        }
    }

    fn send_shutdown(path: &Path) -> std::io::Result<()> {
        let mut stream = UnixStream::connect(path)?;
        writeln!(stream, "{SHUTDOWN}")?;
        stream.flush()
    }

    pub fn bind_at(
        path: &Path,
        on_command: impl Fn(InstanceCommand) + Send + Sync + 'static,
    ) -> Result<Guard, InstanceError> {
        if path.exists() && !probe(path) {
            let _ = fs::remove_file(path);
        }
        let listener = UnixListener::bind(path).map_err(|source| InstanceError::Bind {
            path: path.to_path_buf(),
            source,
        })?;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        let path_buf = path.to_path_buf();
        let on_command: Arc<dyn Fn(InstanceCommand) + Send + Sync> = Arc::new(on_command);
        let thread = thread::Builder::new()
            .name("snapflow-instance".into())
            .spawn(move || accept_loop(listener, on_command))
            .map_err(|source| InstanceError::Io(source))?;
        Ok(Guard {
            path: path_buf,
            thread: Some(thread),
        })
    }

    fn accept_loop(
        listener: UnixListener,
        on_command: Arc<dyn Fn(InstanceCommand) + Send + Sync>,
    ) {
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                break;
            };
            let mut line = String::new();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut reader = BufReader::new(&stream);
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            let command = line.trim();
            if command == SHUTDOWN {
                break;
            }
            if let Some(command) = InstanceCommand::parse(command) {
                on_command(command);
            }
        }
    }
}

#[cfg(not(unix))]
mod platform {
    use std::path::{Path, PathBuf};

    use super::{InstanceCommand, InstanceError};

    pub fn default_socket_path() -> PathBuf {
        PathBuf::new()
    }

    pub fn send_to(_path: &Path, _command: InstanceCommand) -> Result<(), InstanceError> {
        Err(InstanceError::Unsupported)
    }

    pub fn probe(_path: &Path) -> bool {
        false
    }

    pub struct Guard;

    pub fn bind_at(
        _path: &Path,
        _on_command: impl Fn(InstanceCommand) + Send + Sync + 'static,
    ) -> Result<Guard, InstanceError> {
        Ok(Guard)
    }
}

pub struct InstanceGuard {
    _inner: platform::Guard,
}

/// 尝试成为主实例；若已有实例在运行则返回 `AlreadyRunning`。
pub fn bind_or_probe(
    on_command: impl Fn(InstanceCommand) + Send + Sync + 'static,
) -> Result<Option<InstanceGuard>, InstanceError> {
    let path = platform::default_socket_path();
    bind_or_probe_at(&path, on_command)
}

fn bind_or_probe_at(
    path: &Path,
    on_command: impl Fn(InstanceCommand) + Send + Sync + 'static,
) -> Result<Option<InstanceGuard>, InstanceError> {
    if platform::probe(path) {
        return Ok(None);
    }
    let guard = platform::bind_at(path, on_command)?;
    Ok(Some(InstanceGuard { _inner: guard }))
}

/// 把命令发送给已运行实例；没有实例时返回连接错误。
pub fn send(command: InstanceCommand) -> Result<(), InstanceError> {
    send_to(&platform::default_socket_path(), command)
}

pub fn send_to(path: &Path, command: InstanceCommand) -> Result<(), InstanceError> {
    platform::send_to(path, command)
}

pub fn probe() -> bool {
    platform::probe(&platform::default_socket_path())
}

pub type Guard = InstanceGuard;

pub fn bind_at(
    path: &Path,
    on_command: impl Fn(InstanceCommand) + Send + Sync + 'static,
) -> Result<InstanceGuard, InstanceError> {
    platform::bind_at(path, on_command).map(|inner| InstanceGuard { _inner: inner })
}

mod instance_error {
    use std::io;
    use std::path::PathBuf;

    #[derive(Debug, thiserror::Error)]
    pub enum InstanceError {
        #[error("single-instance channel is not implemented on this platform")]
        Unsupported,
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
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn temp_socket(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("snapflow-test-{name}-{nonce}.sock"))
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
        send_to(&path, InstanceCommand::CaptureTranslate).unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            InstanceCommand::CaptureTranslate
        );

        drop(guard);
        assert!(!path.exists());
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
    }

    fn probe_path(path: &Path) -> bool {
        std::os::unix::net::UnixStream::connect(path).is_ok()
    }
}
