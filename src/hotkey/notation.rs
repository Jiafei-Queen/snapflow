//! 全局快捷键的组合键解析与按平台常规写法格式化。
//!
//! 同时支持常规写法（如 `Alt+Shift+S`、`Option+Shift+S`、`Ctrl+Win+S`、`CTRL+SUPER+S`）
//! 与兼容的 Vim 写法（如 `<M-S-s>`）。只支持单个 chord，不支持按键序列；
//! 字母不区分大小写，Shift 必须显式写出，避免歧义。

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyPlatform {
    Macos,
    Windows,
    Linux,
}

impl HotkeyPlatform {
    pub const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::Macos
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self::Linux
        }
    }

    const fn modifier_names(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::Macos => ("Control", "Command", "Option", "Shift"),
            Self::Windows => ("Ctrl", "Win", "Alt", "Shift"),
            Self::Linux => ("Ctrl", "Super", "Alt", "Shift"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub command: bool,
}

impl Modifiers {
    pub fn has_non_shift(self) -> bool {
        self.control || self.alt || self.command
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Char(char),
    Space,
    Enter,
    Escape,
    Tab,
    Backspace,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    Function(u8),
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Char(ch) => write!(f, "{}", ch.to_ascii_uppercase()),
            Self::Space => f.write_str("Space"),
            Self::Enter => f.write_str("Enter"),
            Self::Escape => f.write_str("Esc"),
            Self::Tab => f.write_str("Tab"),
            Self::Backspace => f.write_str("Backspace"),
            Self::Delete => f.write_str("Delete"),
            Self::Insert => f.write_str("Insert"),
            Self::Home => f.write_str("Home"),
            Self::End => f.write_str("End"),
            Self::PageUp => f.write_str("PageUp"),
            Self::PageDown => f.write_str("PageDown"),
            Self::Up => f.write_str("Up"),
            Self::Down => f.write_str("Down"),
            Self::Left => f.write_str("Left"),
            Self::Right => f.write_str("Right"),
            Self::Function(number) => write!(f, "F{number}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyChord {
    pub modifiers: Modifiers,
    pub key: Key,
}

struct PlatformChord(KeyChord, HotkeyPlatform);

impl fmt::Display for PlatformChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (ctrl, cmd, alt, shift) = self.1.modifier_names();
        let modifiers = self.0.modifiers;
        let mut wrote_modifier = false;
        let mut write_mod = |f: &mut fmt::Formatter<'_>, label: &str| -> fmt::Result {
            if wrote_modifier {
                f.write_str("+")?;
            }
            f.write_str(label)?;
            wrote_modifier = true;
            Ok(())
        };
        if modifiers.control {
            write_mod(f, ctrl)?;
        }
        if modifiers.command {
            write_mod(f, cmd)?;
        }
        if modifiers.alt {
            write_mod(f, alt)?;
        }
        if modifiers.shift {
            write_mod(f, shift)?;
        }
        if wrote_modifier {
            f.write_str("+")?;
        }
        write!(f, "{}", self.0.key)
    }
}

impl KeyChord {
    pub fn format_for(self, platform: HotkeyPlatform) -> String {
        PlatformChord(self, platform).to_string()
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        PlatformChord(*self, HotkeyPlatform::current()).fmt(f)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HotkeyError {
    #[error("expected a single chord such as \"Alt+Shift+S\" or \"<M-S-s>\", got \"{0}\"")]
    Malformed(String),
    #[error("unknown modifier \"{0}\"")]
    UnknownModifier(String),
    #[error("duplicate modifier \"{0}\"")]
    DuplicateModifier(String),
    #[error("hotkey must include Ctrl/Control, Alt/Option, or Command/Win/Super")]
    MissingModifier,
    #[error("unknown key \"{0}\"")]
    UnknownKey(String),
}

pub fn parse_chord(input: &str) -> Result<KeyChord, HotkeyError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(HotkeyError::Malformed(input.to_string()));
    }
    if trimmed.starts_with('<') || trimmed.ends_with('>') {
        parse_vim_chord(input, trimmed)
    } else {
        parse_conventional_chord(input, trimmed)
    }
}

