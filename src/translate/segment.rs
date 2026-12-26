//! OCR 文本块到可翻译段落的几何分组。

use crate::ocr::{Point, TextBlock};

#[derive(Clone, Debug, PartialEq)]
pub struct OcrBlock {
    pub rect: RectF,
    pub text: String,
}

impl OcrBlock {
    pub fn from_text_block(block: &TextBlock) -> Self {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for point in &block.quad {
            min_x = min_x.min(point.x);
            min_y = min_y.min(point.y);
            max_x = max_x.max(point.x);
            max_y = max_y.max(point.y);
        }
        Self {
            rect: RectF::new(
                min_x.max(0.0),
                min_y.max(0.0),
                (max_x - min_x).max(1.0),
                (max_y - min_y).max(1.0),
            ),
            text: block.text.trim().to_string(),
        }
    }

    pub fn from_quad(quad: [Point; 4], text: &str) -> Self {
        Self::from_text_block(&TextBlock {
            quad,
            text: text.to_string(),
            score: 1.0,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub blocks: Vec<usize>,
    pub rect: RectF,
    pub source: String,
    pub translation: Option<String>,
    /// 是否使用不透明卡片样式（复杂背景或原位放不下时）。
    pub card: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Self::new(x, y, right - x, bottom - y)
    }

    pub fn expand(self, amount: f32) -> Self {
        Self::new(
            self.x - amount,
            self.y - amount,
            self.width + amount * 2.0,
            self.height + amount * 2.0,
        )
    }

    pub fn clamp_inside(self, width: f32, height: f32) -> Self {
        let w = self.width.min(width).max(0.0);
        let h = self.height.min(height).max(0.0);
        let x = self.x.clamp(0.0, (width - w).max(0.0));
        let y = self.y.clamp(0.0, (height - h).max(0.0));
        Self::new(x, y, w, h)
    }

    pub fn intersects(self, other: Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

/// 将阅读顺序的 OCR 文本块合并为段落：纵向相邻、高度相近且水平方向有重叠的连续行。
pub fn group_blocks(blocks: &[OcrBlock]) -> Vec<Segment> {
    let mut segments: Vec<Segment> = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        if block.text.trim().is_empty() {
            continue;
        }
        let join_previous = segments.last().and_then(|segment| {
            let &previous_index = segment.blocks.last()?;
            let previous = &blocks[previous_index];
            same_paragraph(previous, block).then_some(previous_index)
        });
        if let Some(previous_index) = join_previous {
            let segment = segments.last_mut().expect("segment exists");
            let previous = &blocks[previous_index];
            segment.blocks.push(index);
            segment.rect = segment.rect.union(block.rect);
            let separator = line_separator(&previous.text, &block.text);
            segment.source.push_str(separator);
            segment.source.push_str(block.text.trim());
        } else {
            segments.push(Segment {
                blocks: vec![index],
                rect: block.rect,
                source: block.text.trim().to_string(),
                translation: None,
                card: false,
            });
        }
    }
    segments
}

fn same_paragraph(previous: &OcrBlock, next: &OcrBlock) -> bool {
    let prev = previous.rect;
    let curr = next.rect;
    if prev.height <= 0.0 || curr.height <= 0.0 {
        return false;
    }
    let height_ratio = curr.height / prev.height;
    if !(0.65..=1.55).contains(&height_ratio) {
        return false;
    }
    let min_height = prev.height.min(curr.height);
    let max_height = prev.height.max(curr.height);
    let vertical_gap = curr.y - prev.bottom();
    let same_column = curr.x >= prev.x - max_height * 0.8
        && curr.x <= prev.x + max_height * 0.8
        && curr.right() >= prev.right() - max_height * 1.5;
    if vertical_gap < -min_height * 0.25 || vertical_gap > min_height * 0.85 {
        return false;
    }
    let overlap = (prev.right().min(curr.right()) - prev.x.max(curr.x)).max(0.0);
    let overlap_ratio = overlap / prev.width.min(curr.width).max(1.0);
    // 多行段落：有水平重叠，或左边缘基本对齐且行宽接近。
    overlap_ratio >= 0.25 || (same_column && vertical_gap >= -min_height * 0.25)
}

fn line_separator(previous: &str, next: &str) -> &'static str {
    let prev_char = previous.chars().last();
    let next_char = next.chars().next();
    match (prev_char, next_char) {
        (Some(a), Some(b)) if is_cjk(a) || is_cjk(b) => "",
        _ => " ",
    }
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x2FA1F
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(x: f32, y: f32, w: f32, h: f32, text: &str) -> OcrBlock {
        OcrBlock {
            rect: RectF::new(x, y, w, h),
            text: text.into(),
        }
    }

    #[test]
    fn merges_stacked_lines_into_paragraph() {
        let blocks = vec![
            block(10.0, 10.0, 200.0, 20.0, "The quick brown fox"),
            block(10.0, 34.0, 160.0, 20.0, "jumps over the dog"),
            block(10.0, 90.0, 80.0, 20.0, "Other"),
        ];
        let segments = group_blocks(&blocks);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].blocks, vec![0, 1]);
        assert_eq!(segments[0].source, "The quick brown fox jumps over the dog");
        assert_eq!(segments[1].blocks, vec![2]);
    }

    #[test]
    fn keeps_side_by_side_labels_separate() {
        let blocks = vec![
            block(10.0, 10.0, 60.0, 20.0, "Cancel"),
            block(90.0, 10.0, 60.0, 20.0, "Save"),
        ];
        let segments = group_blocks(&blocks);
        assert_eq!(segments.len(), 2);
    }

    #[test]
    fn joins_chinese_lines_without_spaces() {
        let blocks = vec![
            block(10.0, 10.0, 200.0, 20.0, "今天天气"),
            block(10.0, 34.0, 180.0, 20.0, "非常好"),
        ];
        let segments = group_blocks(&blocks);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].source, "今天天气非常好");
    }

    #[test]
    fn computes_axis_aligned_bounds_from_quad() {
        let quad = [
            Point::new(5.0, 2.0),
            Point::new(25.0, 2.0),
            Point::new(25.0, 12.0),
            Point::new(5.0, 12.0),
        ];
        let block = OcrBlock::from_quad(quad, " hello ");
        assert_eq!(block.rect, RectF::new(5.0, 2.0, 20.0, 10.0));
        assert_eq!(block.text, "hello");
    }
}
