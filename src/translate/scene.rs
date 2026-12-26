//! 译画面板场景：底图修复、译文排版与窗口几何。
//!
//! 所有排版量在裁剪图的物理像素坐标系里计算，显示时统一乘以
//! `zoom / display_scale` 换算成窗口逻辑坐标。

use crate::capture::LogicalRect;

use super::segment::{OcrBlock, RectF, Segment};

/// 单行高度相对字号的比例。Slint 实际行高约为 1.43em，这里留出余量避免叠字被裁切。
const LINE_HEIGHT: f32 = 1.45;
const MIN_FONT_LOGICAL: f32 = 9.0;
const TOP_BAR_HEIGHT: f64 = 34.0;
const FOOTER_HEIGHT: f64 = 58.0;
const MIN_WINDOW_WIDTH: f64 = 460.0;
const WINDOW_GAP: f64 = 12.0;
const SCREEN_MARGIN: f64 = 8.0;

const CARD_BG: [u8; 4] = [0xF6, 0xF4, 0xF5, 0xFF];
const CARD_BORDER: [u8; 4] = [0x47, 0x48, 0x6F, 0xFF];
const CARD_TEXT: [u8; 4] = [0x28, 0x33, 0x58, 0xFF];
const INK_DARK: [u8; 4] = [0x1F, 0x24, 0x30, 0xFF];
const INK_LIGHT: [u8; 4] = [0xF6, 0xF4, 0xF5, 0xFF];

#[derive(Clone, Debug)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OverlayItem {
    /// 卡片背景矩形（仅 `has_box` 时绘制）。
    pub box_rect: RectF,
    pub has_box: bool,
    pub background: [u8; 4],
    pub border: [u8; 4],
    /// 文本框区域（显式换行的最终文本从这里左上角开始绘制）。
    pub text_rect: RectF,
    pub text: String,
    pub font_size: f32,
    pub line_height: f32,
    pub color: [u8; 4],
}

#[derive(Clone, Debug)]
pub struct PreparedTranslation {
    pub width: u32,
    pub height: u32,
    /// 原始裁剪图 RGBA。
    pub original: Vec<u8>,
    /// 修复掉原文后的底图 RGBA。
    pub base: Vec<u8>,
    pub items: Vec<OverlayItem>,
    pub source_text: String,
    pub translation_text: String,
}

/// 生成修复底图与叠加文字项。
pub fn prepare_scene(
    original: &RgbaImage,
    blocks: &[OcrBlock],
    segments: &[Segment],
    display_scale: f32,
) -> PreparedTranslation {
    let scale = display_scale.max(0.5);
    let width = original.width;
    let height = original.height;
    let mut base = original.data.clone();
    let mut items = Vec::new();
    let mut source_lines = Vec::new();
    let mut translation_lines = Vec::new();
    // 每个段落占用的所有文本块矩形，供其他段落延伸可用区域时避让。
    let segment_rects: Vec<Vec<RectF>> = segments
        .iter()
        .map(|segment| {
            segment
                .blocks
                .iter()
                .filter_map(|&index| blocks.get(index).map(|block| block.rect))
                .collect()
        })
        .collect();

    for (segment_index, segment) in segments.iter().enumerate() {
        let translation = segment.translation.as_deref().unwrap_or("").trim();
        source_lines.push(segment.source.trim().to_string());
        if translation.is_empty() {
            continue;
        }
        translation_lines.push(translation.to_string());
        let block_rects = &segment_rects[segment_index];
        if block_rects.is_empty() {
            continue;
        }
        let other_rects: Vec<RectF> = segment_rects
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != segment_index)
            .flat_map(|(_, rects)| rects.iter().copied())
            .collect();
        let background = segment_background(original, block_rects, scale);
        let base_font = segment_font_size(blocks, segment).max(MIN_FONT_LOGICAL * scale);
        let mut placed = None;
        if let Some(bg) = background {
            let pad = 1.5 * scale;
            let area = clearance(original, segment.rect.expand(pad), bg, &other_rects, scale);
            placed = layout_in_place(segment.rect, area, translation, base_font, scale, bg);
            if placed.is_some() {
                for rect in block_rects {
                    fill_rect(
                        &mut base,
                        width,
                        height,
                        rect.expand(pad),
                        [bg[0], bg[1], bg[2]],
                    );
                }
            }
        }
        let item = match placed {
            Some(item) => item,
            None => layout_card(segment.rect, translation, base_font, scale, width, height),
        };
        items.push(item);
    }

    PreparedTranslation {
        width,
        height,
        original: original.data.clone(),
        base,
        items,
        source_text: source_lines.join("\n"),
        translation_text: translation_lines.join("\n"),
    }
}

