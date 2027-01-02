//! 外部热键服务（External 模式）：由桌面环境/合成器绑定触发命令，SnapFlow 仅提供命令与配置片段。

use std::path::{Path, PathBuf};

use crate::hotkey::{HotkeyAction, HotkeyBindings};
use crate::platform::contract::{
    CapturedHotkey, ExternalHotkeyGuide, HotkeyCaptureGuard, HotkeyDisplayBindings, HotkeyError,
    HotkeyEvent, HotkeyEventSink, HotkeyMode, HotkeyService,
};
use crate::platform::linux::session::DesktopEnvironment;

/// POSIX shell 安全引用，正确处理可执行路径中的空格、引号和特殊字符。
pub fn shell_quote_arg(arg: &str) -> String {
    if !arg.is_empty()
        && arg.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b'/' | b'-' | b'_' | b'.' | b':' | b'+' | b'=')
        })
    {
        return arg.to_string();
    }
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('\'');
    for ch in arg.chars() {
        if ch == '\'' {
            quoted.push_str("'\"'\"'");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

/// 生成外部快捷键调用的单条命令。
pub fn format_trigger_command(exe: &Path, action: HotkeyAction, display: Option<&str>) -> String {
    let exe_str = shell_quote_arg(&exe.to_string_lossy());
    let action_arg = match action {
        HotkeyAction::OcrToClipboard => "clipboard",
        HotkeyAction::OcrToTranslate => "translate",
    };
    match display.map(str::trim).filter(|value| !value.is_empty()) {
        Some(display) => format!(
            "{exe_str} desktop capture --action {action_arg} --display {}",
            shell_quote_arg(display)
        ),
        None => format!("{exe_str} desktop capture --action {action_arg}"),
    }
}

/// 按当前桌面/合成器语法生成可直接复制的外部快捷键配置片段。
pub fn build_external_guide(
    desktop: &DesktopEnvironment,
    exe: &Path,
    reason: Option<&str>,
) -> ExternalHotkeyGuide {
    let clipboard_command = format_trigger_command(exe, HotkeyAction::OcrToClipboard, None);
    let translate_command = format_trigger_command(exe, HotkeyAction::OcrToTranslate, None);
    let run_command = format!("{} desktop start", shell_quote_arg(&exe.to_string_lossy()));

    let (summary, config_snippet) = match desktop {
        DesktopEnvironment::Hyprland => (
            reason
                .unwrap_or("Hyprland 当前使用外部快捷键绑定，请将以下配置加入 hyprland.conf 并先启动 snapflow desktop start。")
                .to_string(),
            format!(
                "# 先确保常驻实例运行（或加入启动项）：\n\
                 # exec-once = {run_command}\n\
                 bind = ALT SHIFT, S, exec, {clipboard_command}\n\
                 bind = ALT SHIFT, T, exec, {translate_command}"
            ),
        ),
        DesktopEnvironment::Sway => (
            reason
                .unwrap_or("sway 由配置文件管理快捷键，请将以下片段加入 ~/.config/sway/config 并先启动 snapflow desktop start。")
                .to_string(),
            format!(
                "# 先确保常驻实例运行（或加入启动项）：\n\
                 # exec {run_command}\n\
                 bindsym Mod1+Shift+s exec {clipboard_command}\n\
                 bindsym Mod1+Shift+t exec {translate_command}"
            ),
        ),
        _ => (
            reason
                .unwrap_or("当前桌面环境的快捷键由系统设置管理，请在系统快捷键设置中绑定以下命令（需先运行 snapflow desktop start）。")
                .to_string(),
            format!(
                "# 先确保常驻实例运行：{run_command}\n\
                 # OCR 到剪贴板：\n\
                 {clipboard_command}\n\
                 # OCR 到翻译窗口：\n\
                 {translate_command}"
            ),
        ),
    };

    ExternalHotkeyGuide {
        summary,
        clipboard_command,
        translate_command,
        config_snippet,
    }
}

pub struct ExternalHotkeyService {
    desktop: DesktopEnvironment,
    exe: PathBuf,
    reason: Option<String>,
    desired: HotkeyBindings,
}

impl ExternalHotkeyService {
    pub fn new(
        desktop: DesktopEnvironment,
        exe: PathBuf,
        initial_bindings: &HotkeyBindings,
        reason: Option<String>,
        sink: HotkeyEventSink,
    ) -> Self {
        let effective = HotkeyDisplayBindings::system_managed();
        sink(HotkeyEvent::Applied { effective });
        Self {
            desktop,
            exe,
            reason,
            desired: *initial_bindings,
        }
    }
}

impl HotkeyService for ExternalHotkeyService {
    fn mode(&self) -> HotkeyMode {
        HotkeyMode::External
    }

    fn effective_bindings(&self) -> Option<HotkeyDisplayBindings> {
        Some(HotkeyDisplayBindings::system_managed())
    }

    fn backend_label(&self) -> &'static str {
        "external"
    }

    fn request_bindings(&mut self, desired: &HotkeyBindings) -> Result<(), HotkeyError> {
        self.desired = *desired;
        Ok(())
    }

    fn configure(&mut self) -> Result<(), HotkeyError> {
        Err(HotkeyError::unsupported(
            "hotkeys are managed by desktop configuration in External mode",
        ))
    }

    fn external_guide(&self) -> Option<ExternalHotkeyGuide> {
        Some(build_external_guide(
            &self.desktop,
            &self.exe,
            self.reason.as_deref(),
        ))
    }

    fn pause_supported(&self) -> bool {
        false
    }

    fn set_paused(&mut self, _paused: bool) -> Result<(), HotkeyError> {
        Err(HotkeyError::unsupported(
            "pause is not available in External hotkey mode",
        ))
    }

    fn startup_error(&self) -> Option<String> {
        self.reason.clone()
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
            "in-app hotkey recording is not available in External hotkey mode",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn shell_quote_handles_spaces_and_quotes() {
        assert_eq!(shell_quote_arg("/usr/bin/snapflow"), "/usr/bin/snapflow");
        assert_eq!(
            shell_quote_arg("/home/user/My Apps/snapflow"),
            "'/home/user/My Apps/snapflow'"
        );
        assert_eq!(
            shell_quote_arg("/tmp/a'b/snapflow"),
            "'/tmp/a'\"'\"'b/snapflow'"
        );
    }

    #[test]
    fn external_snippets_quote_spaces_include_both_actions_and_run_hint() {
        let exe = Path::new("/opt/My SnapFlow/snapflow");
        let hypr = build_external_guide(&DesktopEnvironment::Hyprland, exe, None);
        assert!(
            hypr.clipboard_command
                .contains("'/opt/My SnapFlow/snapflow' desktop capture --action clipboard")
        );
        assert!(
            hypr.translate_command
                .contains("'/opt/My SnapFlow/snapflow' desktop capture --action translate")
        );
        assert!(hypr.config_snippet.contains("bind = ALT SHIFT, S, exec,"));
        assert!(hypr.config_snippet.contains("bind = ALT SHIFT, T, exec,"));
        assert!(
            hypr.config_snippet
                .contains("exec-once = '/opt/My SnapFlow/snapflow' desktop start")
        );

        let sway = build_external_guide(&DesktopEnvironment::Sway, exe, None);
        assert!(sway.config_snippet.contains("bindsym Mod1+Shift+s exec"));
        assert!(sway.config_snippet.contains("bindsym Mod1+Shift+t exec"));
        assert!(
            sway.config_snippet
                .contains("exec '/opt/My SnapFlow/snapflow' desktop start")
        );
    }

    #[test]
    fn external_service_reports_mode_and_rejects_pause_and_capture() {
        let bindings = crate::hotkey::parse_bindings(&Default::default()).unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink_events = events.clone();
        let mut service = ExternalHotkeyService::new(
            DesktopEnvironment::Sway,
            PathBuf::from("/usr/bin/snapflow"),
            &bindings,
            None,
            Arc::new(move |event| sink_events.lock().unwrap().push(event)),
        );
        assert_eq!(service.mode(), HotkeyMode::External);
        assert!(!service.pause_supported());
        assert!(!service.capture_supported());
        assert!(service.set_paused(true).is_err());
        assert!(
            service
                .begin_capture(HotkeyAction::OcrToClipboard, Box::new(|_| {}))
                .is_err()
        );
        assert!(service.external_guide().is_some());
        assert_eq!(events.lock().unwrap().len(), 1);
    }
}
