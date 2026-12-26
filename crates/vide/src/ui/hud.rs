use super::*;
use std::time::{Duration, Instant};

fn menu_btn(
    ui: &mut egui::Ui,
    s: &mut AppState,
    rect: Rect,
    id: &str,
    label: &str,
    kind: ActivePopover,
    alpha: f32,
) {
    let active = s.active_popover == kind;
    let r = flat_icon_btn(ui, rect, id, alpha, active, |p, c, col| {
        if kind == ActivePopover::Folder {
            let text_r = p.text(
                pos2(rect.left() + 8.0, c.y),
                Align2::LEFT_CENTER,
                label,
                mono(T_TEXT),
                col,
            );
            icons::paint_chevron_down(p, pos2(text_r.right() + 8.4, c.y + 0.5), 6.5, 1.35, col);
        } else {
            p.text(c, Align2::CENTER_CENTER, label, mono(T_TEXT), col);
        }
    });
    if matches!(kind, ActivePopover::Folder | ActivePopover::Queue) && !active {
        ui.painter().rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0_f32, with_alpha(LINE_SOLID, alpha)),
            StrokeKind::Inside,
        );
    }
    if r.clicked() {
        if s.active_popover != kind {
            s.player.trigger = Some(r.id);
            s.player.trigger_rect = Some(rect);
        }
        s.menu(kind)
    }
    let tip = if kind == ActivePopover::Folder {
        "FOLDER PLAYLIST"
    } else {
        "EXPORT QUEUE"
    };
    artcraft_hover_tip(s, ui.ctx(), &r, id, tip);
}

struct Chip<'a> {
    id: &'a str,
    label: &'a str,
    tip: &'a str,
    accent: bool,
    chevron: bool,
    height: f32,
    alpha: f32,
}

fn status_chip(
    ui: &mut egui::Ui,
    s: &AppState,
    right_center: Pos2,
    chip: Chip<'_>,
) -> (f32, egui::Response) {
    let text_w = ui
        .painter()
        .layout_no_wrap(chip.label.to_owned(), mono(T_TEXT), INK_PRIMARY)
        .size()
        .x;
    let w = if chip.chevron {
        (text_w + 25.0).ceil()
    } else {
        (text_w + 14.0).ceil()
    };
    let rect = Rect::from_min_size(
        pos2(right_center.x - w, right_center.y - chip.height * 0.5),
        vec2(w, chip.height),
    );
    let resp = ui
        .interact(rect, Id::new(("chip", chip.id)), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let ht = ease_out_quad(anim_bool(
        ui.ctx(),
        Id::new(("chip_h", chip.id)),
        resp.hovered() || resp.has_focus(),
        0.10,
    ));
    let p = ui.painter();
    let bg = lerp_color(BG_SUNKEN, BG_HOVER, ht);
    let border = if chip.accent {
        lerp_color(ACCENT, INK_STRONG, ht * 0.4)
    } else {
        lerp_color(LINE_SOLID, LINE_STRONG, ht)
    };
    let fg = lerp_color(INK_PRIMARY, INK_STRONG, ht);
    p.rect_filled(rect, 0.0, with_alpha(bg, chip.alpha));
    p.rect_stroke(
        rect,
        0.0,
        Stroke::new(1.0_f32, with_alpha(border, chip.alpha)),
        StrokeKind::Inside,
    );
    if chip.chevron {
        let tr = p.text(
            pos2(rect.left() + 7.0, rect.center().y),
            Align2::LEFT_CENTER,
            chip.label,
            mono(T_TEXT),
            with_alpha(fg, chip.alpha),
        );
        icons::paint_chevron_down(
            p,
            pos2(tr.right() + 7.8, rect.center().y + 0.5),
            6.0,
            1.3,
            with_alpha(fg, chip.alpha),
        );
    } else {
        p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            chip.label,
            mono(T_TEXT),
            with_alpha(fg, chip.alpha),
        );
    }
    artcraft_hover_tip(s, ui.ctx(), &resp, chip.id, chip.tip);
    if resp.clicked() {
        note_control_click(ui.ctx());
    }
    (w + 4.0, resp)
}

