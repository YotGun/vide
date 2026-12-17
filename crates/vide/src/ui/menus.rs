use super::forms::{caption, field};
use super::*;
use crate::state::SettingsCategory;
use std::time::{Duration, Instant};

pub(super) fn row(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    label: &str,
    detail: &str,
    selected: bool,
    w: f32,
) -> bool {
    let (slot, resp) = ui.allocate_exact_size(vec2(w, 32.), Sense::click());
    let rect = slot.shrink2(vec2(0., 2.));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.gained_focus() {
        resp.scroll_to_me(None);
    }
    let ht = ease_hover(ui.ctx().animate_bool_with_time(
        Id::new(("tool", id)),
        resp.hovered() || resp.has_focus(),
        HOVER_ANIM_SECS,
    ));
    let p = ui.painter();
    let fill = if resp.is_pointer_button_down_on() {
        LINE_SOLID
    } else if selected {
        BG_HOVER
    } else {
        lerp_color(BG_SUNKEN, BG_HOVER, ht)
    };
    p.rect_filled(rect, 0., fill);
    let border = if resp.has_focus() || selected {
        ACCENT
    } else {
        lerp_color(LINE_SOLID, LINE_STRONG, ht)
    };
    p.rect_stroke(rect, 0., Stroke::new(1.0_f32, border), StrokeKind::Inside);
    let detail_rect = if detail.is_empty() {
        Rect::from_min_size(rect.right_center() - vec2(10., 0.), vec2(0., 0.))
    } else {
        p.text(
            rect.right_center() - vec2(10., 0.),
            Align2::RIGHT_CENTER,
            detail,
            mono(T_LABEL),
            if selected {
                ACCENT
            } else {
                lerp_color(INK_MUTED, INK_STRONG, ht)
            },
        )
    };
    let upper = label.to_uppercase();
    let text_x = rect.min.x + 10.0;
    let max_label_w = (detail_rect.left() - 8.0 - text_x).max(1.0);
    let label_col = lerp_color(INK_PRIMARY, INK_STRONG, ht);
    let mut job =
        egui::text::LayoutJob::simple_singleline(upper.clone(), mono(T_CONTROL), label_col);
    job.wrap.max_width = max_label_w;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = p.layout_job(job);
    let elided = galley.elided;
    p.galley(
        pos2(text_x, rect.center().y - galley.size().y * 0.5),
        galley,
        label_col,
    );
    let clicked = resp.clicked();
    if elided {
        resp.artcraft_tip(&upper);
    }
    clicked
}

pub(super) fn delay(ui: &mut egui::Ui, s: &mut AppState, w: f32, audio: bool) {
    let raw = if audio {
        s.snapshot.audio_delay
    } else {
        s.snapshot.subtitle_delay
    };
    let current = if raw.abs() < 0.05 { 0.0 } else { raw };
    let (r, _) = ui.allocate_exact_size(vec2(w, 26.), Sense::hover());
    let what = if audio { "AUDIO" } else { "SUB" };
    ui.painter().text(
        r.left_center(),
        Align2::LEFT_CENTER,
        format!("{what} DELAY  {current:+.1}S"),
        mono(T_LABEL),
        INK_PRIMARY,
    );
    for (i, (label, step)) in [("-0.1", -0.1), ("0", 0.), ("+0.1", 0.1)]
        .into_iter()
        .enumerate()
    {
        let rect = Rect::from_min_size(
            r.right_top() - vec2((3 - i) as f32 * 46. - S_XS, 0.),
            vec2(42., 26.),
        );
        if artcraft_secondary_btn_at(ui, rect, &format!("{what}-{i}"), label, true).clicked() {
            let value = if i == 1 { 0. } else { current + step };
            s.send_cmd(if audio {
                PlaybackCommand::SetAudioDelay(value)
            } else {
                PlaybackCommand::SetSubtitleDelay(value)
            });
        }
    }
}

