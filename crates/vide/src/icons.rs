use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2, pos2, vec2};

/// Paint crisp anti-aliased IINA-style vector icons directly with `egui::Painter`.
pub fn paint_play(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.48;
    let pts = vec![
        pos2(center.x - r * 0.65, center.y - r),
        pos2(center.x + r * 1.05, center.y),
        pos2(center.x - r * 0.65, center.y + r),
    ];
    painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

pub fn paint_pause(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let w = size * 0.24;
    let h = size * 0.88;
    let gap = size * 0.16;
    let r = w * 0.35;
    let left = Rect::from_center_size(pos2(center.x - gap - w * 0.5, center.y), vec2(w, h));
    let right = Rect::from_center_size(pos2(center.x + gap + w * 0.5, center.y), vec2(w, h));
    painter.rect_filled(left, r, color);
    painter.rect_filled(right, r, color);
}

pub fn paint_chevron_left(painter: &Painter, center: Pos2, size: f32, stroke_w: f32, color: Color32) {
    let dx = size * 0.26;
    let dy = size * 0.44;
    let stroke = Stroke::new(stroke_w, color);
    let top = pos2(center.x + dx, center.y - dy);
    let mid = pos2(center.x - dx, center.y);
    let bot = pos2(center.x + dx, center.y + dy);
    painter.line_segment([top, mid], stroke);
    painter.line_segment([mid, bot], stroke);
}

pub fn paint_chevron_right(painter: &Painter, center: Pos2, size: f32, stroke_w: f32, color: Color32) {
    let dx = size * 0.26;
    let dy = size * 0.44;
    let stroke = Stroke::new(stroke_w, color);
    let top = pos2(center.x - dx, center.y - dy);
    let mid = pos2(center.x + dx, center.y);
    let bot = pos2(center.x - dx, center.y + dy);
    painter.line_segment([top, mid], stroke);
    painter.line_segment([mid, bot], stroke);
}

pub fn paint_skip_back(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.38;
    // Two small left-pointing triangles (IINA rewind icon)
    for offset in [-r * 0.45, r * 0.55] {
        let cx = center.x + offset;
        let pts = vec![
            pos2(cx + r * 0.5, center.y - r * 0.72),
            pos2(cx - r * 0.6, center.y),
            pos2(cx + r * 0.5, center.y + r * 0.72),
        ];
        painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
    }
}

pub fn paint_skip_forward(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.38;
    for offset in [-r * 0.55, r * 0.45] {
        let cx = center.x + offset;
        let pts = vec![
            pos2(cx - r * 0.5, center.y - r * 0.72),
            pos2(cx + r * 0.6, center.y),
            pos2(cx - r * 0.5, center.y + r * 0.72),
        ];
        painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
    }
}

pub fn paint_volume(painter: &Painter, center: Pos2, size: f32, muted: bool, level: f64, color: Color32) {
    let s = size * 0.45;
    // Speaker body
    let body = vec![
        pos2(center.x - s * 0.95, center.y - s * 0.35),
        pos2(center.x - s * 0.45, center.y - s * 0.35),
        pos2(center.x + s * 0.05, center.y - s * 0.8),
        pos2(center.x + s * 0.05, center.y + s * 0.8),
        pos2(center.x - s * 0.45, center.y + s * 0.35),
        pos2(center.x - s * 0.95, center.y + s * 0.35),
    ];
    painter.add(Shape::convex_polygon(body, color, Stroke::NONE));

    let stroke = Stroke::new(1.6, color);
    if muted || level <= 0.5 {
        let x0 = center.x + s * 0.32;
        let x1 = center.x + s * 0.95;
        let y0 = center.y - s * 0.35;
        let y1 = center.y + s * 0.35;
        painter.line_segment([pos2(x0, y0), pos2(x1, y1)], stroke);
        painter.line_segment([pos2(x0, y1), pos2(x1, y0)], stroke);
    } else {
        // Sound arcs
        paint_arc(painter, pos2(center.x + s * 0.15, center.y), s * 0.42, -0.75, 0.75, stroke);
        if level > 45.0 {
            paint_arc(painter, pos2(center.x + s * 0.15, center.y), s * 0.78, -0.85, 0.85, stroke);
        }
    }
}

pub fn paint_scissors(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let s = size * 0.46;
    let stroke = Stroke::new(1.6, color);
    // Two rings on the left
    painter.circle_stroke(pos2(center.x - s * 0.58, center.y - s * 0.48), s * 0.28, stroke);
    painter.circle_stroke(pos2(center.x - s * 0.58, center.y + s * 0.48), s * 0.28, stroke);
    // Crossing blades to the right
    painter.line_segment(
        [
            pos2(center.x - s * 0.32, center.y - s * 0.35),
            pos2(center.x + s * 0.88, center.y + s * 0.48),
        ],
        stroke,
    );
    painter.line_segment(
        [
            pos2(center.x - s * 0.32, center.y + s * 0.35),
            pos2(center.x + s * 0.88, center.y - s * 0.48),
        ],
        stroke,
    );
}

pub fn paint_fullscreen(painter: &Painter, center: Pos2, size: f32, is_fs: bool, color: Color32) {
    let s = size * 0.42;
    let arm = size * 0.24;
    let stroke = Stroke::new(1.6, color);
    if !is_fs {
        // Outward corner brackets
        let tl = pos2(center.x - s, center.y - s);
        let tr = pos2(center.x + s, center.y - s);
        let bl = pos2(center.x - s, center.y + s);
        let br = pos2(center.x + s, center.y + s);
        painter.line_segment([tl, tl + vec2(arm, 0.0)], stroke);
        painter.line_segment([tl, tl + vec2(0.0, arm)], stroke);
        painter.line_segment([tr, tr + vec2(-arm, 0.0)], stroke);
        painter.line_segment([tr, tr + vec2(0.0, arm)], stroke);
        painter.line_segment([bl, bl + vec2(arm, 0.0)], stroke);
        painter.line_segment([bl, bl + vec2(0.0, -arm)], stroke);
        painter.line_segment([br, br + vec2(-arm, 0.0)], stroke);
        painter.line_segment([br, br + vec2(0.0, -arm)], stroke);
    } else {
        // Inward corner brackets
        let d = s * 0.45;
        let tl = pos2(center.x - d, center.y - d);
        let tr = pos2(center.x + d, center.y - d);
        let bl = pos2(center.x - d, center.y + d);
        let br = pos2(center.x + d, center.y + d);
        painter.line_segment([tl, tl + vec2(-arm, 0.0)], stroke);
        painter.line_segment([tl, tl + vec2(0.0, -arm)], stroke);
        painter.line_segment([tr, tr + vec2(arm, 0.0)], stroke);
        painter.line_segment([tr, tr + vec2(0.0, -arm)], stroke);
        painter.line_segment([bl, bl + vec2(-arm, 0.0)], stroke);
        painter.line_segment([bl, bl + vec2(0.0, arm)], stroke);
        painter.line_segment([br, br + vec2(arm, 0.0)], stroke);
        painter.line_segment([br, br + vec2(0.0, arm)], stroke);
    }
}

pub fn paint_subtitles(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let rect = Rect::from_center_size(center, Vec2::new(size * 0.92, size * 0.66));
    let stroke = Stroke::new(1.5, color);
    painter.rect_stroke(rect, 2.5, stroke, egui::StrokeKind::Inside);
    let y1 = center.y + size * 0.05;
    let y2 = center.y + size * 0.2;
    painter.line_segment([pos2(center.x - size * 0.28, y1), pos2(center.x + size * 0.28, y1)], stroke);
    painter.line_segment([pos2(center.x - size * 0.28, y2), pos2(center.x + size * 0.10, y2)], stroke);
}

pub fn paint_sliders(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let s = size * 0.4;
    let stroke = Stroke::new(1.4, color);
    for (dy, knob_x) in [(-s * 0.65, -s * 0.2), (0.0, s * 0.35), (s * 0.65, -s * 0.35)] {
        let y = center.y + dy;
        painter.line_segment([pos2(center.x - s, y), pos2(center.x + s, y)], stroke);
        painter.circle_filled(pos2(center.x + knob_x, y), 2.3, color);
    }
}

pub fn paint_win_minimize(painter: &Painter, center: Pos2, color: Color32) {
    painter.line_segment(
        [pos2(center.x - 5.5, center.y + 0.5), pos2(center.x + 5.5, center.y + 0.5)],
        Stroke::new(1.4, color),
    );
}

pub fn paint_win_maximize(painter: &Painter, center: Pos2, maximized: bool, color: Color32) {
    let stroke = Stroke::new(1.3, color);
    if maximized {
        let front = Rect::from_center_size(pos2(center.x - 1.2, center.y + 1.2), vec2(8.0, 8.0));
        painter.rect_stroke(front, 1.5, stroke, egui::StrokeKind::Inside);
        let back_tl = pos2(center.x - 2.5, center.y - 4.8);
        let back_tr = pos2(center.x + 5.2, center.y - 4.8);
        let back_br = pos2(center.x + 5.2, center.y + 2.5);
        painter.line_segment([back_tl, back_tr], stroke);
        painter.line_segment([back_tr, back_br], stroke);
    } else {
        let r = Rect::from_center_size(center, vec2(9.5, 9.5));
        painter.rect_stroke(r, 1.5, stroke, egui::StrokeKind::Inside);
    }
}

pub fn paint_win_close(painter: &Painter, center: Pos2, color: Color32) {
    let d = 4.8;
    let stroke = Stroke::new(1.45, color);
    painter.line_segment([pos2(center.x - d, center.y - d), pos2(center.x + d, center.y + d)], stroke);
    painter.line_segment([pos2(center.x + d, center.y - d), pos2(center.x - d, center.y + d)], stroke);
}

pub fn paint_step_back(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.38;
    painter.rect_filled(
        Rect::from_center_size(pos2(center.x - r * 0.65, center.y), vec2(2.0, r * 1.45)),
        0.5,
        color,
    );
    let pts = vec![
        pos2(center.x + r * 0.75, center.y - r * 0.72),
        pos2(center.x - r * 0.35, center.y),
        pos2(center.x + r * 0.75, center.y + r * 0.72),
    ];
    painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

pub fn paint_step_forward(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.38;
    painter.rect_filled(
        Rect::from_center_size(pos2(center.x + r * 0.65, center.y), vec2(2.0, r * 1.45)),
        0.5,
        color,
    );
    let pts = vec![
        pos2(center.x - r * 0.75, center.y - r * 0.72),
        pos2(center.x + r * 0.35, center.y),
        pos2(center.x - r * 0.75, center.y + r * 0.72),
    ];
    painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

fn paint_arc(painter: &Painter, center: Pos2, radius: f32, a0: f32, a1: f32, stroke: Stroke) {
    let steps = 10;
    let pts: Vec<Pos2> = (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let a = a0 + (a1 - a0) * t;
            pos2(center.x + a.cos() * radius, center.y + a.sin() * radius)
        })
        .collect();
    painter.add(Shape::line(pts, stroke));
}