fn segment_font_size(blocks: &[OcrBlock], segment: &Segment) -> f32 {
    let mut heights: Vec<f32> = segment
        .blocks
        .iter()
        .filter_map(|&index| blocks.get(index).map(|block| block.rect.height))
        .filter(|height| *height > 0.0)
        .collect();
    if heights.is_empty() {
        return segment.rect.height * 0.78;
    }
    heights.sort_by(f32::total_cmp);
    let median = heights[heights.len() / 2];
    median * 0.78
}

/// 检查段落内每个文本块周围是否为接近均匀的背景；返回平均背景色。
fn segment_background(image: &RgbaImage, rects: &[RectF], scale: f32) -> Option<[u8; 3]> {
    let mut colors = Vec::with_capacity(rects.len());
    for rect in rects {
        colors.push(block_background(image, *rect, scale)?);
    }
    let mut sum = [0u32; 3];
    for color in &colors {
        for channel in 0..3 {
            sum[channel] += color[channel] as u32;
        }
    }
    let count = colors.len() as u32;
    let mean = [
        (sum[0] / count) as i32,
        (sum[1] / count) as i32,
        (sum[2] / count) as i32,
    ];
    for color in &colors {
        for channel in 0..3 {
            if (color[channel] as i32 - mean[channel]).abs() > 24 {
                return None;
            }
        }
    }
    Some([mean[0] as u8, mean[1] as u8, mean[2] as u8])
}

fn block_background(image: &RgbaImage, rect: RectF, scale: f32) -> Option<[u8; 3]> {
    let pad = (1.5 * scale).max(1.0);
    let outer = rect.expand(pad + 3.0 * scale);
    let inner = rect.expand(pad);
    let x0 = outer.x.floor().max(0.0) as i32;
    let y0 = outer.y.floor().max(0.0) as i32;
    let x1 = outer.right().ceil().min(image.width as f32) as i32;
    let y1 = outer.bottom().ceil().min(image.height as f32) as i32;
    let ix0 = inner.x.floor() as i32;
    let iy0 = inner.y.floor() as i32;
    let ix1 = inner.right().ceil() as i32;
    let iy1 = inner.bottom().ceil() as i32;

    let mut samples: Vec<[u8; 3]> = Vec::new();
    for y in y0..y1 {
        for x in x0..x1 {
            if x >= ix0 && x < ix1 && y >= iy0 && y < iy1 {
                continue;
            }
            let index = ((y as u32 * image.width + x as u32) * 4) as usize;
            let pixel = &image.data[index..index + 3];
            samples.push([pixel[0], pixel[1], pixel[2]]);
        }
    }
    if samples.len() < 12 {
        return None;
    }
    // 用逐通道中位数估计背景色，再要求绝大多数像素与中位数接近：
    // 这样即使文字块紧挨图标或边框，也能得到正确的背景色。
    let median = |channel: usize| -> u8 {
        let mut values: Vec<u8> = samples.iter().map(|sample| sample[channel]).collect();
        values.sort_unstable();
        values[values.len() / 2]
    };
    let median = [median(0), median(1), median(2)];
    let tolerance = 20i32;
    let close = samples
        .iter()
        .filter(|sample| {
            (0..3).all(|channel| {
                (i32::from(sample[channel]) - i32::from(median[channel])).abs() <= tolerance
            })
        })
        .count();
    if close * 5 < samples.len() * 4 {
        return None;
    }
    Some(median)
}

