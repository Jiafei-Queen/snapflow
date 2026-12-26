//! Vim 风格的单个组合键写法，例如 `<C-M-S-s>`。
//!
//! 只支持单个 chord，不支持 `<C-a><C-b>` 这类按键序列。字母不区分大小写，
//! Shift 必须显式写成 `S`，避免 `<C-A>` 究竟表示 Ctrl+A 还是 Ctrl+Shift+A 的歧义。

use std::fmt;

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
            Self::Char(ch) => write!(f, "{ch}"),
            Self::Space => f.write_str("Space"),
            Self::Enter => f.write_str("Enter"),
            Self::Escape => f.write_str("Esc"),
            Self::Tab => f.write_str("Tab"),
            Self::Backspace => f.write_str("BS"),
            Self::Delete => f.write_str("Del"),
            Self::Insert => f.write_str("Ins"),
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

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<")?;
        if self.modifiers.control {
            f.write_str("C-")?;
        }
        if self.modifiers.alt {
            f.write_str("M-")?;
        }
        if self.modifiers.shift {
            f.write_str("S-")?;
        }
        if self.modifiers.command {
            f.write_str("D-")?;
        }
        write!(f, "{}>", self.key)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HotkeyError {
    #[error("expected a single chord such as \"<C-S-a>\", got \"{0}\"")]
    Malformed(String),
    #[error("unknown modifier \"{0}\"")]
    UnknownModifier(String),
    #[error("duplicate modifier \"{0}\"")]
    DuplicateModifier(String),
    #[error("hotkey must include Ctrl, Alt/Option, or Command/Win")]
    MissingModifier,
    #[error("unknown key \"{0}\"")]
    UnknownKey(String),
}

pub fn parse_chord(input: &str) -> Result<KeyChord, HotkeyError> {
    let trimmed = input.trim();
    let inner = trimmed
        .strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
        .ok_or_else(|| HotkeyError::Malformed(input.to_string()))?;
    if inner.is_empty() || inner.contains('<') || inner.contains('>') {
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

fn parse_key(token: &str) -> Result<Key, HotkeyError> {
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
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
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
    fn parses_modifiers_and_normalizes_order() {
        let chord = parse_chord("<S-M-C-s>").unwrap();
        assert_eq!(chord.to_string(), "<C-M-S-s>");
        assert_eq!(chord.key, Key::Char('s'));
        assert!(chord.modifiers.control && chord.modifiers.alt && chord.modifiers.shift);
        assert!(!chord.modifiers.command);
    }

    #[test]
    fn accepts_aliases_and_case_insensitive_tokens() {
        assert_eq!(
            parse_chord("<C-A-a>").unwrap(),
            parse_chord("<c-m-A>").unwrap()
        );
        assert_eq!(parse_chord("<D-space>").unwrap().to_string(), "<D-Space>");
        assert_eq!(parse_chord("<c-CR>").unwrap().to_string(), "<C-Enter>");
        assert_eq!(parse_chord("<M-f12>").unwrap().to_string(), "<M-F12>");
        assert_eq!(
            parse_chord("<S-D-right>").unwrap().to_string(),
            "<S-D-Right>"
        );
    }

    #[test]
    fn requires_angle_brackets_and_a_single_chord() {
        assert!(matches!(
            parse_chord("C-S-s"),
            Err(HotkeyError::Malformed(_))
        ));
        assert!(matches!(
            parse_chord("<C-a><C-b>"),
            Err(HotkeyError::Malformed(_))
        ));
        assert!(matches!(parse_chord(""), Err(HotkeyError::Malformed(_))));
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
        assert!(matches!(
            parse_chord("<C-C-a>"),
            Err(HotkeyError::DuplicateModifier(_))
        ));
        assert!(matches!(
            parse_chord("<C-Q-a>"),
            Err(HotkeyError::UnknownModifier(_))
        ));
    }

    #[test]
    fn rejects_unknown_keys() {
        assert!(matches!(
            parse_chord("<C-F25>"),
            Err(HotkeyError::UnknownKey(_))
        ));
        assert!(parse_chord("<C-->").is_err());
        assert!(matches!(
            parse_chord("<C-ab>"),
            Err(HotkeyError::UnknownKey(_))
        ));
    }
}
