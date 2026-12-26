use super::*;
use ffmpeg_worker::FAST_EXPORTS;
use media_core::{CustomSettings, MediaProbeInfo, Preset};

/// Height of the Native and Custom panels of Quick Export.
const QUICK_PANEL_H: f32 = if FAST_EXPORTS { 152. } else { 124. };

pub(super) fn caption(ui: &mut egui::Ui, text: &str, color: Color32) {
    // egui's truncated Label adds its own tooltip. Paint a single line ourselves
    // so only the standard control tooltip appears when the text is elided.
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), mono(T_TEXT), color);
    job.wrap.max_width = ui.available_width();
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
    if galley.elided {
        response.artcraft_tip(text);
    }
    ui.painter().galley(rect.min, galley, color);
}

// Keep the distinguishing folder, sequence number and extension visible. Returns whether the
// start had to be left out.
pub(super) fn path_label(ui: &egui::Ui, r: Rect, text: &str, size: f32, color: Color32) -> bool {
    let p = ui.painter().with_clip_rect(r);
    let galley = p.layout_no_wrap(text.to_owned(), mono(size), color);
    let top = r.center().y - galley.size().y * 0.5;
    let cut = galley.size().x > r.width();
    if !cut {
        p.galley(pos2(r.left(), top), galley, color);
    } else {
        let prefix = p.text(r.left_center(), Align2::LEFT_CENTER, "…", mono(size), color);
        let visible = Rect::from_min_max(pos2(prefix.right() + 1., r.top()), r.max);
        p.with_clip_rect(visible)
            .galley(pos2(r.right() - galley.size().x, top), galley, color);
    }
    cut
}

pub(super) fn field(
    ui: &mut egui::Ui,
    id: &str,
    buf: &mut String,
    hint: &str,
    w: f32,
) -> egui::Response {
    let (r, _) = ui.allocate_exact_size(vec2(w, H_FORM_ROW), Sense::hover());
    ui.painter().rect_filled(r, 0., BG_SUNKEN);
    let resp = ui.put(
        r.shrink2(vec2(10., 2.)),
        egui::TextEdit::singleline(buf)
            .id(Id::new(("field", id)))
            .font(mono(T_TEXT))
            .hint_text(
                egui::RichText::new(hint)
                    .font(mono(T_TEXT))
                    .color(INK_FAINT),
            )
            .text_color(INK_STRONG)
            .frame(false)
            .vertical_align(Align::Center)
            .desired_width((w - 20.).max(24.)),
    );
    if resp.gained_focus() {
        resp.scroll_to_me(None);
    }
    let focus = anim_bool(
        ui.ctx(),
        resp.id.with("active"),
        resp.has_focus(),
        HOVER_ANIM_SECS,
    );
    ui.painter().rect_stroke(
        r,
        0.,
        Stroke::new(
            1.0_f32,
            lerp_color(
                if resp.hovered() {
                    LINE_STRONG
                } else {
                    LINE_SOLID
                },
                ACCENT,
                ease_hover(focus),
            ),
        ),
        StrokeKind::Inside,
    );
    resp
}

pub(super) fn custom_error(
    s: CustomSettings,
    dur: i64,
    probe: Option<&MediaProbeInfo>,
) -> Option<&'static str> {
    let bytes = s.limit()?;
    if bytes == 0 {
        return Some("ENTER A SIZE IN MB");
    }
    if ffmpeg_worker::target_budget(
        bytes,
        dur,
        probe.is_some_and(|p| !p.audio_streams.is_empty()),
    )
    .is_none()
    {
        return Some("TOO SMALL FOR THIS LENGTH");
    }
    None
}

fn fast_note(s: &AppState) -> &'static str {
    if s.fast_unavailable() {
        "NOTE: NO GRAPHICS CARD ENCODER WAS FOUND. EXPORTS WILL USE THE PROCESSOR, AS WITH THIS TURNED OFF."
    } else {
        "NOTE: ENCODES FASTER ON YOUR GRAPHICS CARD, BUT FILES MAY BE LARGER OR LOOK SLIGHTLY WORSE."
    }
}

