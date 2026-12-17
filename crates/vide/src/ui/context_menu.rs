use super::*;
use crate::state::SettingsCategory;
use std::time::{Duration, Instant};

const CTX_W: f32 = 256.0;
const CTX_GUTTER: f32 = 6.0;

pub(super) fn draw(
    ctx: &egui::Context,
    s: &mut AppState,
    screen: Rect,
    pointer_pos: Option<Pos2>,
) -> bool {
    let a = s.popover_alpha.clamp(0.0, 1.0);
    let interactive = s.active_popover == ActivePopover::ContextMenu && !s.save_sheet_open;
    let origin = s
        .player
        .rendered_context_pos
        .or(s.player.context_pos)
        .unwrap_or_else(|| screen.center());
    let slide = (1.0 - a) * 4.0;
    let anchor = pos2(origin.x, origin.y + slide);

    let mut hovered = false;
    egui::Area::new(Id::new("osc_popover"))
        .fixed_pos(anchor)
        .interactable(interactive)
        .order(Order::Tooltip)
        .constrain_to(screen.shrink(8.0))
        .show(ctx, |ui| {
            ui.multiply_opacity(a);
            if !interactive {
                ui.disable();
            }
            let frame = egui::Frame::NONE
                .fill(BG_RAISED)
                .stroke(Stroke::new(1.0_f32, LINE_STRONG))
                .corner_radius(CornerRadius::same(0))
                .inner_margin(egui::Margin {
                    left: 8,
                    right: 2,
                    top: 6,
                    bottom: 6,
                });
            let resp = frame.show(ui, |ui| {
                let w = CTX_W.min(screen.width() - 32.0);
                ui.set_width(w + CTX_GUTTER);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let max_h = (screen.height() - 28.0).max(120.0);
                egui::ScrollArea::vertical()
                    .id_salt("context_menu_scroll")
                    .auto_shrink([false, true])
                    .max_height(max_h)
                    .show(ui, |ui| {
                        ui.set_max_width(w);
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        draw_items(ui, s, w);
                    });
            });
            if pointer_pos.is_some_and(|p| resp.response.rect.contains(p)) {
                hovered = true;
            }
        });
    hovered
}

fn key(s: &AppState, cmd: &str) -> String {
    crate::input::label_for(s, cmd).unwrap_or_default()
}