pub(super) fn menu(ui: &mut egui::Ui, s: &mut AppState, w: f32, kind: ActivePopover) {
    use ActivePopover::*;
    match kind {
        Folder => {
            let total = s.folder.entries().len();
            let filter = (s.folder.generation(), s.player.search.to_lowercase());
            let refresh = s.player.folder_filter.as_ref() != Some(&filter);
            if refresh {
                s.player.folder_matches = s
                    .folder
                    .entries()
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| {
                        filter.1.is_empty()
                            || p.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_lowercase()
                                .contains(&filter.1)
                    })
                    .map(|(i, _)| i)
                    .collect();
                s.player.folder_filter = Some(filter);
                s.player.folder_cursor = 0;
            }

            let matched = s.player.folder_matches.len();
            let count_txt = if s.player.search.is_empty() {
                format!("{total} FILES")
            } else {
                format!("{matched} / {total}")
            };
            draw_section_header(ui, 1, "FOLDER", Some(&count_txt), w);
            ui.add_space(10.0);

            let search = field(ui, "search_folder", &mut s.player.search, "SEARCH FILES", w);
            if s.player.focus_input && s.active_popover == Folder {
                search.request_focus();
                s.player.focus_input = false
            }
            ui.add_space(S_SM);
            use navigation::FolderOrder::*;
            let mut order = match s.folder.order {
                Name => 0,
                Date => 1,
                Size => 2,
                Shuffle(_) => 3,
            };
            if artcraft_segmented_strip(
                ui,
                "folder_sort",
                &[(0, "NAME"), (1, "DATE"), (2, "SIZE"), (3, "SHUFFLE")],
                &mut order,
                true,
                true,
            ) {
                let (lo, hi) = s.player.folder_visible_range;
                let lo = lo.min(s.player.folder_matches.len());
                let hi = hi.max(lo).min(s.player.folder_matches.len()).min(lo + 12);
                let visible_snapshot: Vec<(String, bool)> = s.player.folder_matches[lo..hi]
                    .iter()
                    .filter_map(|&idx| {
                        let entry = s.folder.entries().get(idx)?;
                        let name = entry
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_uppercase();
                        let is_current = s.folder.current_index() == Some(idx);
                        Some((name, is_current))
                    })
                    .collect();
                s.sort_folder(
                    match order {
                        0 => Name,
                        1 => Date,
                        2 => Size,
                        _ => Shuffle(
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_nanos() as u64,
                        ),
                    },
                    visible_snapshot,
                );
            }
            ui.add_space(S_SM);

            let list_len = s.player.folder_matches.len();
            if list_len > 0 {
                let (up, down) = ui.input(|i| {
                    (
                        i.key_pressed(egui::Key::ArrowUp),
                        i.key_pressed(egui::Key::ArrowDown),
                    )
                });
                if down {
                    s.player.folder_cursor = (s.player.folder_cursor + 1).min(list_len - 1);
                } else if up {
                    s.player.folder_cursor = s.player.folder_cursor.saturating_sub(1);
                }
                s.player.folder_cursor = s.player.folder_cursor.min(list_len - 1);
            } else {
                s.player.folder_cursor = 0;
            }

            let list = &s.player.folder_matches;
            let cursor = s.player.folder_cursor;
            let mut pick = std::option::Option::None;
            let footer_reserve = 36.0;
            // Reserve the same viewport for every query, including zero results and async sorts.
            let full_height = s.folder.entries().len().clamp(1, 8) as f32 * (26. + S_XS) - S_XS;
            let height = full_height.min((ui.available_height() - footer_reserve - 1.).max(56.));
            let (rect, _) = ui.allocate_exact_size(vec2(w, height), Sense::hover());
            let show_sorting = s.folder.sorting && s.folder_sort_fade_t <= 0.001;
            let sort_alpha = if s.folder_sort_fading_out {
                ease_out_quad(s.folder_sort_fade_t)
            } else {
                ease_out_cubic(s.folder_sort_fade_t)
            };
            if show_sorting {
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "SORTING…",
                    mono(T_CONTROL),
                    INK_MUTED,
                );
            } else if s.folder_sort_fading_out && !s.player.folder_sort_snapshot.is_empty() {
                if sort_alpha > 0.01 {
                    let slide = (1.0 - sort_alpha) * 4.0;
                    let snap_rect = rect.translate(vec2(0.0, slide));
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(snap_rect));
                    child.set_clip_rect(child.clip_rect().intersect(rect));
                    child.multiply_opacity(sort_alpha);
                    child.disable();
                    child.spacing_mut().item_spacing.y = S_XS;
                    for (idx, (name, is_current)) in
                        s.player.folder_sort_snapshot.iter().enumerate()
                    {
                        let _ = artcraft_select_row(
                            &mut child,
                            ("playlist_snap", idx),
                            name,
                            *is_current,
                            w,
                        );
                    }
                }
            } else if list.is_empty() {
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "NO MATCHES",
                    mono(T_CONTROL),
                    INK_MUTED,
                );
            } else {
                // Extend the scroll area into the popover's right gutter so the scrollbar
                // sits cleanly outside row borders without resizing rows or the menu.
                let slide = (1.0 - sort_alpha) * 4.0;
                let scroll_rect = Rect::from_min_size(rect.min, vec2(w + SCROLL_GUTTER, height));
                let animated_rect = scroll_rect.translate(vec2(0.0, slide));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(animated_rect));
                child.set_clip_rect(child.clip_rect().intersect(scroll_rect));
                child.multiply_opacity(sort_alpha);
                if s.folder_sort_fading_out {
                    child.disable();
                }
                child.spacing_mut().item_spacing.y = S_XS;
                let reset_scroll = refresh
                    || search.gained_focus()
                    || std::mem::take(&mut s.folder_sort_reset_scroll);
                let scroll = menu_scroll(&child, "playlist", reset_scroll)
                    .auto_shrink([false, false])
                    .max_height(height);
                let mut vis_range = (0usize, 0usize);
                let _shown = scroll.show_rows(&mut child, 26., list.len(), |ui, rows| {
                    vis_range = (rows.start, rows.end);
                    for n in rows {
                        let i = list[n];
                        let name = s.folder.entries()[i]
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_uppercase();
                        let is_current = s.folder.current_index() == Some(i);
                        let resp = artcraft_select_row(ui, ("playlist", i), &name, is_current, w);
                        if n == cursor && (!s.player.search.is_empty() || search.has_focus()) {
                            ui.painter().rect_stroke(
                                resp.rect,
                                0.0,
                                Stroke::new(1.0_f32, ACCENT),
                                StrokeKind::Inside,
                            );
                        }
                        if resp.artcraft_tip(&name).clicked() {
                            pick = Some(i)
                        }
                    }
                });
                s.player.folder_visible_range = vis_range;
                #[cfg(test)]
                child
                    .ctx()
                    .data_mut(|d| d.insert_temp(Id::new("folder_scroll_y"), _shown.state.offset.y));
                if search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    pick = list.get(cursor).or_else(|| list.first()).copied();
                }
            }

            // Compact file-action footer matching H_BAR_BTN (28px) and footer_reserve (8 + 28 = 36px)
            ui.add_space(S_SM);
            let (foot, _) = ui.allocate_exact_size(vec2(w, H_BAR_BTN), Sense::hover());
            let half = (w - S_SM) * 0.5;
            if artcraft_secondary_btn_at(
                ui,
                Rect::from_min_size(foot.min, vec2(half, H_BAR_BTN)),
                "folder_open_file",
                "OPEN FILE",
                true,
            )
            .clicked()
            {
                s.active_popover = None;
                s.open_file_dialog();
            }
            if artcraft_secondary_btn_at(
                ui,
                Rect::from_min_size(
                    pos2(foot.min.x + half + S_SM, foot.min.y),
                    vec2(half, H_BAR_BTN),
                ),
                "folder_reveal",
                "REVEAL FOLDER",
                s.snapshot.path.is_some(),
            )
            .clicked()
                && let Some(path) = &s.snapshot.path
            {
                show_in_folder(path);
                s.active_popover = None;
            }

            if let Some(i) = pick {
                let path = s.folder.entries()[i].clone();
                s.folder.select(&path);
                s.active_popover = None;
                if s.snapshot.path.as_ref() != Some(&path) {
                    s.open_single_file(path, false, false)
                }
            }
        }
        Position => {
            draw_section_header(ui, 1, "GO TO POSITION", std::option::Option::None, w);
            ui.add_space(10.0);
            let resp = field(
                ui,
                "goto",
                &mut s.player.position,
                "01:23.500   /   #120   /   50%",
                w,
            );
            if s.player.focus_input && s.active_popover == Position {
                resp.request_focus();
                s.player.focus_input = false
            }
            ui.add_space(S_SM);
            let target = s.resolve_position();
            let txt = if let Some(t) = target {
                format_micros_hms_ms((t * 1e6).round() as i64)
            } else if s.current_index.is_some() {
                "TIME, #FRAME (FROM 1) OR PERCENT".into()
            } else {
                "TIME OR PERCENT".into()
            };
            caption(
                ui,
                &txt,
                if target.is_none() && !s.player.position.is_empty() {
                    DANGER_RED
                } else {
                    INK_MUTED
                },
            );
            ui.add_space(10.0);
            let jump = artcraft_primary_btn(ui, "GO TO", target.is_some(), vec2(w, H_BAR_BTN))
                .clicked()
                || resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if jump && let Some(t) = target {
                s.click_seek_timeline(t);
                s.active_popover = None
            }
        }
        Chapters => {
            let count_txt = format!("{} TOTAL", s.snapshot.chapters.len());
            draw_section_header(ui, 1, "CHAPTERS", Some(&count_txt), w);
            ui.add_space(10.0);
            let (nav, _) = ui.allocate_exact_size(vec2(w, H_BAR_BTN), Sense::hover());
            let half = (w - S_SM) * 0.5;
            if artcraft_secondary_btn_at(
                ui,
                Rect::from_min_size(nav.min, vec2(half, H_BAR_BTN)),
                "prev_ch_btn",
                "← PREVIOUS",
                true,
            )
            .clicked()
            {
                s.chapter(false);
            }
            if artcraft_secondary_btn_at(
                ui,
                Rect::from_min_size(
                    pos2(nav.min.x + half + S_SM, nav.min.y),
                    vec2(half, H_BAR_BTN),
                ),
                "next_ch_btn",
                "NEXT →",
                true,
            )
            .clicked()
            {
                s.chapter(true);
            }
            // Compensate for menus::row's 2px top inset so visual gap equals exact S_SM (8px).
            ui.add_space(6.0);
            let current = s
                .snapshot
                .chapters
                .partition_point(|c| c.start_secs <= s.display_position_secs() + 0.001);
            let mut pick = std::option::Option::None;
            for (i, c) in s.snapshot.chapters.iter().enumerate() {
                if row(
                    ui,
                    ("ch", i),
                    &c.title,
                    &format_secs_compact(c.start_secs),
                    current == i + 1,
                    w,
                ) {
                    pick = Some(c.start_secs)
                }
            }
            if let Some(t) = pick {
                s.click_seek_timeline(t);
                s.active_popover = None
            }
        }
        Frame => {
            draw_section_header(ui, 1, "CAPTURE FRAME", std::option::Option::None, w);
            ui.add_space(10.0);
            if button(ui, "COPY TO CLIPBOARD", w) {
                s.capture(FrameDestination::Clipboard);
            }
            ui.add_space(S_XS);
            if button(ui, "SAVE PNG BESIDE VIDEO", w) {
                s.capture(FrameDestination::Beside);
            }
            ui.add_space(S_XS);
            if button(ui, "SAVE PNG TO FOLDER", w) {
                s.capture(FrameDestination::Folder);
            }
        }
        Cuts => cuts(ui, s, w),
        Ranges => ranges(ui, s, w),
        Queue => queue(ui, s, w),
        _ => {}
    }
}