/// 0..1 for something in the row that comes and goes, and a `Ui` that ignores the pointer once it
/// is leaving.
fn presence(ui: &mut egui::Ui, id: &str, on: bool) -> (f32, egui::Ui) {
    let t = ease_out_cubic(anim_bool(ui.ctx(), Id::new((id, "here")), on, 0.125));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(ui.max_rect()));
    if !on {
        deactivate(&mut child);
    }
    (t, child)
}

/// What it said last, for something leaving that has nothing to say any more.
pub(super) fn last_label(ctx: &egui::Context, id: &str, label: Option<String>) -> String {
    let key = Id::new((id, "label"));
    match label {
        Some(l) => {
            ctx.data_mut(|d| d.insert_temp(key, l.clone()));
            l
        }
        None => ctx.data(|d| d.get_temp(key)).unwrap_or_default(),
    }
}

/// A chip that slides in while it has a label and out once it has none. Its neighbours close up
/// with it. Returns the width it takes and whether it was clicked.
fn passing_chip(
    ui: &mut egui::Ui,
    s: &AppState,
    right_center: Pos2,
    label: Option<String>,
    chip: Chip<'_>,
) -> (f32, Option<egui::Response>) {
    let (t, mut child) = presence(ui, chip.id, label.is_some());
    let label = last_label(ui.ctx(), chip.id, label);
    if t <= 0.01 {
        return (0.0, None);
    }
    let (w, resp) = status_chip(
        &mut child,
        s,
        right_center + vec2((1.0 - t) * 6.0, 0.0),
        Chip {
            label: &label,
            alpha: chip.alpha * t,
            ..chip
        },
    );
    (w * t, resp.clicked().then_some(resp))
}

fn queue_badge(
    ui: &mut egui::Ui,
    s: &mut AppState,
    right: f32,
    y: f32,
    height: f32,
    alpha: f32,
) -> f32 {
    let on = s.queue.visible();
    let (t, mut child) = presence(ui, "jobs", on);
    if t <= 0.01 {
        return 0.;
    }
    let (ui, alpha) = (&mut child, alpha * t);
    let pending = s.queue.waiting.len();
    let issue = s.queue.error.is_some()
        || s.queue
            .results
            .iter()
            .any(|r| r.retry.is_some() && r.status != "CANCELLED");
    let label = if s.export_cancelling() {
        if pending > 0 {
            format!("STOP +{pending}")
        } else {
            "STOPPING".into()
        }
    } else if let Some(progress) = &s.export_progress {
        if pending > 0 {
            format!("{:.0}% +{pending}", (progress.fraction * 100.).min(99.))
        } else {
            format!("{:.0}%", (progress.fraction * 100.).min(99.))
        }
    } else if issue {
        "REVIEW".into()
    } else {
        format!("JOBS {}", s.queue.results.len())
    };
    let label = last_label(ui.ctx(), "jobs", on.then_some(label));
    let w = (ui
        .painter()
        .layout_no_wrap(label.clone(), mono(T_TEXT), INK_PRIMARY)
        .size()
        .x
        + 16.0)
        .ceil()
        .max(64.0);
    let rect = Rect::from_center_size(pos2(right - w * 0.5 + (1.0 - t) * 6.0, y), vec2(w, height));
    menu_btn(ui, s, rect, "jobs", &label, ActivePopover::Queue, alpha);
    if let Some(p) = &s.export_progress {
        let f = smooth_scrubber(ui.ctx(), Id::new("queue_value"), p.fraction, 0.065, false);
        ui.painter().rect_filled(
            Rect::from_min_size(rect.left_bottom() - vec2(0., 2.), vec2(w * f, 2.)),
            0.,
            with_alpha(ACCENT, alpha),
        );
    } else {
        ui.ctx()
            .data_mut(|d| d.remove::<f32>(Id::new("queue_value")));
        if issue {
            ui.painter().rect_filled(
                Rect::from_min_size(rect.left_bottom() - vec2(0., 2.), vec2(w, 2.)),
                0.,
                with_alpha(DANGER_RED, alpha),
            );
        }
    }
    (w + 4.) * t
}

