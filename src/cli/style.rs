//! 终端 ANSI 样式与颜色开关检测。

use std::io::IsTerminal;

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const CYAN: &str = "\x1b[36m";
const BOLD_RED: &str = "\x1b[1;31m";
const BOLD_GREEN: &str = "\x1b[1;32m";
const BOLD_CYAN: &str = "\x1b[1;36m";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Style {
    color: bool,
}

impl Style {
    pub(super) fn stdout() -> Self {
        Self {
            color: should_color(std::io::stdout().is_terminal()),
        }
    }

    pub(super) fn stderr() -> Self {
        Self {
            color: should_color(std::io::stderr().is_terminal()),
        }
    }

    #[cfg(test)]
    pub(super) fn plain() -> Self {
        Self { color: false }
    }

    #[cfg(test)]
    pub(super) fn ansi() -> Self {
        Self { color: true }
    }

    fn paint(self, code: &str, text: &str) -> String {
        if self.color {
            format!("{code}{text}{RESET}")
        } else {
            text.to_string()
        }
    }

    pub(super) fn bold(self, text: &str) -> String {
        self.paint(BOLD, text)
    }

    pub(super) fn header(self, text: &str) -> String {
        self.paint(BOLD_GREEN, text)
    }

    pub(super) fn literal(self, text: &str) -> String {
        self.paint(BOLD_CYAN, text)
    }

    pub(super) fn placeholder(self, text: &str) -> String {
        self.paint(CYAN, text)
    }

    pub(super) fn dim(self, text: &str) -> String {
        self.paint(DIM, text)
    }

    pub(super) fn error(self, text: &str) -> String {
        self.paint(BOLD_RED, text)
    }

    pub(super) fn banner(self, text: &str) -> String {
        self.paint(BOLD_CYAN, text)
    }
}

fn should_color(is_terminal: bool) -> bool {
    let no_color = std::env::var_os("NO_COLOR");
    let clicolor_force = std::env::var_os("CLICOLOR_FORCE");
    let clicolor = std::env::var_os("CLICOLOR");
    let term = std::env::var_os("TERM");
    should_color_with(
        is_terminal,
        no_color.as_deref().and_then(|v| v.to_str()),
        clicolor_force.as_deref().and_then(|v| v.to_str()),
        clicolor.as_deref().and_then(|v| v.to_str()),
        term.as_deref().and_then(|v| v.to_str()),
    )
}

fn should_color_with(
    is_terminal: bool,
    no_color: Option<&str>,
    clicolor_force: Option<&str>,
    clicolor: Option<&str>,
    term: Option<&str>,
) -> bool {
    if matches!(no_color, Some(value) if !value.is_empty()) {
        return false;
    }
    if matches!(clicolor_force, Some(value) if !value.is_empty() && value != "0") {
        return true;
    }
    if matches!(clicolor, Some("0")) {
        return false;
    }
    if matches!(term, Some("dumb")) {
        return false;
    }
    is_terminal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_detection_respects_tty_and_standard_env_vars() {
        assert!(should_color_with(
            true,
            None,
            None,
            None,
            Some("xterm-256color")
        ));
        assert!(!should_color_with(
            false,
            None,
            None,
            None,
            Some("xterm-256color")
        ));
        assert!(!should_color_with(true, Some("1"), Some("1"), None, None));
        assert!(should_color_with(true, Some(""), None, None, None));
        assert!(should_color_with(
            false,
            None,
            Some("1"),
            None,
            Some("dumb")
        ));
        assert!(!should_color_with(false, None, Some("0"), None, None));
        assert!(!should_color_with(true, None, None, Some("0"), None));
        assert!(!should_color_with(true, None, None, None, Some("dumb")));
    }

    #[test]
    fn plain_style_emits_no_escape_sequences() {
        let plain = Style::plain();
        assert_eq!(plain.bold("SnapFlow"), "SnapFlow");
        assert_eq!(plain.header("Usage:"), "Usage:");
        assert_eq!(plain.literal("--help"), "--help");
        assert_eq!(plain.placeholder("<DIR>"), "<DIR>");
        assert_eq!(plain.dim("0.1.0"), "0.1.0");
        assert_eq!(plain.error("error:"), "error:");
    }

    #[test]
    fn ansi_style_wraps_text_with_reset() {
        let ansi = Style::ansi();
        assert_eq!(ansi.bold("SnapFlow"), "\x1b[1mSnapFlow\x1b[0m");
        assert_eq!(ansi.header("Usage:"), "\x1b[1;32mUsage:\x1b[0m");
        assert_eq!(ansi.literal("--help"), "\x1b[1;36m--help\x1b[0m");
        assert_eq!(ansi.placeholder("<DIR>"), "\x1b[36m<DIR>\x1b[0m");
        assert_eq!(ansi.dim("0.1.0"), "\x1b[2m0.1.0\x1b[0m");
        assert_eq!(ansi.error("error:"), "\x1b[1;31merror:\x1b[0m");
    }
}