fn parse_vim_chord(input: &str, trimmed: &str) -> Result<KeyChord, HotkeyError> {
    let inner = trimmed
        .strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
        .ok_or_else(|| HotkeyError::Malformed(input.to_string()))?;
    if inner.is_empty() || inner.contains('<') || inner.contains('>') || inner.contains('+') {
        return Err(HotkeyError::Malformed(input.to_string()));
    }

    let mut parts: Vec<&str> = inner.split('-').collect();
    let key_token = parts
        .pop()
        .ok_or_else(|| HotkeyError::Malformed(input.to_string()))?;
    let mut modifiers = Modifiers::default();

    for token in parts {
        if token.is_empty() {
            return Err(HotkeyError::Malformed(input.to_string()));
        }
        let name = token.to_ascii_lowercase();
        let slot = match name.as_str() {
            "c" => &mut modifiers.control,
            "m" | "a" => &mut modifiers.alt,
            "s" => &mut modifiers.shift,
            "d" => &mut modifiers.command,
            _ => return Err(HotkeyError::UnknownModifier(token.to_string())),
        };
        if *slot {
            return Err(HotkeyError::DuplicateModifier(token.to_string()));
        }
        *slot = true;
    }

    if !modifiers.has_non_shift() {
        return Err(HotkeyError::MissingModifier);
    }

    let key = parse_key(key_token)?;
    Ok(KeyChord { modifiers, key })
}

fn parse_conventional_chord(input: &str, trimmed: &str) -> Result<KeyChord, HotkeyError> {
    if !trimmed.contains('+') || trimmed.contains('<') || trimmed.contains('>') {
        return Err(HotkeyError::Malformed(input.to_string()));
    }

    let mut parts: Vec<&str> = trimmed.split('+').map(str::trim).collect();
    let key_token = parts
        .pop()
        .ok_or_else(|| HotkeyError::Malformed(input.to_string()))?;
    if key_token.is_empty() {
        return Err(HotkeyError::Malformed(input.to_string()));
    }

    let mut modifiers = Modifiers::default();
    for token in parts {
        if token.is_empty() {
            return Err(HotkeyError::Malformed(input.to_string()));
        }
        let name = token.to_ascii_lowercase();
        let slot = match name.as_str() {
            "ctrl" | "control" => &mut modifiers.control,
            "alt" | "option" | "opt" => &mut modifiers.alt,
            "shift" => &mut modifiers.shift,
            "cmd" | "command" | "win" | "windows" | "super" => &mut modifiers.command,
            _ => return Err(HotkeyError::UnknownModifier(token.to_string())),
        };
        if *slot {
            return Err(HotkeyError::DuplicateModifier(token.to_string()));
        }
        *slot = true;
    }

    if !modifiers.has_non_shift() {
        return Err(HotkeyError::MissingModifier);
    }

    let key = parse_key(key_token)?;
    Ok(KeyChord { modifiers, key })
}

