use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, pos2, vec2};

/// Crisp geometric vector icons tuned to ArtCraft's razor-sharp 0px architectural design language.
#[inline]
fn snap(v: f32) -> f32 {
    v.round()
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
    let point = |x: u8, y: u8| {
        pos2(
            ((origin.x + x as f32 * scale) * ppp).round() / ppp,
            ((origin.y + y as f32 * scale) * ppp).round() / ppp,
        )
    };
    let mut mesh = egui::Mesh::default();
    for &(x, y, w, h) in rects {
        mesh.add_colored_rect(Rect::from_min_max(point(x, y), point(x + w, y + h)), color);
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