fn draw_items(ui: &mut egui::Ui, s: &mut AppState, w: f32) {
    let is_playing = s.snapshot.state == PlaybackState::Playing;

    if ctx_row(
        ui,
        "ctx_play",
        if is_playing { "PAUSE" } else { "PLAY" },
        &key(s, "Play / pause · hold for 2×"),
        false,
        false,
        w,
    ) {
        s.toggle_play_pause();
        close(s);
    }
    if ctx_row(
        ui,
        "ctx_goto",
        "GO TO POSITION",
        &key(s, "Go to"),
        false,
        false,
        w,
    ) {
        s.player.trigger_rect = None;
        s.menu(ActivePopover::Position);
    }
    if !s.snapshot.chapters.is_empty()
        && ctx_row(
            ui,
            "ctx_chapters",
            &format!("CHAPTERS ({})", s.snapshot.chapters.len()),
            &key(s, "Chapters"),
            false,
            false,
            w,
        )
    {
        s.player.trigger_rect = None;
        s.menu(ActivePopover::Chapters);
    }
    if s.player.seek_origin.is_some()
        && ctx_row(
            ui,
            "ctx_undo_seek",
            "UNDO SEEK",
            &key(s, "Undo seek"),
            false,
            false,
            w,
        )
        && let Some(t) = s.player.seek_origin.take()
    {
        s.seek_to(t, SeekMode::Accurate);
        close(s);
    }

    divider(ui, w);

    if ctx_row(
        ui,
        "ctx_loop",
        "LOOP FILE",
        if s.settings.loop_video { "ON" } else { "OFF" },
        s.settings.loop_video,
        false,
        w,
    ) {
        s.toggle_loop();
        close(s);
    }
    if !s.trim_mode {
        let ab = match s.player.repeat {
            [Some(_), Some(_)] => "CLEAR",
            [Some(_), None] => "SET B",
            _ => "SET A",
        };
        if ctx_row(
            ui,
            "ctx_ab",
            "A–B REPEAT",
            ab,
            s.player.repeat[0].is_some(),
            false,
            w,
        ) {
            s.set_ab();
            close(s);
        }
    }
    let sleep_label = match s.player.sleep {
        Some(at) => {
            let mins = at
                .saturating_duration_since(Instant::now())
                .as_secs()
                .div_ceil(60);
            format!("{mins}M")
        }
        None => "OFF".into(),
    };
    if ctx_row(
        ui,
        "ctx_sleep",
        "SLEEP TIMER",
        &sleep_label,
        s.player.sleep.is_some(),
        false,
        w,
    ) {
        let next = match s.player.sleep_minutes {
            0 => 15,
            15 => 30,
            30 => 60,
            60 => 90,
            _ => 0,
        };
        s.player.sleep_minutes = next;
        s.player.sleep = (next > 0).then(|| Instant::now() + Duration::from_secs(next * 60));
        close(s);
    }

    if !s.is_audio_only() {
        divider(ui, w);

        let fit_label = match s.snapshot.fit_mode {
            VideoFitMode::Fit => "FIT",
            VideoFitMode::Fill => "FILL",
            VideoFitMode::Original => "1:1",
        };
        if ctx_row(ui, "ctx_fit", "CYCLE VIDEO FIT", fit_label, false, false, w) {
            s.cycle_fit_mode();
            close(s);
        }
        if ctx_row(
            ui,
            "ctx_rot_cw",
            "ROTATE 90° CLOCKWISE",
            &format!("{}°", s.player.rotation),
            s.player.rotation != 0,
            false,
            w,
        ) {
            s.rotate_by(90);
            close(s);
        }
        if s.player.rotation != 0
            && ctx_row(ui, "ctx_rot_reset", "RESET ROTATION", "0°", false, false, w)
        {
            let delta = -s.player.rotation;
            s.rotate_by(delta);
            close(s);
        }
        if ctx_row(
            ui,
            "ctx_pin",
            "PIN WINDOW ON TOP",
            if s.player.pinned { "ON" } else { "OFF" },
            s.player.pinned,
            false,
            w,
        ) {
            s.player.pinned = !s.player.pinned;
            close(s);
        }
        if ctx_row(
            ui,
            "ctx_pip",
            "PICTURE IN PICTURE",
            &key(s, "Picture in picture"),
            false,
            false,
            w,
        ) {
            s.toggle_compact();
        }
    }

    divider(ui, w);

    if ctx_row(
        ui,
        "ctx_tracks",
        "AUDIO & SUBTITLES",
        &key(s, "Tracks"),
        false,
        false,
        w,
    ) {
        s.player.trigger_rect = None;
        s.menu(ActivePopover::Tracks);
    }
    if !s.is_audio_only() {
        if ctx_row(
            ui,
            "ctx_copy_frame",
            "COPY FRAME",
            &key(s, "Copy frame"),
            false,
            false,
            w,
        ) {
            s.capture(FrameDestination::Clipboard);
        }
        if ctx_row(
            ui,
            "ctx_save_frame",
            "SAVE FRAME BESIDE VIDEO",
            &key(s, "Save frame"),
            false,
            false,
            w,
        ) {
            s.capture(FrameDestination::Beside);
        }
        if ctx_row(
            ui,
            "ctx_save_frame_dir",
            "SAVE FRAME TO FOLDER",
            "",
            false,
            false,
            w,
        ) {
            s.capture(FrameDestination::Folder);
        }
    }

    divider(ui, w);

    if ctx_row(
        ui,
        "ctx_open",
        "OPEN FILE",
        &key(s, "Open file"),
        false,
        false,
        w,
    ) {
        close(s);
        s.open_file_dialog();
    }
    if ctx_row(
        ui,
        "ctx_reveal",
        "REVEAL IN FOLDER",
        &key(s, "Reveal source"),
        false,
        false,
        w,
    ) {
        if let Some(path) = &s.snapshot.path {
            show_in_folder(path);
        }
        close(s);
    }
    if ctx_row(
        ui,
        "ctx_info",
        "MEDIA INFO & DIAGNOSTICS",
        &key(s, "Media info"),
        false,
        false,
        w,
    ) {
        s.menu(ActivePopover::Info);
    }
    if ctx_row(
        ui,
        "ctx_settings",
        "SETTINGS",
        &key(s, "Settings"),
        false,
        false,
        w,
    ) {
        s.open_settings(Some(SettingsCategory::Playback));
    }

    if !s.trim_mode {
        divider(ui, w);
        let trash = if cfg!(windows) {
            "MOVE TO RECYCLE BIN"
        } else {
            "MOVE TO TRASH"
        };
        if ctx_row(
            ui,
            "ctx_delete",
            trash,
            &key(s, "Delete file"),
            false,
            true,
            w,
        ) {
            s.request_delete_current();
        }
    }
}

