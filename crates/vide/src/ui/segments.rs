//! Segments on the trim timeline and in their list.
use super::*;
use crate::state::Segment;

const OPEN_SECS: f32 = 0.135;
const CLOSE_SECS: f32 = 0.12;
/// Narrower gaps have no room for the add plate next to the handles.
const MIN_PLATE_GAP: f32 = 40.0;
const ROWS_VISIBLE: f32 = 7.0;
/// Everything below the rows in the list.
const LIST_FOOTER_H: f32 = 3.0 * S_XS + 3.0 * H_BAR_BTN + 21.0;

/// How a segment is painted right now. One that was removed stays here until it has faded.
#[derive(Clone)]
pub(super) struct Look {
    pub seg: Segment,
    number: usize,
    live: bool,
    /// Painted ends, as fractions of the whole video.
    ends: [f32; 2],
    /// Reach of each end towards a touching neighbour: 1 covers the half frame between them.
    reach: [f32; 2],
    shown: f32,
    active: f32,
    include: f32,
    hover: f32,
    seam: f32,
    /// Growth since it appeared: its number and its row in the list.
    row: f32,
}

#[derive(Clone, Default)]
pub(super) struct Looks {
    pass: u64,
    pub list: Vec<Look>,
    /// 0 with a single segment, which paints exactly like a plain selection.
    several: f32,
    plates: Vec<([usize; 2], f32)>,
}

fn key() -> Id {
    Id::new("segment_looks")
}

pub(super) fn clear(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<Looks>(key()));
}

/// Move `v` towards `to`, crossing 0..1 in `secs`. Returns whether it is still moving.
fn step(v: &mut f32, to: f32, secs: f32, dt: f32) -> bool {
    let d = dt / secs;
    *v = if *v < to {
        (*v + d).min(to)
    } else {
        (*v - d).max(to)
    };
    *v != to
}

/// The handles' own glide (`smooth_scrubber`), so an edge never leaves its handle.
fn glide(v: &mut f32, to: f32, tau: f32, dt: f32) -> bool {
    *v += (to - *v) * (1.0 - (-dt / tau).exp());
    if (to - *v).abs() <= SCRUBBER_EPS {
        *v = to;
    }
    *v != to
}

/// What the pointer is over on the timeline.
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Hover {
    pub segment: Option<u32>,
    pub gap: Option<[usize; 2]>,
}

impl Looks {
    /// Advance every running motion by one frame. Without `hover`, only when the timeline has
    /// not already done so.
    pub fn update(ctx: &egui::Context, s: &AppState, hover: Option<Hover>) -> Looks {
        let mut looks = ctx.data(|d| d.get_temp::<Looks>(key())).unwrap_or_default();
        let pass = ctx.cumulative_pass_nr();
        if hover.is_none() && looks.pass + 1 >= pass && !looks.list.is_empty() {
            return looks;
        }
        looks.pass = pass;
        looks.advance(ctx, s, hover.unwrap_or_default());
        ctx.data_mut(|d| d.insert_temp(key(), looks.clone()));
        looks
    }

    fn advance(&mut self, ctx: &egui::Context, s: &AppState, hover: Hover) {
        let dt = frame_dt(ctx, 0.033);
        let max = s
            .current_index
            .as_ref()
            .map_or(1, |i| i.len().saturating_sub(1).max(1)) as f32;
        let dragging = ctx
            .dragged_id()
            .is_some_and(|id| id == Id::new("trim_in_handle") || id == Id::new("trim_out_handle"));
        let tau = if dragging {
            SCRUBBER_TAU_DRAG
        } else {
            SCRUBBER_TAU_CLICK
        };
        let segments = &s.cuts.segments;
        let first = self.list.is_empty();
        let mut old = std::mem::take(&mut self.list);
        let before: Vec<_> = old
            .iter()
            .map(|l| (l.seg.first, l.seg.last, l.shown, l.active))
            .collect();
        let mut moving = false;

        for (i, seg) in segments.iter().enumerate() {
            let several = s.cuts.several();
            let active = seg.id == s.cuts.active;
            let on = if seg.include || !several { 1.0 } else { 0.0 };
            let ends = [seg.first as f32 / max, seg.last as f32 / max];
            let touches = [
                i > 0 && segments[i - 1].last + 1 == seg.first,
                segments.get(i + 1).is_some_and(|n| n.first == seg.last + 1),
            ]
            .map(|t| if t { 1.0 } else { 0.0 });
            let mut look = match old.iter().position(|l| l.seg.id == seg.id) {
                Some(at) => old.remove(at),
                None => {
                    // The right half of a split was already on screen as part of the left.
                    let parent = before
                        .iter()
                        .find(|p| p.2 > 0.0 && p.0 <= seg.first && p.1 >= seg.last);
                    let (shown, active) = match parent {
                        Some(p) => (p.2, p.3),
                        None if first => (1.0, if active { 1.0 } else { 0.0 }),
                        None => (0.0, 0.0),
                    };
                    let grown = if first { 1.0 } else { 0.0 };
                    Look {
                        seg: seg.clone(),
                        number: i + 1,
                        live: true,
                        ends,
                        reach: touches,
                        shown,
                        active,
                        include: on,
                        hover: 0.0,
                        seam: grown * touches[0],
                        row: grown,
                    }
                }
            };
            look.number = i + 1;
            look.live = true;
            if active {
                for side in 0..2 {
                    moving |= glide(&mut look.ends[side], ends[side], tau, dt);
                    moving |= step(&mut look.reach[side], touches[side], OPEN_SECS, dt);
                }
            } else {
                look.ends = ends;
                look.reach = touches;
            }
            moving |= step(&mut look.shown, 1.0, OPEN_SECS, dt);
            moving |= step(&mut look.row, 1.0, OPEN_SECS, dt);
            moving |= step(&mut look.seam, touches[0], OPEN_SECS, dt);
            moving |= step(&mut look.include, on, HOVER_ANIM_SECS, dt);
            moving |= step(
                &mut look.active,
                if active { 1.0 } else { 0.0 },
                HOVER_ANIM_SECS,
                dt,
            );
            moving |= step(
                &mut look.hover,
                if hover.segment == Some(seg.id) {
                    1.0
                } else {
                    0.0
                },
                HOVER_ANIM_SECS,
                dt,
            );
            look.seg = seg.clone();
            self.list.push(look);
        }

        for mut gone in old {
            gone.live = false;
            gone.hover = 0.0;
            let fading = step(&mut gone.shown, 0.0, CLOSE_SECS, dt);
            step(&mut gone.active, 0.0, HOVER_ANIM_SECS, dt);
            step(&mut gone.seam, 0.0, OPEN_SECS, dt);
            if step(&mut gone.row, 0.0, OPEN_SECS, dt) || fading {
                moving = true;
                let at = self.list.partition_point(|l| l.seg.first < gone.seg.first);
                self.list.insert(at, gone);
            }
        }

        let several = if s.cuts.several() { 1.0 } else { 0.0 };
        if first {
            self.several = several;
        }
        moving |= step(&mut self.several, several, OPEN_SECS, dt);

        if let Some(gap) = hover.gap
            && !self.plates.iter().any(|(g, _)| *g == gap)
        {
            self.plates.push((gap, 0.0));
        }
        self.plates.retain_mut(|(gap, a)| {
            let open = hover.gap == Some(*gap);
            let secs = if open { HOVER_ANIM_SECS } else { CLOSE_SECS };
            moving |= step(a, if open { 1.0 } else { 0.0 }, secs, dt);
            *a > 0.0 || open
        });
        if moving {
            ctx.request_repaint();
        }
    }

