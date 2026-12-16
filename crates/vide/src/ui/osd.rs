use super::*;
use crate::state::DragHoverKind;

/// Full-window ArtCraft drag-and-drop overlay shown while hovering media or subtitle files.
pub(super) fn draw_drag_hover(ctx: &egui::Context, state: &AppState, screen: Rect) {
    let Some(kind) = state.rendered_drag_hover else {
        return;
    };
    let a = state.drag_hover_alpha.clamp(0.0, 1.0);
    if a < 0.01 {
        return;
    }
    let painter = ctx.layer_painter(LayerId::new(Order::Debug, Id::new("vide_drag_hover")));
    painter.rect_filled(
        screen,
        0.0,
        Color32::from_rgba_unmultiplied(6, 6, 7, (172.0 * a).round() as u8),
    );
    let frame = screen.shrink(16.0);
    if frame.is_positive() {
        painter.rect_stroke(
            frame,
            0.0,
            Stroke::new(1.0_f32, with_alpha(ACCENT, a * 0.9)),
            StrokeKind::Inside,
        );
    }
    let (eyebrow, title) = match kind {
        DragHoverKind::Subtitle => ("SUBTITLES", "DROP TO ATTACH SUBTITLES"),
        DragHoverKind::Media => ("OPEN MEDIA", "DROP TO OPEN IN VIDE"),
    };
    let card_w = 276.0_f32.min(screen.width() - 48.0);
    let card_h = 68.0;
    let slide = (1.0 - a) * 6.0;
    let card = Rect::from_center_size(screen.center() + vec2(0.0, slide), vec2(card_w, card_h));
    painter.rect_filled(card, 0.0, with_alpha(BG_RAISED, a));
    painter.rect_stroke(
        card,
        0.0,
        Stroke::new(1.0_f32, with_alpha(ACCENT, a)),
        StrokeKind::Inside,
    );
    painter.text(
        pos2(card.center().x, card.center().y - 11.0),
        Align2::CENTER_CENTER,
        eyebrow,
        mono(T_MICRO),
        with_alpha(INK_FAINT, a),
    );
    painter.text(
        pos2(card.center().x, card.center().y + 8.0),
        Align2::CENTER_CENTER,
        title,
        mono(T_CONTROL),
        with_alpha(INK_STRONG, a),
    );
}
