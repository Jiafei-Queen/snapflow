//! 全局热键：常规写法与 Vim 键位写法解析、动作定义与绑定校验。

mod notation;

use crate::config::HotkeysConfig;

pub(crate) use notation::parse_key;
pub use notation::{HotkeyError, HotkeyPlatform, Key, KeyChord, Modifiers, parse_chord};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HotkeyAction {
    OcrToClipboard,
    OcrToTranslate,
}

impl HotkeyAction {
    pub const ALL: [Self; 2] = [Self::OcrToClipboard, Self::OcrToTranslate];

    pub fn field_name(self) -> &'static str {
        match self {
            Self::OcrToClipboard => "ocr_to_clipboard",
            Self::OcrToTranslate => "ocr_to_translate",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotkeyBindings {
    pub ocr_to_clipboard: KeyChord,
    pub ocr_to_translate: KeyChord,
}

#[derive(Debug, thiserror::Error)]
pub enum BindingError {
    #[error("invalid hotkey for `{field}`: {source}")]
    InvalidField {
        field: &'static str,
        #[source]
        source: HotkeyError,
    },
    #[error("hotkey `{chord}` is assigned to both `{first}` and `{second}`")]
    Conflict {
        first: &'static str,
        second: &'static str,
        chord: KeyChord,
    },
}

pub fn parse_bindings(hotkeys: &HotkeysConfig) -> Result<HotkeyBindings, BindingError> {
    let clipboard = parse_field("ocr_to_clipboard", &hotkeys.ocr_to_clipboard)?;
    let translate = parse_field("ocr_to_translate", &hotkeys.ocr_to_translate)?;
    if clipboard == translate {
        return Err(BindingError::Conflict {
            first: "ocr_to_clipboard",
            second: "ocr_to_translate",
            chord: clipboard,
        });
    }
    Ok(HotkeyBindings {
        ocr_to_clipboard: clipboard,
        ocr_to_translate: translate,
    })
}

fn parse_field(field: &'static str, value: &str) -> Result<KeyChord, BindingError> {
    parse_chord(value).map_err(|source| BindingError::InvalidField { field, source })
}

impl HotkeyBindings {
    pub fn chord(&self, action: HotkeyAction) -> KeyChord {
        match action {
            HotkeyAction::OcrToClipboard => self.ocr_to_clipboard,
            HotkeyAction::OcrToTranslate => self.ocr_to_translate,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_bindings() {
        let bindings = parse_bindings(&HotkeysConfig::default()).unwrap();
        assert_eq!(
            bindings.chord(HotkeyAction::OcrToClipboard),
            parse_chord(crate::config::DEFAULT_OCR_TO_CLIPBOARD).unwrap()
        );
        assert_eq!(
            bindings.chord(HotkeyAction::OcrToTranslate),
            parse_chord(crate::config::DEFAULT_OCR_TO_TRANSLATE).unwrap()
        );
    }

    #[test]
    fn rejects_conflicting_bindings() {
        let config = HotkeysConfig {
            ocr_to_clipboard: "<C-S-s>".into(),
            ocr_to_translate: "Ctrl+Shift+S".into(),
        };
        let error = parse_bindings(&config).unwrap_err();
        assert!(matches!(
            error,
            BindingError::Conflict { chord, .. } if chord == parse_chord("<C-S-s>").unwrap()
        ));
    }

    #[test]
    fn reports_the_invalid_field() {
        let config = HotkeysConfig {
            ocr_to_clipboard: "<M-S-s>".into(),
            ocr_to_translate: "M-S-t".into(),
        };
        let error = parse_bindings(&config).unwrap_err();
        assert!(matches!(
            error,
            BindingError::InvalidField {
                field: "ocr_to_translate",
                ..
            }
        ));
    }
}