/// How far the note under the Fast switch is open, from 0 to 1.
fn fast_notice_open(ctx: &egui::Context, prefix: &str, on: bool) -> f32 {
    ease_hover(anim_bool(ctx, Id::new((prefix, "fast_notice")), on, 0.14))
}

/// Height of [`fast_notice`] right now, with the gap above it.
pub(super) fn fast_notice_height(
    ctx: &egui::Context,
    s: &AppState,
    prefix: &str,
    w: f32,
    on: bool,
) -> f32 {
    (10. + notice_height(ctx, w, fast_note(s))) * fast_notice_open(ctx, prefix, on)
}

/// What the Fast switch costs. Opens below the form while the switch is on.
pub(super) fn fast_notice(ui: &mut egui::Ui, s: &mut AppState, prefix: &str, w: f32, on: bool) {
    if on {
        s.ensure_encoders();
    }
    let t = fast_notice_open(ui.ctx(), prefix, on);
    if t <= 0. {
        return;
    }
    let h = fast_notice_height(ui.ctx(), s, prefix, w, on);
    let (slot, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let inner = Rect::from_min_max(slot.min + vec2(0., 10. - (1. - t) * 6.), slot.max);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    child.set_clip_rect(child.clip_rect().intersect(slot));
    child.multiply_opacity(t);
    draw_notice(&mut child, w, fast_note(s), 1.);
}

pub(super) fn quality(
    ui: &mut egui::Ui,
    w: f32,
    s: &mut CustomSettings,
    probe: Option<&MediaProbeInfo>,
    dur: i64,
    quick: bool,
) -> bool {
    let old = *s;
    let gap = if quick { 4. } else { 10. };
    let id = |name: &str| format!("{}-{name}", if quick { "quick" } else { "sheet" });
    let mut preset = |ui: &mut egui::Ui| {
        artcraft_segmented_strip(
            ui,
            &id("preset"),
            &[
                (Preset::High, "HIGH"),
                (Preset::Medium, "MEDIUM"),
                (Preset::Low, "LOW"),
                (Preset::Target, "TARGET"),
            ],
            &mut s.preset,
            true,
            true,
        )
    };
    if quick {
        artcraft_form_row(ui, "QUALITY", w, preset);
    } else {
        preset(ui);
    }
    ui.add_space(gap);
    let video = probe.and_then(|p| p.video.as_ref());
    let source = video
        .and_then(|v| v.avg_frame_rate.or(v.r_frame_rate))
        .map_or(0., |r| r.as_f64());
    let target = s.preset == Preset::Target;
    let output = if let Some(v) = video {
        let (x, y) = s.dimensions(v);
        let fps = if s.fps == 0 {
            source
        } else if source == 0. {
            s.fps as f64
        } else {
            source.min(s.fps as f64)
        };
        let rate = if fps <= 0. {
            "SOURCE".to_owned()
        } else {
            format!("{fps:.2} FPS")
        };
        format!("{x}×{y}  /  {rate}")
    } else {
        "SOURCE LIMITS APPLY".to_owned()
    };
    // The sheet's last row holds the Fast switch, or without one what will come out.
    let summary_below = !quick && !FAST_EXPORTS;
    let summary_beside = !quick && FAST_EXPORTS;
    let fade = ease_hover(anim_bool(
        ui.ctx(),
        Id::new(id("reveal")),
        target,
        HOVER_ANIM_SECS,
    ));
    let (slot, _) = ui.allocate_exact_size(vec2(w, H_FORM_ROW), Sense::hover());
    if fade < 1. {
        let hint = match s.preset {
            Preset::High => "FINE DETAIL",
            Preset::Medium => "BALANCED",
            Preset::Low => "SMALLER FILE",
            Preset::Target => "SIZE LIMIT",
        };
        ui.painter().text(
            slot.left_center(),
            Align2::LEFT_CENTER,
            hint,
            mono(T_TEXT),
            with_alpha(INK_MUTED, 1. - fade),
        );
        let result = if summary_below || quick {
            "MP4  /  RE-ENCODE".to_owned()
        } else {
            format!("{output}  /  MP4 RE-ENCODE")
        };
        ui.painter().text(
            slot.right_center(),
            Align2::RIGHT_CENTER,
            result,
            mono(T_TEXT),
            with_alpha(INK_MUTED, 1. - fade),
        );
    }
    if target || fade > 0.01 {
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(slot), |ui| {
            ui.multiply_opacity(fade);
            if !target {
                deactivate(ui)
            }
            artcraft_form_row(ui, "TARGET MB", w, |ui| {
                let key = Id::new(id("size"));
                let mut buf = ui
                    .ctx()
                    .data(|d| d.get_temp::<(u32, String)>(key))
                    .filter(|(kb, _)| *kb == s.target_kb)
                    .map(|(_, buf)| buf)
                    .unwrap_or_else(|| (s.target_kb as f64 / 1000.).to_string());
                let warning = custom_error(*s, dur, probe);
                let input_width = if summary_beside || warning.is_some() {
                    84.
                } else {
                    w - 78.
                };
                let resp = field(ui, &id("mb"), &mut buf, "10", input_width);
                if let Some(msg) = warning {
                    let label = if s.target_kb == 0 {
                        "ENTER POSITIVE MB"
                    } else {
                        "INCREASE TARGET"
                    };
                    let r = Rect::from_min_max(pos2(slot.left() + 174., slot.top()), slot.max);
                    ui.painter().with_clip_rect(r).text(
                        r.left_center(),
                        Align2::LEFT_CENTER,
                        label,
                        mono(T_TEXT),
                        DANGER_RED,
                    );
                    ui.interact(r, key.with("error"), Sense::hover())
                        .artcraft_tip(msg);
                } else if summary_beside {
                    let r = Rect::from_min_max(pos2(slot.left() + 174., slot.top()), slot.max);
                    ui.painter().with_clip_rect(r).text(
                        r.right_center(),
                        Align2::RIGHT_CENTER,
                        &output,
                        mono(T_TEXT),
                        INK_MUTED,
                    );
                }
                if resp.changed() {
                    s.target_kb = buf
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|n| n.is_finite() && *n > 0. && *n <= 4_000_000.)
                        .map_or(0, |n| (n * 1000. + 1e-6).floor() as u32);
                }
                let focused = resp.has_focus();
                ui.ctx().data_mut(|d| {
                    if focused || s.target_kb == 0 {
                        d.insert_temp(key, (s.target_kb, buf))
                    } else {
                        d.remove::<(u32, String)>(key)
                    }
                });
                resp.changed()
            });
        });
    }
    ui.add_space(gap);
    artcraft_form_row(ui, "FPS", w, |ui| {
        let mut options = vec![
            (0, "SOURCE"),
            (60, "60"),
            (30, "30"),
            (24, "24"),
            (15, "15"),
        ];
        if !quick && source > 0. {
            options.retain(|(fps, _)| *fps == s.fps || (*fps as f64) < source)
        }
        artcraft_segmented_strip(ui, &id("fps"), &options, &mut s.fps, true, true)
    });
    ui.add_space(gap);
    artcraft_form_row(ui, "RESOLUTION", w, |ui| {
        let mut options = vec![
            (0, "SOURCE"),
            (1080, "1080"),
            (720, "720"),
            (480, "480"),
            (360, "360"),
        ];
        if !quick && let Some(v) = video {
            options.retain(|(h, _)| *h == s.resolution || *h < v.height.min(v.width))
        }
        artcraft_segmented_strip(ui, &id("res"), &options, &mut s.resolution, true, true)
    });
    // The sheet is 4×28 + 3×10 + 14 + 24 = exact 180px, pixel-aligned with GIF and Native tabs!
    if FAST_EXPORTS {
        ui.add_space(if quick { gap } else { 14. });
        artcraft_mono_toggle_row(ui, &id("fast"), "FAST GPU ENCODING", w, &mut s.fast);
    } else if summary_below {
        ui.add_space(14.);
        let method = if target && video.is_some() {
            "  /  MP4 RE-ENCODE"
        } else {
            ""
        };
        let (sum_r, _) = ui.allocate_exact_size(vec2(w, 24.0), Sense::hover());
        ui.painter().text(
            sum_r.left_center(),
            Align2::LEFT_CENTER,
            "OUTPUT",
            mono(T_TEXT),
            INK_FAINT,
        );
        let val_r = Rect::from_min_max(pos2(sum_r.min.x + 78.0, sum_r.min.y), sum_r.max);
        ui.painter().with_clip_rect(val_r).text(
            val_r.right_center(),
            Align2::RIGHT_CENTER,
            format!("{output}{method}"),
            mono(T_TEXT),
            INK_MUTED,
        );
    }
    old != *s
}