    /// Opacity of the waveform at a fraction of the video. Removed footage is dimmed.
    pub fn wave(&self, at: f32, half_frame: f32) -> f32 {
        let kept = self
            .list
            .iter()
            .filter(|l| {
                let (a, b) = l.span(half_frame);
                (a..=b).contains(&at)
            })
            .map(|l| l.shown * l.include)
            .fold(0.0, f32::max);
        1.0 - 0.68 * ease_out_cubic(self.several) * (1.0 - kept)
    }
}

impl Look {
    fn span(&self, half_frame: f32) -> (f32, f32) {
        (
            self.ends[0] - half_frame * self.reach[0],
            self.ends[1] + half_frame * self.reach[1],
        )
    }
}

/// Fills, edges, seams and numbers, below the playhead and the handles.
pub(super) fn paint(
    painter: &egui::Painter,
    track: Rect,
    looks: &Looks,
    half_frame: f32,
    handle_w: f32,
    project: impl Fn(f32) -> f32,
) {
    let x = |norm: f32| track.min.x + track.width() * project(norm).clamp(0.0, 1.0);
    let several = ease_out_cubic(looks.several);
    // Where the active segment glides over others, it paints alone; two fills would add up.
    let top = looks
        .list
        .iter()
        .filter(|l| l.live && l.shown >= 1.0 && l.active > 0.0)
        .max_by(|a, b| a.active.total_cmp(&b.active));
    let covered = top.map(|l| {
        let (a, b) = l.span(half_frame);
        (l.seg.id, x(a), x(b))
    });
    for l in &looks.list {
        let (a, b) = l.span(half_frame);
        if project(b) <= 0.0 || project(a) >= 1.0 {
            continue;
        }
        let shown = ease_out_cubic(l.shown);
        let lit = ease_hover(l.active).max(0.5 * ease_hover(l.hover));
        let fill = with_alpha(ACCENT, (0.17 + 0.13 * lit) * shown * l.include);
        let edge = with_alpha(
            lerp_color(INK_FAINT, ACCENT, l.include),
            (0.6 + 0.4 * lit) * shown,
        );
        let part = |x0: f32, x1: f32| {
            painter.rect_filled(
                Rect::from_min_max(pos2(x0, track.min.y), pos2(x1, track.max.y)),
                0.0,
                fill,
            );
            for y in [track.min.y + 1.0, track.max.y - 1.0] {
                painter.line_segment([pos2(x0, y), pos2(x1, y)], Stroke::new(2.0_f32, edge));
            }
        };
        let (x0, x1) = (x(a), x(b).max(x(a) + 2.0));
        match covered {
            Some((id, c0, c1)) if id != l.seg.id && c0 < x1 && c1 > x0 => {
                if c0 > x0 {
                    part(x0, c0);
                }
                if c1 < x1 {
                    part(c1, x1);
                }
            }
            _ => part(x0, x1),
        }
    }
    for (i, l) in looks.list.iter().enumerate() {
        let (a, b) = l.span(half_frame);
        let at = project(a);
        if l.seam > 0.0 && (0.0..=1.0).contains(&at) {
            painter.rect_filled(
                Rect::from_center_size(
                    pos2(x(a), track.center().y),
                    vec2(2.0 * ease_out_cubic(l.seam), track.height()),
                ),
                0.0,
                BG_SUNKEN,
            );
        }
        // The number stays in view while a zoomed segment starts left of the timeline.
        // Its own IN handle and a touching neighbour's OUT handle both cover its first pixels.
        let before = i.checked_sub(1).map(|i| &looks.list[i]);
        let handle = l.active.max(before.map_or(0.0, |p| p.active * p.reach[1]));
        let beside_handle = ease_hover(handle) * handle_w * 0.5;
        let room = x(b) - x(a);
        let fits = project(b) > 0.0
            && at < 1.0
            && room >= 26.0 + if l.active > 0.5 { handle_w } else { 0.0 };
        let fit = anim_bool(
            painter.ctx(),
            Id::new(("segment_number", l.seg.id)),
            fits && l.live,
            HOVER_ANIM_SECS,
        );
        let alpha = several * ease_out_cubic(l.shown.min(l.row)) * ease_hover(fit);
        if alpha > 0.01 {
            let ink = if l.include > 0.5 {
                INK_PRIMARY
            } else {
                INK_FAINT
            };
            let text =
                painter.layout_no_wrap(l.number.to_string(), mono(T_TEXT), with_alpha(ink, alpha));
            let plate = Rect::from_min_size(
                pos2((x(a) + 2.0 + beside_handle).round(), track.min.y + 4.0),
                vec2((text.size().x + 6.0).max(12.0).ceil(), 12.0),
            );
            painter.rect_filled(plate, 0.0, with_alpha(BG_SUNKEN, alpha));
            painter.galley(
                plate.center() - text.size() * 0.5,
                text,
                with_alpha(ink, alpha),
            );
        }
    }
}

/// The visible part of a gap on screen, when it has room for the add plate.
pub(super) fn plate_rect(
    track: Rect,
    gap: [usize; 2],
    project: impl Fn(usize) -> f32,
) -> Option<Rect> {
    let x = |i| track.min.x + track.width() * project(i).clamp(0.0, 1.0);
    let (a, b) = (x(gap[0]), x(gap[1]));
    (b - a >= MIN_PLATE_GAP).then(|| {
        Rect::from_center_size(
            pos2(((a + b) * 0.5).round(), track.center().y),
            vec2(16.0, 16.0),
        )
    })
}