pub(super) fn button(ui: &mut egui::Ui, label: &str, w: f32) -> bool {
    artcraft_secondary_btn(ui, label, true, vec2(w, H_BAR_BTN)).clicked()
}

/// Consistent left-side `← BACK` button + right-aligned / adjacent title (matches arrow direction!).
pub(super) fn page_header(
    ui: &mut egui::Ui,
    s: &mut AppState,
    label: &str,
    w: f32,
    back: ActivePopover,
) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 24.), Sense::hover());
    if artcraft_secondary_btn_at(
        ui,
        Rect::from_min_size(r.min, vec2(64., 24.)),
        "menu_back",
        "← BACK",
        true,
    )
    .clicked()
    {
        s.menu(back);
    }
    let clip = Rect::from_min_max(pos2(r.min.x + 74., r.top()), r.max);
    ui.painter().with_clip_rect(clip).text(
        pos2(r.max.x, r.center().y),
        Align2::RIGHT_CENTER,
        label,
        mono(T_LABEL),
        INK_FAINT,
    );
    ui.add_space(S_MD);
}

fn cuts(ui: &mut egui::Ui, s: &mut AppState, w: f32) {
    draw_section_header(ui, 1, "EXPORT", None, w);
    ui.add_space(10.0);
    if button(ui, "QUICK EXPORT SETTINGS", w) {
        s.open_quick()
    }
    ui.add_space(S_XS);
    if button(ui, "EXPORT QUEUE", w) {
        s.menu(ActivePopover::Queue)
    }
    ui.add_space(14.0);
    draw_section_header(ui, 2, "SELECTION", None, w);
    ui.add_space(10.0);
    if button(ui, "SAVED RANGES", w) {
        s.menu(ActivePopover::Ranges)
    }
    ui.add_space(S_XS);
    let (ur, _) = ui.allocate_exact_size(vec2(w, H_BAR_BTN), Sense::hover());
    let half = (w - S_XS) * 0.5;
    if artcraft_secondary_icon_btn_at(
        ui,
        Rect::from_min_size(ur.min, vec2(half, H_BAR_BTN)),
        "cuts_undo",
        s.can_undo_trim(),
        |p, r, fg| {
            let g = p.layout_no_wrap("UNDO".to_owned(), mono(T_CONTROL), fg);
            let total = 12.0 + 6.0 + g.size().x;
            let x0 = r.center().x - total * 0.5;
            icons::paint_undo_redo(p, pos2(x0 + 6.0, r.center().y), 12.0, false, fg);
            p.galley(pos2(x0 + 18.0, r.center().y - g.size().y * 0.5), g, fg);
        },
    )
    .clicked()
    {
        s.undo_trim(false);
    }
    if artcraft_secondary_icon_btn_at(
        ui,
        Rect::from_min_size(
            pos2(ur.min.x + half + S_XS, ur.min.y),
            vec2(half, H_BAR_BTN),
        ),
        "cuts_redo",
        s.can_redo_trim(),
        |p, r, fg| {
            let g = p.layout_no_wrap("REDO".to_owned(), mono(T_CONTROL), fg);
            let total = 12.0 + 6.0 + g.size().x;
            let x0 = r.center().x - total * 0.5;
            icons::paint_undo_redo(p, pos2(x0 + 6.0, r.center().y), 12.0, true, fg);
            p.galley(pos2(x0 + 18.0, r.center().y - g.size().y * 0.5), g, fg);
        },
    )
    .clicked()
    {
        s.undo_trim(true);
    }
    ui.add_space(S_XS);
    if button(ui, "FIT SELECTION", w) {
        s.fit_cut();
        s.active_popover = ActivePopover::None;
    }
    if s.cuts.viewport.is_some() {
        ui.add_space(S_XS);
        if button(ui, "FULL TIMELINE", w) {
            s.cuts.viewport = None;
            s.active_popover = ActivePopover::None;
        }
    }
    ui.add_space(10.0);
    draw_hairline(ui, w);
    ui.add_space(10.0);
    if button(ui, "SETTINGS", w) {
        s.open_settings(Some(SettingsCategory::Export));
    }
}