fn detail_row(ui: &mut egui::Ui, w: f32, label: &str, text: &str, color: Color32) {
    let (row, _) = ui.allocate_exact_size(vec2(w, 18.), Sense::hover());
    ui.painter().text(
        row.left_center(),
        Align2::LEFT_CENTER,
        label,
        mono(T_TEXT),
        INK_FAINT,
    );
    let r = Rect::from_min_max(row.min + vec2(78., 0.), row.max);
    if path_label(ui, r, text, T_TEXT, color) {
        ui.interact(r, Id::new(("quick_detail", label)), Sense::hover())
            .artcraft_tip(text);
    }
}

fn native_summary(ui: &mut egui::Ui, s: &AppState, w: f32, dur: i64) {
    let probe = s.current_probe.as_ref();
    let video = probe.and_then(|p| p.video.as_ref());
    let format = s
        .snapshot
        .path
        .as_deref()
        .map(|p| ffmpeg_worker::planner::pick_output_container(p, probe, None).to_uppercase())
        .unwrap_or_else(|| "SOURCE".into());
    let size = video.map_or_else(
        || "SOURCE".into(),
        |v| {
            if v.rotation.rem_euclid(180) == 90 {
                format!("{} × {}", v.height, v.width)
            } else {
                format!("{} × {}", v.width, v.height)
            }
        },
    );
    let rate = video
        .and_then(|v| v.avg_frame_rate.or(v.r_frame_rate))
        .map_or_else(
            || "SOURCE".into(),
            |r| {
                format!(
                    "{:.2} FPS{}",
                    r.as_f64(),
                    if probe.is_some_and(|p| p.is_vfr) {
                        "  /  VFR"
                    } else {
                        ""
                    }
                )
            },
        );
    draw_artcraft_spec_table(
        ui,
        w,
        QUICK_PANEL_H / 4.,
        &[
            ("FORMAT", format),
            ("RESOLUTION", size),
            ("FRAME RATE", rate),
            (
                "SELECTION",
                if dur > 0 {
                    format_micros_hms_ms(s.export_us())
                } else {
                    "—".into()
                },
            ),
        ],
    );
}

