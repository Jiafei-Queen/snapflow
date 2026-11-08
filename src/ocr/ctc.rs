use super::CharTable;

#[derive(Debug, Clone, PartialEq)]
pub struct Decoded {
    pub text: String,
    /// 保留帧概率的均值。
    pub score: f32,
}

/// CTC 贪心解码。
///
/// `probs` 是单条样本的 `[T, C]` 连续概率分布。
pub fn decode(probs: &[f32], steps: usize, classes: usize, table: &CharTable) -> Option<Decoded> {
    if steps == 0 || classes == 0 || probs.len() < steps * classes {
        return None;
    }

    let mut text = String::new();
    let mut score_sum = 0.0f32;
    let mut score_count = 0usize;
    let mut previous = usize::MAX;

    for step in 0..steps {
        let row = &probs[step * classes..(step + 1) * classes];
        let mut best_index = 0usize;
        let mut best_prob = f32::NEG_INFINITY;
        for (index, &prob) in row.iter().enumerate() {
            if prob > best_prob {
                best_prob = prob;
                best_index = index;
            }
        }
        let prob = if best_prob.is_finite() {
            best_prob
        } else {
            0.0
        };

        if best_index != previous
            && let Some(piece) = table.text(best_index)
        {
            text.push_str(piece);
            score_sum += prob;
            score_count += 1;
        }
        previous = best_index;
    }

    if score_count == 0 {
        return None;
    }
    Some(Decoded {
        text,
        score: score_sum / score_count as f32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::Charset;

    fn table() -> CharTable {
        CharTable::new(Charset::parse("A\nB\n").unwrap(), 0, 1, true)
    }

    #[test]
    fn removes_repeats_and_blank() {
        // 类别: 0 blank, 1 A, 2 B
        let probs = [
            0.1, 0.9, 0.0, // A
            0.1, 0.9, 0.0, // A (重复)
            0.9, 0.1, 0.0, // blank
            0.1, 0.0, 0.9, // B
        ];
        let decoded = decode(&probs, 4, 3, &table()).unwrap();
        assert_eq!(decoded.text, "AB");
        assert!((decoded.score - 0.9).abs() < 1e-6);
    }

    #[test]
    fn all_blank_returns_none() {
        let probs = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        assert!(decode(&probs, 2, 3, &table()).is_none());
    }

    #[test]
    fn repeated_after_blank_is_kept() {
        let probs = [
            0.0, 1.0, 0.0, // A
            1.0, 0.0, 0.0, // blank
            0.0, 1.0, 0.0, // A
        ];
        let decoded = decode(&probs, 3, 3, &table()).unwrap();
        assert_eq!(decoded.text, "AA");
    }

    #[test]
    fn appended_space_is_decodable() {
        let probs = [0.0, 0.0, 0.0, 1.0];
        let decoded = decode(&probs, 1, 4, &table()).unwrap();
        assert_eq!(decoded.text, " ");
    }
}