/// The `+` that brings removed footage back as a new segment.
pub(super) fn add_plates(
    ui: &mut egui::Ui,
    s: &mut AppState,
    track: Rect,
    looks: &Looks,
    open: Option<&egui::Response>,
    project: impl Fn(usize) -> f32 + Copy,
) {
    for &(gap, a) in &looks.plates {
        let Some(rect) = plate_rect(track, gap, project) else {
            continue;
        };
        let hovered = open.is_some_and(|r| r.hovered() && r.rect.center() == rect.center());
        let t = ease_hover(anim_bool(
            ui.ctx(),
            Id::new(("add_plate_h", gap)),
            hovered,
            HOVER_ANIM_SECS,
        ));
        let a = ease_out_quad(a);
        let p = ui.painter();
        p.rect_filled(
            rect,
            0.0,
            with_alpha(lerp_color(BG_SUNKEN, INVERT_BG, t), a),
        );
        p.rect_stroke(
            rect,
            0.0,
            Stroke::new(
                1.0_f32,
                with_alpha(lerp_color(LINE_STRONG, INVERT_BG, t), a),
            ),
            StrokeKind::Inside,
        );
        icons::paint_plus(
            p,
            rect.center(),
            with_alpha(lerp_color(INK_PRIMARY, INVERT_FG, t), a),
        );
    }
    if let Some(resp) = open {
        resp.clone().artcraft_tip("NEW SEGMENT");
        if resp.clicked()
            && let Some((gap, _)) = looks
                .plates
                .iter()
                .find(|(g, _)| plate_rect(track, *g, project).is_some_and(|r| r == resp.rect))
        {
            note_control_click(ui.ctx());
            s.add_segment((gap[0], gap[1]));
        }
    }
}

/// `00:01.000 – 00:05.000`, with hours only when the video needs them.
fn times(s: &AppState, seg: &Segment) -> String {
    let at = |f| {
        let idx = s.current_index.as_ref()?;
        crate::state::pb_micros(idx, f, s.playback_origin_us)
    };
    match (at(seg.first), at(seg.last)) {
        (Some(a), Some(b)) => {
            let (a, b) = (format_micros_hms_ms(a), format_micros_hms_ms(b));
            match (a.strip_prefix("00:"), b.strip_prefix("00:")) {
                (Some(a), Some(b)) => format!("{a} – {b}"),
                _ => format!("{a} – {b}"),
            }
        }
        _ => format!("#{} – #{}", seg.first + 1, seg.last + 1),
    }
}

pub(super) fn list(ui: &mut egui::Ui, s: &mut AppState, w: f32) {
    let us = s.export_us();
    let title = format!("SEGMENTS  /  {}", format_micros_hms_ms(us));
    menus::page_header(ui, s, &title, w, ActivePopover::Cuts);

    let looks = Looks::update(ui.ctx(), s, None);
    let pitch = H_BAR_BTN + S_XS;
    // The rows alone scroll, in the gutter beside them; on a short window fewer are in view, and
    // on a very short one the whole page scrolls instead.
    let rows: f32 = looks
        .list
        .iter()
        .map(|l| pitch * ease_out_cubic(l.row))
        .sum();
    let room = ui.available_height() - LIST_FOOTER_H;
    let height = if room < pitch * 2.0 {
        rows
    } else {
        rows.min(pitch * (room / pitch).floor().min(ROWS_VISIBLE))
    };
    let (rect, _) = ui.allocate_exact_size(vec2(w, height), Sense::hover());
    let lane = Rect::from_min_size(rect.min, vec2(w + SCROLL_GUTTER, height));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(lane));
    // A scroll area shows 3 px more than its height, which would be the edge of the next row.
    child.set_clip_rect(child.clip_rect().intersect(lane));
    menu_scroll(&child, "segment_rows", false)
        .auto_shrink([false, false])
        .max_height(height)
        .min_scrolled_height(height)
        .show(&mut child, |ui| {
            ui.set_max_width(w);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            for look in &looks.list {
                row(ui, s, look, w, pitch);
            }
        });

    ui.add_space(S_XS);
    let (r, _) = ui.allocate_exact_size(vec2(w, H_BAR_BTN), Sense::hover());
    let half = (w - S_XS) * 0.5;
    let split = Rect::from_min_size(r.min, vec2(half, H_BAR_BTN));
    let add = Rect::from_min_size(pos2(r.max.x - half, r.min.y), vec2(half, H_BAR_BTN));
    if labelled(
        ui,
        split,
        "list_split",
        "SPLIT HERE",
        s.can_split(),
        icons::paint_split,
    )
    .artcraft_tip("SPLIT AT PLAYHEAD")
    .clicked()
    {
        s.split_segment();
    }
    let gap = s.next_gap().is_some();
    if labelled(ui, add, "list_add", "NEW SEGMENT", gap, icons::paint_plus)
        .artcraft_tip(if gap { "FILL NEXT GAP" } else { "TRIM FIRST" })
        .clicked()
    {
        s.fill_next_gap();
    }

    ui.add_space(10.0);
    draw_hairline(ui, w);
    ui.add_space(10.0);
    if artcraft_primary_btn(ui, "QUICK EXPORT", us > 0, vec2(w, H_BAR_BTN)).clicked() {
        s.active_popover = ActivePopover::None;
        s.quick_export();
    }
    ui.add_space(S_XS);
    if artcraft_secondary_btn(ui, "START OVER", s.can_start_over(), vec2(w, H_BAR_BTN))
        .artcraft_tip("KEEP WHOLE VIDEO")
        .clicked()
    {
        s.start_over();
    }
}

fn labelled(
    ui: &mut egui::Ui,
    rect: Rect,
    id: &str,
    label: &str,
    enabled: bool,
    icon: fn(&egui::Painter, Pos2, Color32),
) -> egui::Response {
    artcraft_secondary_icon_btn_at(ui, rect, id, enabled, |p, r, fg| {
        let g = p.layout_no_wrap(label.to_owned(), mono(T_TEXT), fg);
        let x0 = r.center().x - (16.0 + 6.0 + g.size().x) * 0.5;
        icon(p, pos2(x0 + 8.0, r.center().y), fg);
        p.galley(pos2(x0 + 22.0, r.center().y - g.size().y * 0.5), g, fg);
    })
}

