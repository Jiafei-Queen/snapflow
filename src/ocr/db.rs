use super::Point;
use super::params::DetParams;

#[derive(Clone, Debug)]
pub struct DetBox {
    /// 原图坐标，左上、右上、右下、左下。
    pub quad: [Point; 4],
}

/// 将检测概率图解析为文本框。
///
/// 顺序与 PaddleOCR 的 `boxes_from_bitmap` 对齐：二值化、连通域、
/// 最小面积矩形、旋转矩形内概率均值、unclip、第二次尺寸过滤、缩放。
#[cfg(test)]
pub fn boxes_from_prob(
    prob: &[f32],
    width: usize,
    height: usize,
    params: &DetParams,
    image_width: u32,
    image_height: u32,
) -> Vec<DetBox> {
    boxes_from_prob_region(
        prob,
        width,
        height,
        width as f32,
        height as f32,
        params,
        image_width,
        image_height,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn boxes_from_prob_region(
    prob: &[f32],
    width: usize,
    height: usize,
    active_width: f32,
    active_height: f32,
    params: &DetParams,
    image_width: u32,
    image_height: u32,
) -> Vec<DetBox> {
    if width == 0
        || height == 0
        || active_width <= 0.0
        || active_height <= 0.0
        || prob.len() < width * height
    {
        return Vec::new();
    }

    let valid_w = (active_width.ceil() as usize).min(width);
    let valid_h = (active_height.ceil() as usize).min(height);
    let mut mask = vec![false; width * height];
    for y in 0..valid_h {
        let row = y * width;
        for x in 0..valid_w {
            mask[row + x] = prob[row + x] > params.thresh;
        }
    }
    if params.dilate {
        mask = dilate_2x2(&mask, width, height);
    }

    let mut components = connected_components(&mask, width, height);
    components.sort_by_key(|component| std::cmp::Reverse(component.len()));
    components.truncate(params.max_candidates);

    let scale_x = image_width as f32 / active_width;
    let scale_y = image_height as f32 / active_height;
    let max_x = image_width.saturating_sub(1) as f32;
    let max_y = image_height.saturating_sub(1) as f32;
    let mut boxes = Vec::new();

    for component in &components {
        if component.len() < 3 {
            continue;
        }
        let hull = convex_hull(component);
        if hull.len() < 3 {
            continue;
        }
        let Some(rect) = min_area_rect(&hull) else {
            continue;
        };
        if rect.w.min(rect.h) < params.min_size {
            continue;
        }

        let quad = order_points(rect.corners());
        let score = mean_prob_inside(prob, width, height, &quad);
        if score < params.box_thresh {
            continue;
        }

        let distance = rect.w * rect.h * params.unclip_ratio / (2.0 * (rect.w + rect.h));
        let expanded = rect.expand(distance);
        if expanded.w.min(expanded.h) < params.min_size + 2.0 {
            continue;
        }

        let mut quad = order_points(expanded.corners());
        for point in &mut quad {
            point.x = (point.x * scale_x).round().clamp(0.0, max_x);
            point.y = (point.y * scale_y).round().clamp(0.0, max_y);
        }

        // 与 PaddleOCR 的 filter_det_res 一致，丢弃过窄的框。
        if quad[0].distance(quad[1]) <= 3.0 || quad[0].distance(quad[3]) <= 3.0 {
            continue;
        }

        boxes.push(DetBox { quad });
    }

    boxes
}

fn dilate_2x2(mask: &[bool], width: usize, height: usize) -> Vec<bool> {
    let mut out = vec![false; mask.len()];
    for y in 0..height {
        for x in 0..width {
            let mut hit = false;
            for dy in y.saturating_sub(1)..=y {
                for dx in x.saturating_sub(1)..=x {
                    hit |= mask[dy * width + dx];
                }
            }
            out[y * width + x] = hit;
        }
    }
    out
}

fn connected_components(mask: &[bool], width: usize, height: usize) -> Vec<Vec<[f32; 2]>> {
    let mut dsu = Dsu::new();
    let mut labels = vec![u32::MAX; mask.len()];

    for y in 0..height {
        for x in 0..width {
            let index = y * width + x;
            if !mask[index] {
                continue;
            }
            let mut label = dsu.add();
            let neighbors = [
                (x.wrapping_sub(1), y),
                (x.wrapping_sub(1), y.wrapping_sub(1)),
                (x, y.wrapping_sub(1)),
                (x + 1, y.wrapping_sub(1)),
            ];
            for (nx, ny) in neighbors {
                if nx < width && ny < height {
                    let neighbor = ny * width + nx;
                    let other = labels[neighbor];
                    if other != u32::MAX {
                        label = dsu.union(label, other);
                    }
                }
            }
            labels[index] = dsu.find(label);
        }
    }

    let mut root_to_component = vec![u32::MAX; dsu.len()];
    let mut components: Vec<Vec<[f32; 2]>> = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let index = y * width + x;
            if !mask[index] {
                continue;
            }
            let root = dsu.find(labels[index]);
            let slot = &mut root_to_component[root as usize];
            let component = if *slot == u32::MAX {
                let id = components.len() as u32;
                *slot = id;
                components.push(Vec::new());
                id
            } else {
                *slot
            };
            components[component as usize].push([x as f32, y as f32]);
        }
    }
    components
}

