use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, pos2, vec2};

/// Crisp geometric vector icons tuned to ArtCraft's razor-sharp 0px architectural design language.
#[inline]
fn snap(v: f32) -> f32 {
    v.round()
}

/// Compute physical-pixel-snapped rect bounds for a single `(x, y, w, h)` cell on the 16x16 grid.
/// Snapping the grid origin first keeps icons identical across window widths, and clamping non-zero
/// spans to at least 1 physical pixel guarantees thin 1-unit borders never collapse to 0 px.
#[inline]
fn snapped_pixel_rect(origin: Pos2, scale: f32, ppp: f32, (x, y, w, h): (u8, u8, u8, u8)) -> Rect {
    let ox = (origin.x * ppp).round();
    let oy = (origin.y * ppp).round();
    let x0 = ox + (x as f32 * scale * ppp).round();
    let mut x1 = ox + ((x + w) as f32 * scale * ppp).round();
    if w > 0 && x1 <= x0 {
        x1 = x0 + 1.0;
    }
    let y0 = oy + (y as f32 * scale * ppp).round();
    let mut y1 = oy + ((y + h) as f32 * scale * ppp).round();
    if h > 0 && y1 <= y0 {
        y1 = y0 + 1.0;
    }
    Rect::from_min_max(pos2(x0 / ppp, y0 / ppp), pos2(x1 / ppp, y1 / ppp))
}