fn row(ui: &mut egui::Ui, s: &mut AppState, look: &Look, w: f32, pitch: f32) {
    let grown = ease_out_cubic(look.row);
    let (slot, _) = ui.allocate_exact_size(vec2(w, pitch * grown), Sense::hover());
    let r = Rect::from_min_size(slot.min, vec2(w, H_BAR_BTN));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("segment_row", look.seg.id))
            .max_rect(r),
    );
    let ui = &mut child;
    ui.set_clip_rect(ui.clip_rect().intersect(slot));
    ui.multiply_opacity(grown);
    if !look.live {
        deactivate(ui);
    }
    let seg = &look.seg;
    let several = s.cuts.several();
    let active = look.live && seg.id == s.cuts.active;

    // Follow the segment picked on the timeline.
    let seen = Id::new("segment_row_seen");
    if active && ui.data(|d| d.get_temp::<u32>(seen)) != Some(seg.id) {
        ui.data_mut(|d| d.insert_temp(seen, seg.id));
        ui.scroll_to_rect(r, None);
    }

    let on = seg.include || !several;
    let check = artcraft_secondary_btn_at(
        ui,
        Rect::from_min_size(r.min, vec2(H_BAR_BTN, H_BAR_BTN)),
        &format!("segment-on-{}", seg.id),
        if on { "✓" } else { "" },
        several,
    )
    .artcraft_tip(if on { "INCLUDED" } else { "SKIPPED" });
    if check.clicked() {
        s.include_segment(seg.id, !seg.include);
    }

    let number = format!("SEGMENT {}", look.number);
    let name = seg.name.as_deref().unwrap_or(&number).to_uppercase();
    let inner = Rect::from_min_size(r.min + vec2(pitch, 0.0), vec2(w - pitch * 2.0, H_BAR_BTN));
    let mut slot = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    let focus = Id::new("segment_name_focus");
    if s.cuts
        .renaming
        .as_ref()
        .is_some_and(|(id, _)| *id == seg.id)
    {
        rename(&mut slot, s, &number, inner.width(), focus);
    } else {
        let at = times(s, seg);
        let resp = artcraft_detail_row_h(
            &mut slot,
            ("segment", seg.id),
            &name,
            &at,
            active,
            inner.width(),
            H_BAR_BTN,
        )
        .artcraft_tip(if active { "RENAME" } else { "EDIT" });
        if resp.clicked() {
            if active {
                s.cuts.renaming = Some((seg.id, seg.name.clone().unwrap_or_default()));
                slot.data_mut(|d| d.insert_temp(focus, true));
            } else {
                s.go_to_segment(seg.id);
            }
        }
    }

    let gone = artcraft_secondary_btn_at(
        ui,
        Rect::from_min_size(
            r.right_top() - vec2(H_BAR_BTN, 0.0),
            vec2(H_BAR_BTN, H_BAR_BTN),
        ),
        &format!("segment-delete-{}", seg.id),
        "X",
        several,
    )
    .artcraft_tip("DELETE SEGMENT");
    if gone.clicked() {
        s.remove_segment(seg.id);
    }
}