fn token_chips(ui: &mut egui::Ui, w: f32, pattern: &mut String, id_prefix: &str) -> bool {
    const TOKENS: &[(&str, &str, &str)] = &[
        ("{name}", "+NAME", "FILE NAME"),
        ("{index:03}", "+INDEX", "COUNTER"),
        ("{in}", "+IN", "TRIM START"),
        ("{out}", "+OUT", "TRIM END"),
        ("{date}", "+DATE", "DATE"),
        ("{time}", "+TIME", "TIME"),
    ];
    let left_offset = 78.0;
    let avail_w = (w - left_offset).max(80.0);
    let mut rows: Vec<Vec<(&str, &str, &str, f32)>> = vec![Vec::new()];
    let mut row_w = 0.0_f32;
    for &(tok, label, desc) in TOKENS {
        let chip_w = ui
            .painter()
            .layout_no_wrap(label.to_owned(), mono(T_TEXT), INK_MUTED)
            .size()
            .x
            + 10.0;
        if row_w > 0.0 && row_w + 4.0 + chip_w > avail_w {
            rows.push(Vec::new());
            row_w = 0.0;
        }
        if row_w > 0.0 {
            row_w += 4.0;
        }
        row_w += chip_w;
        rows.last_mut().unwrap().push((tok, label, desc, chip_w));
    }

    let mut inserted = false;
    let row_count = rows.len();
    for (ri, row_tokens) in rows.into_iter().enumerate() {
        let (line, _) = ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
        if ri == 0 {
            ui.painter().text(
                line.left_center(),
                Align2::LEFT_CENTER,
                "TOKENS",
                mono(T_TEXT),
                INK_PRIMARY,
            );
        }
        let mut x = line.min.x + left_offset;
        for (tok, label, desc, cw) in row_tokens {
            let r = Rect::from_min_size(pos2(x, line.min.y + 1.0), vec2(cw, 18.0));
            let resp = ui
                .interact(r, Id::new((id_prefix, "tok", tok)), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let ht = ease_out_quad(anim_bool(
                ui.ctx(),
                Id::new((id_prefix, "tok_h", tok)),
                resp.hovered(),
                HOVER_ANIM_SECS,
            ));
            ui.painter()
                .rect_filled(r, 0.0, lerp_color(BG_SUNKEN, BG_HOVER, ht));
            ui.painter().rect_stroke(
                r,
                0.0,
                Stroke::new(1.0_f32, lerp_color(LINE_SOLID, LINE_STRONG, ht)),
                StrokeKind::Inside,
            );
            ui.painter().text(
                r.center(),
                Align2::CENTER_CENTER,
                label,
                mono(T_TEXT),
                lerp_color(INK_PRIMARY, INK_STRONG, ht),
            );
            resp.clone().artcraft_tip(desc);
            if resp.clicked() {
                if !pattern.is_empty() && !pattern.ends_with(['_', '-', ' ']) {
                    pattern.push('_');
                }
                pattern.push_str(tok);
                inserted = true;
            }
            x += cw + 4.0;
        }
        if ri + 1 < row_count {
            ui.add_space(4.0);
        }
    }
    inserted
}

fn token_chips_height(ui: &egui::Ui, w: f32) -> f32 {
    const LABELS: &[&str] = &["+NAME", "+INDEX", "+IN", "+OUT", "+DATE", "+TIME"];
    let avail_w = (w - 78.0).max(80.0);
    let mut rows = 1usize;
    let mut row_w = 0.0_f32;
    for &label in LABELS {
        let chip_w = ui
            .painter()
            .layout_no_wrap(label.to_owned(), mono(T_TEXT), INK_MUTED)
            .size()
            .x
            + 10.0;
        if row_w > 0.0 && row_w + 4.0 + chip_w > avail_w {
            rows += 1;
            row_w = 0.0;
        }
        if row_w > 0.0 {
            row_w += 4.0;
        }
        row_w += chip_w;
    }
    rows as f32 * 20.0 + rows.saturating_sub(1) as f32 * 4.0
}

fn quick_fields(
    ui: &mut egui::Ui,
    s: &mut AppState,
    q: &mut media_library::QuickExport,
    w: f32,
    dur: i64,
    reset: bool,
    id_prefix: &str,
) -> (bool, bool) {
    let mut browse = false;
    let mut valid = true;
    let sel = s.export_selections();

    artcraft_form_row(ui, "SAVE TO", w, |ui| {
        let available = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(available, H_FORM_ROW), Sense::hover());
        let left = Rect::from_min_max(r.min, r.max - vec2(74., 0.));
        let changed = ui
            .allocate_new_ui(egui::UiBuilder::new().max_rect(left), |ui| {
                artcraft_segmented_strip(
                    ui,
                    &format!("{id_prefix}-destination"),
                    &[(true, "BESIDE VIDEO"), (false, "FIXED FOLDER")],
                    &mut q.beside_source,
                    true,
                    true,
                )
            })
            .inner;
        browse = artcraft_secondary_btn_at(
            ui,
            Rect::from_min_size(r.right_top() - vec2(70., 0.), vec2(70., H_FORM_ROW)),
            &format!("{id_prefix}_browse"),
            "BROWSE",
            true,
        )
        .clicked();
        if changed && !q.beside_source && q.folder.as_os_str().is_empty() {
            // Wait for a real choice. Cancelling the picker preserves the prior destination.
            q.beside_source = true;
            browse = true;
        }
        changed
    });
    let path = s
        .quick_destination(q)
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(
            || {
                if q.beside_source {
                    "SAME FOLDER AS EACH OPEN VIDEO".to_owned()
                } else {
                    "CHOOSE A FOLDER".to_owned()
                }
            },
            |p| p.display().to_string().to_uppercase(),
        );
    ui.add_space(4.);
    detail_row(ui, w, "FOLDER", &path, INK_MUTED);
    ui.add_space(10.);
    let mut pattern_resp = None;
    artcraft_form_row(ui, "FILE NAME", w, |ui| {
        let resp = field(
            ui,
            &format!("{id_prefix}_pattern"),
            &mut q.pattern,
            "{name}_clip_{index:03}",
            ui.available_width(),
        );
        let changed = resp.changed();
        pattern_resp = Some(resp);
        changed
    });
    let tokens_rect_key = Id::new((id_prefix, "tokens_rect"));
    let tokens_open_key = Id::new((id_prefix, "tokens_open"));
    let was_open = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(tokens_open_key))
        .unwrap_or(false);
    let pointer_in_tokens = was_open
        && ui
            .ctx()
            .data(|d| d.get_temp::<Rect>(tokens_rect_key))
            .is_some_and(|tr| {
                ui.ctx().input(|i| {
                    i.pointer
                        .interact_pos()
                        .or_else(|| i.pointer.hover_pos())
                        .is_some_and(|p| tr.expand(4.0).contains(p))
                })
            });
    let field_focused = pattern_resp.as_ref().is_some_and(|r| r.has_focus());
    let show_tokens = field_focused || pointer_in_tokens;
    ui.ctx()
        .data_mut(|d| d.insert_temp(tokens_open_key, show_tokens));
    let tokens_t = ease_out_cubic(anim_bool(
        ui.ctx(),
        Id::new((id_prefix, "tokens_anim")),
        show_tokens,
        if reset { 0.0 } else { 0.18 },
    ));
    if tokens_t > 0.01 {
        let full_h = 6.0 + token_chips_height(ui, w);
        let (slot, _) = ui.allocate_exact_size(vec2(w, full_h * tokens_t), Sense::hover());
        ui.ctx().data_mut(|d| d.insert_temp(tokens_rect_key, slot));
        let slide = -(1.0 - tokens_t) * 6.0;
        let inner = Rect::from_min_size(slot.min + vec2(0.0, 6.0 + slide), vec2(w, full_h - 6.0));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::top_down(Align::Min)),
        );
        child.set_clip_rect(child.clip_rect().intersect(slot));
        child.multiply_opacity(tokens_t);
        if !show_tokens {
            deactivate(&mut child);
        }
        child.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let inserted = token_chips(&mut child, w, &mut q.pattern, id_prefix);
        if inserted && let Some(resp) = &pattern_resp {
            resp.request_focus();
        }
    } else {
        ui.ctx().data_mut(|d| d.remove::<Rect>(tokens_rect_key));
    }
    ui.add_space(4.);
    if !sel.is_empty() {
        match s.preview_path(q, &sel) {
            Ok(path) => detail_row(
                ui,
                w,
                "PREVIEW",
                &path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_uppercase(),
                INK_PRIMARY,
            ),
            Err(e) => {
                valid = false;
                detail_row(ui, w, "PREVIEW", &e.to_uppercase(), DANGER_RED);
            }
        }
    } else if s.snapshot.path.is_some() {
        detail_row(ui, w, "PREVIEW", "WAITING FOR FRAME INDEX", INK_MUTED);
        valid = false;
    } else if q.pattern.trim().is_empty() {
        detail_row(ui, w, "PREVIEW", "ENTER A FILENAME PATTERN", DANGER_RED);
        valid = false;
    }
    ui.add_space(10.);
    artcraft_form_row(ui, "MODE", w, |ui| {
        artcraft_segmented_strip(
            ui,
            if id_prefix == "quick" {
                "quick-mode"
            } else {
                "settings-quick-mode"
            },
            &[(false, "NATIVE"), (true, "CUSTOM")],
            &mut q.custom,
            true,
            true,
        )
    });
    ui.add_space(10.);
    // Keep the mode switch and save action stationary. Both panels are as tall as four rows and
    // the Fast switch, 4×28 + 4×4 + 24 = 152px. Only the note on Fast adds to that.
    let id = Id::new(if id_prefix == "quick" {
        "quick_mode_transition"
    } else {
        "settings_quick_mode_transition"
    });
    let target = if q.custom { 1. } else { 0. };
    let animated = anim_value(ui.ctx(), id, target, if reset { 0. } else { 0.14 });
    let mix = if reset { target } else { ease_hover(animated) };
    #[cfg(test)]
    if id_prefix == "quick" {
        ui.ctx().data_mut(|d| d.insert_temp(id, mix));
    }
    let (panel, _) = ui.allocate_exact_size(vec2(w, QUICK_PANEL_H), Sense::hover());
    for (custom, alpha) in [(false, 1. - mix), (true, mix)] {
        if alpha < 0.001 {
            continue;
        }
        let rect = panel.translate(vec2(0., (1. - alpha) * if custom { 5. } else { -5. }));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        child.set_clip_rect(child.clip_rect().intersect(panel));
        child.multiply_opacity(alpha);
        if q.custom != custom {
            deactivate(&mut child);
        }
        if custom {
            quality(
                &mut child,
                w,
                &mut q.quality,
                s.current_probe.as_ref(),
                dur,
                true,
            );
        } else {
            native_summary(&mut child, s, w, dur);
        }
    }
    let fast = FAST_EXPORTS && q.custom && q.quality.fast;
    fast_notice(ui, s, id_prefix, w, fast);
    if q.custom && dur > 0 && custom_error(q.quality, dur, s.current_probe.as_ref()).is_some() {
        valid = false;
    }
    (browse, valid)
}

