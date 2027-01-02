//! 全局热键服务契约：托管/外部模式、暂停恢复、录键与异步事件。

use std::sync::Arc;

use crate::hotkey::{HotkeyAction, HotkeyBindings};

use super::error::HotkeyError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyMode {
    /// SnapFlow 能直接注册并接收按键事件。
    Managed,
    /// 绑定由桌面环境/合成器配置管理，SnapFlow 只提供命令。
    External,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedHotkey {
    pub token: String,
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub meta: bool,
}

/// 录键会话守卫；释放时自动停止原始按键捕获。
pub struct HotkeyCaptureGuard {
    on_drop: Option<Box<dyn FnOnce()>>,
}

impl HotkeyCaptureGuard {
    pub fn new(on_drop: impl FnOnce() + 'static) -> Self {
        Self {
            on_drop: Some(Box::new(on_drop)),
        }
    }

    pub fn noop() -> Self {
        Self { on_drop: None }
    }
}

impl Drop for HotkeyCaptureGuard {
    fn drop(&mut self) {
        if let Some(cleanup) = self.on_drop.take() {
            cleanup();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotkeyDisplayBindings {
    pub ocr_to_clipboard: String,
    pub ocr_to_translate: String,
}

impl HotkeyDisplayBindings {
    pub fn from_bindings(bindings: &HotkeyBindings) -> Self {
        Self {
            ocr_to_clipboard: bindings.ocr_to_clipboard.to_string(),
            ocr_to_translate: bindings.ocr_to_translate.to_string(),
        }
    }

    pub fn system_managed() -> Self {
        Self {
            ocr_to_clipboard: "由系统配置管理".into(),
            ocr_to_translate: "由系统配置管理".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalHotkeyGuide {
    pub summary: String,
    pub clipboard_command: String,
    pub translate_command: String,
    pub config_snippet: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HotkeyEvent {
    Pressed {
        action: HotkeyAction,
        activation_token: Option<String>,
    },
    Applied {
        effective: HotkeyDisplayBindings,
    },
    Failed {
        error: HotkeyError,
    },
}

pub type HotkeyEventSink = Arc<dyn Fn(HotkeyEvent) + Send + Sync + 'static>;

pub trait HotkeyService {
    fn mode(&self) -> HotkeyMode;

    /// 返回当前实际生效的快捷键展示值；桌面尚未确认时可返回待确认或由系统管理文案。
    fn effective_bindings(&self) -> Option<HotkeyDisplayBindings> {
        None
    }

    /// 后端名称，用于诊断信息（例如 `global-hotkey`、`portal`、`external`）。
    fn backend_label(&self) -> &'static str {
        match self.mode() {
            HotkeyMode::Managed => "managed",
            HotkeyMode::External => "external",
        }
    }

    /// Managed：提交期望键位，可能立即或异步生效。
    /// External：只保存期望值用于显示，不会注册系统热键。
    fn request_bindings(&mut self, desired: &HotkeyBindings) -> Result<(), HotkeyError>;

    /// 是否支持打开系统/门户的快捷键配置界面。
    fn configure_supported(&self) -> bool {
        false
    }

    /// Managed 且系统提供配置界面时打开它；其余情况返回明确错误。
    fn configure(&mut self) -> Result<(), HotkeyError>;

    /// External 模式下返回供设置页展示的触发命令与桌面配置片段。
    fn external_guide(&self) -> Option<ExternalHotkeyGuide> {
        None
    }

    /// 暂停/恢复监听；External 模式由桌面配置管理，通常返回 Unsupported。
    fn pause_supported(&self) -> bool;
    fn set_paused(&mut self, paused: bool) -> Result<(), HotkeyError>;

    /// 当前是否处于暂停或注册失败未生效态（用于初始化 UI 与托盘状态）。
    fn is_paused(&self) -> bool {
        false
    }

    /// 启动期降级或回退原因（如有）；用于在启动提示卡片与控制台横幅展示。
    fn startup_error(&self) -> Option<String> {
        None
    }

    /// 录键时捕获下一次按键；External 或无录制能力时返回 Unsupported。
    fn capture_supported(&self) -> bool;
    fn begin_capture(
        &mut self,
        action: HotkeyAction,
        on_key: Box<dyn Fn(CapturedHotkey) + Send + 'static>,
    ) -> Result<HotkeyCaptureGuard, HotkeyError>;
}
