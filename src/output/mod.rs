//! 剪贴板输出。

#[derive(Debug, thiserror::Error)]
pub enum ClipboardError {
    #[error("无法访问剪贴板: {0}")]
    Access(String),
    #[error("写入剪贴板失败: {0}")]
    Write(String),
}

pub fn set_text(text: &str) -> Result<(), ClipboardError> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|error| ClipboardError::Access(error.to_string()))?;
    clipboard
        .set_text(text.to_owned())
        .map_err(|error| ClipboardError::Write(error.to_string()))
}