pub(crate) fn parse_key(token: &str) -> Result<Key, HotkeyError> {
    if token.is_empty() {
        return Err(HotkeyError::UnknownKey(token.to_string()));
    }

    let mut chars = token.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            return Ok(Key::Char(ch));
        }
        if ch.is_ascii_uppercase() {
            return Ok(Key::Char(ch.to_ascii_lowercase()));
        }
    }

    let lower = token.to_ascii_lowercase();
    let key = match lower.as_str() {
        "space" => Key::Space,
        "cr" | "enter" | "return" => Key::Enter,
        "esc" | "escape" => Key::Escape,
        "tab" => Key::Tab,
        "bs" | "backspace" => Key::Backspace,
        "del" | "delete" => Key::Delete,
        "ins" | "insert" => Key::Insert,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" | "page_up" | "pgup" => Key::PageUp,
        "pagedown" | "page_down" | "pgdown" | "pgdn" => Key::PageDown,
        "up" | "uparrow" => Key::Up,
        "down" | "downarrow" => Key::Down,
        "left" | "leftarrow" => Key::Left,
        "right" | "rightarrow" => Key::Right,
        other => {
            if let Some(number) = other.strip_prefix('f')
                && let Ok(number) = number.parse::<u8>()
                && (1..=24).contains(&number)
            {
                Key::Function(number)
            } else {
                return Err(HotkeyError::UnknownKey(token.to_string()));
            }
        }
    };
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vim_modifiers_and_normalizes_order() {
        let chord = parse_chord("<S-M-C-s>").unwrap();
        assert_eq!(
            chord.format_for(HotkeyPlatform::Windows),
            "Ctrl+Alt+Shift+S"
        );
        assert_eq!(
            chord.format_for(HotkeyPlatform::Macos),
            "Control+Option+Shift+S"
        );
        assert_eq!(chord.format_for(HotkeyPlatform::Linux), "Ctrl+Alt+Shift+S");
        assert_eq!(chord.key, Key::Char('s'));
        assert!(chord.modifiers.control && chord.modifiers.alt && chord.modifiers.shift);
        assert!(!chord.modifiers.command);
    }

    #[test]
    fn accepts_vim_aliases_and_case_insensitive_tokens() {
        assert_eq!(
            parse_chord("<C-A-a>").unwrap(),
            parse_chord("<c-m-A>").unwrap()
        );
        assert_eq!(
            parse_chord("<D-space>")
                .unwrap()
                .format_for(HotkeyPlatform::Macos),
            "Command+Space"
        );
        assert_eq!(
            parse_chord("<c-CR>")
                .unwrap()
                .format_for(HotkeyPlatform::Windows),
            "Ctrl+Enter"
        );
        assert_eq!(
            parse_chord("<M-f12>")
                .unwrap()
                .format_for(HotkeyPlatform::Windows),
            "Alt+F12"
        );
        assert_eq!(
            parse_chord("<S-D-right>")
                .unwrap()
                .format_for(HotkeyPlatform::Linux),
            "Super+Shift+Right"
        );
    }

    #[test]
    fn parses_conventional_notation_across_platforms() {
        assert_eq!(
            parse_chord("Alt+Shift+S").unwrap(),
            parse_chord("<M-S-s>").unwrap()
        );
        assert_eq!(
            parse_chord("Option+Shift+T").unwrap(),
            parse_chord("<M-S-t>").unwrap()
        );
        assert_eq!(
            parse_chord("Opt + Shift + s").unwrap(),
            parse_chord("<M-S-s>").unwrap()
        );
        assert_eq!(
            parse_chord("Ctrl+Win+Alt+S").unwrap(),
            parse_chord("<C-M-D-s>").unwrap()
        );
        assert_eq!(
            parse_chord("Control+Command+Option+Shift+F12").unwrap(),
            parse_chord("<C-M-S-D-F12>").unwrap()
        );
        assert_eq!(
            parse_chord("Cmd+Shift+S").unwrap(),
            parse_chord("<D-S-s>").unwrap()
        );
        assert_eq!(
            parse_chord("CTRL+SUPER+ALT+T").unwrap(),
            parse_chord("<C-M-D-t>").unwrap()
        );
        assert_eq!(
            parse_chord("Windows+Backspace").unwrap(),
            parse_chord("<D-BS>").unwrap()
        );
        assert_eq!(
            parse_chord("Ctrl+Page_Down").unwrap(),
            parse_chord("<C-PageDown>").unwrap()
        );
    }

    #[test]
    fn formats_chords_using_platform_conventions() {
        let chord = parse_chord("<C-M-S-D-s>").unwrap();
        assert_eq!(
            chord.format_for(HotkeyPlatform::Windows),
            "Ctrl+Win+Alt+Shift+S"
        );
        assert_eq!(
            chord.format_for(HotkeyPlatform::Macos),
            "Control+Command+Option+Shift+S"
        );
        assert_eq!(
            chord.format_for(HotkeyPlatform::Linux),
            "Ctrl+Super+Alt+Shift+S"
        );

        let default_clipboard = parse_chord("<M-S-s>").unwrap();
        assert_eq!(
            default_clipboard.format_for(HotkeyPlatform::Windows),
            "Alt+Shift+S"
        );
        assert_eq!(
            default_clipboard.format_for(HotkeyPlatform::Macos),
            "Option+Shift+S"
        );
        assert_eq!(
            default_clipboard.format_for(HotkeyPlatform::Linux),
            "Alt+Shift+S"
        );

        let special = parse_chord("<D-BS>").unwrap();
        assert_eq!(special.format_for(HotkeyPlatform::Windows), "Win+Backspace");
        assert_eq!(
            special.format_for(HotkeyPlatform::Macos),
            "Command+Backspace"
        );
        assert_eq!(special.format_for(HotkeyPlatform::Linux), "Super+Backspace");
    }

    #[test]
    fn rejects_malformed_chords_and_sequences() {
        assert!(matches!(
            parse_chord("C-S-s"),
            Err(HotkeyError::Malformed(_))
        ));
        assert!(matches!(
            parse_chord("<C-a><C-b>"),
            Err(HotkeyError::Malformed(_))
        ));
        assert!(matches!(parse_chord(""), Err(HotkeyError::Malformed(_))));
        assert!(matches!(
            parse_chord("Alt+"),
            Err(HotkeyError::Malformed(_))
        ));
        assert!(matches!(parse_chord("+S"), Err(HotkeyError::Malformed(_))));
        assert!(matches!(
            parse_chord("Alt++S"),
            Err(HotkeyError::Malformed(_))
        ));
        assert!(matches!(
            parse_chord("<Alt+Shift+S>"),
            Err(HotkeyError::Malformed(_))
        ));
    }

    #[test]
    fn rejects_missing_or_duplicate_modifiers() {
        assert_eq!(
            parse_chord("<s>").unwrap_err(),
            HotkeyError::MissingModifier
        );
        assert_eq!(
            parse_chord("<S-tab>").unwrap_err(),
            HotkeyError::MissingModifier
        );
        assert_eq!(
            parse_chord("Shift+Tab").unwrap_err(),
            HotkeyError::MissingModifier
        );
        assert!(matches!(
            parse_chord("<C-C-a>"),
            Err(HotkeyError::DuplicateModifier(_))
        ));
        assert!(matches!(
            parse_chord("Ctrl+Control+A"),
            Err(HotkeyError::DuplicateModifier(_))
        ));
        assert!(matches!(
            parse_chord("Alt+Option+S"),
            Err(HotkeyError::DuplicateModifier(_))
        ));
        assert!(matches!(
            parse_chord("Win+Super+S"),
            Err(HotkeyError::DuplicateModifier(_))
        ));
        assert!(matches!(
            parse_chord("<C-Q-a>"),
            Err(HotkeyError::UnknownModifier(_))
        ));
        assert!(matches!(
            parse_chord("Meta+Shift+S"),
            Err(HotkeyError::UnknownModifier(_))
        ));
    }

    #[test]
    fn rejects_unknown_keys() {
        assert!(matches!(
            parse_chord("<C-F25>"),
            Err(HotkeyError::UnknownKey(_))
        ));
        assert!(matches!(
            parse_chord("Ctrl+F25"),
            Err(HotkeyError::UnknownKey(_))
        ));
        assert!(parse_chord("<C-->").is_err());
        assert!(matches!(
            parse_chord("<C-ab>"),
            Err(HotkeyError::UnknownKey(_))
        ));
        assert!(matches!(
            parse_chord("Ctrl+Alt"),
            Err(HotkeyError::UnknownKey(_))
        ));
    }
}