fn fill_rect(data: &mut [u8], width: u32, height: u32, rect: RectF, color: [u8; 3]) {
    let x0 = rect.x.floor().max(0.0) as u32;
    let y0 = rect.y.floor().max(0.0) as u32;
    let x1 = rect.right().ceil().clamp(0.0, width as f32) as u32;
    let y1 = rect.bottom().ceil().clamp(0.0, height as f32) as u32;
    for y in y0..y1 {
        let row = (y * width) as usize * 4;
        for x in x0..x1 {
            let index = row + x as usize * 4;
            data[index..index + 4].copy_from_slice(&[color[0], color[1], color[2], 0xFF]);
        }
    }
}

/// 在保持背景不变的前提下，把可用区域向右、向下延伸到相邻空白处。
///
/// `cleared` 是已确定会被底图修复覆盖掉的矩形（原文字块外扩），向外延伸时遇到
/// 与背景色差异明显的像素、其他文本块或裁剪图边界即停止。
fn clearance(
    image: &RgbaImage,
    cleared: RectF,
    bg: [u8; 3],
    blocks: &[RectF],
    scale: f32,
) -> RectF {
    let tolerance = 26i32;
    let width = image.width as f32;
    let height = image.height as f32;
    let is_bg = |x: i32, y: i32| -> bool {
        let index = ((y as u32 * image.width + x as u32) * 4) as usize;
        let pixel = &image.data[index..index + 3];
        (0..3)
            .all(|channel| (i32::from(pixel[channel]) - i32::from(bg[channel])).abs() <= tolerance)
    };

    let y0 = cleared.y.floor().clamp(0.0, height) as i32;
    let y1 = cleared.bottom().ceil().clamp(0.0, height) as i32;
    let mut right = cleared.right().min(width);
    let max_right = width.ceil() as i32;
    let mut x = right.ceil() as i32;
    while x < max_right {
        if column_hits_block(x as f32, y0 as f32, y1 as f32, blocks, scale) {
            break;
        }
        let mut ok = true;
        for y in y0..y1 {
            if !is_bg(x, y) {
                ok = false;
                break;
            }
        }
        if !ok {
            break;
        }
        x += 1;
        right = right.max((x as f32).min(width));
    }
    let x0 = cleared.x.floor().clamp(0.0, width) as i32;
    let x1 = right.ceil().clamp(0.0, width) as i32;
    let max_bottom = (cleared.y + cleared.height * 3.0 + 24.0 * scale)
        .min(height)
        .ceil() as i32;
    let mut bottom = cleared.bottom().min(height);
    let mut y = bottom.ceil() as i32;
    while y < max_bottom {
        if row_hits_block(y as f32, x0 as f32, x1 as f32, blocks, scale) {
            break;
        }
        let mut ok = true;
        for x in x0..x1 {
            if !is_bg(x, y) {
                ok = false;
                break;
            }
        }
        if !ok {
            break;
        }
        y += 1;
        bottom = (y as f32).min(height);
    }
    RectF::new(cleared.x, cleared.y, right - cleared.x, bottom - cleared.y)
}

fn column_hits_block(x: f32, y0: f32, y1: f32, blocks: &[RectF], scale: f32) -> bool {
    let margin = 2.0 * scale;
    blocks.iter().any(|rect| {
        x >= rect.x - margin && x <= rect.right() + margin && y1 > rect.y && y0 < rect.bottom()
    })
}

fn row_hits_block(y: f32, x0: f32, x1: f32, blocks: &[RectF], scale: f32) -> bool {
    let margin = 2.0 * scale;
    blocks.iter().any(|rect| {
        y >= rect.y - margin && y <= rect.bottom() + margin && x1 > rect.x && x0 < rect.right()
    })
}