/// The queue's progress along the bottom of the `…` button, where its badge doesn't fit.
fn queue_strip(ui: &egui::Ui, s: &AppState, dots: Rect, on: bool) {
    let ctx = ui.ctx();
    let t = ease_out_cubic(anim_bool(ctx, Id::new("queue_strip"), on, 0.125));
    // Leaving, it keeps the length and colour it had; coming up from nothing, it starts with them.
    let last = Id::new("queue_strip_last");
    let (was, mut progress, mut failed) = ctx
        .data(|d| d.get_temp::<(f32, f32, bool)>(last))
        .unwrap_or_default();
    if on {
        progress = s
            .export_progress
            .as_ref()
            .map_or(1., |p| p.fraction.clamp(0., 1.));
        failed = s.queue.error.is_some();
    }
    ctx.data_mut(|d| d.insert_temp(last, (t, progress, failed)));
    let fresh = was <= 0.01;
    let f = smooth_scrubber(ctx, Id::new("queue_strip_value"), progress, 0.065, fresh);
    let secs = if fresh { 0.0 } else { 0.125 };
    let red = anim_bool(ctx, Id::new("queue_strip_red"), failed, secs);
    if t > 0.01 {
        ui.painter().rect_filled(
            Rect::from_min_size(
                dots.left_bottom() - vec2(0., 2.),
                vec2(dots.width() * f, 2.),
            ),
            0.,
            with_alpha(lerp_color(ACCENT, DANGER_RED, red), t),
        );
    }
}