struct Dsu {
    parent: Vec<u32>,
}

impl Dsu {
    fn new() -> Self {
        Self { parent: Vec::new() }
    }

    fn len(&self) -> usize {
        self.parent.len()
    }

    fn add(&mut self) -> u32 {
        let id = self.parent.len() as u32;
        self.parent.push(id);
        id
    }

    fn find(&mut self, mut id: u32) -> u32 {
        while self.parent[id as usize] != id {
            let parent = self.parent[id as usize];
            self.parent[id as usize] = self.parent[parent as usize];
            id = parent;
        }
        id
    }

    fn union(&mut self, a: u32, b: u32) -> u32 {
        let a = self.find(a);
        let b = self.find(b);
        if a == b {
            return a;
        }
        let (root, child) = if a < b { (a, b) } else { (b, a) };
        self.parent[child as usize] = root;
        root
    }
}

fn convex_hull(points: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut points = points.to_vec();
    points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    points.dedup_by(|a, b| a[0] == b[0] && a[1] == b[1]);
    if points.len() <= 2 {
        return points;
    }

    let mut lower: Vec<[f32; 2]> = Vec::new();
    for &point in &points {
        while lower.len() >= 2
            && cross(lower[lower.len() - 2], lower[lower.len() - 1], point) <= 0.0
        {
            lower.pop();
        }
        lower.push(point);
    }

    let mut upper: Vec<[f32; 2]> = Vec::new();
    for &point in points.iter().rev() {
        while upper.len() >= 2
            && cross(upper[upper.len() - 2], upper[upper.len() - 1], point) <= 0.0
        {
            upper.pop();
        }
        upper.push(point);
    }

    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

#[inline]
fn cross(origin: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - origin[0]) * (b[1] - origin[1]) - (a[1] - origin[1]) * (b[0] - origin[0])
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    center: Point,
    u: Point,
    v: Point,
    w: f32,
    h: f32,
}

impl Rect {
    fn corners(&self) -> [Point; 4] {
        let hw = self.w * 0.5;
        let hh = self.h * 0.5;
        let c = self.center;
        let u = self.u;
        let v = self.v;
        [
            Point::new(c.x - u.x * hw - v.x * hh, c.y - u.y * hw - v.y * hh),
            Point::new(c.x + u.x * hw - v.x * hh, c.y + u.y * hw - v.y * hh),
            Point::new(c.x + u.x * hw + v.x * hh, c.y + u.y * hw + v.y * hh),
            Point::new(c.x - u.x * hw + v.x * hh, c.y - u.y * hw + v.y * hh),
        ]
    }

    fn expand(&self, distance: f32) -> Rect {
        Rect {
            w: self.w + 2.0 * distance,
            h: self.h + 2.0 * distance,
            ..*self
        }
    }
}

fn min_area_rect(hull: &[[f32; 2]]) -> Option<Rect> {
    let mut best: Option<(Rect, f32)> = None;
    for index in 0..hull.len() {
        let a = hull[index];
        let b = hull[(index + 1) % hull.len()];
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let length = (dx * dx + dy * dy).sqrt();
        if length < 1e-6 {
            continue;
        }
        let ux = dx / length;
        let uy = dy / length;
        let vx = -uy;
        let vy = ux;

        let mut min_u = f32::INFINITY;
        let mut max_u = f32::NEG_INFINITY;
        let mut min_v = f32::INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        for point in hull {
            let pu = point[0] * ux + point[1] * uy;
            let pv = point[0] * vx + point[1] * vy;
            min_u = min_u.min(pu);
            max_u = max_u.max(pu);
            min_v = min_v.min(pv);
            max_v = max_v.max(pv);
        }

        let w = max_u - min_u;
        let h = max_v - min_v;
        let area = w * h;
        if best.is_none_or(|(_, best_area)| area < best_area) {
            let cu = (min_u + max_u) * 0.5;
            let cv = (min_v + max_v) * 0.5;
            let rect = Rect {
                center: Point::new(ux * cu + vx * cv, uy * cu + vy * cv),
                u: Point::new(ux, uy),
                v: Point::new(vx, vy),
                w,
                h,
            };
            best = Some((rect, area));
        }
    }
    best.map(|(rect, _)| rect)
}

fn mean_prob_inside(prob: &[f32], width: usize, height: usize, quad: &[Point; 4]) -> f32 {
    let min_x = quad
        .iter()
        .map(|p| p.x)
        .fold(f32::INFINITY, f32::min)
        .floor()
        .clamp(0.0, width as f32 - 1.0) as usize;
    let max_x = quad
        .iter()
        .map(|p| p.x)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .clamp(0.0, width as f32 - 1.0) as usize;
    let min_y = quad
        .iter()
        .map(|p| p.y)
        .fold(f32::INFINITY, f32::min)
        .floor()
        .clamp(0.0, height as f32 - 1.0) as usize;
    let max_y = quad
        .iter()
        .map(|p| p.y)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .clamp(0.0, height as f32 - 1.0) as usize;

    let mut sum = 0.0f32;
    let mut count = 0usize;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            if point_in_quad(x as f32, y as f32, quad) {
                let value = prob[y * width + x];
                if value.is_finite() {
                    sum += value;
                    count += 1;
                }
            }
        }
    }
    if count == 0 { 0.0 } else { sum / count as f32 }
}