/// Inline Quick Export Preset form embedded directly inside `Settings → Export`.
pub(super) fn quick_inline(ui: &mut egui::Ui, s: &mut AppState, w: f32) {
    let mut q = s.quick_draft.clone();
    let dur = s.export_us();
    let (browse, valid) = quick_fields(ui, s, &mut q, w, dur, false, "set_quick");
    ui.add_space(10.0);
    let (footer, _) = ui.allocate_exact_size(vec2(w, H_BAR_BTN), Sense::hover());
    let saved = q == s.settings.quick;
    if artcraft_primary_btn_at(
        ui,
        footer,
        "settings_quick_save",
        if saved && valid {
            "SAVED"
        } else {
            "SAVE QUICK EXPORT"
        },
        !saved && valid,
    )
    .clicked()
    {
        q.configured = true;
        s.settings.quick = q.clone();
        s.queue.error = None;
        s.save_settings();
    }
    s.quick_draft = q;
    if browse {
        s.choose_folder()
    }
}

pub(super) fn quick(ui: &mut egui::Ui, s: &mut AppState, w: f32, h: f32, reset: bool) {
    let mut q = s.quick_draft.clone();
    let dur = s.export_us();
    let mut browse = false;
    let mut valid = true;
    menu_scroll(ui, "quick_settings", reset)
        .auto_shrink([false, true])
        .min_scrolled_height(24.)
        .max_height((h - 38.).max(40.))
        .show(ui, |ui| {
            ui.set_max_width(w);
            ui.spacing_mut().item_spacing = vec2(0., 0.);
            let (b, v) = quick_fields(ui, s, &mut q, w, dur, reset, "quick");
            browse = b;
            valid = v;
        });
    ui.add_space(10.0);
    let (footer, _) = ui.allocate_exact_size(vec2(w, H_BAR_BTN), Sense::hover());
    let saved = q == s.settings.quick;
    if artcraft_primary_btn_at(
        ui,
        footer,
        "quick_save",
        if saved && valid {
            "SAVED"
        } else {
            "SAVE QUICK EXPORT"
        },
        !saved && valid,
    )
    .clicked()
    {
        q.configured = true;
        s.settings.quick = q.clone();
        s.queue.error = None;
        s.save_settings();
    }
    s.quick_draft = q;
    if browse {
        s.choose_folder()
    }
}