/// The name edits in place: Enter or a click elsewhere keeps it, Escape does not.
fn rename(ui: &mut egui::Ui, s: &mut AppState, hint: &str, w: f32, focus: Id) {
    let Some((_, text)) = &mut s.cuts.renaming else {
        return;
    };
    // Same ink position as the row's label, so only the box changes.
    let (r, _) = ui.allocate_exact_size(vec2(w, H_BAR_BTN), Sense::hover());
    ui.painter().rect_filled(r, 0.0, BG_SUNKEN);
    ui.painter()
        .rect_stroke(r, 0.0, Stroke::new(1.0_f32, ACCENT), StrokeKind::Inside);
    let resp = ui.put(
        r.shrink2(vec2(10.0, 2.0)),
        egui::TextEdit::singleline(text)
            .id(Id::new("segment_name"))
            .font(mono(T_TEXT))
            .hint_text(
                egui::RichText::new(hint)
                    .font(mono(T_TEXT))
                    .color(INK_FAINT),
            )
            .text_color(INK_STRONG)
            .frame(false)
            .margin(0.0)
            .vertical_align(Align::Center)
            .desired_width(w - 20.0),
    );
    if ui.data_mut(|d| d.remove_temp::<bool>(focus)).is_some() {
        resp.request_focus();
        if let Some(mut edit) = egui::TextEdit::load_state(ui.ctx(), resp.id) {
            use egui::text::{CCursor, CCursorRange};
            edit.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(0),
                CCursor::new(text.chars().count()),
            )));
            edit.store(ui.ctx(), resp.id);
        }
    } else if resp.lost_focus() {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            s.cuts.renaming = None;
        } else {
            s.finish_segment_name();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::landing_tests::trim_test_state;
    use super::*;

    /// Its name and how to open it.
    type Page = (String, Box<dyn Fn(&mut Rig)>);
    type Filled = Vec<(Rect, Color32)>;

    struct Rig {
        ctx: egui::Context,
        s: AppState,
        t: f64,
        screen: Rect,
        shapes: Vec<egui::epaint::ClippedShape>,
    }

    impl Rig {
        fn new(w: f32) -> Self {
            Self::sized(w, 540.0)
        }

        fn sized(w: f32, h: f32) -> Self {
            let ctx = egui::Context::default();
            apply_artcraft_theme(&ctx);
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(w, h));
            let mut rig = Self {
                ctx,
                s: trim_test_state(),
                t: 0.0,
                screen,
                shapes: vec![],
            };
            rig.settle();
            rig
        }

        /// Draw one frame; whether anything asked for another one right away.
        fn frame(&mut self, events: Vec<egui::Event>) -> bool {
            self.t += 1.0 / 60.0;
            let out = self.ctx.run(
                egui::RawInput {
                    screen_rect: Some(self.screen),
                    time: Some(self.t),
                    predicted_dt: 1.0 / 60.0,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, &mut self.s);
                },
            );
            self.s.seek_display_lock = None;
            self.shapes = out.shapes;
            out.viewport_output[&egui::ViewportId::ROOT]
                .repaint_delay
                .is_zero()
        }

        fn settle(&mut self) {
            for _ in 0..90 {
                if !self.frame(vec![]) {
                    return;
                }
            }
            panic!("still animating after 1.5 s");
        }

        fn click(&mut self, pos: Pos2) {
            self.frame(vec![egui::Event::PointerMoved(pos)]);
            self.frame(vec![]);
            for pressed in [true, false] {
                self.frame(vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                }]);
            }
        }

        fn rect(&self, id: Id) -> Rect {
            self.ctx.read_response(id).expect("on screen").rect
        }

        fn button(&self, id: &str) -> Rect {
            self.rect(Id::new(("sec_btn", id)))
        }

        fn track_x(&self, frame: usize) -> Pos2 {
            let r = self.rect(Id::new("trim_track_scrub"));
            pos2(r.min.x + r.width() * frame as f32 / 299.0, r.center().y)
        }

        fn parts(&self) -> Vec<(usize, usize)> {
            self.s
                .cuts
                .segments
                .iter()
                .map(|s| (s.first, s.last))
                .collect()
        }
    }

    /// Every tip waits out the dwell, rises once, holds, and fades when the pointer leaves, on the
    /// first visit and on later ones.
    #[test]
    fn hover_tips_never_flash_and_always_fade_out() {
        let mut r = Rig::new(960.0);
        r.s.set_marks((100, 299));
        r.settle();
        let shown = |r: &Rig| {
            r.ctx
                .data(|d| d.get_temp::<Tips>(Id::new("hover_tips")))
                .map_or(0.0, |t| t.list.iter().map(|t| t.shown).fold(0.0, f32::max))
        };
        let away = pos2(480.0, 150.0);
        let plate = r.track_x(50);
        r.frame(vec![egui::Event::PointerMoved(plate)]);
        r.frame(vec![]);
        for (what, pos) in [
            ("track", r.track_x(220)),
            ("duration", r.rect(Id::new("trim_dur")).center()),
            (
                "time field",
                r.rect(Id::new(("trim_time", 0usize))).center(),
            ),
            ("button", r.button("trim_split").center()),
            ("add plate", r.rect(Id::new("trim_add_segment")).center()),
        ] {
            for visit in 0..3 {
                r.frame(vec![egui::Event::PointerMoved(away)]);
                for _ in 0..40 {
                    r.frame(vec![]);
                }
                assert_eq!(shown(&r), 0.0, "{what} {visit}: gone");

                r.frame(vec![egui::Event::PointerMoved(pos)]);
                for _ in 0..46 {
                    assert_eq!(shown(&r), 0.0, "{what} {visit}: flashed before the dwell");
                    r.frame(vec![]);
                }
                let mut last = 0.0;
                for _ in 0..20 {
                    assert!(shown(&r) >= last, "{what} {visit}: dipped");
                    last = shown(&r);
                    r.frame(vec![]);
                }
                assert_eq!(last, 1.0, "{what} {visit}: open");

                r.frame(vec![egui::Event::PointerMoved(away)]);
                r.frame(vec![]);
                let fading = shown(&r);
                assert!((0.1..1.0).contains(&fading), "{what} {visit}: {fading}");
            }
        }
        // A click puts the tip away until the pointer has left.
        r.click(r.button("trim_set_in").center());
        for _ in 0..80 {
            r.frame(vec![]);
        }
        assert_eq!(shown(&r), 0.0);
    }

    #[test]
    fn the_buttons_beside_quick_export_stand_one_gap_apart() {
        let mut r = Rig::new(1280.0);
        r.s.snapshot.position_secs = 5.0;
        r.s.split_segment();
        r.s.queue.results = [crate::state::ResultRow {
            path: "clip.mp4".into(),
            status: "Exported".into(),
            retry: Option::None,
            range: String::new(),
        }]
        .into();
        r.settle();
        let row = [
            r.rect(Id::new("jobs")),
            r.rect(Id::new(("chip", "segments_chip"))),
            r.button("quick_export"),
            r.button("cut_actions"),
        ];
        for pair in row.windows(2) {
            assert_eq!(pair[1].left() - pair[0].right(), TRIM_BTN_GAP, "{row:?}");
        }
    }

    /// The side arrows and the volume wait like every other tip, and less right after another one. A value being changed does not.
    #[test]
    fn arrows_and_volume_use_the_same_tips() {
        let mut r = Rig::new(960.0);
        r.s.trim_mode = false;
        r.s.trim_anim = 0.0;
        r.s.next_tooltip_upper = Some("NEXT.MP4".into());
        r.s.right_arrow_alpha = 1.0;
        r.settle();
        let tip = |r: &Rig| {
            let tips = r.ctx.data(|d| d.get_temp::<Tips>(Id::new("hover_tips")));
            let open = tips.map_or(vec![], |t| t.list);
            open.iter().find(|t| t.shown > 0.0).map(|t| t.text.clone())
        };
        for (id, text, wait) in [
            ("edge_next_btn", "NEXT.MP4", 46),
            ("osc_vol_slider", "%", 10),
        ] {
            let pos = r.rect(Id::new(id)).center();
            r.frame(vec![egui::Event::PointerMoved(pos)]);
            for _ in 0..wait {
                assert_eq!(tip(&r), None, "{id}: before the dwell");
                r.frame(vec![]);
            }
            for _ in 0..12 {
                r.frame(vec![]);
            }
            assert!(tip(&r).is_some_and(|t| t.ends_with(text)), "{id}: open");
            r.frame(vec![egui::Event::PointerMoved(pos2(480.0, 150.0))]);
            for _ in 0..20 {
                r.frame(vec![]);
            }
            assert_eq!(tip(&r), None, "{id}: gone");
        }
        let volume = r.rect(Id::new("osc_vol_slider")).center();
        r.frame(vec![egui::Event::PointerMoved(volume)]);
        r.frame(vec![]);
        r.frame(vec![egui::Event::PointerButton {
            pos: volume,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        }]);
        r.frame(vec![]);
        assert!(tip(&r).is_some(), "volume being dragged");
    }

    /// A highlight left lit when the bar went away must not replay when it comes back.
    #[test]
    fn hidden_controls_come_back_settled() {
        let mut r = Rig::new(960.0);
        let id = Id::new("test_highlight");
        assert_eq!(anim_bool(&r.ctx, id, true, 0.1), 1.0);
        r.frame(vec![]);
        r.frame(vec![]);
        assert_eq!(anim_bool(&r.ctx, id, false, 0.1), 0.0);
        r.frame(vec![]);
        let rising = anim_bool(&r.ctx, id, true, 0.1);
        assert!((0.01..1.0).contains(&rising), "{rising}");
    }

    /// Everything segments can do, with the mouse alone.
    #[test]
    fn every_action_has_a_button() {
        for w in [480.0, 540.0, 960.0] {
            let mut r = Rig::new(w);
            r.s.set_marks((60, 240));
            r.settle();
            // One segment: delete is off.
            r.click(r.button("trim_delete").center());
            assert_eq!(r.parts(), [(60, 240)]);

            r.click(r.track_x(150));
            r.s.snapshot.position_secs = 5.0;
            r.settle();
            r.click(r.button("trim_split").center());
            assert_eq!(r.parts(), [(60, 149), (150, 240)], "{w}");
            r.settle();

            // Pick the first segment on the timeline, then delete it.
            r.click(r.track_x(100));
            assert_eq!(r.s.marks(), (60, 149));
            r.settle();
            r.click(r.button("trim_delete").center());
            assert_eq!(r.parts(), [(150, 240)], "{w}");
            r.settle();

            // The plate in the removed footage brings it back.
            let gap = r.track_x(74);
            r.frame(vec![egui::Event::PointerMoved(gap)]);
            r.frame(vec![]);
            r.click(r.rect(Id::new("trim_add_segment")).center());
            assert_eq!(r.parts(), [(0, 149), (150, 240)], "{w}");
            r.settle();

            // The rest from the list, opened by its chip.
            r.click(r.rect(Id::new(("chip", "segments_chip"))).center());
            assert_eq!(r.s.active_popover, ActivePopover::Segments);
            r.s.rendered_popover = ActivePopover::Segments;
            r.s.popover_alpha = 1.0;
            r.settle();
            r.click(r.button("list_add").center());
            assert_eq!(r.s.cuts.segments.len(), 3);
            r.settle();
            let last = r.s.cuts.segments[2].id;
            r.click(r.button(&format!("segment-delete-{last}")).center());
            assert_eq!(r.parts(), [(0, 149), (150, 240)]);
            r.settle();
            let first = r.s.cuts.segments[0].id;
            r.click(r.button(&format!("segment-on-{first}")).center());
            assert!(!r.s.cuts.segments[0].include);
            r.settle();
        }
    }

    /// Panels painted in one frame, and every text with its brightness.
    fn painted(r: &mut Rig) -> (Filled, Vec<(String, f32)>) {
        fn walk(s: &egui::Shape, rects: &mut Filled, text: &mut Vec<(String, f32)>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, rects, text)),
                egui::Shape::Rect(r) if r.fill.a() > 0 => rects.push((r.rect, r.fill)),
                egui::Shape::Text(t) => {
                    let vertices = t.galley.rows.iter().flat_map(|r| &r.visuals.mesh.vertices);
                    let ink = vertices.map(|v| v.color.g()).max().unwrap_or(0);
                    text.push((t.galley.job.text.clone(), ink as f32 * t.opacity_factor));
                }
                _ => {}
            }
        }
        let (mut rects, mut text) = Default::default();
        r.t += 1.0 / 60.0;
        r.s.update_fades(1.0 / 60.0, true, false, false);
        let out = r.ctx.run(
            egui::RawInput {
                screen_rect: Some(r.screen),
                time: Some(r.t),
                predicted_dt: 1.0 / 60.0,
                ..Default::default()
            },
            |ctx| {
                draw_ui(ctx, &mut r.s);
            },
        );
        for s in &out.shapes {
            walk(&s.shape, &mut rects, &mut text);
        }
        (rects, text)
    }

    #[test]
    fn popovers_never_dip_while_growing_and_close_without_going_dark() {
        let mut r = Rig::new(960.0);
        for _ in 0..20 {
            painted(&mut r);
        }
        let bar_top = 540.0 - 136.0 - S_LG;
        let panel = |rects: &[(Rect, Color32)]| {
            let mut tall = rects.iter().map(|r| r.0).filter(|q| q.height() > 60.0);
            tall.find(|q| (380.0..=400.0).contains(&q.width()) && q.max.x < 959.0)
                .expect("popover")
        };
        r.s.menu(ActivePopover::Segments);
        for _ in 0..20 {
            painted(&mut r);
        }
        assert_eq!(panel(&painted(&mut r).0).bottom(), bar_top - S_SM);
        r.s.snapshot.position_secs = 5.0;
        r.s.split_segment();
        let mut tops = Vec::new();
        for _ in 0..20 {
            let q = panel(&painted(&mut r).0);
            assert!((q.bottom() - (bar_top - S_SM)).abs() < 0.2, "{q:?}");
            tops.push(q.top());
        }
        assert!(tops[0] > tops[19] + 10.0, "grew upwards: {tops:?}");

        let ink = |r: &mut Rig| {
            let (_, text) = painted(r);
            text.into_iter().find(|(t, _)| t == "SPLIT HERE").unwrap().1
        };
        let open = ink(&mut r);
        r.s.active_popover = ActivePopover::None;
        let closing = ink(&mut r);
        assert!(closing < open && closing > open * 0.9, "{open} {closing}");
    }

    /// What closes, or is covered by something opening, fades from where it is.
    #[test]
    fn nothing_leaves_or_turns_around_in_one_step() {
        let mut r = Rig::new(1200.0);
        r.s.trim_mode = false;
        for _ in 0..30 {
            painted(&mut r);
        }
        let ink = |r: &mut Rig, label: &str| {
            let (_, text) = painted(r);
            text.into_iter()
                .find(|(t, _)| t == label)
                .map_or(0.0, |t| t.1)
        };
        // Chips.
        r.s.settings.loop_video = true;
        let rising = ink(&mut r, "LOOP");
        for _ in 0..20 {
            painted(&mut r);
        }
        let full = ink(&mut r, "LOOP");
        assert!(rising < full * 0.7, "{rising} {full}");
        r.s.settings.loop_video = false;
        painted(&mut r);
        let falling = ink(&mut r, "LOOP");
        assert!(falling > 0.0 && falling < full, "{falling} {full}");

        // A dismissed toast.
        r.s.show_toast("HELLO".into(), false, None);
        let toast = r.s.toast.as_mut().unwrap();
        toast.created_at -= std::time::Duration::from_secs(1);
        assert_eq!(toast.alpha(), 1.0);
        painted(&mut r);
        r.s.dismiss_toast();
        let toast = r.s.toast.as_ref().unwrap();
        assert!(toast.closing() && toast.alpha() > 0.9);
        assert!(ink(&mut r, "HELLO") > 0.0);

        // Side arrows, when the settings open over them.
        r.s.next_tooltip_upper = Some("NEXT.MP4".into());
        for _ in 0..20 {
            r.s.update_fades(1.0 / 60.0, false, false, true);
        }
        assert_eq!(r.s.right_arrow_alpha, 1.0);
        r.s.settings_open = true;
        painted(&mut r);
        let arrow = r.ctx.read_response(Id::new("edge_next_btn"));
        assert!(r.s.right_arrow_alpha > 0.5 && arrow.is_some());

        // Any fade that turns around halfway.
        for _ in 0..5 {
            painted(&mut r);
        }
        let before = r.s.settings_alpha;
        r.s.settings_open = false;
        r.s.update_fades(0.001, true, false, false);
        assert!((r.s.settings_alpha - before).abs() < 0.03, "{before}");
        let before = r.s.settings_alpha;
        r.s.settings_open = true;
        r.s.update_fades(0.001, true, false, false);
        assert!((r.s.settings_alpha - before).abs() < 0.03, "{before}");
    }

    /// Saving or copying a frame is confirmed where DUR stands: one text at a time, fading, with
    /// nothing else in the row moving, and only while it is news.
    #[test]
    fn a_captured_frame_is_confirmed_in_place_of_the_duration() {
        const SLOT: [&str; 9] = [
            "DUR",
            "FRAME SAVED",
            "SAVED",
            "FRAME COPIED",
            "COPIED",
            "COULDN'T SAVE FRAME",
            "FAILED",
            "TIME IS INSIDE ANOTHER SEGMENT",
            "INVALID",
        ];
        fn slot(r: &mut Rig) -> Vec<(String, f32)> {
            let mut text = painted(r).1;
            text.retain(|(t, ink)| *ink > 0.0 && SLOT.contains(&t.as_str()));
            text
        }
        fn run(r: &mut Rig) -> (Vec<String>, Vec<f32>) {
            let mut said = Vec::new();
            let mut ink = Vec::new();
            for _ in 0..20 {
                let now = slot(r);
                assert!(now.len() <= 1, "{now:?}");
                for (t, i) in now {
                    ink.push(i);
                    if said.last() != Some(&t) {
                        said.push(t);
                    }
                }
            }
            (said, ink)
        }
        let expire = |r: &mut Rig, ms| {
            r.s.previews.captured.as_mut().unwrap().at -= std::time::Duration::from_millis(ms);
        };
        let mut r = Rig::new(1200.0);
        run(&mut r);
        let marks = |r: &Rig| [0, 1].map(|i| r.rect(Id::new(("trim_time", i))));
        let at = marks(&r);

        r.s.capture_ended(false, None);
        let (said, ink) = run(&mut r);
        assert_eq!(said, ["DUR", "FRAME SAVED"]);
        assert!(ink.iter().any(|i| *i < 60.0), "faded: {ink:?}");
        assert_eq!(marks(&r), at);
        expire(&mut r, 1200);
        assert_eq!(run(&mut r).0, ["FRAME SAVED", "DUR"]);

        r.s.capture_ended(true, None);
        assert_eq!(run(&mut r).0, ["DUR", "FRAME COPIED"]);
        // Over an error about the marks, which is there again afterwards.
        r.s.cuts.error = Some("Time is inside another segment".into());
        run(&mut r);
        expire(&mut r, 1200);
        assert_eq!(
            run(&mut r).0,
            ["FRAME COPIED", "TIME IS INSIDE ANOTHER SEGMENT"]
        );
        r.s.cuts.error = None;
        assert_eq!(run(&mut r).0, ["TIME IS INSIDE ANOTHER SEGMENT", "DUR"]);

        r.s.capture_ended(false, Some("Disk full".into()));
        assert_eq!(run(&mut r).0, ["DUR", "COULDN'T SAVE FRAME"]);
        expire(&mut r, 3000);
        assert_eq!(run(&mut r).0, ["COULDN'T SAVE FRAME"]);
        expire(&mut r, 1000);
        assert_eq!(run(&mut r).0, ["COULDN'T SAVE FRAME", "DUR"]);

        // Old news when the bar comes back.
        r.s.capture_ended(false, None);
        expire(&mut r, 1200);
        assert_eq!(run(&mut r).0, ["DUR"]);

        // Shorter where there is less room, and an icon where a word would be cut off.
        for (width, words) in [(540.0, &["SAVED"][..]), (480.0, &[])] {
            let mut r = Rig::new(width);
            if width == 540.0 {
                r.s.snapshot.position_secs = 5.0;
                r.s.split_segment();
            }
            run(&mut r);
            r.s.capture_ended(false, None);
            assert_eq!(run(&mut r).0, words, "{width}");
        }
    }

    /// The export sheet's error opens its line and closes it again, still saying what it said.
    #[test]
    fn the_export_error_opens_and_closes_its_line() {
        let mut r = Rig::new(960.0);
        r.s.save_sheet_open = true;
        for _ in 0..30 {
            painted(&mut r);
        }
        let look = |r: &mut Rig| {
            let (rects, text) = painted(r);
            let sheet = rects.iter().map(|r| r.0);
            let sheet = sheet.filter(|q| q.height() > 60.0 && (480.0..540.0).contains(&q.width()));
            let ink = text.iter().find(|(t, _)| t == "DISK FULL");
            (
                sheet.map(|q| q.height()).fold(0.0, f32::max),
                ink.map_or(0.0, |t| t.1),
            )
        };
        let (closed, none) = look(&mut r);
        assert!(closed > 60.0 && none == 0.0, "{closed} {none}");
        r.s.sheet_error = Some("Disk full".into());
        look(&mut r);
        let rising = look(&mut r);
        for _ in 0..20 {
            painted(&mut r);
        }
        let open = look(&mut r);
        assert!(open.0 > closed + 10.0, "{open:?} {closed}");
        assert!(rising.0 < open.0 - 1.0 && rising.1 < open.1, "{rising:?}");
        r.s.sheet_error = None;
        look(&mut r);
        let falling = look(&mut r);
        assert!(falling.0 > closed && falling.0 < open.0, "{falling:?}");
        assert!(falling.1 > 0.0 && falling.1 < open.1, "{falling:?}");
        for _ in 0..20 {
            painted(&mut r);
        }
        assert_eq!(look(&mut r), (closed, 0.0));
    }

    /// Where the queue badge doesn't fit, the line under `…` fades in and out in its own colour.
    #[test]
    fn the_narrow_queue_line_fades() {
        let mut r = Rig::new(480.0);
        for _ in 0..30 {
            painted(&mut r);
        }
        let dots = r.button("cut_actions");
        let line = |r: &mut Rig| {
            let (rects, _) = painted(r);
            rects
                .into_iter()
                .find(|(q, _)| q.left_bottom() == dots.left_bottom() && q.height() == 2.0)
                .map_or((0.0, 0, false), |(q, c)| (q.width(), c.a(), c.r() > c.b()))
        };
        assert_eq!(line(&mut r).1, 0);
        r.s.queue.error = Some("NO".into());
        line(&mut r);
        let rising = line(&mut r).1;
        for _ in 0..20 {
            painted(&mut r);
        }
        assert_eq!(line(&mut r), (dots.width(), 255, true));
        assert!(rising > 0 && rising < 255, "{rising}");
        r.s.queue.error = None;
        line(&mut r);
        let (width, alpha, red) = line(&mut r);
        assert!(width == dots.width() && red, "{width} {red}");
        assert!(alpha > 0 && alpha < 255, "{alpha}");
        for _ in 0..20 {
            painted(&mut r);
        }
        assert_eq!(line(&mut r).1, 0);
    }

    /// Every page that scrolls or holds text, by name.
    fn pages() -> Vec<Page> {
        use ActivePopover::*;
        let mut all: Vec<Page> = vec![];
        let popovers = [
            Tracks, Speed, Folder, Chapters, Frame, Quick, Position, Info, Queue, Cuts, Segments,
        ];
        for kind in popovers {
            all.push((format!("{kind:?}"), Box::new(move |r| r.s.menu(kind))));
        }
        for &(category, name) in super::super::settings::CATEGORIES {
            all.push((
                name.into(),
                Box::new(move |r| r.s.open_settings(Some(category))),
            ));
        }
        all.push(("sheet".into(), Box::new(|r| r.s.open_save_sheet())));
        all.push((
            "context".into(),
            Box::new(|r| r.s.open_context_menu(pos2(40.0, 40.0))),
        ));
        all.push((
            "landing".into(),
            Box::new(|r| r.s.snapshot.path = Option::None),
        ));
        all
    }

    fn page(w: f32, h: f32, open: &dyn Fn(&mut Rig)) -> Rig {
        let mut r = Rig::sized(w, h);
        r.s.cuts.segments = (0..12)
            .map(|i| Segment {
                id: i,
                first: i as usize * 20,
                last: i as usize * 20 + 9,
                name: None,
                include: true,
            })
            .collect();
        r.s.cuts.active = 0;
        // The folder only takes files that exist.
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let files = vec![file; 30];
        r.s.folder.open_explicit_list(files.clone());
        r.s.queue.results = files
            .into_iter()
            .map(|path| crate::state::ResultRow {
                path,
                status: "Exported".into(),
                retry: Option::None,
                range: "00:00:01.000 – 00:00:05.000".into(),
            })
            .collect();
        open(&mut r);
        for _ in 0..40 {
            r.s.update_fades(1.0 / 60.0, true, false, false);
            r.ctx
                .data_mut(|d| d.remove::<Vec<Id>>(Id::new("menu_scrolls")));
            r.frame(vec![]);
        }
        r
    }

    #[test]
    fn text_comes_in_two_sizes_and_without_middle_dots() {
        for (name, open) in pages() {
            let r = page(960.0, 640.0, &*open);
            for shape in &r.shapes {
                let egui::Shape::Text(t) = &shape.shape else {
                    continue;
                };
                let text = &t.galley.job.text;
                assert!(!text.contains('\u{b7}'), "{name}: {text}");
                for section in &t.galley.job.sections {
                    let size = section.format.font_id.size;
                    // The number inside the skip icons, and the subtitle sample.
                    let drawn = text.parse::<f64>().is_ok() && size == 8.5
                        || text == super::super::settings::SUBTITLE_SAMPLE;
                    assert!(
                        size == T_TEXT || size == T_TITLE || drawn,
                        "{name}: {text} at {size}"
                    );
                }
            }
        }
    }

    #[test]
    fn scrollbars_stay_clear_of_what_they_scroll() {
        let mut seen = std::collections::BTreeSet::new();
        for (w, h) in [(960.0, 540.0), (960.0, 360.0), (480.0, 270.0)] {
            for (name, open) in pages() {
                let r = page(w, h, &*open);
                let ids = r
                    .ctx
                    .data(|d| d.get_temp::<Vec<Id>>(Id::new("menu_scrolls")));
                let bars: Vec<Rect> = ids
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|id| r.ctx.read_response(id.with(1usize)))
                    .map(|bar| bar.rect.with_min_x(bar.rect.max.x - 4.0))
                    .collect();
                for (i, bar) in bars.iter().enumerate() {
                    seen.insert(name.clone());
                    assert!(
                        bars[..i].iter().all(|b| !b.intersects(*bar)),
                        "{name} at {w}x{h}: two scrollbars in one place"
                    );
                    let on = |shape: &egui::epaint::ClippedShape| {
                        matches!(&shape.shape, egui::Shape::Rect(q)
                            if q.fill == BG_RAISED && q.rect.contains_rect(*bar))
                    };
                    let panel = r.shapes.iter().rposition(on).expect("on a panel");
                    for shape in &r.shapes[panel..] {
                        let ink = shape.shape.visual_bounding_rect();
                        let ink = ink.intersect(shape.clip_rect);
                        if ink.contains_rect(*bar) {
                            continue;
                        }
                        let is_bar = ink.min.x >= bar.min.x - 0.1 && ink.max.x <= bar.max.x + 0.1;
                        assert!(
                            is_bar || !ink.is_positive() || !ink.intersects(bar.shrink(0.1)),
                            "{name} at {w}x{h}: {ink:?} under the scrollbar {bar:?}"
                        );
                    }
                }
            }
        }
        for name in [
            "Segments", "Folder", "Queue", "Quick", "Info", "sheet", "context",
        ] {
            assert!(seen.contains(name), "{name} never scrolled: {seen:?}");
        }
    }

    #[test]
    fn interrupted_motion_settles_and_leaves_nothing_behind() {
        let mut r = Rig::new(960.0);
        r.s.snapshot.position_secs = 5.0;
        r.s.split_segment();
        r.frame(vec![]);
        r.frame(vec![]);
        let looks = |r: &Rig| {
            r.ctx
                .data(|d| d.get_temp::<Looks>(key()))
                .expect("timeline drawn")
        };
        assert_eq!(looks(&r).list.len(), 2);
        assert!(looks(&r).list.iter().all(|l| l.shown == 1.0), "no blink");
        r.s.remove_segment(r.s.cuts.active);
        r.frame(vec![]);
        r.frame(vec![]);
        let dying = looks(&r).list.iter().find(|l| !l.live).unwrap().shown;
        assert!((0.1..1.0).contains(&dying));
        // Undo halfway: it comes back from where it is.
        r.s.undo_trim(false);
        r.frame(vec![]);
        let l = looks(&r);
        assert!(l.list.iter().all(|l| l.live) && l.list[1].shown > dying);
        r.settle();
        r.s.start_over();
        r.settle();
        let l = looks(&r);
        assert_eq!(l.list.len(), 1);
        assert_eq!((l.several, l.list[0].ends), (0.0, [0.0, 1.0]));
        assert_eq!(l.wave(0.5, 0.0), 1.0);
    }

    #[test]
    fn controls_over_the_bar_only_ignore_movement_elsewhere() {
        let mut r = Rig::new(960.0);
        r.s.settings.preferences.bar_area = true;
        r.s.snapshot.state = PlaybackState::ReadyPaused;
        let over = |r: &mut Rig, pos: Pos2| {
            r.s.last_pointer_activity = std::time::Instant::now() - crate::state::HUD_HOLD;
            r.s.on_pointer_moved(pos);
            let mut out = None;
            for _ in 0..40 {
                let _ = r.ctx.run(
                    egui::RawInput {
                        screen_rect: Some(r.screen),
                        events: vec![egui::Event::PointerMoved(pos)],
                        ..Default::default()
                    },
                    |ctx| out = Some(draw_ui(ctx, &mut r.s)),
                );
                r.s.update_fades(0.016, out.as_ref().unwrap().keep_hud, false, false);
            }
            r.s.hud_alpha
        };
        // Paused and in Trim, both of which hold the bar when any movement shows it.
        assert_eq!(over(&mut r, pos2(480.0, 200.0)), 0.0);
        assert_eq!(over(&mut r, pos2(480.0, 539.0)), 1.0, "bottom edge");
        assert_eq!(over(&mut r, pos2(900.0, 10.0)), 0.0, "window buttons");
        assert_eq!(over(&mut r, pos2(480.0, 470.0)), 1.0, "bar");
        r.s.settings.preferences.bar_area = false;
        assert_eq!(over(&mut r, pos2(480.0, 200.0)), 1.0);
    }
}