pub(super) fn metadata(ui: &mut egui::Ui, s: &mut AppState, r: Rect, a: f32) -> f32 {
    let y = r.center().y;
    let mut x = r.right();
    let folder = s
        .folder_pos_cached
        .clone()
        .unwrap_or_else(|| "1 / 1".into());
    // Reserve symmetric 8px left/right padding + 5.5px gap + 6.5px chevron.
    let width = (ui
        .painter()
        .layout_no_wrap(folder.clone(), mono(T_TEXT), INK_PRIMARY)
        .size()
        .x
        + 27.)
        .ceil();
    menu_btn(
        ui,
        s,
        Rect::from_center_size(pos2(x - width / 2., y), vec2(width, 22.)),
        "folder_count",
        &folder,
        ActivePopover::Folder,
        a,
    );
    // Match visual glyph-to-border spacing with the PiP-to-Pin gap (5px inner icon pad + 10px = 15px).
    x -= width + 10.;

    if !s.is_audio_only() {
        let pip_rect = Rect::from_center_size(pos2(x - 12., y), vec2(24., 22.));
        let pip = flat_icon_btn(ui, pip_rect, "pip", a, false, icons::paint_pip);
        artcraft_hover_tip(s, ui.ctx(), &pip, "pip", "PICTURE IN PICTURE");
        if pip.clicked() {
            s.toggle_compact();
        }
        x -= 28.;

        // Dedicated Always-on-Top Pin button right next to PiP
        let pin_rect = Rect::from_center_size(pos2(x - 12., y), vec2(24., 22.));
        let pinned = s.player.pinned;
        let pin = flat_icon_btn(ui, pin_rect, "pin_win", a, pinned, |p, c, col| {
            icons::paint_pin(p, c, 15.0, pinned, col);
        });
        artcraft_hover_tip(
            s,
            ui.ctx(),
            &pin,
            "pin_win",
            if pinned { "UNPIN" } else { "PIN ON TOP" },
        );
        if pin.clicked() {
            s.player.pinned = !s.player.pinned;
        }
        x -= 28.;

        // Camera split control: left-click copies frame immediately; tiny adjacent chevron (or
        // right-click) opens the Save PNG / Copy Frame popover anchored directly above Camera.
        let chev_rect = Rect::from_center_size(pos2(x - 7., y), vec2(14., 22.));
        let cam_rect = Rect::from_center_size(pos2(chev_rect.left() - 12., y), vec2(24., 22.));
        let frame_open = s.active_popover == ActivePopover::Frame;

        let chev = flat_icon_btn(ui, chev_rect, "capture_menu", a, frame_open, |p, c, col| {
            icons::paint_chevron_down(p, c + vec2(0., 0.5), 6.5, 1.35, col);
        });
        artcraft_hover_tip(s, ui.ctx(), &chev, "capture_menu", "SAVE FRAME");
        if chev.clicked() {
            if s.active_popover != ActivePopover::Frame {
                s.player.trigger = Some(chev.id);
                s.player.trigger_rect = Some(cam_rect.union(chev_rect));
            }
            s.frame_menu();
        }

        let ctx = ui.ctx().clone();
        let left = s
            .previews
            .captured
            .filter(|c| !c.failed)
            .map(|c| Duration::from_millis(950).saturating_sub(c.at.elapsed()))
            .filter(|left| !left.is_zero());
        if let Some(left) = left {
            ctx.request_repaint_after(left)
        }
        let anim = |id: &str, on, secs| anim_bool(&ctx, Id::new(("capture", id)), on, secs);
        let tick = anim("tick", left.is_some(), 0.16);
        let busy = anim("busy", s.previews.capturing, 0.1);
        let failed = anim("failed", s.player.capture_error.is_some(), 0.1);
        let resp = flat_icon_btn(ui, cam_rect, "capture", a, frame_open, |p, c, col| {
            let col = lerp_color(col, with_alpha(INK_FAINT, a), busy);
            let col = lerp_color(col, with_alpha(DANGER_RED, a), failed);
            // One icon goes before the other comes.
            let shown = (tick * 2.0 - 1.0).abs();
            icons::paint_capture(p, c, with_alpha(col, shown), tick > 0.5);
        });
        if resp.clicked() {
            s.capture(FrameDestination::Clipboard)
        }
        if resp.secondary_clicked() {
            if s.active_popover != ActivePopover::Frame {
                s.player.trigger = Some(resp.id);
                s.player.trigger_rect = Some(cam_rect.union(chev_rect));
            }
            s.frame_menu()
        }
        artcraft_hover_tip(
            s,
            ui.ctx(),
            &resp,
            "capture",
            s.player.capture_error.as_deref().unwrap_or("COPY FRAME"),
        );
        x = cam_rect.left() - 6.;
    }

    x -= queue_badge(ui, s, x, y, 22.0, a);

    // Clickable Chapters chip when video has chapters and bar has breathing room
    let room = |x: f32, w: f32| x - r.left() > w;
    let chapters = (!s.snapshot.chapters.is_empty() && room(x, 210.)).then(|| {
        let cur = s
            .snapshot
            .chapters
            .partition_point(|c| c.start_secs <= s.display_position_secs() + 0.001)
            .max(1);
        format!("CH {cur}/{}", s.snapshot.chapters.len())
    });
    let (used, clicked) = passing_chip(
        ui,
        s,
        pos2(x, y),
        chapters,
        Chip {
            id: "chapters_chip",
            label: "",
            tip: "CHAPTERS",
            accent: s.active_popover == ActivePopover::Chapters,
            chevron: true,
            height: 22.0,
            alpha: a,
        },
    );
    if let Some(resp) = clicked {
        if s.active_popover != ActivePopover::Chapters {
            s.player.trigger = Some(resp.id);
            s.player.trigger_rect = Some(resp.rect);
        }
        s.menu(ActivePopover::Chapters);
    }
    x -= used;

    // Active status chips: Sleep Timer, Rotation, A–B Repeat, Loop (only shown when non-default!)
    let status = |id, tip| Chip {
        id,
        label: "",
        tip,
        accent: true,
        chevron: false,
        height: 22.0,
        alpha: a,
    };
    let left = s
        .player
        .sleep
        .map(|until| until.saturating_duration_since(Instant::now()))
        .filter(|left| !left.is_zero() && room(x, 190.));
    let sleep = left.map(|left| {
        let mins = left.as_secs_f64().div_euclid(60.0) as u64 + 1;
        // Wake up when the number changes.
        ui.ctx()
            .request_repaint_after(left.saturating_sub(Duration::from_secs((mins - 1) * 60)));
        format!("SLEEP {mins}M")
    });
    let chip = status("sleep_chip", "CLICK TO CANCEL SLEEP TIMER");
    let (used, clicked) = passing_chip(ui, s, pos2(x, y), sleep, chip);
    if clicked.is_some() {
        s.player.sleep = None;
        s.player.sleep_minutes = 0;
    }
    x -= used;

    let turned =
        (s.player.rotation != 0 && room(x, 180.)).then(|| format!("{}°", s.player.rotation));
    let chip = status("rot_chip", "CLICK TO RESET ROTATION TO 0°");
    let (used, clicked) = passing_chip(ui, s, pos2(x, y), turned, chip);
    if clicked.is_some() {
        s.rotate_by(-s.player.rotation);
    }
    x -= used;

    let (ab, tip) = if s.player.repeat[1].is_some() {
        ("A–B", "CLICK TO CLEAR A–B REPEAT")
    } else {
        ("A…", "CLICK TO SET B POINT")
    };
    let ab = (s.player.repeat[0].is_some() && room(x, 170.)).then(|| ab.to_owned());
    let (used, clicked) = passing_chip(ui, s, pos2(x, y), ab, status("ab_chip", tip));
    if clicked.is_some() {
        s.set_ab();
    }
    x -= used;

    let looped = (s.settings.loop_video && room(x, 170.)).then(|| "LOOP".to_owned());
    let chip = status("loop_chip", "LOOP FILE ON  /  CLICK TO DISABLE");
    let (used, clicked) = passing_chip(ui, s, pos2(x, y), looped, chip);
    if clicked.is_some() {
        s.toggle_loop();
    }
    x -= used;

    r.right() - x
}

