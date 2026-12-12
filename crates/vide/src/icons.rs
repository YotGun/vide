use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, pos2, vec2};

/// Crisp geometric vector icons tuned to ArtCraft's razor-sharp 0px architectural design language.
#[inline]
fn snap(v: f32) -> f32 {
    v.round()
}

pub fn paint_play(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.46;
    // Slight optical right nudge (+0.08r) so triangles look visually centered inside square hitboxes
    let ox = center.x + r * 0.08;
    let pts = vec![
        pos2(ox - r * 0.68, center.y - r),
        pos2(ox + r * 1.02, center.y),
        pos2(ox - r * 0.68, center.y + r),
    ];
    painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

pub fn paint_pause(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let w = (size * 0.23).round().max(2.5);
    let h = (size * 0.86).round();
    let gap = (size * 0.16).round().max(2.0);
    let left = Rect::from_center_size(
        pos2(snap(center.x - gap - w * 0.5), snap(center.y)),
        vec2(w, h),
    );
    let right = Rect::from_center_size(
        pos2(snap(center.x + gap + w * 0.5), snap(center.y)),
        vec2(w, h),
    );
    painter.rect_filled(left, 0.0, color);
    painter.rect_filled(right, 0.0, color);
}

pub fn paint_chevron_left(
    painter: &Painter,
    center: Pos2,
    size: f32,
    stroke_w: f32,
    color: Color32,
) {
    let dx = size * 0.25;
    let dy = size * 0.44;
    let stroke = Stroke::new(stroke_w, color);
    let top = pos2(center.x + dx, center.y - dy);
    let mid = pos2(center.x - dx, center.y);
    let bot = pos2(center.x + dx, center.y + dy);
    painter.add(Shape::line(vec![top, mid, bot], stroke));
}

pub fn paint_chevron_right(
    painter: &Painter,
    center: Pos2,
    size: f32,
    stroke_w: f32,
    color: Color32,
) {
    let dx = size * 0.25;
    let dy = size * 0.44;
    let stroke = Stroke::new(stroke_w, color);
    let top = pos2(center.x - dx, center.y - dy);
    let mid = pos2(center.x + dx, center.y);
    let bot = pos2(center.x - dx, center.y + dy);
    painter.add(Shape::line(vec![top, mid, bot], stroke));
}

pub fn paint_skip_back(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.37;
    for offset in [-r * 0.48, r * 0.52] {
        let cx = center.x + offset;
        let pts = vec![
            pos2(cx + r * 0.5, center.y - r * 0.74),
            pos2(cx - r * 0.58, center.y),
            pos2(cx + r * 0.5, center.y + r * 0.74),
        ];
        painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
    }
}

pub fn paint_skip_forward(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.37;
    for offset in [-r * 0.52, r * 0.48] {
        let cx = center.x + offset;
        let pts = vec![
            pos2(cx - r * 0.5, center.y - r * 0.74),
            pos2(cx + r * 0.58, center.y),
            pos2(cx - r * 0.5, center.y + r * 0.74),
        ];
        painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
    }
}

pub fn paint_volume(
    painter: &Painter,
    center: Pos2,
    size: f32,
    muted: bool,
    level: f64,
    color: Color32,
) {
    let s = size * 0.45;
    let body = vec![
        pos2(center.x - s * 0.96, center.y - s * 0.34),
        pos2(center.x - s * 0.46, center.y - s * 0.34),
        pos2(center.x + s * 0.04, center.y - s * 0.80),
        pos2(center.x + s * 0.04, center.y + s * 0.80),
        pos2(center.x - s * 0.46, center.y + s * 0.34),
        pos2(center.x - s * 0.96, center.y + s * 0.34),
    ];
    painter.add(Shape::convex_polygon(body, color, Stroke::NONE));

    let stroke = Stroke::new(1.5_f32, color);
    if muted || level <= 0.5 {
        let x0 = center.x + s * 0.32;
        let x1 = center.x + s * 0.94;
        let y0 = center.y - s * 0.34;
        let y1 = center.y + s * 0.34;
        painter.line_segment([pos2(x0, y0), pos2(x1, y1)], stroke);
        painter.line_segment([pos2(x0, y1), pos2(x1, y0)], stroke);
    } else {
        paint_arc(
            painter,
            pos2(center.x + s * 0.14, center.y),
            s * 0.44,
            -0.75,
            0.75,
            stroke,
        );
        if level > 45.0 {
            paint_arc(
                painter,
                pos2(center.x + s * 0.14, center.y),
                s * 0.80,
                -0.82,
                0.82,
                stroke,
            );
        }
    }
}

pub fn paint_scissors(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let s = size * 0.45;
    let stroke = Stroke::new(1.5_f32, color);
    painter.circle_stroke(
        pos2(center.x - s * 0.58, center.y - s * 0.48),
        s * 0.27,
        stroke,
    );
    painter.circle_stroke(
        pos2(center.x - s * 0.58, center.y + s * 0.48),
        s * 0.27,
        stroke,
    );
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
    let s = (size * 0.42).round();
    let arm = (size * 0.26).round();
    let cx = snap(center.x);
    let cy = snap(center.y);
    let stroke = Stroke::new(1.5_f32, color);
    if !is_fs {
        let tl = pos2(cx - s, cy - s);
        let tr = pos2(cx + s, cy - s);
        let bl = pos2(cx - s, cy + s);
        let br = pos2(cx + s, cy + s);
        painter.add(Shape::line(
            vec![tl + vec2(0.0, arm), tl, tl + vec2(arm, 0.0)],
            stroke,
        ));
        painter.add(Shape::line(
            vec![tr + vec2(-arm, 0.0), tr, tr + vec2(0.0, arm)],
            stroke,
        ));
        painter.add(Shape::line(
            vec![bl + vec2(0.0, -arm), bl, bl + vec2(arm, 0.0)],
            stroke,
        ));
        painter.add(Shape::line(
            vec![br + vec2(-arm, 0.0), br, br + vec2(0.0, -arm)],
            stroke,
        ));
    } else {
        let d = (s * 0.42).round();
        let tl = pos2(cx - d, cy - d);
        let tr = pos2(cx + d, cy - d);
        let bl = pos2(cx - d, cy + d);
        let br = pos2(cx + d, cy + d);
        painter.add(Shape::line(
            vec![tl + vec2(-arm, 0.0), tl, tl + vec2(0.0, -arm)],
            stroke,
        ));
        painter.add(Shape::line(
            vec![tr + vec2(arm, 0.0), tr, tr + vec2(0.0, -arm)],
            stroke,
        ));
        painter.add(Shape::line(
            vec![bl + vec2(-arm, 0.0), bl, bl + vec2(0.0, arm)],
            stroke,
        ));
        painter.add(Shape::line(
            vec![br + vec2(arm, 0.0), br, br + vec2(0.0, arm)],
            stroke,
        ));
    }
}

pub fn paint_subtitles(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let rect = Rect::from_center_size(
        pos2(snap(center.x), snap(center.y)),
        Vec2::new((size * 0.92).round(), (size * 0.68).round()),
    );
    let stroke = Stroke::new(1.4_f32, color);
    // Sharp 0px ArtCraft box
    painter.rect_stroke(rect, 0.0, stroke, StrokeKind::Inside);
    let y1 = snap(center.y + size * 0.04);
    let y2 = snap(center.y + size * 0.19);
    painter.line_segment(
        [
            pos2(snap(center.x - size * 0.27), y1),
            pos2(snap(center.x + size * 0.27), y1),
        ],
        Stroke::new(1.3_f32, color),
    );
    painter.line_segment(
        [
            pos2(snap(center.x - size * 0.27), y2),
            pos2(snap(center.x + size * 0.10), y2),
        ],
        Stroke::new(1.3_f32, color),
    );
}

pub fn paint_sliders(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let s = (size * 0.42).round();
    let cx = snap(center.x);
    let cy = snap(center.y);
    let stroke = Stroke::new(1.3_f32, color);
    for (dy, knob_x) in [(-4.0, -2.0), (0.0, 2.5), (4.0, -3.0)] {
        let y = cy + dy;
        painter.line_segment([pos2(cx - s, y), pos2(cx + s, y)], stroke);
        // Sharp 3x3 architectural tick knob instead of soft dot
        painter.rect_filled(
            Rect::from_center_size(pos2(cx + knob_x, y), vec2(3.5, 3.5)),
            0.0,
            color,
        );
    }
}

pub fn paint_win_minimize(painter: &Painter, center: Pos2, color: Color32) {
    let cx = snap(center.x);
    let cy = snap(center.y) + 0.5;
    painter.line_segment(
        [pos2(cx - 5.0, cy), pos2(cx + 5.0, cy)],
        Stroke::new(1.25_f32, color),
    );
}

pub fn paint_win_maximize(painter: &Painter, center: Pos2, maximized: bool, color: Color32) {
    let cx = snap(center.x);
    let cy = snap(center.y);
    let stroke = Stroke::new(1.25_f32, color);
    if maximized {
        // Sharp 0px overlapping restore squares
        let front = Rect::from_center_size(pos2(cx - 1.0, cy + 1.0), vec2(8.0, 8.0));
        painter.rect_stroke(front, 0.0, stroke, StrokeKind::Inside);
        let back_tl = pos2(cx - 2.5, cy - 5.0);
        let back_tr = pos2(cx + 5.0, cy - 5.0);
        let back_br = pos2(cx + 5.0, cy + 2.5);
        painter.add(Shape::line(vec![back_tl, back_tr, back_br], stroke));
    } else {
        let r = Rect::from_center_size(pos2(cx, cy), vec2(10.0, 10.0));
        painter.rect_stroke(r, 0.0, stroke, StrokeKind::Inside);
    }
}

pub fn paint_win_close(painter: &Painter, center: Pos2, color: Color32) {
    let cx = snap(center.x);
    let cy = snap(center.y);
    let d = 4.6;
    let stroke = Stroke::new(1.35_f32, color);
    painter.line_segment([pos2(cx - d, cy - d), pos2(cx + d, cy + d)], stroke);
    painter.line_segment([pos2(cx + d, cy - d), pos2(cx - d, cy + d)], stroke);
}

pub fn paint_step_back(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.38;
    painter.rect_filled(
        Rect::from_center_size(
            pos2(snap(center.x - r * 0.68), snap(center.y)),
            vec2(2.0, (r * 1.48).round()),
        ),
        0.0,
        color,
    );
    let pts = vec![
        pos2(center.x + r * 0.74, center.y - r * 0.74),
        pos2(center.x - r * 0.34, center.y),
        pos2(center.x + r * 0.74, center.y + r * 0.74),
    ];
    painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

pub fn paint_step_forward(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.38;
    painter.rect_filled(
        Rect::from_center_size(
            pos2(snap(center.x + r * 0.68), snap(center.y)),
            vec2(2.0, (r * 1.48).round()),
        ),
        0.0,
        color,
    );
    let pts = vec![
        pos2(center.x - r * 0.74, center.y - r * 0.74),
        pos2(center.x + r * 0.34, center.y),
        pos2(center.x - r * 0.74, center.y + r * 0.74),
    ];
    painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// Bespoke geometric Swiss-modernist `VIDE` wordmark rendered as crisp vector primitives.
/// Returns the exact bounding width so callers can align adjacent metadata cleanly.
pub fn paint_vide_logo(
    painter: &Painter,
    origin: Pos2,
    height: f32,
    ink: Color32,
    accent: Color32,
) -> f32 {
    let h = height.round();
    let t = (h * 0.165).round().max(3.0); // uniform architectural stroke weight
    let track = (h * 0.24).round(); // luxury Swiss letter tracking
    let y0 = origin.y.round();
    let y1 = y0 + h;
    let mut x = origin.x.round();

    // --- V ---
    let vw = (h * 0.84).round();
    let mid_x = x + vw * 0.5;
    let tip_half = (t * 0.54).round();
    // Left arm
    painter.add(Shape::convex_polygon(
        vec![
            pos2(x, y0),
            pos2(x + t, y0),
            pos2(mid_x + tip_half, y1),
            pos2(mid_x - tip_half, y1),
        ],
        ink,
        Stroke::NONE,
    ));
    // Right arm
    painter.add(Shape::convex_polygon(
        vec![
            pos2(x + vw - t, y0),
            pos2(x + vw, y0),
            pos2(mid_x + tip_half, y1),
            pos2(mid_x - tip_half, y1),
        ],
        ink,
        Stroke::NONE,
    ));
    x += vw + track;

    // --- I ---
    let iw = t;
    painter.rect_filled(Rect::from_min_max(pos2(x, y0), pos2(x + iw, y1)), 0.0, ink);
    x += iw + track;

    // --- D (chamfered modernist corners with exact optical stroke thickness) ---
    let dw = (h * 0.80).round();
    let ch = (h * 0.27).round(); // crisp 45° architectural chamfer
    let bevel_in = (t * 0.414).round(); // (sqrt(2) - 1) * t -> exact perpendicular thickness t!
    // Left stem
    painter.rect_filled(Rect::from_min_max(pos2(x, y0), pos2(x + t, y1)), 0.0, ink);
    // Top bar
    painter.rect_filled(
        Rect::from_min_max(pos2(x, y0), pos2(x + dw - ch, y0 + t)),
        0.0,
        ink,
    );
    // Bottom bar
    painter.rect_filled(
        Rect::from_min_max(pos2(x, y1 - t), pos2(x + dw - ch, y1)),
        0.0,
        ink,
    );
    // Right vertical bar
    painter.rect_filled(
        Rect::from_min_max(pos2(x + dw - t, y0 + ch), pos2(x + dw, y1 - ch)),
        0.0,
        ink,
    );
    // Top-right 45° chamfer wedge
    painter.add(Shape::convex_polygon(
        vec![
            pos2(x + dw - ch, y0),
            pos2(x + dw, y0 + ch),
            pos2(x + dw - t, y0 + ch + bevel_in),
            pos2(x + dw - ch - bevel_in, y0 + t),
        ],
        ink,
        Stroke::NONE,
    ));
    // Bottom-right 45° chamfer wedge
    painter.add(Shape::convex_polygon(
        vec![
            pos2(x + dw - t, y1 - ch - bevel_in),
            pos2(x + dw, y1 - ch),
            pos2(x + dw - ch, y1),
            pos2(x + dw - ch - bevel_in, y1 - t),
        ],
        ink,
        Stroke::NONE,
    ));
    x += dw + track;

    // --- E (crisp architectural bars with recessed middle stroke) ---
    let ew = (h * 0.70).round();
    let mid_y = ((y0 + y1) * 0.5 - t * 0.5).round();
    // Vertical spine
    painter.rect_filled(Rect::from_min_max(pos2(x, y0), pos2(x + t, y1)), 0.0, ink);
    // Top bar
    painter.rect_filled(
        Rect::from_min_max(pos2(x, y0), pos2(x + ew, y0 + t)),
        0.0,
        ink,
    );
    // Middle bar (slightly recessed for Swiss editorial tension)
    painter.rect_filled(
        Rect::from_min_max(pos2(x, mid_y), pos2(x + (ew * 0.80).round(), mid_y + t)),
        0.0,
        ink,
    );
    // Bottom bar
    painter.rect_filled(
        Rect::from_min_max(pos2(x, y1 - t), pos2(x + ew, y1)),
        0.0,
        ink,
    );
    x += ew;

    // --- Purple signature mark, the same violet as the app icon's play glyph ---
    let dot = (t * 1.05).round();
    let dot_gap = (track * 0.65).round();
    painter.rect_filled(
        Rect::from_min_max(pos2(x + dot_gap, y1 - dot), pos2(x + dot_gap + dot, y1)),
        0.0,
        accent,
    );

    (x + dot_gap + dot) - origin.x.round()
}

fn paint_arc(painter: &Painter, center: Pos2, radius: f32, a0: f32, a1: f32, stroke: Stroke) {
    const STEPS: usize = 8;
    let mut pts = Vec::with_capacity(STEPS + 1);
    for i in 0..=STEPS {
        let t = i as f32 / STEPS as f32;
        let a = a0 + (a1 - a0) * t;
        pts.push(pos2(
            center.x + a.cos() * radius,
            center.y + a.sin() * radius,
        ));
    }
    painter.add(Shape::line(pts, stroke));
}
