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
    let card_w = (screen.width() - 48.0).clamp(180.0, 276.0);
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
    let eyebrow_g =
        painter.layout_no_wrap(eyebrow.to_owned(), mono(T_MICRO), with_alpha(INK_FAINT, a));
    let title_g =
        painter.layout_no_wrap(title.to_owned(), mono(T_CONTROL), with_alpha(INK_STRONG, a));
    let gap = 6.0;
    let stack_h = eyebrow_g.size().y + gap + title_g.size().y;
    let top_y = card.center().y - stack_h * 0.5;
    let inner_clip = card.shrink2(vec2(12.0, 4.0));
    let clipped = painter.with_clip_rect(inner_clip);
    clipped.galley(
        pos2(card.center().x - eyebrow_g.size().x * 0.5, top_y),
        eyebrow_g.clone(),
        with_alpha(INK_FAINT, a),
    );
    clipped.galley(
        pos2(
            card.center().x - title_g.size().x * 0.5,
            top_y + eyebrow_g.size().y + gap,
        ),
        title_g,
        with_alpha(INK_STRONG, a),
    );
}