fn quick_export_summary(s: &AppState) -> String {
    let q = &s.settings.quick;
    let mode = if q.custom {
        let mode = match q.quality.preset {
            media_core::Preset::Target => format!("{} MB MP4", q.quality.target_kb as f64 / 1000.),
            p => format!("{p:?} MP4").to_uppercase(),
        };
        let fast = if q.quality.fast { ", FAST GPU" } else { "" };
        mode + fast
    } else {
        "NATIVE".into()
    };
    let dest = if q.beside_source {
        "BESIDE VIDEO".into()
    } else {
        q.folder
            .file_name()
            .map(|n| n.to_string_lossy().to_uppercase())
            .unwrap_or_else(|| "FIXED FOLDER".into())
    };
    format!("{mode}, {dest}")
}

pub(super) fn trim_metadata(ui: &mut egui::Ui, s: &mut AppState, r: Rect, indexing: bool) -> f32 {
    if indexing {
        return 0.;
    }
    let y = r.center().y;
    let dots = Rect::from_center_size(pos2(r.right() - 13., y), vec2(26., 24.));
    let quick = Rect::from_center_size(pos2(dots.left() - 56., y), vec2(104., 24.));
    let ready = s.trim_handles_placed();
    let run = artcraft_secondary_btn_at(ui, quick, "quick_export", "QUICK EXPORT", ready);
    artcraft_hover_tip(s, ui.ctx(), &run, "quick_export", &quick_export_summary(s));
    if run.clicked() {
        s.active_popover = ActivePopover::None;
        s.quick_export();
    }

    // Single unified active + hover rendering for the `…` Trim Tools button (no double-paint!).
    let active = match s.active_popover {
        ActivePopover::Cuts | ActivePopover::Quick | ActivePopover::Queue => true,
        // With several segments their own chip lights up instead.
        ActivePopover::Segments => !s.cuts.several(),
        _ => false,
    };
    let more = ui
        .interact(dots, Id::new(("sec_btn", "cut_actions")), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let t = ease_out_quad(anim_bool(
        ui.ctx(),
        Id::new(("sec_btn_h", "cut_actions")),
        more.hovered() || more.has_focus(),
        0.10,
    ));
    let bg = if active {
        lerp_color(INVERT_BG, INVERT_BG_HOVER, t)
    } else {
        lerp_color(BG_SUNKEN, INVERT_BG, t)
    };
    let border = if more.has_focus() {
        ACCENT
    } else if active {
        bg
    } else {
        lerp_color(LINE_SOLID, INVERT_BG, t)
    };
    let fg = if active {
        INVERT_FG
    } else {
        lerp_color(INK_PRIMARY, INVERT_FG, t)
    };
    ui.painter().rect_filled(dots, 0.0, bg);
    ui.painter()
        .rect_stroke(dots, 0.0, Stroke::new(1.0_f32, border), StrokeKind::Inside);
    icons::paint_more(ui.painter(), dots.center(), fg);
    artcraft_hover_tip(s, ui.ctx(), &more, "cut_actions", "TRIM TOOLS");
    if more.clicked() {
        note_control_click(ui.ctx());
        if active {
            s.active_popover = ActivePopover::None;
        } else {
            s.player.trigger = Some(more.id);
            s.player.trigger_rect = Some(dots);
            s.menu(ActivePopover::Cuts);
        }
    }

    let mut used = r.right() - quick.left() + TRIM_BTN_GAP;

    // Opens the list of segments. A list icon where IN and OUT need the room.
    let several = s.cuts.several();
    let label = several.then(|| if r.width() < 560. { "≡" } else { "SEGMENTS" }.to_owned());
    let open = s.active_popover == ActivePopover::Segments;
    let (cw, clicked) = passing_chip(
        ui,
        s,
        pos2(r.right() - used, y),
        label,
        Chip {
            id: "segments_chip",
            label: "",
            tip: "SEGMENT LIST",
            accent: open,
            chevron: true,
            height: 24.0,
            alpha: 1.0,
        },
    );
    if let Some(resp) = clicked {
        if !open {
            s.player.trigger = Some(resp.id);
            s.player.trigger_rect = Some(resp.rect);
        }
        s.menu(ActivePopover::Segments);
    }
    used += cw;
    // Room left for typing IN and OUT once something of this width is added.
    let fits = |used: f32, w: f32| !several || r.width() - used - w >= 230.;

    let badge = r.width() >= 460. && fits(used, 68.);
    if badge {
        used += queue_badge(ui, s, r.right() - used, y, 24.0, 1.);
    }
    queue_strip(ui, s, dots, !badge && s.queue.visible());

    // Zoom reset chip whenever timeline is zoomed
    let zoom = s
        .cuts
        .viewport
        .zip(s.current_index.as_ref())
        .filter(|_| r.width() >= 520. && fits(used, 96.))
        .map(|((lo, hi), idx)| {
            let total = idx.len().saturating_sub(1).max(1) as f32;
            let zoom = (total / (hi - lo).max(1.0)).clamp(1.1, 999.0);
            format!("{zoom:.1}×  RESET")
        });
    let (cw, clicked) = passing_chip(
        ui,
        s,
        pos2(r.right() - used, y),
        zoom,
        Chip {
            id: "trim_zoom_chip",
            label: "",
            tip: "RESET ZOOM",
            accent: true,
            chevron: false,
            height: 24.0,
            alpha: 1.0,
        },
    );
    if clicked.is_some() {
        s.cuts.viewport = None;
    }
    used += cw;

    // Compact Undo / Redo icon buttons on wider windows (24px tall matching Row 1, 4px gap)
    let (can_undo, can_redo) = (s.can_undo_trim(), s.can_redo_trim());
    let on = r.width() >= 680. && fits(used, 60.) && (can_undo || can_redo);
    let (t, mut child) = presence(ui, "trim_history", on);
    if t > 0.01 {
        let mut cx = r.right() - used - 12. + (1.0 - t) * 6.0;
        for (id, tip, redo, can) in [
            ("trim_redo_btn", "REDO TRIM", true, can_redo),
            ("trim_undo_btn", "UNDO TRIM", false, can_undo),
        ] {
            let rect = Rect::from_center_size(pos2(cx, y), vec2(24., 24.));
            let lit = anim_bool(child.ctx(), Id::new((id, "can")), can, HOVER_ANIM_SECS);
            let mut slot = child.new_child(egui::UiBuilder::new().max_rect(rect));
            if !can {
                deactivate(&mut slot);
            }
            let alpha = t * egui::lerp(0.35..=1.0, lit);
            let resp = flat_icon_btn(&mut slot, rect, id, alpha, false, |p, c, col| {
                icons::paint_undo_redo(p, c, 14.0, redo, col)
            });
            artcraft_hover_tip(s, slot.ctx(), &resp, id, tip);
            if resp.clicked() {
                s.undo_trim(redo);
            }
            cx -= 28.0;
        }
        used += 60.0 * t;
    }

    used
}

pub(super) fn thumbnail(
    ui: &egui::Ui,
    s: &mut AppState,
    x: f32,
    bottom: f32,
    secs: f64,
    alpha: f32,
    mark: Option<&str>,
) {
    let ctx = ui.ctx();
    let texture = s.preview(ctx, secs);
    s.hover_timeline(secs);
    let p = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("thumbnail")));
    let title = s
        .snapshot
        .chapters
        .iter()
        .rev()
        .find(|c| c.start_secs <= secs)
        .map(|c| c.title.as_str());
    let time = if let Some(mark) = mark {
        format!(
            "{mark}  {}",
            format_micros_hms_ms((secs * 1e6).round() as i64)
        )
    } else {
        format_secs_compact(secs)
    };
    let screen = ctx.screen_rect();
    let w = 176.;
    let text_h = if title.is_some() { 44. } else { 24. };
    let image_h = if s.is_audio_only() {
        0.
    } else {
        (bottom - text_h - 16.).clamp(0., 100.)
    };
    let h = text_h + image_h;
    let center = x.clamp(w / 2. + 8., screen.right() - w / 2. - 8.);
    let r = Rect::from_min_size(
        pos2(center - w / 2., bottom - h + (1. - alpha) * 3.),
        vec2(w, h),
    );
    p.rect_filled(r, 0., with_alpha(BG_RAISED, alpha));
    p.rect_stroke(
        r,
        0.,
        Stroke::new(1.0_f32, with_alpha(LINE_STRONG, alpha)),
        StrokeKind::Inside,
    );
    if let Some(tex) = texture
        && image_h > 10.
    {
        let img = tex.size_vec2();
        let size = img * ((image_h - 4.) / img.y).min((w - 8.) / img.x);
        let rect = Rect::from_center_size(pos2(center, r.top() + 4. + (image_h - 4.) / 2.), size);
        p.image(
            tex.id(),
            rect,
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            with_alpha(Color32::WHITE, alpha),
        );
        if s.previews.placeholder && !s.previews.close && image_h > 32. {
            let badge = Rect::from_min_size(rect.min + vec2(3., 3.), vec2(58., 16.));
            p.rect_filled(badge, 0., with_alpha(Color32::BLACK, alpha * 0.82));
            p.text(
                badge.center(),
                Align2::CENTER_CENTER,
                "KEYFRAME",
                mono(T_TEXT),
                with_alpha(Color32::WHITE, alpha),
            );
        }
    } else if image_h > 32. {
        let middle = pos2(center, r.top() + image_h / 2.);
        if s.previews.unavailable {
            p.text(
                middle,
                Align2::CENTER_CENTER,
                "FRAME UNAVAILABLE",
                mono(T_TEXT),
                with_alpha(INK_MUTED, alpha),
            );
        } else {
            // Keep the thumbnail footprint fixed while a new frame decodes.
            for dx in [-6., 0., 6.] {
                p.rect_filled(
                    Rect::from_center_size(middle + vec2(dx, 0.), vec2(2., 2.)),
                    0.,
                    with_alpha(INK_MUTED, alpha),
                );
            }
        }
    }
    let footer_top = r.top() + image_h;
    if let Some(t) = title {
        let time_g = p.layout_no_wrap(time, mono(T_TEXT), with_alpha(INK_PRIMARY, alpha));
        let mut title_job = egui::text::LayoutJob::simple_singleline(
            t.to_uppercase(),
            mono(T_TEXT),
            with_alpha(INK_MUTED, alpha),
        );
        title_job.wrap.max_width = w - 16.0;
        title_job.wrap.max_rows = 1;
        title_job.wrap.break_anywhere = true;
        let title_g = p.layout_job(title_job);
        let gap = 4.0;
        let stack_h = time_g.size().y + gap + title_g.size().y;
        let y0 = footer_top + (text_h - stack_h) * 0.5;
        p.galley(
            pos2(center - time_g.size().x * 0.5, y0),
            time_g.clone(),
            with_alpha(INK_PRIMARY, alpha),
        );
        let clip = r.shrink(6.);
        p.with_clip_rect(clip).galley(
            pos2(center - title_g.size().x * 0.5, y0 + time_g.size().y + gap),
            title_g,
            with_alpha(INK_MUTED, alpha),
        );
    } else {
        p.text(
            pos2(center, footer_top + text_h * 0.5),
            Align2::CENTER_CENTER,
            time,
            mono(T_TEXT),
            with_alpha(INK_PRIMARY, alpha),
        );
    }
}

