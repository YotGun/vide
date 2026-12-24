use super::*;
use std::time::{Duration, Instant};

/// Centered ArtCraft Media Info & Diagnostics modal using the unified JetBrains Mono scale.
pub(super) fn draw(
    ctx: &egui::Context,
    state: &mut AppState,
    screen: Rect,
    pointer: Option<Pos2>,
) -> bool {
    let alpha = state.popover_alpha.clamp(0., 1.);
    let interactive = state.active_popover == ActivePopover::Info && !state.save_sheet_open;
    let reset = interactive && state.player.reset_menu_scroll == Some(ActivePopover::Info);
    if reset {
        state.player.reset_menu_scroll = None;
    }

    // Darkened modal backdrop matching Settings and Export Clip.
    egui::Area::new(Id::new("diagnostics_backdrop"))
        .fade_in(false)
        .fixed_pos(screen.min)
        .movable(false)
        .interactable(interactive)
        .order(Order::Foreground)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
            ui.painter().rect_filled(
                rect,
                0.0,
                Color32::from_rgba_unmultiplied(6, 6, 7, (175.0 * alpha).round() as u8),
            );
            if interactive && (resp.clicked() || resp.drag_stopped()) {
                state.active_popover = ActivePopover::None;
            }
        });

    let width = 640.0_f32.min(screen.width() - 32.0).max(280.0);
    let height = 492.0_f32.min(screen.height() - 40.0).max(180.0);
    let slide = (1.0 - alpha) * 8.0;
    let rect = centered_panel(screen.center() - vec2(0.0, 4.0), vec2(width, height))
        .translate(vec2(0.0, slide));

    let modal = egui::Area::new(Id::new("osc_popover"))
        .fade_in(false)
        .fixed_pos(rect.min)
        .constrain(false)
        .interactable(interactive)
        .order(Order::Foreground)
        .show(ctx, |ui| {
            ui.multiply_opacity(alpha);
            if !interactive {
                deactivate(ui);
            }
            ui.set_min_size(rect.size());
            ui.set_max_size(rect.size());
            ui.spacing_mut().item_spacing = vec2(0., 0.);
            let panel = Rect::from_min_size(ui.min_rect().min, rect.size());
            let head_h = 58.0;
            let head = Rect::from_min_size(panel.min, vec2(width, head_h));
            let p = ui.painter().clone();
            p.rect_filled(panel, 0., BG_RAISED);

            let pad = 18.0;
            let left = head.left() + pad;
            let close = Rect::from_center_size(
                pos2(head.right() - pad - 31., head.center().y),
                vec2(62., 26.),
            );
            let copy = close.translate(vec2(-70., 0.));
            let head_text_max_w = (copy.left() - 12.0 - left).max(60.0);
            let eyebrow_g =
                p.layout_no_wrap("VIDE  /  INSPECT".to_owned(), mono(T_TEXT), INK_FAINT);
            let mut title_job = egui::text::LayoutJob::simple_singleline(
                "MEDIA INFO & DIAGNOSTICS".to_owned(),
                mono(T_TITLE),
                INK_STRONG,
            );
            title_job.wrap.max_width = head_text_max_w;
            title_job.wrap.max_rows = 1;
            title_job.wrap.break_anywhere = true;
            let title_g = p.layout_job(title_job);
            let title_right = left + title_g.size().x;
            let stack_gap = 4.0;
            let stack_h = eyebrow_g.size().y + stack_gap + title_g.size().y;
            let stack_top = head.center().y - stack_h * 0.5;
            p.galley(pos2(left, stack_top), eyebrow_g.clone(), INK_FAINT);
            p.galley(
                pos2(left, stack_top + eyebrow_g.size().y + stack_gap),
                title_g,
                INK_STRONG,
            );

            let copied = state
                .player
                .diagnostics_copied_at
                .is_some_and(|at| at.elapsed() < Duration::from_millis(1200));
            if copied && let Some(at) = state.player.diagnostics_copied_at {
                ctx.request_repaint_after(Duration::from_millis(1200).saturating_sub(at.elapsed()));
            }
            if artcraft_secondary_btn_at(ui, close, "diagnostics_close", "CLOSE", true).clicked() {
                state.active_popover = ActivePopover::None;
            }
            if artcraft_secondary_btn_at(
                ui,
                copy,
                "diagnostics_copy",
                if copied { "COPIED" } else { "COPY" },
                true,
            )
            .clicked()
            {
                state.req_copy_diagnostics = Some(state.build_diagnostics_text());
                state.player.diagnostics_copied_at = Some(Instant::now());
            }
            let head_line_y = head.bottom().round() + 0.5;
            p.line_segment(
                [
                    pos2(panel.min.x + 1.0, head_line_y),
                    pos2(panel.max.x - 1.0, head_line_y),
                ],
                Stroke::new(1.0_f32, LINE_SOLID),
            );

            let body = Rect::from_min_max(
                pos2(left, head.bottom().round() + 1.0),
                pos2(panel.max.x - 6.0, panel.max.y - 1.0),
            );
            let mut ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(body)
                    .layout(Layout::top_down(Align::Min)),
            );
            ui.set_clip_rect(body);
            let salt = "diagnostic_tracks";
            let id = ui.make_persistent_id(Id::new(salt));
            let mut area = menu_scroll(&ui, salt, reset)
                .auto_shrink([false, false])
                .max_height(body.height());
            if interactive && !reset {
                let old = egui::scroll_area::State::load(ctx, id)
                    .unwrap_or_default()
                    .offset
                    .y;
                let last = ctx
                    .data(|d| d.get_temp::<f32>(id.with("limit")))
                    .unwrap_or(0.);
                let offset = ctx.input(|i| {
                    use egui::Key;
                    let count = |key| i.num_presses(key) as f32;
                    if i.key_pressed(Key::Home) {
                        return 0.;
                    }
                    if i.key_pressed(Key::End) {
                        return last;
                    }
                    let rows = count(Key::ArrowDown) - count(Key::ArrowUp);
                    let pages = count(Key::PageDown) - count(Key::PageUp);
                    let wheel = if pointer.is_some_and(|pt| body.contains(pt)) {
                        0.
                    } else {
                        i.smooth_scroll_delta.y
                    };
                    (old + rows * 20.0 + pages * (body.height() - 24.0) - wheel).clamp(0., last)
                });
                if offset != old {
                    area = area.vertical_scroll_offset(offset);
                }
            }
            let output = area.show(&mut ui, |ui| {
                let w = (panel.width() - pad * 2.0).max(120.0);
                ui.set_width(w);
                let col = (w * 0.34).clamp(112.0, 168.0).round();
                for (i, section) in state.diagnostics().into_iter().enumerate() {
                    ui.add_space(if i == 0 { 14.0 } else { 16.0 });
                    draw_section_header(ui, i + 1, &section.title.to_uppercase(), None, w);
                    ui.add_space(10.0);
                    for (label, value) in section.rows {
                        let text = ui.painter().layout(
                            value.to_uppercase(),
                            mono(T_TEXT),
                            INK_STRONG,
                            (w - col).max(40.),
                        );
                        let lbl = ui.painter().layout(
                            label.to_uppercase(),
                            mono(T_TEXT),
                            INK_MUTED,
                            (col - 10.).max(40.),
                        );
                        let row_h = lbl.size().y.max(text.size().y) + 6.0;
                        let (r, _) = ui.allocate_exact_size(vec2(w, row_h), Sense::hover());
                        if ui.is_rect_visible(r) {
                            let val_line_h =
                                text.rows.first().map_or(text.size().y, |row| row.height());
                            let lbl_line_h =
                                lbl.rows.first().map_or(lbl.size().y, |row| row.height());
                            let lbl_y = r.min.y + 3.0 + (val_line_h - lbl_line_h) * 0.5;
                            ui.painter().galley(pos2(r.min.x, lbl_y), lbl, INK_MUTED);
                            ui.painter().galley(
                                pos2(r.min.x + col, r.min.y + 3.0),
                                text,
                                INK_STRONG,
                            );
                        }
                    }
                }
                ui.add_space(14.0);
            });
            let limit = (output.content_size.y - output.inner_rect.height()).max(0.);
            ctx.data_mut(|d| d.insert_temp(id.with("limit"), limit));
            let scroll_hint = "↑ ↓  SCROLL";
            let scroll_hint_w = p
                .layout_no_wrap(scroll_hint.to_owned(), mono(T_TEXT), INK_FAINT)
                .size()
                .x;
            if limit > 0. && copy.left() - 12.0 - scroll_hint_w > title_right + 14.0 {
                p.text(
                    pos2(copy.left() - 12.0, head.center().y),
                    Align2::RIGHT_CENTER,
                    scroll_hint,
                    mono(T_TEXT),
                    INK_FAINT,
                );
            }
            p.rect_stroke(
                panel,
                0.,
                Stroke::new(1.0_f32, LINE_STRONG),
                StrokeKind::Inside,
            );
        });
    ctx.move_to_top(modal.response.layer_id);
    pointer.is_some_and(|p| rect.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key, RawInput};

    #[test]
    fn keys_scroll_the_report_and_keep_the_file_open() {
        let ctx = egui::Context::default();
        let mut state = AppState::for_ui_test();
        state.snapshot.path = Some("clip.mp4".into());
        state.menu(ActivePopover::Info);
        state.rendered_popover = ActivePopover::Info;
        state.popover_alpha = 1.;
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(480., 270.));
        let mut scroll = |key: Option<Key>| {
            let events = key
                .into_iter()
                .map(|key| Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                })
                .collect();
            let _ = ctx.run(
                RawInput {
                    events,
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    draw(ctx, &mut state, screen, None);
                },
            );
            let id = ctx
                .data(|d| d.get_temp::<Id>(Id::new("last_menu_scroll")))
                .unwrap();
            egui::scroll_area::State::load(&ctx, id).unwrap().offset.y
        };
        assert_eq!(scroll(None), 0.);
        let down = scroll(Some(Key::ArrowDown));
        assert!(down > 0.);
        let end = scroll(Some(Key::End));
        assert!(end > down);
        assert!(scroll(Some(Key::PageUp)) < end);
        assert_eq!(scroll(Some(Key::Home)), 0.);
        assert_eq!(state.active_popover, ActivePopover::Info);
    }
}