fn close(s: &mut AppState) {
    s.active_popover = ActivePopover::None;
}

fn divider(ui: &mut egui::Ui, w: f32) {
    ui.add_space(4.0);
    draw_hairline(ui, w);
    ui.add_space(4.0);
}

fn ctx_row(
    ui: &mut egui::Ui,
    id: &str,
    label: &str,
    hint: &str,
    active: bool,
    danger: bool,
    w: f32,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 26.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let ht = ease_out_quad(ui.ctx().animate_bool_with_time(
        Id::new(("ctx_row_h", id)),
        resp.hovered() || resp.has_focus(),
        HOVER_ANIM_SECS,
    ));
    let p = ui.painter();
    if ht > 0.01 {
        let hover_bg = if danger {
            with_alpha(DANGER_RED, ht * 0.22)
        } else {
            with_alpha(BG_HOVER, ht)
        };
        p.rect_filled(rect, 0.0, hover_bg);
    }
    if resp.has_focus() {
        p.rect_stroke(rect, 0.0, Stroke::new(1.0_f32, ACCENT), StrokeKind::Inside);
    } else if active {
        p.rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0_f32, lerp_color(LINE_SOLID, LINE_STRONG, ht)),
            StrokeKind::Inside,
        );
    }
    let hint_col = if active {
        ACCENT
    } else if danger {
        lerp_color(INK_FAINT, DANGER_RED, ht)
    } else {
        lerp_color(INK_FAINT, INK_MUTED, ht)
    };
    let hint_r = if hint.is_empty() {
        Rect::from_min_size(rect.right_center() - vec2(10.0, 0.0), vec2(0.0, 0.0))
    } else {
        p.text(
            rect.right_center() - vec2(10.0, 0.0),
            Align2::RIGHT_CENTER,
            hint,
            mono(T_LABEL),
            hint_col,
        )
    };
    let label_col = if danger {
        lerp_color(DANGER_RED, INK_STRONG, ht * 0.35)
    } else {
        lerp_color(INK_PRIMARY, INK_STRONG, ht)
    };
    let text_x = rect.min.x + 10.0;
    let max_label_w = (hint_r.left() - 8.0 - text_x).max(1.0);
    let mut job =
        egui::text::LayoutJob::simple_singleline(label.to_owned(), mono(T_CONTROL), label_col);
    job.wrap.max_width = max_label_w;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = p.layout_job(job);
    p.galley(
        pos2(text_x, rect.center().y - galley.size().y * 0.5),
        galley,
        label_col,
    );
    resp.clicked()
}