fn layout_in_place(
    rect: RectF,
    area: RectF,
    translation: &str,
    base_font: f32,
    scale: f32,
    background: [u8; 3],
) -> Option<OverlayItem> {
    let max_width = (area.right() - rect.x).max(1.0);
    let max_height = area.bottom() - rect.y;
    let mut font = base_font;
    let min_font = (MIN_FONT_LOGICAL * scale).min(base_font);
    let mut last_font = f32::NAN;
    loop {
        if (font - last_font).abs() < 0.01 {
            break;
        }
        last_font = font;
        let lines = wrap_text(translation, max_width, font);
        let line_height = font * LINE_HEIGHT;
        let total_h = lines.len() as f32 * line_height;
        if total_h <= max_height + 0.5 {
            let text_y = if lines.len() == 1 {
                rect.y + (rect.height - line_height) / 2.0
            } else {
                rect.y
            };
            return Some(OverlayItem {
                box_rect: rect,
                has_box: false,
                background: [0, 0, 0, 0],
                border: [0, 0, 0, 0],
                text_rect: RectF::new(rect.x, text_y, max_width, total_h),
                text: lines.join("\n"),
                font_size: font,
                line_height,
                color: contrast_ink(background),
            });
        }
        if font <= min_font {
            break;
        }
        font = (font * 0.92).max(min_font);
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn layout_card(
    rect: RectF,
    translation: &str,
    base_font: f32,
    scale: f32,
    crop_w: u32,
    crop_h: u32,
) -> OverlayItem {
    let crop_w = crop_w as f32;
    let crop_h = crop_h as f32;
    let pad = 6.0 * scale;
    let box_w = rect.width.max(120.0 * scale).min(crop_w.max(1.0)).max(1.0);
    let min_font = (MIN_FONT_LOGICAL * 0.75) * scale;
    let mut font = base_font.max(min_font);
    let mut lines;
    let mut line_height;
    loop {
        lines = wrap_text(translation, (box_w - pad * 2.0).max(1.0), font);
        line_height = font * LINE_HEIGHT;
        let needed_h = lines.len() as f32 * line_height + pad * 2.0;
        if needed_h <= crop_h || font <= min_font {
            break;
        }
        font = (font * 0.9).max(min_font);
    }
    let text_h = lines.len() as f32 * line_height;
    let box_h = (text_h + pad * 2.0).max(rect.height).min(crop_h.max(1.0));
    let x = clamp_cover(rect.x, rect.right(), box_w, crop_w);
    let y = clamp_cover(rect.y, rect.bottom(), box_h, crop_h);
    let text_y =
        y + ((box_h - text_h) / 2.0).clamp(pad * 0.5, (box_h - text_h - pad * 0.5).max(pad * 0.5));
    OverlayItem {
        box_rect: RectF::new(x, y, box_w, box_h),
        has_box: true,
        background: CARD_BG,
        border: CARD_BORDER,
        text_rect: RectF::new(x + pad, text_y, (box_w - pad * 2.0).max(1.0), text_h),
        text: lines.join("\n"),
        font_size: font,
        line_height,
        color: CARD_TEXT,
    }
}

/// 在保证覆盖 `[start, end]` 的前提下，把长度为 `size` 的盒子放进 `[0, limit]`。
fn clamp_cover(start: f32, end: f32, size: f32, limit: f32) -> f32 {
    let lower = (end - size).max(0.0);
    let upper = start.min(limit - size).max(0.0);
    if lower <= upper {
        start.clamp(lower, upper)
    } else {
        // 盒子比可用区域还宽时优先贴左边界。
        start.clamp(0.0, (limit - size).max(0.0))
    }
}

fn contrast_ink(background: [u8; 3]) -> [u8; 4] {
    let bg = relative_luminance(background);
    let dark = relative_luminance([INK_DARK[0], INK_DARK[1], INK_DARK[2]]);
    let light = relative_luminance([INK_LIGHT[0], INK_LIGHT[1], INK_LIGHT[2]]);
    let contrast_dark = (bg.max(dark) + 0.05) / (bg.min(dark) + 0.05);
    let contrast_light = (bg.max(light) + 0.05) / (bg.min(light) + 0.05);
    if contrast_dark >= contrast_light {
        INK_DARK
    } else {
        INK_LIGHT
    }
}

fn relative_luminance(rgb: [u8; 3]) -> f32 {
    fn channel(value: u8) -> f32 {
        let normalized = f32::from(value) / 255.0;
        if normalized <= 0.04045 {
            normalized / 12.92
        } else {
            ((normalized + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(rgb[0]) + 0.7152 * channel(rgb[1]) + 0.0722 * channel(rgb[2])
}

/// 按字体大小折行，返回带显式换行的各行文本。
pub fn wrap_text(text: &str, max_width: f32, font_size: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let paragraph = paragraph.trim();
        if paragraph.is_empty() {
            continue;
        }
        let tokens = wrap_tokens(paragraph);
        let mut current = String::new();
        let mut current_width = 0.0f32;
        let flush = |lines: &mut Vec<String>, current: &mut String| {
            let trimmed = current.trim_end().to_string();
            if !trimmed.is_empty() {
                lines.push(trimmed);
            }
            current.clear();
        };
        for token in tokens {
            if token.chars().all(char::is_whitespace) {
                if current.is_empty() {
                    continue;
                }
                current.push(' ');
                current_width += measure_char(' ', font_size);
                continue;
            }
            let token_width = measure_line(&token, font_size);
            if !current.trim().is_empty() && current_width + token_width > max_width {
                flush(&mut lines, &mut current);
                current_width = 0.0;
            }
            if token_width > max_width && current.trim().is_empty() {
                // 单个超长单词/路径：按字符硬切。
                for ch in token.chars() {
                    let width = measure_char(ch, font_size);
                    if !current.is_empty() && current_width + width > max_width {
                        flush(&mut lines, &mut current);
                        current_width = 0.0;
                    }
                    current.push(ch);
                    current_width += width;
                }
            } else {
                current.push_str(&token);
                current_width += token_width;
            }
        }
        flush(&mut lines, &mut current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn wrap_tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut current_is_wide = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            tokens.push(ch.to_string());
            continue;
        }
        let wide = is_wide(ch);
        if !current.is_empty() && wide != current_is_wide {
            tokens.push(std::mem::take(&mut current));
        }
        if wide && !current.is_empty() && current_is_wide {
            // 宽字符逐字成词，便于中文按字折行。
            tokens.push(std::mem::take(&mut current));
        }
        current_is_wide = wide;
        current.push(ch);
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn measure_line(text: &str, font_size: f32) -> f32 {
    text.chars().map(|ch| measure_char(ch, font_size)).sum()
}

fn measure_char(ch: char, font_size: f32) -> f32 {
    if ch.is_whitespace() {
        0.33 * font_size
    } else if is_wide(ch) {
        font_size
    } else if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
        0.64 * font_size
    } else if ch.is_ascii_punctuation() {
        0.42 * font_size
    } else {
        0.58 * font_size
    }
}

fn is_wide(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x2FA1F
    )
}

/// 翻译窗口的显示几何与位置（全部为逻辑坐标）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TranslateGeometry {
    pub window_x: f64,
    pub window_y: f64,
    pub window_width: f64,
    pub window_height: f64,
    pub stage_width: f64,
    pub stage_height: f64,
    /// 裁剪图在舞台内的左上角与尺寸。
    pub image_x: f64,
    pub image_y: f64,
    pub image_width: f64,
    pub image_height: f64,
    /// 物理像素到窗口逻辑坐标的换算比例。
    pub logical_per_pixel: f32,
    pub side: PlacementSide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlacementSide {
    Right,
    Left,
    Below,
    Above,
    Overlap,
}

pub const WINDOW_TOP_HEIGHT: f64 = TOP_BAR_HEIGHT;
pub const WINDOW_FOOTER_HEIGHT: f64 = FOOTER_HEIGHT;

/// 计算裁剪图窗口尺寸，并优先放在选区旁边；放不下时允许部分覆盖选区。
pub fn translate_geometry(
    crop_width: u32,
    crop_height: u32,
    display_scale: f32,
    display_bounds: LogicalRect,
    selection: LogicalRect,
) -> TranslateGeometry {
    let display_scale = f64::from(display_scale.max(0.5));
    let natural_w = f64::from(crop_width) / display_scale;
    let natural_h = f64::from(crop_height) / display_scale;
    let max_stage_w = (display_bounds.width * 0.82).max(1.0);
    let max_stage_h = (display_bounds.height * 0.65).max(1.0);
    let mut zoom = if natural_w < 160.0 {
        (160.0 / natural_w).clamp(1.0, 2.0)
    } else {
        1.0
    };
    if natural_w * zoom > max_stage_w {
        zoom = max_stage_w / natural_w;
    }
    if natural_h * zoom > max_stage_h {
        zoom = zoom.min(max_stage_h / natural_h);
    }
    zoom = zoom.max(0.1);
    let image_w = natural_w * zoom;
    let image_h = natural_h * zoom;
    let stage_w = image_w.max(MIN_WINDOW_WIDTH);
    let stage_h = image_h.max(1.0);
    let window_w = stage_w;
    let window_h = TOP_BAR_HEIGHT + stage_h + FOOTER_HEIGHT;
    let image_x = (stage_w - image_w) / 2.0;
    let placement = place_beside(
        selection,
        display_bounds,
        (window_w, window_h),
        WINDOW_GAP,
        SCREEN_MARGIN,
    );
    TranslateGeometry {
        window_x: placement.x,
        window_y: placement.y,
        window_width: window_w,
        window_height: window_h,
        stage_width: stage_w,
        stage_height: stage_h,
        image_x,
        image_y: TOP_BAR_HEIGHT,
        image_width: image_w,
        image_height: image_h,
        logical_per_pixel: (zoom / display_scale) as f32,
        side: placement.side,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowPlacement {
    pub x: f64,
    pub y: f64,
    pub side: PlacementSide,
}

/// 依次尝试选区右侧、左侧、下方、上方；都放不下时选空间最大的一侧并允许压住选区。
pub fn place_beside(
    selection: LogicalRect,
    bounds: LogicalRect,
    window: (f64, f64),
    gap: f64,
    margin: f64,
) -> WindowPlacement {
    let (w, h) = window;
    let min_x = bounds.x + margin;
    let min_y = bounds.y + margin;
    let max_x = (bounds.x + bounds.width - margin - w).max(min_x);
    let max_y = (bounds.y + bounds.height - margin - h).max(min_y);
    let clamp_x = |x: f64| x.clamp(min_x, max_x);
    let clamp_y = |y: f64| y.clamp(min_y, max_y);
    let centered_y = selection.y + (selection.height - h) / 2.0;
    let centered_x = selection.x + (selection.width - w) / 2.0;

    let right_x = selection.x + selection.width + gap;
    if right_x <= max_x + 0.01 {
        return WindowPlacement {
            x: clamp_x(right_x),
            y: clamp_y(centered_y),
            side: PlacementSide::Right,
        };
    }
    let left_x = selection.x - gap - w;
    if left_x >= min_x - 0.01 {
        return WindowPlacement {
            x: clamp_x(left_x),
            y: clamp_y(centered_y),
            side: PlacementSide::Left,
        };
    }
    let below_y = selection.y + selection.height + gap;
    if below_y <= max_y + 0.01 {
        return WindowPlacement {
            x: clamp_x(centered_x),
            y: clamp_y(below_y),
            side: PlacementSide::Below,
        };
    }
    let above_y = selection.y - gap - h;
    if above_y >= min_y - 0.01 {
        return WindowPlacement {
            x: clamp_x(centered_x),
            y: clamp_y(above_y),
            side: PlacementSide::Above,
        };
    }

    let right_space = (bounds.x + bounds.width - margin) - (selection.x + selection.width + gap);
    let left_space = (selection.x - gap) - min_x;
    let below_space = (bounds.y + bounds.height - margin) - (selection.y + selection.height + gap);
    let above_space = (selection.y - gap) - min_y;
    let max_space = right_space
        .max(left_space)
        .max(below_space)
        .max(above_space);
    if max_space == right_space && right_space >= 0.0 {
        WindowPlacement {
            x: clamp_x(right_x),
            y: clamp_y(centered_y),
            side: PlacementSide::Overlap,
        }
    } else if max_space == left_space && left_space >= 0.0 {
        WindowPlacement {
            x: clamp_x(left_x),
            y: clamp_y(centered_y),
            side: PlacementSide::Overlap,
        }
    } else if max_space == below_space && below_space >= 0.0 {
        WindowPlacement {
            x: clamp_x(centered_x),
            y: clamp_y(below_y),
            side: PlacementSide::Overlap,
        }
    } else if max_space == above_space && above_space >= 0.0 {
        WindowPlacement {
            x: clamp_x(centered_x),
            y: clamp_y(above_y),
            side: PlacementSide::Overlap,
        }
    } else {
        WindowPlacement {
            x: clamp_x(right_x),
            y: clamp_y(centered_y),
            side: PlacementSide::Overlap,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_image(width: u32, height: u32, color: [u8; 4]) -> RgbaImage {
        let mut data = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            data.extend_from_slice(&color);
        }
        RgbaImage {
            width,
            height,
            data,
        }
    }

    fn block(rect: RectF, text: &str) -> OcrBlock {
        OcrBlock {
            rect,
            text: text.into(),
        }
    }

    #[test]
    fn repairs_uniform_background_and_places_text_inside_box() {
        let image = solid_image(200, 80, [240, 240, 240, 255]);
        let rect = RectF::new(20.0, 20.0, 120.0, 30.0);
        let blocks = vec![block(rect, "Settings")];
        let mut segments = vec![Segment {
            blocks: vec![0],
            rect,
            source: "Settings".into(),
            translation: Some("设置".into()),
            card: false,
        }];
        segments[0].translation = Some("设置".into());
        let scene = prepare_scene(&image, &blocks, &segments, 2.0);
        assert_eq!(scene.items.len(), 1);
        let item = &scene.items[0];
        assert!(!item.has_box);
        assert_eq!(item.text, "设置");
        // 原文字区域已被背景色覆盖。
        let center = ((35 * 200 + 80) * 4) as usize;
        assert_eq!(&scene.base[center..center + 4], &[240, 240, 240, 255]);
        assert_eq!(scene.original, image.data);
    }

    #[test]
    fn falls_back_to_card_on_complex_background() {
        let mut image = solid_image(240, 120, [30, 30, 30, 255]);
        // 造出高方差棋盘格背景，模拟照片/图标区域。
        for y in 0..120 {
            for x in 0..240 {
                let index = ((y * 240 + x) * 4) as usize;
                let v = if (x / 4 + y / 4) % 2 == 0 { 10 } else { 250 };
                image.data[index..index + 3].copy_from_slice(&[v, v, v]);
            }
        }
        let rect = RectF::new(40.0, 40.0, 100.0, 28.0);
        let blocks = vec![block(rect, "Settings")];
        let segments = vec![Segment {
            blocks: vec![0],
            rect,
            source: "Settings".into(),
            translation: Some("设置".into()),
            card: false,
        }];
        let scene = prepare_scene(&image, &blocks, &segments, 2.0);
        let item = &scene.items[0];
        assert!(item.has_box);
        assert_eq!(item.text, "设置");
        // 卡片底图保持原始像素。
        assert_eq!(scene.base, image.data);
        assert!(item.box_rect.width >= rect.width);
    }

    #[test]
    fn shrinks_translation_to_fit_in_place_when_possible() {
        let image = solid_image(600, 120, [20, 20, 20, 255]);
        let rect = RectF::new(20.0, 20.0, 280.0, 34.0);
        let blocks = vec![block(rect, "Hello world")];
        let segments = vec![Segment {
            blocks: vec![0],
            rect,
            source: "Hello world".into(),
            translation: Some("你好，世界".into()),
            card: false,
        }];
        let scene = prepare_scene(&image, &blocks, &segments, 2.0);
        let item = &scene.items[0];
        assert!(!item.has_box);
        assert_eq!(item.text, "你好，世界");
        // 单行文字在原始块内垂直居中，行框略高于块高时可以上下各溢出几像素。
        assert!(item.text_rect.y >= rect.y - 6.0);
        assert!(item.text_rect.bottom() <= rect.bottom() + 6.0);
    }

    #[test]
    fn falls_back_to_card_when_long_translation_cannot_fit() {
        // 裁剪图只比文字块略大，没有任何可以延伸的空白。
        let image = solid_image(160, 60, [20, 20, 20, 255]);
        let rect = RectF::new(20.0, 20.0, 120.0, 30.0);
        let blocks = vec![block(rect, "Hello world")];
        let segments = vec![Segment {
            blocks: vec![0],
            rect,
            source: "Hello world".into(),
            translation: Some("你好世界，今天天气很好，我们出去走走吧".into()),
            card: false,
        }];
        let scene = prepare_scene(&image, &blocks, &segments, 2.0);
        let item = &scene.items[0];
        assert!(item.has_box);
        assert!(item.font_size < 30.0 * 0.78 - 0.01 || item.box_rect.height > rect.height);
    }

    #[test]
    fn places_right_then_left_then_below() {
        let bounds = LogicalRect::new(0.0, 0.0, 1000.0, 800.0);
        let selection = LogicalRect::new(100.0, 100.0, 200.0, 100.0);
        let right = place_beside(selection, bounds, (300.0, 200.0), 12.0, 8.0);
        assert_eq!(right.side, PlacementSide::Right);
        assert_eq!(right.x, 312.0);

        let selection = LogicalRect::new(600.0, 100.0, 300.0, 100.0);
        let left = place_beside(selection, bounds, (300.0, 200.0), 12.0, 8.0);
        assert_eq!(left.side, PlacementSide::Left);
        assert_eq!(left.x, 288.0);
    }

    #[test]
    fn overlaps_selection_when_no_side_fits() {
        let bounds = LogicalRect::new(0.0, 0.0, 1000.0, 800.0);
        let selection = LogicalRect::new(10.0, 10.0, 980.0, 780.0);
        let placement = place_beside(selection, bounds, (460.0, 300.0), 12.0, 8.0);
        assert_eq!(placement.side, PlacementSide::Overlap);
        assert!(placement.x >= 8.0 && placement.x + 460.0 <= 992.0);
        assert!(placement.y >= 8.0 && placement.y + 300.0 <= 792.0);
    }

    #[test]
    fn wraps_latin_words_and_cjk_characters() {
        let lines = wrap_text("hello world", 50.0, 10.0);
        assert!(lines.len() >= 2);
        let cjk = wrap_text("今天天气很好", 30.0, 10.0);
        assert_eq!(cjk, ["今天天", "气很好"]);
    }

    #[test]
    fn geometry_keeps_image_inside_window_and_uses_beside_position() {
        let bounds = LogicalRect::new(0.0, 0.0, 1440.0, 900.0);
        let selection = LogicalRect::new(100.0, 200.0, 200.0, 80.0);
        let geometry = translate_geometry(400, 160, 2.0, bounds, selection);
        assert!(geometry.window_width >= MIN_WINDOW_WIDTH);
        assert!((geometry.image_width - 200.0).abs() < 0.01);
        assert_eq!(geometry.side, PlacementSide::Right);
        assert!(geometry.window_x >= selection.x + selection.width);
    }
}
