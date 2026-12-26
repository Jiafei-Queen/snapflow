//! 剪贴板输出。

#[derive(Debug, thiserror::Error)]
pub enum ClipboardError {
    #[error("cannot access clipboard: {0}")]
    Access(String),
    #[error("failed to write to clipboard: {0}")]
    Write(String),
}

pub fn set_text(text: &str) -> Result<(), ClipboardError> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|error| ClipboardError::Access(error.to_string()))?;
    clipboard
        .set_text(text.to_owned())
        .map_err(|error| ClipboardError::Write(error.to_string()))
}