pub(super) fn compact(ctx: &egui::Context, s: &mut AppState, screen: Rect) -> bool {
    let pip_vis = if s.player.compact {
        ((s.pip_alpha - 0.2) / 0.8).clamp(0.0, 1.0)
    } else {
        s.pip_alpha
    };
    let a = (s.hud_alpha * pip_vis).clamp(0.0, 1.0);
    if a <= 0.01 {
        return false;
    }
    let r = centered_panel(
        pos2(screen.center().x, screen.bottom() - 28.),
        vec2(156., 36.),
    )
    .translate(vec2(0., (1. - a) * 6.));
    egui::Area::new(Id::new("compact"))
        .fade_in(false)
        .fixed_pos(r.min)
        .interactable(s.player.compact)
        .order(Order::Middle)
        .show(ctx, |ui| {
            ui.multiply_opacity(a);
            if !s.player.compact {
                deactivate(ui);
            }
            let _ = ui.allocate_exact_size(r.size(), Sense::hover());
            ui.painter().rect_filled(r, 0., BG_RAISED);
            ui.painter()
                .rect_stroke(r, 0., Stroke::new(1.0_f32, LINE_STRONG), StrokeKind::Inside);
            let play = Rect::from_min_size(r.min + vec2(4., 4.), vec2(32., 28.));
            let playing = s.snapshot.state == PlaybackState::Playing;
            let p_resp = flat_icon_btn(ui, play, "mini_play", 1., false, |p, c, col| {
                if playing {
                    icons::paint_pause(p, c, 14., col)
                } else {
                    icons::paint_play(p, c, 14., col)
                }
            });
            artcraft_hover_tip(
                s,
                ctx,
                &p_resp,
                "osc_play",
                if playing { "PAUSE" } else { "PLAY" },
            );
            if p_resp.clicked() {
                s.toggle_play_pause()
            }
            let m_resp = flat_icon_btn(
                ui,
                play.translate(vec2(36., 0.)),
                "mini_mute",
                1.,
                false,
                |p, c, col| {
                    icons::paint_volume(p, c, 16., s.snapshot.muted, s.volume_percent(), col)
                },
            );
            artcraft_hover_tip(
                s,
                ctx,
                &m_resp,
                "osc_mute",
                if s.snapshot.muted { "UNMUTE" } else { "MUTE" },
            );
            if m_resp.clicked() {
                s.send_cmd(PlaybackCommand::SetMute(!s.snapshot.muted))
            }
            let ret_resp = artcraft_secondary_btn_at(
                ui,
                Rect::from_min_size(r.min + vec2(76., 4.), vec2(76., 28.)),
                "mini_return",
                "RETURN",
                true,
            );
            artcraft_hover_tip(s, ctx, &ret_resp, "pip", "RETURN TO PLAYER");
            if ret_resp.clicked() {
                s.player.compact = false;
            }
        });
    ctx.input(|i| i.pointer.hover_pos().is_some_and(|p| r.contains(p)))
}