fn point_in_quad(x: f32, y: f32, quad: &[Point; 4]) -> bool {
    let mut positive = false;
    let mut negative = false;
    for index in 0..4 {
        let a = quad[index];
        let b = quad[(index + 1) % 4];
        let sign = (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x);
        if sign > 1e-6 {
            positive = true;
        } else if sign < -1e-6 {
            negative = true;
        }
    }
    !(positive && negative)
}

/// imutils 的四角排序：先按 x 分左右两组，组内按 y 排序。
pub(crate) fn order_points(points: [Point; 4]) -> [Point; 4] {
    let mut by_x = points;
    by_x.sort_by(|a, b| a.x.total_cmp(&b.x));
    let (a, b, c, d) = (by_x[0], by_x[1], by_x[2], by_x[3]);
    let (top_left, bottom_left) = if a.y <= b.y { (a, b) } else { (b, a) };
    let (top_right, bottom_right) = if c.y <= d.y { (c, d) } else { (d, c) };
    [top_left, top_right, bottom_right, bottom_left]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> DetParams {
        DetParams {
            file: "det.onnx".to_string(),
            output: None,
            limit_side_len: 960,
            max_side_len: 1600,
            align: 32,
            scale: 1.0 / 255.0,
            mean: [0.0; 3],
            std: [1.0; 3],
            thresh: 0.3,
            box_thresh: 0.5,
            unclip_ratio: 1.4,
            min_size: 3.0,
            max_candidates: 3000,
            dilate: false,
        }
    }

    #[test]
    fn finds_single_box() {
        let (w, h) = (40usize, 30usize);
        let mut prob = vec![0.0f32; w * h];
        for y in 10..20 {
            for x in 5..35 {
                prob[y * w + x] = 0.9;
            }
        }
        let boxes = boxes_from_prob(&prob, w, h, &params(), w as u32, h as u32);
        assert_eq!(boxes.len(), 1);
        let box_ = &boxes[0];
        // unclip 后框会扩到图像外，坐标被裁剪到边界。
        assert!((box_.quad[0].x - 0.0).abs() < 2.0);
        assert!((box_.quad[0].y - 5.0).abs() < 2.5);
    }

    #[test]
    fn separates_two_components() {
        let (w, h) = (60usize, 30usize);
        let mut prob = vec![0.0f32; w * h];
        for y in 10..20 {
            for x in 5..15 {
                prob[y * w + x] = 0.9;
            }
            for x in 40..50 {
                prob[y * w + x] = 0.9;
            }
        }
        let boxes = boxes_from_prob(&prob, w, h, &params(), w as u32, h as u32);
        assert_eq!(boxes.len(), 2);
    }

    #[test]
    fn filters_low_score_components() {
        let (w, h) = (40usize, 30usize);
        let mut prob = vec![0.0f32; w * h];
        for y in 10..20 {
            for x in 5..35 {
                prob[y * w + x] = 0.35;
            }
        }
        let boxes = boxes_from_prob(&prob, w, h, &params(), w as u32, h as u32);
        assert!(boxes.is_empty());
    }

    #[test]
    fn orders_corners() {
        let points = [
            Point::new(10.0, 10.0),
            Point::new(0.0, 10.0),
            Point::new(0.0, 0.0),
            Point::new(10.0, 0.0),
        ];
        let ordered = order_points(points);
        assert_eq!(ordered[0], Point::new(0.0, 0.0));
        assert_eq!(ordered[1], Point::new(10.0, 0.0));
        assert_eq!(ordered[2], Point::new(10.0, 10.0));
        assert_eq!(ordered[3], Point::new(0.0, 10.0));
    }

    #[test]
    fn region_masks_padding_and_scales_to_active_area() {
        let (w, h) = (80usize, 60usize);
        let mut prob = vec![0.0f32; w * h];
        // 有效区域 (0..40, 0..30) 内的文本块。
        for y in 10..20 {
            for x in 10..30 {
                prob[y * w + x] = 0.9;
            }
        }
        // 右侧填充区域内的噪声，应被忽略。
        for y in 10..20 {
            for x in 50..70 {
                prob[y * w + x] = 0.95;
            }
        }
        let boxes = boxes_from_prob_region(&prob, w, h, 40.0, 30.0, &params(), 400, 300);
        assert_eq!(boxes.len(), 1);
        let box_ = &boxes[0];
        // 有效区域中心 x=20 映射到 400 宽的原图应在 x=200 左右。
        let center_x = (box_.quad[0].x + box_.quad[1].x) * 0.5;
        assert!(
            (center_x - 200.0).abs() < 15.0,
            "unexpected center_x={center_x}"
        );
    }
}