fn ranges(ui: &mut egui::Ui, s: &mut AppState, w: f32) {
    page_header(ui, s, "SAVED RANGES", w, ActivePopover::Cuts);
    let edit = field(ui, "range_name", &mut s.cuts.name, "NAME THIS SELECTION", w);
    ui.add_space(S_XS);
    if artcraft_secondary_btn(
        ui,
        "SAVE CURRENT RANGE",
        !s.cuts.name.trim().is_empty(),
        vec2(w, 28.),
    )
    .clicked()
        || edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
    {
        s.add_range()
    }
    ui.add_space(10.0);
    if s.cuts.ranges.is_empty() {
        ui.add(
            egui::Label::new(
                egui::RichText::new(
                    "SAVE MULTIPLE CUTS FROM THIS VIDEO TO JUMP BETWEEN THEM OR BATCH-EXPORT TOGETHER.",
                )
                .font(mono(T_LABEL))
                .color(INK_MUTED),
            )
            .wrap(),
        );
    }
    let mut remove = None;
    for i in 0..s.cuts.ranges.len() {
        if i > 0 {
            ui.add_space(S_XS);
        }
        let (name, a, b) = &s.cuts.ranges[i];
        let (a, b) = (*a, *b);
        let (r, _) = ui.allocate_exact_size(vec2(w, H_BAR_BTN), Sense::hover());
        let checked = s.cuts.checked.get_mut(i).unwrap();
        if artcraft_secondary_btn_at(
            ui,
            Rect::from_min_size(r.min, vec2(H_BAR_BTN, H_BAR_BTN)),
            &format!("check-{i}"),
            if *checked { "✓" } else { "" },
            true,
        )
        .clicked()
        {
            *checked = !*checked
        }
        let span_label = s
            .current_index
            .as_ref()
            .and_then(|idx| {
                let a_us = crate::state::pb_micros(idx, a, s.playback_origin_us)?;
                let b_us = crate::state::pb_micros(idx, b, s.playback_origin_us)?;
                Some(format!(
                    "{} – {}",
                    format_micros_hms_ms(a_us),
                    format_micros_hms_ms(b_us)
                ))
            })
            .unwrap_or_else(|| format!("#{} – #{}", a + 1, b + 1));
        let name_upper = name.to_uppercase();
        let label = format!("{name_upper}   /   {span_label}");
        let tip = format!(
            "{name_upper}   ({span_label}, FRAMES #{}–#{})",
            a + 1,
            b + 1
        );
        let inner = Rect::from_min_size(
            r.min + vec2(H_BAR_BTN + S_XS, 0.),
            vec2(w - (H_BAR_BTN + S_XS) * 2.0, H_BAR_BTN),
        );
        if ui
            .allocate_new_ui(egui::UiBuilder::new().max_rect(inner), |ui| {
                artcraft_select_row_h(
                    ui,
                    ("range", i),
                    &label,
                    s.marks() == (a, b),
                    inner.width(),
                    H_BAR_BTN,
                )
                .artcraft_tip(&tip)
                .clicked()
            })
            .inner
        {
            s.set_marks((a, b));
            s.jump_mark(false);
            s.active_popover = ActivePopover::None;
        }
        if artcraft_secondary_btn_at(
            ui,
            Rect::from_min_size(
                r.right_top() - vec2(H_BAR_BTN, 0.),
                vec2(H_BAR_BTN, H_BAR_BTN),
            ),
            &format!("remove-{i}"),
            "X",
            true,
        )
        .artcraft_tip("REMOVE SAVED RANGE")
        .clicked()
        {
            remove = Some(i)
        }
    }
    if let Some(i) = remove {
        s.cuts.ranges.remove(i);
        s.cuts.checked.remove(i);
        s.persist_cuts()
    }
    ui.add_space(10.0);
    let n = s.cuts.checked.iter().filter(|&&v| v).count();
    if artcraft_primary_btn(
        ui,
        &format!("QUICK EXPORT  /  {n} SELECTED"),
        n > 0,
        vec2(w, H_BAR_BTN),
    )
    .clicked()
    {
        s.active_popover = ActivePopover::None;
        s.quick_export(true);
    }
}

