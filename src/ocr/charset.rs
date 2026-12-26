use std::path::Path;

use super::OcrError;

/// 识别字典。
///
/// 一行一个字符项，不做 trim：字典中可能存在全角空格等空白字符。
#[derive(Debug, Clone)]
pub struct Charset {
    entries: Vec<String>,
}

impl Charset {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, OcrError> {
        let text = std::fs::read_to_string(path)?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self, OcrError> {
        let mut entries: Vec<String> = text
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
            .collect();
        if entries.last().is_some_and(String::is_empty) {
            entries.pop();
        }
        if entries.is_empty() {
            return Err(OcrError::Manifest {
                field: "charset",
                detail: "charset is empty".to_string(),
            });
        }
        if let Some(index) = entries.iter().position(String::is_empty) {
            return Err(OcrError::Manifest {
                field: "charset",
                detail: format!("line {} is empty", index + 1),
            });
        }
        Ok(Self { entries })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entry(&self, index: usize) -> Option<&str> {
        self.entries.get(index).map(String::as_str)
    }
}

/// 类别索引到字符的映射。
#[derive(Debug, Clone)]
pub struct CharTable {
    pub charset: Charset,
    pub blank_index: usize,
    pub chars_offset: usize,
    pub append_space: bool,
}

impl CharTable {
    pub fn new(
        charset: Charset,
        blank_index: usize,
        chars_offset: usize,
        append_space: bool,
    ) -> Self {
        Self {
            charset,
            blank_index,
            chars_offset,
            append_space,
        }
    }

    /// 模型输出应有的类别数。
    pub fn expected_classes(&self) -> usize {
        let mut max = self.blank_index;
        let len = self.charset.len();
        if len > 0 {
            max = max.max(self.chars_offset + len - 1);
        }
        if self.append_space {
            max = max.max(self.chars_offset + len);
        }
        max + 1
    }

    /// 类别索引对应的文本；空白或越界返回 `None`。
    pub fn text(&self, class: usize) -> Option<&str> {
        if class == self.blank_index {
            return None;
        }
        if class < self.chars_offset {
            return None;
        }
        let index = class - self.chars_offset;
        if let Some(entry) = self.charset.entry(index) {
            return Some(entry);
        }
        if self.append_space && index == self.charset.len() {
            return Some(" ");
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_keeps_whitespace_and_quotes() {
        let charset = Charset::parse(" \n中\nA\n").unwrap();
        assert_eq!(charset.len(), 3);
        assert_eq!(charset.entry(0), Some(" "));
        assert_eq!(charset.entry(1), Some("中"));
    }

    #[test]
    fn table_maps_blank_and_appended_space() {
        let charset = Charset::parse("中\nA\n").unwrap();
        let table = CharTable::new(charset, 0, 1, true);
        assert_eq!(table.expected_classes(), 4);
        assert_eq!(table.text(0), None);
        assert_eq!(table.text(1), Some("中"));
        assert_eq!(table.text(2), Some("A"));
        assert_eq!(table.text(3), Some(" "));
        assert_eq!(table.text(4), None);
    }
}
