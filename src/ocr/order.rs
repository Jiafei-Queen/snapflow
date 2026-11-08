use super::TextBlock;

/// 按阅读顺序排列文本块。
///
/// 先按左上角 y 稳定排序；相邻行 y 差小于 10 像素时按 x 调整，
/// 对应 PaddleOCR 的 `sorted_boxes`。
pub fn sort_blocks(blocks: &mut [TextBlock]) {
    let mut ordered: Vec<TextBlock> = blocks.to_vec();
    ordered.sort_by(|a, b| {
        a.quad[0]
            .y
            .total_cmp(&b.quad[0].y)
            .then(a.quad[0].x.total_cmp(&b.quad[0].x))
    });

    for i in 0..ordered.len().saturating_sub(1) {
        for j in (0..=i).rev() {
            let y_gap = (ordered[j + 1].quad[0].y - ordered[j].quad[0].y).abs();
            if y_gap < 10.0 && ordered[j + 1].quad[0].x < ordered[j].quad[0].x {
                ordered.swap(j, j + 1);
            } else {
                break;
            }
        }
    }

    for (slot, block) in blocks.iter_mut().zip(ordered) {
        *slot = block;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::Point;

    fn block(x: f32, y: f32, text: &str) -> TextBlock {
        let quad = [
            Point::new(x, y),
            Point::new(x + 10.0, y),
            Point::new(x + 10.0, y + 10.0),
            Point::new(x, y + 10.0),
        ];
        TextBlock {
            quad,
            text: text.to_string(),
            score: 1.0,
        }
    }

    #[test]
    fn sorts_rows_then_columns() {
        let mut blocks = vec![
            block(50.0, 12.0, "b2"),
            block(10.0, 1.0, "a1"),
            block(60.0, 1.0, "a2"),
            block(10.0, 30.0, "c1"),
        ];
        sort_blocks(&mut blocks);
        let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["a1", "a2", "b2", "c1"]);
    }
}
