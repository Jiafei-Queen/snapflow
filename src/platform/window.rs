//! 进程启动窗口策略入口。
//!
//! 覆盖层与普通窗口的呈现、焦点、拖动、光标和焦点归还均已迁至 `OverlayHost`、
//! `AppWindowHost` 与 `HudHost`（共享每线程 `SlintWindowRuntime`）。

use std::sync::atomic::{AtomicU8, Ordering};

use crate::platform::slint_host::{SlintWindowRuntime, runtime::to_legacy_window_error};

/// 进程当前或启动期的终端附着状态，用于区分无终端桌面启动与交互式终端启动。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleAttachment {
    /// 未附着终端（例如经 GUI 启动器、macOS `.app` 或 Linux `.desktop` 拉起）。
    NoConsole,
    /// 原先独占一个临时控制台窗口，已在桌面启动时释放或隐藏。
    DetachedOwned,
    /// 与父终端共享控制台（例如用户从 PowerShell / CMD / Terminal 启动）。
    SharedConsole,
}

const ATTACHMENT_UNSET: u8 = 0;
const ATTACHMENT_NO_CONSOLE: u8 = 1;
const ATTACHMENT_DETACHED_OWNED: u8 = 2;
const ATTACHMENT_SHARED_CONSOLE: u8 = 3;

static OBSERVED_ATTACHMENT: AtomicU8 = AtomicU8::new(ATTACHMENT_UNSET);

fn encode_attachment(value: ConsoleAttachment) -> u8 {
    match value {
        ConsoleAttachment::NoConsole => ATTACHMENT_NO_CONSOLE,
        ConsoleAttachment::DetachedOwned => ATTACHMENT_DETACHED_OWNED,
        ConsoleAttachment::SharedConsole => ATTACHMENT_SHARED_CONSOLE,
    }
}

fn decode_attachment(raw: u8) -> Option<ConsoleAttachment> {
    match raw {
        ATTACHMENT_NO_CONSOLE => Some(ConsoleAttachment::NoConsole),
        ATTACHMENT_DETACHED_OWNED => Some(ConsoleAttachment::DetachedOwned),
        ATTACHMENT_SHARED_CONSOLE => Some(ConsoleAttachment::SharedConsole),
        _ => None,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WindowError {
    #[error("native window management is not implemented on this platform: {0}")]
    Unsupported(&'static str),
    #[error("failed to get native window handle: {0}")]
    Handle(String),
    #[error("native window operation failed: {0}")]
    Native(String),
}

pub fn prepare_app() -> Result<(), WindowError> {
    SlintWindowRuntime::current()
        .prepare_app()
        .map_err(to_legacy_window_error)
}

/// 查询当前进程的控制台附着状态；若此前已调用 `detach_owned_console()`，
/// 保留已记录的脱离状态，避免句柄释放后误判。
pub fn console_attachment() -> ConsoleAttachment {
    if let Some(observed) = decode_attachment(OBSERVED_ATTACHMENT.load(Ordering::Acquire)) {
        return observed;
    }
    detect_console_attachment()
}

fn detect_console_attachment() -> ConsoleAttachment {
    #[cfg(target_os = "windows")]
    {
        super::windows::window::console_attachment()
    }
    #[cfg(not(target_os = "windows"))]
    {
        use std::io::IsTerminal;
        if std::io::stderr().is_terminal() {
            ConsoleAttachment::SharedConsole
        } else {
            ConsoleAttachment::NoConsole
        }
    }
}

/// GUI / 常驻启动时释放仅属于当前进程的控制台窗口（Windows）；其他平台返回终端检测结果。
pub fn detach_owned_console() -> ConsoleAttachment {
    #[cfg(target_os = "windows")]
    let attachment = super::windows::window::detach_owned_console();
    #[cfg(not(target_os = "windows"))]
    let attachment = detect_console_attachment();

    OBSERVED_ATTACHMENT.store(encode_attachment(attachment), Ordering::Release);
    attachment
}
