//! 状态 HUD 的尺寸、折行与定位。

use crate::capture::LogicalRect;
use crate::ui::StatusKind;

const HUD_PADDING_LEFT: f32 = 32.0;
const HUD_PADDING_RIGHT: f32 = 16.0;
const HUD_MIN_WIDTH: f32 = 200.0;
const HUD_MAX_WIDTH: f32 = 520.0;
const HUD_ERROR_WIDTH: f32 = 440.0;
const HUD_LINE_HEIGHT: f32 = 20.0;
const HUD_VERTICAL_PADDING: f32 = 24.0;
const HUD_MAX_LINES: usize = 5;
const HUD_MARGIN_BOTTOM: f64 = 24.0;

pub struct HudLayout {
    pub width: f32,
    pub height: f32,
    pub text: String,
}

pub fn text_width(text: &str) -> f32 {
    text.chars().map(char_width).sum()
}

fn char_width(ch: char) -> f32 {
    if is_wide(ch) { 13.0 } else { 8.0 }
}

fn is_wide(ch: char) -> bool {
    matches!(ch as u32, 0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6)
}

pub fn layout(kind: StatusKind, message: &str) -> HudLayout {
    let width = match kind {
        StatusKind::Error => HUD_ERROR_WIDTH,
        StatusKind::Success | StatusKind::Empty => {
            (HUD_PADDING_LEFT + HUD_PADDING_RIGHT + text_width(message))
                .clamp(HUD_MIN_WIDTH, HUD_MAX_WIDTH)
        }
    };
    let available = (width - HUD_PADDING_LEFT - HUD_PADDING_RIGHT).max(1.0);
    let (text, lines) = wrap_message(message, available, HUD_MAX_LINES);
    let height = if lines <= 1 {
        44.0
    } else {
        lines as f32 * HUD_LINE_HEIGHT + HUD_VERTICAL_PADDING
    };
    HudLayout {
        width,
        height,
        text,
    }
}

fn wrap_message(message: &str, available: f32, max_lines: usize) -> (String, usize) {
    let mut lines: Vec<(String, f32)> = Vec::new();
    let mut current = String::new();
    let mut current_width = 0.0;

    for ch in message.chars() {
        if ch == '\n' {
            lines.push((std::mem::take(&mut current), current_width));
            current_width = 0.0;
            continue;
        }
        let width = char_width(ch);
        if current_width + width > available && !current.is_empty() {
            lines.push((std::mem::take(&mut current), current_width));
            current_width = 0.0;
        }
        current.push(ch);
        current_width += width;
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push((current, current_width));
    }

    if lines.len() > max_lines {
        lines.truncate(max_lines);
        let ellipsis = char_width('…');
        if let Some((last, last_width)) = lines.last_mut() {
            while *last_width + ellipsis > available {
                if let Some(ch) = last.pop() {
                    *last_width -= char_width(ch);
                } else {
                    break;
                }
            }
            last.push('…');
        }
    }

    let line_count = lines.len();
    let text = lines
        .into_iter()
        .map(|(line, _)| line)
        .collect::<Vec<_>>()
        .join("\n");
    (text, line_count)
}

/// 在显示器逻辑范围内把 HUD 放在底部居中。
pub fn bottom_center(bounds: LogicalRect, width: f32, height: f32) -> (f64, f64) {
    let width = f64::from(width).min(bounds.width);
    let height = f64::from(height).min(bounds.height);
    let x =
        (bounds.x + (bounds.width - width) / 2.0).clamp(bounds.x, bounds.x + bounds.width - width);
    let y = (bounds.y + bounds.height - HUD_MARGIN_BOTTOM - height)
        .clamp(bounds.y, bounds.y + bounds.height - height);
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::StatusKind;

    fn bounds() -> LogicalRect {
        LogicalRect::new(-1280.0, 0.0, 1280.0, 800.0)
    }

    #[test]
    fn short_success_hud_is_compact_single_line() {
        let hud = layout(StatusKind::Success, "已复制 12 行文字");
        assert!(hud.width >= 200.0);
        assert_eq!(hud.height, 44.0);
        assert!(!hud.text.contains('\n'));
    }

    #[test]
    fn long_message_wraps_and_grows() {
        let hud = layout(
            StatusKind::Error,
            "识别失败：模型目录错误：找不到 manifest.json，请检查 SNAPFLOW_MODEL_DIR 或 models/pp-ocrv6-small/1.0.0 是否存在并包含完整文件",
        );
        assert_eq!(hud.width, 440.0);
        assert!(hud.height > 44.0);
        let lines: Vec<&str> = hud.text.lines().collect();
        assert!(lines.len() > 1 && lines.len() <= HUD_MAX_LINES);
        for line in lines {
            assert!(text_width(line) <= hud.width - HUD_PADDING_LEFT - HUD_PADDING_RIGHT);
        }
    }

    #[test]
    fn long_unbroken_path_is_bounded_and_elided() {
        let message = format!(
            "识别失败：{}",
            "/very/long/path/without/any/spaces/".repeat(20)
        );
        let hud = layout(StatusKind::Error, &message);
        let lines: Vec<&str> = hud.text.lines().collect();
        assert_eq!(lines.len(), HUD_MAX_LINES);
        assert!(lines.last().unwrap().ends_with('…'));
        for line in lines {
            assert!(text_width(line) <= hud.width - HUD_PADDING_LEFT - HUD_PADDING_RIGHT);
        }
        assert!(hud.height <= 44.0 * 3.0);
    }

    #[test]
    fn bottom_center_stays_inside_negative_origin_display() {
        let (x, y) = bottom_center(bounds(), 240.0, 44.0);
        assert!((x - (-1280.0 + (1280.0 - 240.0) / 2.0)).abs() < 1e-6);
        assert!((y - (800.0 - 24.0 - 44.0)).abs() < 1e-6);

        let (x, y) = bottom_center(bounds(), 3000.0, 1000.0);
        assert_eq!(x, -1280.0);
        assert_eq!(y, 0.0);
    }
}