/// Render rectangular regions on a 16x16 pixel-art grid.
#[inline]
fn paint_pixel_rects(
    painter: &Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    rects: &[(u8, u8, u8, u8)],
) {
    let scale = size / 16.0;
    let origin = center - vec2(size * 0.5, size * 0.5);

    // Snap shared edges to physical pixels. A mesh keeps even isolated 1x1
    // details intact without antialiasing each rectangle separately.
    let ppp = painter.ctx().pixels_per_point();
    let mut mesh = egui::Mesh::default();
    for &rect in rects {
        mesh.add_colored_rect(snapped_pixel_rect(origin, scale, ppp, rect), color);
    }
    painter.add(mesh);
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
    // Snap the middle, not each bar: an odd width would push both the same way.
    let c = pos2(snap(center.x), snap(center.y));
    let bar = |x: f32| Rect::from_min_size(pos2(x, c.y - h * 0.5), vec2(w, h));
    let left = bar(c.x - gap - w);
    let right = bar(c.x + gap);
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

/// Use the play button's antialiased edges and keep the numerals upright.
pub fn paint_time_jump(
    painter: &Painter,
    center: Pos2,
    forward: bool,
    seconds: u32,
    color: Color32,
) {
    let dir = if forward { 1.0 } else { -1.0 };
    let hub = center + vec2(0.0, 1.0);
    let arc = (0..=32)
        .map(|i| {
            let angle = (315.0 * i as f32 / 32.0).to_radians();
            hub + vec2(-dir * angle.sin(), -angle.cos()) * 8.0
        })
        .collect();
    painter.add(Shape::line(arc, Stroke::new(1.65_f32, color)));
    let head = hub - vec2(0.0, 8.0);
    painter.add(Shape::convex_polygon(
        vec![
            head + vec2(-dir, -dir * 3.25),
            head + vec2(dir * 3.25, 0.0),
            head + vec2(-dir, dir * 3.25),
        ],
        color,
        Stroke::NONE,
    ));
    // The proportional font has an open zero even at toolbar size.
    let digits =
        painter.layout_no_wrap(seconds.to_string(), egui::FontId::proportional(8.5), color);
    let top_left = hub - digits.mesh_bounds.center().to_vec2();
    painter.galley(top_left, digits, color);
}

pub fn paint_volume(
    painter: &Painter,
    center: Pos2,
    size: f32,
    muted: bool,
    level: f64,
    color: Color32,
) {
    const SPEAKER: &[(u8, u8, u8, u8)] = &[
        (1, 6, 3, 4),
        (4, 5, 1, 6),
        (5, 4, 1, 8),
        (6, 3, 1, 10),
        (7, 2, 1, 12),
    ];
    const MUTE: &[(u8, u8, u8, u8)] = &[
        (10, 5, 1, 1),
        (14, 5, 1, 1),
        (11, 6, 1, 1),
        (13, 6, 1, 1),
        (12, 7, 1, 2),
        (11, 9, 1, 1),
        (13, 9, 1, 1),
        (10, 10, 1, 1),
        (14, 10, 1, 1),
    ];
    const INNER_WAVE: &[(u8, u8, u8, u8)] = &[(10, 5, 1, 1), (11, 6, 1, 4), (10, 10, 1, 1)];
    const OUTER_WAVE: &[(u8, u8, u8, u8)] = &[
        (12, 3, 1, 1),
        (13, 4, 1, 2),
        (14, 6, 1, 4),
        (13, 10, 1, 2),
        (12, 12, 1, 1),
    ];

    paint_pixel_rects(painter, center, size, color, SPEAKER);
    if muted || level <= 0.5 {
        paint_pixel_rects(painter, center, size, color, MUTE);
    } else {
        paint_pixel_rects(painter, center, size, color, INNER_WAVE);
        if level > 45.0 {
            paint_pixel_rects(painter, center, size, color, OUTER_WAVE);
        }
    }
}

pub fn paint_scissors(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    const RECTS: &[(u8, u8, u8, u8)] = &[
        // Finger loops
        (2, 2, 3, 1),
        (1, 3, 1, 3),
        (5, 3, 1, 3),
        (2, 6, 3, 1),
        (2, 9, 3, 1),
        (1, 10, 1, 3),
        (5, 10, 1, 3),
        (2, 13, 3, 1),
        // Pivot and blades
        (5, 6, 2, 1),
        (5, 9, 2, 1),
        (6, 7, 3, 2),
        (8, 6, 3, 1),
        (10, 5, 3, 1),
        (12, 4, 3, 1),
        (8, 9, 3, 1),
        (10, 10, 3, 1),
        (12, 11, 3, 1),
    ];

    paint_pixel_rects(painter, center, size, color, RECTS);
}

pub fn paint_fullscreen(painter: &Painter, center: Pos2, size: f32, is_fs: bool, color: Color32) {
    const ENTER: &[(u8, u8, u8, u8)] = &[
        (1, 1, 5, 2),
        (1, 3, 2, 3),
        (10, 1, 5, 2),
        (13, 3, 2, 3),
        (1, 13, 5, 2),
        (1, 10, 2, 3),
        (10, 13, 5, 2),
        (13, 10, 2, 3),
    ];
    const EXIT: &[(u8, u8, u8, u8)] = &[
        (1, 4, 5, 2),
        (4, 1, 2, 3),
        (10, 4, 5, 2),
        (10, 1, 2, 3),
        (1, 10, 5, 2),
        (4, 12, 2, 3),
        (10, 10, 5, 2),
        (10, 12, 2, 3),
    ];

    paint_pixel_rects(
        painter,
        center,
        size,
        color,
        if is_fs { EXIT } else { ENTER },
    );
}

/// 16x16 pixel-art subtitles icon.
pub fn paint_subtitles(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    const RECTS: &[(u8, u8, u8, u8)] = &[
        // Outer frame
        (0, 3, 16, 1),
        (0, 4, 1, 8),
        (15, 4, 1, 8),
        (0, 12, 16, 1),
        // Upper subtitle row
        (2, 8, 6, 1),
        (11, 8, 3, 1),
        // Lower subtitle row
        (2, 10, 3, 1),
        (8, 10, 6, 1),
    ];

    paint_pixel_rects(painter, center, size, color, RECTS);
}

/// 16x16 pixel-art settings sliders icon.
/// Retains the original paint_gear function name for compatibility.
pub fn paint_gear(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    const RECTS: &[(u8, u8, u8, u8)] = &[
        // Upper slider
        (1, 2, 14, 1),
        (3, 1, 3, 1),
        (3, 3, 3, 1),
        // Middle slider
        (1, 7, 14, 1),
        (10, 6, 3, 1),
        (10, 8, 3, 1),
        // Lower slider
        (1, 12, 14, 1),
        (5, 11, 3, 1),
        (5, 13, 3, 1),
    ];

    paint_pixel_rects(painter, center, size, color, RECTS);
}

/// Two halves of a segment with a cut between them.
pub fn paint_split(painter: &Painter, center: Pos2, color: Color32) {
    const RECTS: &[(u8, u8, u8, u8)] = &[
        // Left half
        (1, 4, 4, 1),
        (1, 5, 1, 6),
        (1, 11, 4, 1),
        // Right half
        (11, 4, 4, 1),
        (14, 5, 1, 6),
        (11, 11, 4, 1),
        // Cut
        (7, 2, 2, 12),
    ];

    paint_pixel_rects(painter, center, 16.0, color, RECTS);
}

pub fn paint_plus(painter: &Painter, center: Pos2, color: Color32) {
    paint_pixel_rects(
        painter,
        center,
        16.0,
        color,
        &[(7, 4, 2, 8), (4, 7, 3, 2), (9, 7, 3, 2)],
    );
}

/// 16x16 pixel-art trash icon.
pub fn paint_trash(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    const RECTS: &[(u8, u8, u8, u8)] = &[
        // Handle
        (6, 1, 4, 2),
        // Lid
        (2, 3, 12, 2),
        // Body
        (3, 5, 1, 9),
        (12, 5, 1, 9),
        (3, 14, 10, 1),
        // Internal ribs
        (6, 7, 1, 5),
        (9, 7, 1, 5),
    ];

    paint_pixel_rects(painter, center, size, color, RECTS);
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
        // Sharp 0px overlapping restore squares connected cleanly to the front frame
        let front = Rect::from_center_size(pos2(cx - 1.0, cy + 1.0), vec2(8.0, 8.0));
        painter.rect_stroke(front, 0.0, stroke, StrokeKind::Inside);
        let back = vec![
            pos2(cx - 2.5, cy - 3.0),
            pos2(cx - 2.5, cy - 5.0),
            pos2(cx + 5.0, cy - 5.0),
            pos2(cx + 5.0, cy + 2.5),
            pos2(cx + 3.0, cy + 2.5),
        ];
        painter.add(Shape::line(back, stroke));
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

pub fn paint_frame_step(painter: &Painter, center: Pos2, forward: bool, color: Color32) {
    let dir = if forward { 1.0 } else { -1.0 };
    let base = center - vec2(dir * 6.0, 0.0);
    painter.add(Shape::convex_polygon(
        vec![
            base - vec2(0.0, dir * 6.0),
            center + vec2(dir * 2.0, 0.0),
            base + vec2(0.0, dir * 6.0),
        ],
        color,
        Stroke::NONE,
    ));
    // Snap the stop bar separately so the gap stays open at small sizes.
    let x = if forward { 12 } else { 2 };
    paint_pixel_rects(painter, center, 16.0, color, &[(x, 2, 2, 12)]);
}

/// Snap the drawn size to physical pixels while keeping the requested center.
fn app_icon_rect(painter: &Painter, center: Pos2, side: f32) -> Rect {
    let ppp = painter.ctx().pixels_per_point();
    let snapped = (side * ppp).round().max(1.0) / ppp;
    Rect::from_center_size(center, vec2(snapped, snapped))
}

pub fn paint_app_icon(painter: &Painter, center: Pos2, side: f32) {
    let ctx = painter.ctx();
    let key = egui::Id::new("vide_app_icon");
    let cached = ctx.data(|data| data.get_temp::<egui::TextureHandle>(key));
    let texture = cached.unwrap_or_else(|| {
        let icon = image::load_from_memory_with_format(
            include_bytes!("../../../resources/logo.png"),
            image::ImageFormat::Png,
        )
        .expect("bundled VIDE icon")
        .into_rgba8();
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [icon.width() as usize, icon.height() as usize],
            &icon,
        );
        // Mipmaps keep the rim smooth when the 1024px artwork is drawn much smaller.
        let options = egui::TextureOptions {
            magnification: egui::TextureFilter::Linear,
            minification: egui::TextureFilter::Linear,
            wrap_mode: egui::TextureWrapMode::ClampToEdge,
            mipmap_mode: Some(egui::TextureFilter::Linear),
        };
        let texture = ctx.load_texture("vide_app_icon", image, options);
        ctx.data_mut(|data| data.insert_temp(key, texture.clone()));
        texture
    });
    painter.image(
        texture.id(),
        app_icon_rect(painter, center, side),
        Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
        Color32::WHITE,
    );
}

pub fn paint_capture(p: &Painter, c: Pos2, color: Color32, checked: bool) {
    let camera = &[
        (1, 4, 14, 1),
        (1, 5, 1, 8),
        (14, 5, 1, 8),
        (1, 13, 14, 1),
        (5, 2, 6, 2),
        (6, 7, 4, 1),
        (5, 8, 1, 3),
        (10, 8, 1, 3),
        (6, 11, 4, 1),
    ];
    let tick = &[
        (1, 7, 2, 2),
        (3, 9, 2, 2),
        (5, 11, 2, 2),
        (7, 9, 2, 2),
        (9, 7, 2, 2),
        (11, 5, 2, 2),
        (13, 3, 2, 2),
    ];
    paint_pixel_rects(p, c, 16., color, if checked { tick } else { camera });
}

pub fn paint_pip(p: &Painter, c: Pos2, color: Color32) {
    paint_pixel_rects(
        p,
        c,
        16.,
        color,
        &[
            (0, 2, 16, 1),
            (0, 13, 16, 1),
            (0, 3, 1, 10),
            (15, 3, 1, 10),
            (7, 7, 6, 4),
        ],
    );
}

pub fn paint_more(p: &Painter, c: Pos2, color: Color32) {
    paint_pixel_rects(
        p,
        c,
        16.,
        color,
        &[(2, 7, 2, 2), (7, 7, 2, 2), (12, 7, 2, 2)],
    );
}

/// Crisp 16x16 architectural pushpin icon for Always On Top.
pub fn paint_pin(p: &Painter, c: Pos2, size: f32, pinned: bool, color: Color32) {
    const UNPINNED: &[(u8, u8, u8, u8)] = &[
        (5, 2, 6, 1),
        (6, 3, 1, 4),
        (9, 3, 1, 4),
        (4, 7, 8, 2),
        (7, 9, 2, 5),
    ];
    const PINNED: &[(u8, u8, u8, u8)] = &[(5, 2, 6, 5), (4, 7, 8, 2), (7, 9, 2, 5)];
    paint_pixel_rects(p, c, size, color, if pinned { PINNED } else { UNPINNED });
}

/// Crisp downward chevron for dropdown triggers (`1 / 12 ▾`, chapters, camera split).
pub fn paint_chevron_down(p: &Painter, c: Pos2, size: f32, stroke_w: f32, color: Color32) {
    let dx = size * 0.44;
    let dy = size * 0.25;
    let stroke = Stroke::new(stroke_w, color);
    let left = pos2(c.x - dx, c.y - dy);
    let mid = pos2(c.x, c.y + dy);
    let right = pos2(c.x + dx, c.y - dy);
    p.add(Shape::line(vec![left, mid, right], stroke));
}

/// Crisp antialiased vector undo/redo return arrow for Trim mode (uniform 1.5px stroke).
pub fn paint_undo_redo(p: &Painter, c: Pos2, size: f32, redo: bool, color: Color32) {
    let dir = if redo { 1.0 } else { -1.0 };
    let s = size / 14.0;
    let stroke = Stroke::new(1.5 * s, color);
    let top_y = c.y - 2.0 * s;
    let bot_y = c.y + 4.4 * s;
    let r = (bot_y - top_y) * 0.5;
    let tip_x = c.x + dir * 4.8 * s;
    let arc_cx = c.x - dir * 1.4 * s;
    let arc_cy = (top_y + bot_y) * 0.5;

    let mut path = Vec::with_capacity(14);
    path.push(pos2(tip_x, top_y));
    for i in 0..=10 {
        let angle = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * (i as f32 / 10.0);
        path.push(pos2(
            arc_cx - dir * angle.cos() * r,
            arc_cy + angle.sin() * r,
        ));
    }
    path.push(pos2(c.x + dir * 2.2 * s, bot_y));
    p.add(Shape::line(path, stroke));

    let head = 2.8 * s;
    p.add(Shape::line(
        vec![
            pos2(tip_x - dir * head, top_y - head),
            pos2(tip_x, top_y),
            pos2(tip_x - dir * head, top_y + head),
        ],
        stroke,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_icon_thin_edges_never_collapse_across_origins_and_dpi() {
        let subtitle_left_edge = (0, 4, 1, 8);
        let subtitle_right_edge = (15, 4, 1, 8);
        let subtitle_top_edge = (0, 3, 16, 1);

        for ppp in [1.0_f32, 1.25, 1.5, 2.0] {
            for size in [15.0_f32, 16.0] {
                let scale = size / 16.0;
                for sub_px in 0..20 {
                    let frac = sub_px as f32 * 0.05;
                    let origin = pos2(100.0 + frac, 200.0 + frac);
                    for cell in [subtitle_left_edge, subtitle_right_edge, subtitle_top_edge] {
                        let r = snapped_pixel_rect(origin, scale, ppp, cell);
                        assert!(
                            r.width() * ppp >= 0.99 && r.height() * ppp >= 0.99,
                            "collapsed rect {r:?} at ppp={ppp} size={size} origin={origin:?} cell={cell:?}"
                        );
                    }
                }
            }
        }
    }
}
