//! KDE KWin 脚本桥与 Wayland/KDE 桌面集成。
//!
//! 模块划分：
//! - `script`：KWin JS 模板、参数转义与回调解析（纯函数，可单测）
//! - `bridge`：独占会话总线连接的桥线程、临时脚本生命周期与请求超时
//! - `capture`：Wayland 输出/光标查询与 `ScreenShot2` 原始帧采集
//! - `window`：覆盖层/普通 SnapFlow 窗口的定位与激活辅助

pub mod bridge;
pub mod capture;
pub mod desktop;
pub mod screenshot;
pub mod script;
pub mod window;

use std::fmt;

/// KWin 桥与其他 KDE 集成共用的错误分类。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KWinError {
    /// 会话总线或 KWin 脚本服务不存在。
    Unavailable(String),
    /// 目标 KWin/Plasma 版本缺少所需接口或参数。
    Unsupported(String),
    /// 受限接口或桌面策略拒绝。
    Denied(String),
    /// 脚本或 D-Bus 调用在限定时间内没有完成。
    Timeout(String),
    /// 调用执行失败或返回非法数据。
    Failed(String),
}

impl KWinError {
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable(message.into())
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::Unsupported(message.into())
    }

    pub fn denied(message: impl Into<String>) -> Self {
        Self::Denied(message.into())
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::Timeout(message.into())
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

impl fmt::Display for KWinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(message) => write!(f, "KWin unavailable: {message}"),
            Self::Unsupported(message) => write!(f, "KWin unsupported: {message}"),
            Self::Denied(message) => write!(f, "KWin denied: {message}"),
            Self::Timeout(message) => write!(f, "KWin timeout: {message}"),
            Self::Failed(message) => write!(f, "KWin failed: {message}"),
        }
    }
}

impl std::error::Error for KWinError {}