pub(super) fn queue_header_title(s: &AppState) -> String {
    let running = usize::from(s.queue.active.is_some());
    let queued = s.queue.waiting.len();
    let done = s.queue.results.len();
    match (running, queued, done) {
        (r, q, _) if r > 0 && q > 0 => format!("EXPORT QUEUE  ·  {r} RUNNING, {q} QUEUED"),
        (r, 0, _) if r > 0 => format!("EXPORT QUEUE  ·  {r} RUNNING"),
        (0, q, _) if q > 0 => format!("EXPORT QUEUE  ·  {q} QUEUED"),
        (0, 0, d) if d > 0 => format!("EXPORT QUEUE  ·  {d} DONE"),
        _ => "EXPORT QUEUE".into(),
    }
}

fn queue(ui: &mut egui::Ui, s: &mut AppState, w: f32) {
    let title = queue_header_title(s);
    if s.trim_mode {
        page_header(ui, s, &title, w, ActivePopover::Cuts);
    } else {
        draw_section_header(ui, 1, &title, None, w);
        ui.add_space(10.0);
    }
    if let Some(err) = &s.queue.error {
        ui.add(
            egui::Label::new(
                egui::RichText::new(err.to_uppercase())
                    .font(mono(T_LABEL))
                    .color(DANGER_RED),
            )
            .wrap(),
        );
        ui.add_space(S_XS);
        if artcraft_secondary_btn(ui, "DISMISS", true, vec2(w, H_BAR_BTN)).clicked() {
            s.queue.error = None;
        }
        ui.add_space(S_SM);
    }
    if !s.queue.visible() {
        caption(ui, "NO EXPORTS YET", INK_MUTED)
    }
    let has_succeeded = s.queue.results.iter().any(|r| r.retry.is_none());
    if has_succeeded {
        if artcraft_secondary_btn(ui, "CLEAR COMPLETED", true, vec2(w, H_BAR_BTN)).clicked() {
            s.queue.results.retain(|r| r.retry.is_some());
        }
        ui.add_space(S_SM);
    }

    let mut cancel = None;
    let name = |p: &std::path::Path| {
        p.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_uppercase()
    };
    let live_count = usize::from(s.queue.active.is_some()) + s.queue.waiting.len();
    let result_count = s.queue.results.len();
    for (i, job) in s.queue.active.iter().chain(&s.queue.waiting).enumerate() {
        let (line, _) = ui.allocate_exact_size(vec2(w, H_BAR_BTN), Sense::hover());
        let path = &job.options.output_path;
        let canceling = i == 0 && s.export_cancelling();
        let file_rect = Rect::from_min_max(line.min, line.max - vec2(100., 0.));
        forms::path_label(ui, file_rect, &name(path), T_CONTROL, INK_PRIMARY);
        ui.interact(file_rect, Id::new(("queued_file", path)), Sense::hover())
            .artcraft_tip(path.display());
        if artcraft_secondary_btn_at(
            ui,
            Rect::from_min_size(line.right_top() - vec2(92., 0.), vec2(92., H_BAR_BTN)),
            &format!("cancel-{}", path.display()),
            if canceling { "CANCELLING" } else { "CANCEL" },
            !canceling,
        )
        .clicked()
        {
            cancel = Some(i)
        }
        ui.add_space(4.);
        caption(ui, &job.label(), INK_MUTED);
        if i == 0
            && let Some(p) = &s.export_progress
        {
            ui.add_space(4.);
            let label = if canceling {
                "CANCELLING…".to_owned()
            } else {
                format!(
                    "{}  /  {:.0}%",
                    p.stage.to_uppercase(),
                    (p.fraction * 100.).min(99.)
                )
            };
            draw_artcraft_progress(ui, w, p.fraction, &label);
        }
        if i + 1 < live_count || result_count > 0 {
            ui.add_space(8.);
        }
    }
    if let Some(i) = cancel {
        if i == 0 && s.queue.active.is_some() {
            s.cancel_export()
        } else if let Some(job) =
            s.queue
                .waiting
                .remove(if s.queue.active.is_some() { i - 1 } else { i })
        {
            s.queue.record(job, "CANCELLED".into(), true)
        }
    }
    let mut retry = None;
    let mut remove = None;
    for (i, r) in s.queue.results.iter().enumerate() {
        if i > 0 || s.queue.active.is_some() || !s.queue.waiting.is_empty() {
            draw_hairline(ui, w);
            ui.add_space(8.);
        }
        let (filename, _) = ui.allocate_exact_size(vec2(w, 16.), Sense::hover());
        forms::path_label(ui, filename, &name(&r.path), T_CONTROL, INK_PRIMARY);
        ui.interact(filename, Id::new(("result_file", &r.path)), Sense::hover())
            .artcraft_tip(r.path.display().to_string().to_uppercase());
        ui.add_space(4.);
        caption(ui, &r.range, INK_MUTED);
        ui.add_space(4.);
        let failed = r.retry.is_some();
        let ink = if failed && r.status != "CANCELLED" {
            DANGER_RED
        } else {
            INK_MUTED
        };
        ui.add(
            egui::Label::new(
                egui::RichText::new(r.status.to_uppercase())
                    .font(mono(T_LABEL))
                    .color(ink),
            )
            .wrap(),
        );
        ui.add_space(8.);
        let (rect, _) = ui.allocate_exact_size(vec2(w, H_BAR_BTN), Sense::hover());
        let mut copy_label = "COPY FILE";
        if let Some((path, at)) = &s.queue.copied
            && *path == r.path
            && at.elapsed() < Duration::from_millis(950)
        {
            copy_label = "COPIED";
            ui.ctx()
                .request_repaint_after(Duration::from_millis(950).saturating_sub(at.elapsed()));
        }
        let mut action = |id_key: &str, label: &str, x: f32, width: f32| {
            artcraft_secondary_btn_at(
                ui,
                Rect::from_min_size(rect.min + vec2(x, 0.), vec2(width, H_BAR_BTN)),
                &format!("job{i}_{id_key}"),
                label,
                true,
            )
            .clicked()
        };
        if failed {
            let half = ((w - S_XS) * 0.5).floor();
            let right_w = w - half - S_XS;
            if action("retry", "RETRY", 0., half) {
                retry = Some(i)
            }
            if action("dismiss", "DISMISS", half + S_XS, right_w) {
                remove = Some(i)
            }
        } else {
            let col = ((w - S_XS * 2.0) / 3.0).floor();
            let last_x = (col + S_XS) * 2.0;
            let last_w = (w - last_x).max(40.0);
            if action("reveal", "REVEAL", 0., col) {
                show_in_folder(&r.path)
            }
            if action("copy", copy_label, col + S_XS, col) {
                if !r.path.is_file() {
                    s.queue.error = Some("THE EXPORTED FILE HAS BEEN MOVED OR REMOVED.".into());
                } else {
                    match arboard::Clipboard::new().and_then(|mut c| c.set().file_list(&[&r.path]))
                    {
                        Ok(()) => s.queue.copied = Some((r.path.clone(), Instant::now())),
                        Err(e) => s.queue.error = Some(e.to_string()),
                    }
                }
            }
            if action("dismiss", "DISMISS", last_x, last_w) {
                remove = Some(i)
            }
        }
        if i + 1 < result_count {
            ui.add_space(8.);
        }
    }
    if let Some(i) = retry {
        s.retry(i)
    }
    if let Some(i) = remove {
        s.queue.results.remove(i);
    }
}
