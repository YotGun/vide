use super::forms::{caption, field};
use super::*;
use crate::state::SettingsCategory;
use std::time::{Duration, Instant};

const CATEGORIES: &[(SettingsCategory, &str)] = &[
    (SettingsCategory::Playback, "PLAYBACK"),
    (SettingsCategory::VideoAudio, "VIDEO & AUDIO"),
    (SettingsCategory::Subtitles, "SUBTITLES"),
    (SettingsCategory::WindowControls, "WINDOW & CONTROLS"),
    (SettingsCategory::FilesHistory, "FILES & HISTORY"),
    (SettingsCategory::Export, "EXPORT"),
    (SettingsCategory::Shortcuts, "SHORTCUTS"),
];

#[derive(Clone, Copy)]
enum SettingId {
    LoopVideo,
    ResumePlayback,
    RememberTracks,
    SkipInterval,
    AutoAdvance,
    WrapFolder,
    HardwareDecode,
    VideoFit,
    VolumeBoost,
    SubLanguages,
    SubSize,
    SubPosition,
    SubOutline,
    SubBackground,
    PinPlaying,
    PauseMinimized,
    LockAspect,
    OpenSize,
    ProgressLine,
    ClickAction,
    ScrollAction,
    KeepRecents,
    ClearRecents,
    EditListCuts,
    CpuEncoding,
    QuickExport,
}

struct SettingMeta {
    id: SettingId,
    category: SettingsCategory,
    title: &'static str,
    description: &'static str,
    keywords: &'static str,
}

const SETTINGS_META: &[SettingMeta] = &[
    SettingMeta {
        id: SettingId::LoopVideo,
        category: SettingsCategory::Playback,
        title: "LOOP CURRENT FILE",
        description: "RESTART VIDEO AUTOMATICALLY AT THE END.",
        keywords: "repeat loop replay playback",
    },
    SettingMeta {
        id: SettingId::ResumePlayback,
        category: SettingsCategory::Playback,
        title: "RESUME PLAYBACK POSITION",
        description: "SAVE AND RESTORE WHERE YOU LEFT OFF PER FILE.",
        keywords: "resume position timestamp remember history",
    },
    SettingMeta {
        id: SettingId::RememberTracks,
        category: SettingsCategory::Playback,
        title: "REMEMBER TRACKS & SPEED",
        description: "RESTORE AUDIO, SUBTITLES AND PLAYBACK SPEED PER FILE.",
        keywords: "tracks audio subtitle speed rate recall per file",
    },
    SettingMeta {
        id: SettingId::SkipInterval,
        category: SettingsCategory::Playback,
        title: "ARROW KEY SKIP INTERVAL",
        description: "HOLD SHIFT WITH LEFT/RIGHT TO JUMP 2× (MIN 30S).",
        keywords: "seek skip jump arrow left right seconds 5s 10s 15s 30s",
    },
    SettingMeta {
        id: SettingId::AutoAdvance,
        category: SettingsCategory::Playback,
        title: "AUTO-PLAY NEXT FILE IN FOLDER",
        description: "OPEN THE NEXT FILE AUTOMATICALLY WHEN PLAYBACK ENDS.",
        keywords: "autoplay next folder playlist queue advance",
    },
    SettingMeta {
        id: SettingId::WrapFolder,
        category: SettingsCategory::Playback,
        title: "LOOP FOLDER AT START & END",
        description: "WRAP FROM THE LAST FILE BACK TO THE FIRST.",
        keywords: "wrap folder navigation loop playlist cycle",
    },
    SettingMeta {
        id: SettingId::HardwareDecode,
        category: SettingsCategory::VideoAudio,
        title: "HARDWARE DECODING",
        description: "USE GPU ACCELERATION FOR LOWER CPU USAGE.",
        keywords: "hwdec gpu dxva d3d11 vulkan performance decode",
    },
    SettingMeta {
        id: SettingId::VideoFit,
        category: SettingsCategory::VideoAudio,
        title: "VIDEO FIT MODE",
        description: "HOW VIDEO SCALES IN WINDOW. PRESS A ANYTIME TO CYCLE.",
        keywords: "fit fill crop scale 1:1 original aspect zoom",
    },
    SettingMeta {
        id: SettingId::VolumeBoost,
        category: SettingsCategory::VideoAudio,
        title: "VOLUME BOOST UP TO 200%",
        description: "ALLOW VOLUME PAST 100% WITH PEAK LIMITING.",
        keywords: "audio gain boost 200 limiter loud amplifier sound",
    },
    SettingMeta {
        id: SettingId::SubLanguages,
        category: SettingsCategory::Subtitles,
        title: "PREFERRED SUBTITLE LANGUAGES",
        description: "COMMA-SEPARATED ISO CODES IN PRIORITY ORDER (EN,FR,JA).",
        keywords: "subtitle language iso captions preferred default",
    },
    SettingMeta {
        id: SettingId::SubSize,
        category: SettingsCategory::Subtitles,
        title: "SUBTITLE TEXT SIZE",
        description: "FONT SCALE FOR RENDERED SUBTITLE TRACKS.",
        keywords: "subtitle font size captions text scale",
    },
    SettingMeta {
        id: SettingId::SubPosition,
        category: SettingsCategory::Subtitles,
        title: "SUBTITLE VERTICAL POSITION",
        description: "PLACE SUBTITLES AT TOP, RAISED OR BOTTOM.",
        keywords: "subtitle position top raised bottom base captions",
    },
    SettingMeta {
        id: SettingId::SubOutline,
        category: SettingsCategory::Subtitles,
        title: "SUBTITLE OUTLINE THICKNESS",
        description: "BORDER STROKE AROUND SUBTITLES FOR CONTRAST.",
        keywords: "subtitle outline border stroke readability captions",
    },
    SettingMeta {
        id: SettingId::SubBackground,
        category: SettingsCategory::Subtitles,
        title: "DARK SUBTITLE BACKDROP",
        description: "SEMI-TRANSPARENT DARK BOX BEHIND SUBTITLES.",
        keywords: "subtitle background box opaque backdrop captions",
    },
    SettingMeta {
        id: SettingId::PinPlaying,
        category: SettingsCategory::WindowControls,
        title: "PIN WINDOW WHILE PLAYING",
        description: "STAY ON TOP DURING PLAYBACK. CTRL+P TO PIN ANYTIME.",
        keywords: "always on top pin float topmost window",
    },
    SettingMeta {
        id: SettingId::PauseMinimized,
        category: SettingsCategory::WindowControls,
        title: "PAUSE WHEN MINIMIZED",
        description: "PAUSE AUTOMATICALLY WHEN WINDOW IS MINIMIZED.",
        keywords: "minimize pause background window",
    },
    SettingMeta {
        id: SettingId::LockAspect,
        category: SettingsCategory::WindowControls,
        title: "LOCK WINDOW ASPECT RATIO",
        description: "KEEP WINDOW PROPORTIONS MATCHED TO VIDEO ON RESIZE.",
        keywords: "aspect ratio lock resize window borders black bars",
    },
    SettingMeta {
        id: SettingId::OpenSize,
        category: SettingsCategory::WindowControls,
        title: "DEFAULT WINDOW SIZE ON OPEN",
        description: "INITIAL SCALE WHEN OPENING FROM START SCREEN.",
        keywords: "window size first open 50 100 200 auto scale",
    },
    SettingMeta {
        id: SettingId::ProgressLine,
        category: SettingsCategory::WindowControls,
        title: "PROGRESS BAR WHEN CONTROLS HIDE",
        description: "SHOW A 2PX PLAYBACK LINE ALONG THE BOTTOM EDGE.",
        keywords: "progress line bar hud hidden minimal bottom",
    },
    SettingMeta {
        id: SettingId::ClickAction,
        category: SettingsCategory::WindowControls,
        title: "SINGLE-CLICK ON VIDEO",
        description: "CHOOSE WHETHER CLICKING TOGGLES CONTROLS OR PAUSES.",
        keywords: "mouse click video play pause hide hud controls input",
    },
    SettingMeta {
        id: SettingId::ScrollAction,
        category: SettingsCategory::WindowControls,
        title: "MOUSE WHEEL ACTION",
        description: "CHOOSE WHETHER SCROLLING ADJUSTS VOLUME OR SEEKS.",
        keywords: "scroll wheel mouse volume seek scrub input",
    },
    SettingMeta {
        id: SettingId::KeepRecents,
        category: SettingsCategory::FilesHistory,
        title: "KEEP RECENT FILES LIST",
        description: "SHOW RECENTLY OPENED FILES ON START SCREEN.",
        keywords: "recent files history start screen landing privacy",
    },
    SettingMeta {
        id: SettingId::ClearRecents,
        category: SettingsCategory::FilesHistory,
        title: "CLEAR RECENT FILES",
        description: "REMOVE ALL SAVED ENTRIES FROM START SCREEN.",
        keywords: "clear history recent files delete wipe privacy",
    },
    SettingMeta {
        id: SettingId::EditListCuts,
        category: SettingsCategory::Export,
        title: "EXACT CUT VIA MP4/MOV EDIT LIST",
        description: "KEEP ORIGINAL QUALITY BY HIDING EXTRA FRAMES.",
        keywords: "edit list mp4 mov lossless copy trim hiding frames export",
    },
    SettingMeta {
        id: SettingId::CpuEncoding,
        category: SettingsCategory::Export,
        title: "PREFER CPU ENCODING",
        description: "USE SOFTWARE ENCODING (X264/X265) WHEN RE-ENCODING.",
        keywords: "cpu software hardware gpu encoder x264 x265 nvenc quality export",
    },
    SettingMeta {
        id: SettingId::QuickExport,
        category: SettingsCategory::Export,
        title: "QUICK EXPORT PRESET",
        description: "DEFAULT FOLDER, FILENAME PATTERN & MODE FOR CTRL+SHIFT+E.",
        keywords: "quick export folder pattern naming token preset target mb custom native",
    },
];

const SHORTCUT_GROUPS: &[(&str, &[&str])] = &[
    (
        "PLAYBACK",
        &[
            "Play / pause · hold for 2×",
            "Back",
            "Forward",
            "Back further",
            "Forward further",
            "Previous frame",
            "Next frame",
            "Slower",
            "Faster",
            "Normal speed",
            "Loop file",
            "A–B repeat",
            "Undo seek",
            "Go to",
        ],
    ),
    (
        "AUDIO & VIDEO",
        &[
            "Volume up",
            "Volume down",
            "Mute",
            "Subtitles",
            "Tracks",
            "Cycle fit",
            "Fullscreen",
            "Pin window",
            "Picture in picture",
            "Save frame",
            "Copy frame",
            "Copy timestamp",
        ],
    ),
    (
        "FILES & NAVIGATION",
        &[
            "Open file",
            "Folder",
            "Previous file",
            "Next file",
            "Chapters",
            "Previous chapter",
            "Next chapter",
            "Reveal source",
            "Media info",
            "Delete file",
            "Settings",
            "Shortcut reference",
        ],
    ),
    (
        "TRIM & EXPORT",
        &[
            "Trim",
            "Set IN",
            "Set OUT",
            "Jump to IN",
            "Jump to OUT",
            "Undo trim",
            "Redo trim",
            "Fit selection",
            "Full timeline",
            "Trim tools",
            "Export clip",
            "Quick export",
            "Queue",
        ],
    ),
    (
        "WINDOW SIZES",
        &[
            "Window 25%",
            "Window 50%",
            "Window 100%",
            "Window 200%",
            "Fit window",
        ],
    ),
];

const PERCENT_JUMPS: &[&str] = &[
    "Jump to 0%",
    "Jump to 10%",
    "Jump to 20%",
    "Jump to 30%",
    "Jump to 40%",
    "Jump to 50%",
    "Jump to 60%",
    "Jump to 70%",
    "Jump to 80%",
    "Jump to 90%",
];

pub(super) fn draw_modal(ctx: &egui::Context, state: &mut AppState, screen: Rect) {
    let interactive = state.settings_open && !state.save_sheet_open;
    let a = state.settings_alpha.clamp(0.0, 1.0);
    if a < 0.01 {
        return;
    }
    let slide = (1.0 - a) * 8.0;

    // Darkened full-screen backdrop matching Export Clip modal
    egui::Area::new(Id::new("settings_modal_backdrop"))
        .fixed_pos(screen.min)
        .movable(false)
        .interactable(true)
        .order(Order::Foreground)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
            ui.painter().rect_filled(
                rect,
                0.0,
                Color32::from_rgba_unmultiplied(6, 6, 7, (175.0 * a).round() as u8),
            );
            if interactive && resp.clicked() {
                state.settings_open = false;
                state.player.remapping = None;
                state.player.conflict = None;
            }
        });

    let compact = screen.width() < 560.0 || screen.height() < 360.0;
    let modal_w = if compact {
        (screen.width() - 24.0).max(260.0)
    } else if screen.width() < 760.0 {
        (screen.width() - 48.0).max(512.0)
    } else {
        700.0
    };
    let modal_h = if compact {
        (screen.height() - 28.0).max(220.0)
    } else if screen.height() < 540.0 {
        (screen.height() - 48.0).max(300.0)
    } else {
        484.0
    };

    let modal_resp = egui::Area::new(Id::new("settings_modal"))
        .anchor(
            Align2::CENTER_CENTER,
            vec2(0.0, if compact { 0.0 } else { -6.0 } + slide),
        )
        .movable(false)
        .interactable(interactive)
        .order(Order::Foreground)
        .show(ctx, |ui| {
            ui.multiply_opacity(a);
            if !interactive {
                ui.disable();
            }
            ui.set_min_size(vec2(modal_w, modal_h));
            ui.set_max_size(vec2(modal_w, modal_h));
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

            let (panel, _) = ui.allocate_exact_size(vec2(modal_w, modal_h), Sense::hover());
            ui.set_clip_rect(ui.clip_rect().intersect(panel));
            let p = ui.painter().clone();
            p.rect_filled(panel, 0.0, BG_RAISED);

            // Fixed 42px modal header
            let head_h = 42.0;
            let head = Rect::from_min_size(panel.min, vec2(modal_w, head_h));
            p.text(
                pos2(head.min.x + 18.0, head.center().y),
                Align2::LEFT_CENTER,
                "01  /  SETTINGS",
                mono(T_LABEL),
                INK_FAINT,
            );
            let close_rect = Rect::from_center_size(
                pos2(head.max.x - 18.0 - 14.0, head.center().y),
                vec2(28.0, 26.0),
            );
            let close_resp = artcraft_secondary_btn_at(ui, close_rect, "settings_close", "×", true);
            artcraft_hover_tip(state, ctx, &close_resp, "settings_close", "CLOSE  [ESC]");
            if close_resp.clicked() {
                state.settings_open = false;
                state.player.remapping = None;
                state.player.conflict = None;
            }
            p.line_segment(
                [
                    pos2(panel.min.x + 1.0, head.bottom()),
                    pos2(panel.max.x - 1.0, head.bottom()),
                ],
                Stroke::new(1.0, LINE_SOLID),
            );

            let body = Rect::from_min_max(
                pos2(panel.min.x + 1.0, head.bottom() + 1.0),
                pos2(panel.max.x - 1.0, panel.max.y - 1.0),
            );
            if compact {
                draw_compact_body(ui, state, body);
            } else {
                draw_two_pane_body(ui, state, body);
            }

            // Paint outer 1px architectural outline LAST so it cleanly wraps both sidebar and content!
            p.rect_stroke(
                panel,
                0.0,
                Stroke::new(1.0, LINE_STRONG),
                StrokeKind::Inside,
            );
        });

    ctx.move_to_top(modal_resp.response.layer_id);
}

fn draw_two_pane_body(ui: &mut egui::Ui, s: &mut AppState, body: Rect) {
    let rail_w = if body.width() < 620.0 { 172.0 } else { 196.0 };
    let rail = Rect::from_min_size(body.min, vec2(rail_w, body.height()));
    let content = Rect::from_min_max(pos2(rail.right() + 1.0, body.top()), body.max);

    // Subtle sunken rail background + crisp 1px divider
    ui.painter()
        .rect_filled(rail, 0.0, Color32::from_rgb(12, 12, 15));
    let div_x = rail.right().round() + 0.5;
    ui.painter().line_segment(
        [pos2(div_x, body.top()), pos2(div_x, body.bottom())],
        Stroke::new(1.0, LINE_SOLID),
    );

    // Left Sidebar: Search + 7 Categories + Pinned Footer (Media Info & Updates)
    let rail_inner = rail.shrink2(vec2(12.0, 12.0));
    let footer_h = 68.0;
    let nav_rect = Rect::from_min_max(
        rail_inner.min,
        pos2(
            rail_inner.max.x,
            (rail_inner.max.y - footer_h).max(rail_inner.min.y + 40.0),
        ),
    );
    let foot_rect = Rect::from_min_max(
        pos2(rail_inner.min.x, rail_inner.max.y - footer_h + 6.0),
        rail_inner.max,
    );

    ui.allocate_new_ui(
        egui::UiBuilder::new()
            .max_rect(nav_rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(nav_rect));
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let w = nav_rect.width();
            draw_search_input(ui, s, "settings_search", w);
            ui.add_space(10.0);
            let searching = !s.player.settings_search.trim().is_empty();
            for &(cat, title) in CATEGORIES {
                let active = !searching && s.settings_category == cat;
                if sidebar_row(ui, cat, title, active, w) {
                    s.player.settings_search.clear();
                    s.set_settings_category(cat);
                }
                ui.add_space(2.0);
            }
        },
    );

    ui.allocate_new_ui(
        egui::UiBuilder::new()
            .max_rect(foot_rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let w = foot_rect.width();
            draw_hairline(ui, w);
            ui.add_space(8.0);
            let info_key = crate::input::label_for(s, "Media info").unwrap_or_default();
            if footer_row(ui, "settings_info", "MEDIA INFO", &info_key, w) {
                s.settings_open = false;
                s.menu(ActivePopover::Info);
            }
            ui.add_space(4.0);
            update_button(ui, s, w);
        },
    );

    // Right Scrollable Content Pane: 20px left margin, 8px right outer margin + 12px gutter = symmetric 20/20!
    let pane_rect = Rect::from_min_max(
        pos2(content.min.x + 20.0, content.min.y + 14.0),
        pos2(content.max.x - 8.0, content.max.y - 14.0),
    );
    draw_content_pane(ui, s, pane_rect, 12.0);
}

fn draw_compact_body(ui: &mut egui::Ui, s: &mut AppState, body: Rect) {
    let inner = Rect::from_min_max(
        pos2(body.min.x + 12.0, body.min.y + 8.0),
        pos2(body.max.x - 12.0, body.max.y - 8.0),
    );
    let top_h = 66.0;
    let top_rect = Rect::from_min_size(inner.min, vec2(inner.width(), top_h));
    let pane_rect = Rect::from_min_max(
        pos2(body.min.x + 12.0, top_rect.bottom() + 6.0),
        pos2(body.max.x - 4.0, body.max.y - 8.0),
    );

    ui.allocate_new_ui(
        egui::UiBuilder::new()
            .max_rect(top_rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let w = top_rect.width();
            draw_search_input(ui, s, "settings_search_compact", w);
            ui.add_space(6.0);
            egui::ScrollArea::horizontal()
                .id_salt("settings_compact_tabs")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
                        let searching = !s.player.settings_search.trim().is_empty();
                        for &(cat, title) in CATEGORIES {
                            let active = !searching && s.settings_category == cat;
                            let tw = ui
                                .painter()
                                .layout_no_wrap(title.to_owned(), mono(T_LABEL), INK_PRIMARY)
                                .size()
                                .x
                                + 16.0;
                            let (r, resp) = ui.allocate_exact_size(vec2(tw, 24.0), Sense::click());
                            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                            let ht = ease_out_quad(ui.ctx().animate_bool_with_time(
                                Id::new(("compact_cat_h", cat as u8)),
                                resp.hovered() && !active,
                                HOVER_ANIM_SECS,
                            ));
                            let bg = if active {
                                INVERT_BG
                            } else {
                                lerp_color(BG_SUNKEN, BG_HOVER, ht)
                            };
                            let fg = if active {
                                INVERT_FG
                            } else {
                                lerp_color(INK_MUTED, INK_STRONG, ht)
                            };
                            ui.painter().rect_filled(r, 0.0, bg);
                            ui.painter().rect_stroke(
                                r,
                                0.0,
                                Stroke::new(1.0, if active { INVERT_BG } else { LINE_SOLID }),
                                StrokeKind::Inside,
                            );
                            ui.painter().text(
                                r.center(),
                                Align2::CENTER_CENTER,
                                title,
                                mono(T_LABEL),
                                fg,
                            );
                            if resp.clicked() {
                                s.player.settings_search.clear();
                                s.set_settings_category(cat);
                            }
                        }
                    });
                });
        },
    );

    draw_content_pane(ui, s, pane_rect, 8.0);
}

fn draw_search_input(ui: &mut egui::Ui, s: &mut AppState, id: &str, w: f32) {
    let has_text = !s.player.settings_search.is_empty();
    let (r, _) = ui.allocate_exact_size(vec2(w, H_FORM_ROW), Sense::hover());
    ui.painter().rect_filled(r, 0.0, BG_SUNKEN);
    let clear_w = if has_text { 22.0 } else { 0.0 };
    let edit_rect = Rect::from_min_max(
        r.min + vec2(8.0, 2.0),
        pos2(r.max.x - 8.0 - clear_w, r.max.y - 2.0),
    );
    let resp = ui.put(
        edit_rect,
        egui::TextEdit::singleline(&mut s.player.settings_search)
            .id(Id::new(("field", id)))
            .font(mono(T_CONTROL))
            .hint_text(
                egui::RichText::new("SEARCH SETTINGS…")
                    .font(mono(T_CONTROL))
                    .color(INK_FAINT),
            )
            .text_color(INK_STRONG)
            .frame(false)
            .vertical_align(Align::Center)
            .desired_width(edit_rect.width().max(40.0)),
    );
    if s.player.focus_settings_search && s.settings_open {
        resp.request_focus();
        s.player.focus_settings_search = false;
    }
    let focus = ease_out_quad(ui.ctx().animate_bool_with_time(
        resp.id.with("active"),
        resp.has_focus(),
        HOVER_ANIM_SECS,
    ));
    ui.painter().rect_stroke(
        r,
        0.0,
        Stroke::new(
            1.0,
            lerp_color(
                if resp.hovered() {
                    LINE_STRONG
                } else {
                    LINE_SOLID
                },
                ACCENT,
                focus,
            ),
        ),
        StrokeKind::Inside,
    );
    if has_text {
        let cr = Rect::from_min_size(pos2(r.max.x - 24.0, r.min.y + 3.0), vec2(20.0, 22.0));
        let cresp = ui
            .interact(cr, Id::new((id, "clear")), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let ch = ease_out_quad(ui.ctx().animate_bool_with_time(
            Id::new((id, "clear_h")),
            cresp.hovered(),
            HOVER_ANIM_SECS,
        ));
        ui.painter().text(
            cr.center(),
            Align2::CENTER_CENTER,
            "×",
            mono(T_CONTROL),
            lerp_color(INK_MUTED, INK_STRONG, ch),
        );
        if cresp.clicked() {
            s.player.settings_search.clear();
            resp.request_focus();
        }
    }
}

fn sidebar_row(
    ui: &mut egui::Ui,
    cat: SettingsCategory,
    title: &str,
    active: bool,
    w: f32,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let ht = ease_out_quad(ui.ctx().animate_bool_with_time(
        Id::new(("settings_nav_h", cat as u8)),
        resp.hovered() || resp.has_focus(),
        HOVER_ANIM_SECS,
    ));
    let p = ui.painter();
    if active {
        let bg = lerp_color(INVERT_BG, INVERT_BG_HOVER, ht);
        p.rect_filled(rect, 0.0, bg);
    } else if ht > 0.01 {
        p.rect_filled(rect, 0.0, with_alpha(BG_HOVER, ht * 0.85));
    }
    if resp.has_focus() {
        p.rect_stroke(rect, 0.0, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
    } else if !active && ht > 0.01 {
        p.rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0, with_alpha(LINE_SOLID, ht)),
            StrokeKind::Inside,
        );
    }
    let col = if active {
        INVERT_FG
    } else {
        lerp_color(INK_MUTED, INK_STRONG, ht)
    };
    p.text(
        pos2(rect.min.x + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        title,
        mono(T_CONTROL),
        col,
    );
    resp.clicked()
}

fn footer_row(ui: &mut egui::Ui, id: &str, label: &str, detail: &str, w: f32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 26.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let ht = ease_out_quad(ui.ctx().animate_bool_with_time(
        Id::new(("settings_foot_h", id)),
        resp.hovered() || resp.has_focus(),
        HOVER_ANIM_SECS,
    ));
    let p = ui.painter();
    p.rect_filled(rect, 0.0, lerp_color(BG_SUNKEN, INVERT_BG, ht));
    p.rect_stroke(
        rect,
        0.0,
        Stroke::new(
            1.0,
            if resp.has_focus() {
                ACCENT
            } else {
                lerp_color(LINE_SOLID, INVERT_BG, ht)
            },
        ),
        StrokeKind::Inside,
    );
    let right_limit = if !detail.is_empty() {
        let dr = p.text(
            pos2(rect.max.x - 8.0, rect.center().y),
            Align2::RIGHT_CENTER,
            detail,
            mono(T_CONTROL),
            lerp_color(INK_FAINT, INVERT_FG, ht),
        );
        dr.left() - 6.0
    } else {
        rect.max.x - 8.0
    };
    let clip = Rect::from_min_max(rect.min, pos2(right_limit, rect.max.y));
    p.with_clip_rect(clip).text(
        pos2(rect.min.x + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        mono(T_CONTROL),
        lerp_color(INK_PRIMARY, INVERT_FG, ht),
    );
    resp.clicked()
}

fn draw_content_pane(ui: &mut egui::Ui, s: &mut AppState, pane: Rect, gutter: f32) {
    let reset = std::mem::take(&mut s.player.reset_settings_scroll);
    let tab_a = s.settings_tab_alpha.clamp(0.0, 1.0);
    let tab_slide = (1.0 - tab_a) * 6.0;
    let animated = pane.translate(vec2(0.0, tab_slide));

    ui.allocate_new_ui(
        egui::UiBuilder::new()
            .max_rect(animated)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(pane));
            ui.multiply_opacity(tab_a);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

            let query = s.player.settings_search.trim().to_lowercase();
            let w = (pane.width() - gutter).max(160.0);
            let pin_shortcuts_header = query.is_empty()
                && s.settings_category == SettingsCategory::Shortcuts
                && pane.height() >= 190.0;

            if pin_shortcuts_header {
                draw_shortcuts_header(ui, s, w);
                ui.add_space(10.0);
            }

            let avail_h = (animated.bottom() - ui.cursor().top()).max(20.0);
            menu_scroll(ui, ("settings_pane", s.settings_category as u8), reset)
                .auto_shrink([false, false])
                .max_height(avail_h)
                .show(ui, |ui| {
                    ui.set_max_width(w);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    let mut changed = false;

                    if !query.is_empty() {
                        changed |= draw_search_results(ui, s, &query, w);
                    } else {
                        match s.settings_category {
                            SettingsCategory::Playback => {
                                page_title(ui, "PLAYBACK");
                                section_heading(ui, "BEHAVIOR");
                                changed |= draw_setting(ui, s, SettingId::LoopVideo, w);
                                changed |= draw_setting(ui, s, SettingId::ResumePlayback, w);
                                changed |= draw_setting(ui, s, SettingId::RememberTracks, w);
                                ui.add_space(14.0);
                                section_heading(ui, "SEEKING");
                                changed |= draw_setting(ui, s, SettingId::SkipInterval, w);
                                ui.add_space(14.0);
                                section_heading(ui, "FOLDER PLAYBACK");
                                changed |= draw_setting(ui, s, SettingId::AutoAdvance, w);
                                changed |= draw_setting(ui, s, SettingId::WrapFolder, w);
                            }
                            SettingsCategory::VideoAudio => {
                                page_title(ui, "VIDEO & AUDIO");
                                section_heading(ui, "VIDEO");
                                changed |= draw_setting(ui, s, SettingId::HardwareDecode, w);
                                ui.add_space(6.0);
                                changed |= draw_setting(ui, s, SettingId::VideoFit, w);
                                ui.add_space(14.0);
                                section_heading(ui, "AUDIO");
                                changed |= draw_setting(ui, s, SettingId::VolumeBoost, w);
                            }
                            SettingsCategory::Subtitles => {
                                page_title(ui, "SUBTITLES");
                                section_heading(ui, "LANGUAGES");
                                changed |= draw_setting(ui, s, SettingId::SubLanguages, w);
                                ui.add_space(14.0);
                                section_heading(ui, "APPEARANCE");
                                changed |= draw_setting(ui, s, SettingId::SubSize, w);
                                ui.add_space(8.0);
                                changed |= draw_setting(ui, s, SettingId::SubPosition, w);
                                ui.add_space(8.0);
                                changed |= draw_setting(ui, s, SettingId::SubOutline, w);
                                ui.add_space(8.0);
                                changed |= draw_setting(ui, s, SettingId::SubBackground, w);
                                ui.add_space(14.0);
                                section_heading(ui, "PREVIEW");
                                draw_subtitle_preview(ui, s, w);
                            }
                            SettingsCategory::WindowControls => {
                                page_title(ui, "WINDOW & CONTROLS");
                                section_heading(ui, "WINDOW");
                                changed |= draw_setting(ui, s, SettingId::PinPlaying, w);
                                changed |= draw_setting(ui, s, SettingId::PauseMinimized, w);
                                changed |= draw_setting(ui, s, SettingId::LockAspect, w);
                                ui.add_space(8.0);
                                changed |= draw_setting(ui, s, SettingId::OpenSize, w);
                                ui.add_space(14.0);
                                section_heading(ui, "PLAYER HUD");
                                changed |= draw_setting(ui, s, SettingId::ProgressLine, w);
                                ui.add_space(14.0);
                                section_heading(ui, "MOUSE CONTROLS");
                                changed |= draw_setting(ui, s, SettingId::ClickAction, w);
                                ui.add_space(8.0);
                                changed |= draw_setting(ui, s, SettingId::ScrollAction, w);
                            }
                            SettingsCategory::FilesHistory => {
                                page_title(ui, "FILES & HISTORY");
                                section_heading(ui, "RECENT FILES");
                                changed |= draw_setting(ui, s, SettingId::KeepRecents, w);
                                ui.add_space(10.0);
                                changed |= draw_setting(ui, s, SettingId::ClearRecents, w);
                            }
                            SettingsCategory::Export => {
                                page_title(ui, "EXPORT");
                                section_heading(ui, "NATIVE EXPORT");
                                changed |= draw_setting(ui, s, SettingId::EditListCuts, w);
                                ui.add_space(6.0);
                                draw_edit_list_notice(ui, w, s.settings.edit_list_cuts);
                                ui.add_space(8.0);
                                changed |= draw_setting(ui, s, SettingId::CpuEncoding, w);
                                ui.add_space(10.0);
                                draw_encoder_status(ui, s, w);
                                ui.add_space(16.0);
                                draw_hairline(ui, w);
                                ui.add_space(14.0);
                                section_heading(ui, "QUICK EXPORT PRESET");
                                draw_setting(ui, s, SettingId::QuickExport, w);
                            }
                            SettingsCategory::Shortcuts => {
                                if !pin_shortcuts_header {
                                    draw_shortcuts_header(ui, s, w);
                                    ui.add_space(10.0);
                                }
                                changed |= draw_shortcuts_list(ui, s, w);
                            }
                        }
                    }

                    if changed {
                        s.save_settings();
                    }
                    ui.add_space(12.0);
                });
        },
    );
}

fn page_title(ui: &mut egui::Ui, title: &str) {
    ui.label(
        egui::RichText::new(title)
            .font(mono(T_SHEET_TITLE))
            .color(INK_STRONG),
    );
    ui.add_space(12.0);
}

fn section_heading(ui: &mut egui::Ui, label: &str) {
    caption(ui, label, INK_FAINT);
    ui.add_space(6.0);
}

fn category_name(cat: SettingsCategory) -> &'static str {
    CATEGORIES
        .iter()
        .find(|(c, _)| *c == cat)
        .map_or("", |(_, name)| *name)
}

fn draw_search_results(ui: &mut egui::Ui, s: &mut AppState, query: &str, w: f32) -> bool {
    let mut changed = false;
    let terms: Vec<&str> = query.split_whitespace().collect();
    let matches_text = |haystack: &str| {
        let lower = haystack.to_lowercase();
        terms.iter().all(|t| lower.contains(t))
    };

    let matched_settings: Vec<&SettingMeta> = SETTINGS_META
        .iter()
        .filter(|m| {
            let cat = category_name(m.category);
            matches_text(&format!(
                "{} {} {} {}",
                m.title, m.description, m.keywords, cat
            ))
        })
        .collect();

    let matched_shortcuts: Vec<(&'static str, &'static str)> = crate::input::KEYS
        .iter()
        .copied()
        .filter(|&(name, default)| {
            let chord = crate::input::display(crate::input::binding(s, name, default));
            matches_text(&format!("{name} {chord} shortcut keybind"))
        })
        .collect();

    if matched_settings.is_empty() && matched_shortcuts.is_empty() {
        ui.add_space(48.0);
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new("NO MATCHING SETTINGS")
                    .font(mono(T_CONTROL))
                    .color(INK_MUTED),
            );
            ui.add_space(10.0);
            if artcraft_secondary_btn(ui, "CLEAR SEARCH", true, vec2(124.0, H_BAR_BTN)).clicked() {
                s.player.settings_search.clear();
            }
        });
        return false;
    }

    caption(
        ui,
        &format!(
            "SEARCH RESULTS  /  {} MATCHES",
            matched_settings.len() + matched_shortcuts.len()
        ),
        INK_FAINT,
    );
    ui.add_space(10.0);

    let mut last_cat: Option<SettingsCategory> = None;
    for meta in matched_settings {
        if last_cat != Some(meta.category) {
            if last_cat.is_some() {
                ui.add_space(10.0);
                draw_hairline(ui, w);
                ui.add_space(10.0);
            }
            section_heading(ui, category_name(meta.category));
            last_cat = Some(meta.category);
        }
        changed |= draw_setting(ui, s, meta.id, w);
        ui.add_space(6.0);
    }

    if !matched_shortcuts.is_empty() {
        if last_cat.is_some() {
            ui.add_space(10.0);
            draw_hairline(ui, w);
            ui.add_space(10.0);
        }
        section_heading(ui, "SHORTCUTS");
        for (name, default) in matched_shortcuts {
            changed |= draw_shortcut_row(ui, s, name, default, w, true);
        }
    }
    changed
}

fn draw_setting(ui: &mut egui::Ui, s: &mut AppState, id: SettingId, w: f32) -> bool {
    let meta = SETTINGS_META
        .iter()
        .find(|m| m.id as u8 == id as u8)
        .unwrap();
    match id {
        SettingId::LoopVideo => {
            if artcraft_toggle_row(
                ui,
                "set_loop",
                meta.title,
                Some(meta.description),
                w,
                &mut s.settings.loop_video,
            ) {
                s.sync_repeat();
                return true;
            }
            false
        }
        SettingId::ResumePlayback => artcraft_toggle_row(
            ui,
            "set_resume",
            meta.title,
            Some(meta.description),
            w,
            &mut s.settings.resume_playback,
        ),
        SettingId::RememberTracks => artcraft_toggle_row(
            ui,
            "set_remember_tracks",
            meta.title,
            Some(meta.description),
            w,
            &mut s.settings.preferences.remember_tracks,
        ),
        SettingId::SkipInterval => {
            setting_block_header(ui, meta.title, Some(meta.description), w);
            artcraft_segmented_strip(
                ui,
                "set_skip_seg",
                &[(5u32, "5S"), (10, "10S"), (15, "15S"), (30, "30S")],
                &mut s.settings.skip_interval_secs,
                true,
                true,
            )
        }
        SettingId::AutoAdvance => artcraft_toggle_row(
            ui,
            "set_auto_advance",
            meta.title,
            Some(meta.description),
            w,
            &mut s.settings.auto_advance_folder,
        ),
        SettingId::WrapFolder => artcraft_toggle_row(
            ui,
            "set_wrap_folder",
            meta.title,
            Some(meta.description),
            w,
            &mut s.settings.wrap_folder_navigation,
        ),
        SettingId::HardwareDecode => {
            let mut hw = s.snapshot.hwdec_enabled;
            if artcraft_toggle_row(
                ui,
                "set_hwdec",
                meta.title,
                Some(meta.description),
                w,
                &mut hw,
            ) {
                s.send_cmd(PlaybackCommand::SetHardwareDecode(hw));
                s.settings.hardware_decode = hw;
                return true;
            }
            false
        }
        SettingId::VideoFit => {
            setting_block_header(ui, meta.title, Some(meta.description), w);
            let mut fit = s.snapshot.fit_mode;
            if artcraft_segmented_strip(
                ui,
                "set_fit_seg",
                &[
                    (VideoFitMode::Fit, "FIT"),
                    (VideoFitMode::Fill, "FILL"),
                    (VideoFitMode::Original, "1:1"),
                ],
                &mut fit,
                true,
                true,
            ) {
                s.send_cmd(PlaybackCommand::SetVideoFitMode(fit));
            }
            false
        }
        SettingId::VolumeBoost => {
            if artcraft_toggle_row(
                ui,
                "set_boost",
                meta.title,
                Some(meta.description),
                w,
                &mut s.settings.preferences.boost,
            ) {
                let on = s.settings.preferences.boost;
                s.send_cmd(PlaybackCommand::SetBoost(on));
                if !on && s.snapshot.volume > 150.0 {
                    s.set_volume_percent(150.0);
                }
                return true;
            }
            false
        }
        SettingId::SubLanguages => {
            setting_block_header(ui, meta.title, Some(meta.description), w);
            let changed = field(
                ui,
                "set_language",
                &mut s.settings.preferences.subtitles,
                "EN,FR,JA",
                w,
            )
            .changed();
            if changed {
                s.set_style();
            }
            changed
        }
        SettingId::SubSize => {
            let changed = artcraft_form_row(ui, "SIZE", w, |ui| {
                artcraft_segmented_strip(
                    ui,
                    "set_subsize",
                    &[(36, "S"), (55, "M"), (72, "L"), (88, "XL")],
                    &mut s.settings.preferences.font_size,
                    true,
                    true,
                )
            });
            if changed {
                s.set_style();
            }
            changed
        }
        SettingId::SubPosition => {
            let changed = artcraft_form_row(ui, "POSITION", w, |ui| {
                artcraft_segmented_strip(
                    ui,
                    "set_subpos",
                    &[(10, "TOP"), (80, "RAISED"), (100, "BOTTOM")],
                    &mut s.settings.preferences.position,
                    true,
                    true,
                )
            });
            if changed {
                s.set_style();
            }
            changed
        }
        SettingId::SubOutline => {
            let changed = artcraft_form_row(ui, "OUTLINE", w, |ui| {
                artcraft_segmented_strip(
                    ui,
                    "set_subline",
                    &[(0, "OFF"), (1, "1"), (3, "3"), (5, "5")],
                    &mut s.settings.preferences.outline,
                    true,
                    true,
                )
            });
            if changed {
                s.set_style();
            }
            changed
        }
        SettingId::SubBackground => {
            let changed = artcraft_toggle_row(
                ui,
                "set_subbg",
                meta.title,
                Some(meta.description),
                w,
                &mut s.settings.preferences.background,
            );
            if changed {
                s.set_style();
            }
            changed
        }
        SettingId::PinPlaying => artcraft_toggle_row(
            ui,
            "set_pin_playing",
            meta.title,
            Some(meta.description),
            w,
            &mut s.settings.preferences.pin_playing,
        ),
        SettingId::PauseMinimized => artcraft_toggle_row(
            ui,
            "set_pause_min",
            meta.title,
            Some(meta.description),
            w,
            &mut s.settings.preferences.pause_minimized,
        ),
        SettingId::LockAspect => {
            if artcraft_toggle_row(
                ui,
                "set_lock_aspect",
                meta.title,
                Some(meta.description),
                w,
                &mut s.settings.lock_aspect_ratio,
            ) {
                s.aspect_lock_changed = true;
                return true;
            }
            false
        }
        SettingId::OpenSize => {
            setting_block_header(ui, meta.title, Some(meta.description), w);
            artcraft_segmented_strip(
                ui,
                "set_open_size",
                &[
                    (DefaultVideoSize::Half, "50%"),
                    (DefaultVideoSize::Native, "100%"),
                    (DefaultVideoSize::Double, "200%"),
                    (DefaultVideoSize::AutoFit, "AUTO"),
                ],
                &mut s.settings.default_video_size,
                true,
                true,
            )
        }
        SettingId::ProgressLine => artcraft_toggle_row(
            ui,
            "set_progress_line",
            meta.title,
            Some(meta.description),
            w,
            &mut s.settings.preferences.progress_line,
        ),
        SettingId::ClickAction => {
            setting_block_header(ui, meta.title, Some(meta.description), w);
            artcraft_segmented_strip(
                ui,
                "set_click_action",
                &[(false, "HIDE CONTROLS"), (true, "PLAY / PAUSE")],
                &mut s.settings.preferences.click_pause,
                true,
                true,
            )
        }
        SettingId::ScrollAction => {
            setting_block_header(ui, meta.title, Some(meta.description), w);
            artcraft_segmented_strip(
                ui,
                "set_scroll_action",
                &[(false, "VOLUME"), (true, "SEEK")],
                &mut s.settings.preferences.scroll_seek,
                true,
                true,
            )
        }
        SettingId::KeepRecents => {
            if artcraft_toggle_row(
                ui,
                "set_keep_recents",
                meta.title,
                Some(meta.description),
                w,
                &mut s.settings.preferences.history,
            ) {
                s.recent_files = if s.settings.preferences.history {
                    s.library
                        .as_ref()
                        .and_then(|l| l.recent_files(10).ok())
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                return true;
            }
            false
        }
        SettingId::ClearRecents => {
            let just_cleared = s
                .player
                .clear_recents_done_at
                .is_some_and(|t| t.elapsed() < Duration::from_millis(1500));
            if just_cleared && let Some(at) = s.player.clear_recents_done_at {
                ui.ctx().request_repaint_after(
                    Duration::from_millis(1500).saturating_sub(at.elapsed()),
                );
            }
            let can_clear = !s.recent_files.is_empty();
            let label = if just_cleared {
                "CLEARED"
            } else if can_clear {
                "CLEAR HISTORY"
            } else {
                "NO RECENT FILES"
            };
            let btn_w = 136.0;
            let text_w = (w - btn_w - 24.0).max(80.0);
            let title_g =
                ui.painter()
                    .layout(meta.title.to_owned(), mono(T_CONTROL), INK_PRIMARY, text_w);
            let desc_g = ui.painter().layout(
                meta.description.to_owned(),
                mono(T_LABEL),
                INK_MUTED,
                text_w,
            );
            let text_h = title_g.size().y + 3.0 + desc_g.size().y;
            let row_h = (text_h + 14.0).max(38.0);
            let (row_r, _) = ui.allocate_exact_size(vec2(w, row_h), Sense::hover());
            let top = row_r.center().y - text_h * 0.5;
            ui.painter()
                .galley(pos2(row_r.min.x + 8.0, top), title_g.clone(), INK_PRIMARY);
            ui.painter().galley(
                pos2(row_r.min.x + 8.0, top + title_g.size().y + 3.0),
                desc_g,
                INK_MUTED,
            );
            let btn_rect = Rect::from_min_size(
                pos2(row_r.max.x - btn_w, row_r.center().y - H_BAR_BTN * 0.5),
                vec2(btn_w, H_BAR_BTN),
            );
            if artcraft_secondary_btn_at(ui, btn_rect, "set_clear_recents", label, can_clear)
                .clicked()
            {
                s.clear_recent_files();
            }
            false
        }
        SettingId::EditListCuts => {
            if artcraft_toggle_row(
                ui,
                "set_edit_list",
                meta.title,
                Some(meta.description),
                w,
                &mut s.settings.edit_list_cuts,
            ) {
                s.recompute_export_plan();
                return true;
            }
            false
        }
        SettingId::CpuEncoding => {
            if artcraft_toggle_row(
                ui,
                "set_cpu_enc",
                meta.title,
                Some(meta.description),
                w,
                &mut s.settings.quality_first_encoding,
            ) {
                s.recompute_export_plan();
                return true;
            }
            false
        }
        SettingId::QuickExport => {
            forms::quick_inline(ui, s, w);
            false
        }
    }
}

fn setting_block_header(ui: &mut egui::Ui, title: &str, desc: Option<&str>, w: f32) {
    let title_g = ui
        .painter()
        .layout(title.to_owned(), mono(T_CONTROL), INK_PRIMARY, w - 16.0);
    let desc_g = desc.map(|d| {
        ui.painter()
            .layout(d.to_owned(), mono(T_LABEL), INK_MUTED, w - 16.0)
    });
    let h = title_g.size().y + desc_g.as_ref().map_or(0.0, |g| 3.0 + g.size().y);
    let (r, _) = ui.allocate_exact_size(vec2(w, h + 6.0), Sense::hover());
    ui.painter().galley(
        pos2(r.min.x + 8.0, r.min.y + 2.0),
        title_g.clone(),
        INK_PRIMARY,
    );
    if let Some(dg) = desc_g {
        ui.painter().galley(
            pos2(r.min.x + 8.0, r.min.y + 5.0 + title_g.size().y),
            dg,
            INK_MUTED,
        );
    }
    ui.add_space(4.0);
}

fn draw_subtitle_preview(ui: &mut egui::Ui, s: &AppState, w: f32) {
    let p = &s.settings.preferences;
    let (rect, _) = ui.allocate_exact_size(vec2(w, 56.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, BG_SUNKEN);
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, LINE_SOLID), StrokeKind::Inside);

    let font_px = match p.font_size {
        0..=44 => T_LABEL,
        45..=64 => T_CONTROL,
        65..=80 => 14.0,
        _ => T_SHEET_TITLE,
    };
    let y = match p.position {
        0..=35 => rect.min.y + 16.0,
        36..=89 => rect.center().y - 3.0,
        _ => rect.max.y - 16.0,
    };
    let sample = "SAMPLE SUBTITLE LINE";
    let galley = painter.layout_no_wrap(sample.to_owned(), mono(font_px), INK_STRONG);
    let text_pos = pos2(
        rect.center().x - galley.size().x * 0.5,
        y - galley.size().y * 0.5,
    );
    let text_rect = Rect::from_min_size(text_pos, galley.size()).expand2(vec2(8.0, 3.0));
    if p.background {
        painter.rect_filled(
            text_rect,
            0.0,
            Color32::from_rgba_unmultiplied(0, 0, 0, 196),
        );
    }
    if p.outline > 0 {
        let d = (p.outline as f32 * 0.45).clamp(0.75, 2.0);
        for (ox, oy) in [(-d, 0.0), (d, 0.0), (0.0, -d), (0.0, d)] {
            painter.text(
                pos2(rect.center().x + ox, y + oy),
                Align2::CENTER_CENTER,
                sample,
                mono(font_px),
                Color32::BLACK,
            );
        }
    }
    painter.galley(text_pos, galley, INK_STRONG);
}

fn draw_edit_list_notice(ui: &mut egui::Ui, w: f32, active: bool) {
    let t = ease_out_cubic(ui.ctx().animate_bool_with_time(
        Id::new("edit_list_notice_active"),
        active,
        0.135,
    ));
    let fg = lerp_color(INK_MUTED, Color32::from_rgb(245, 178, 178), t);
    let border = lerp_color(LINE_SOLID, DANGER_RED, t);
    let text = "NOTE: EDIT LISTS DO NOT DELETE HIDDEN FOOTAGE. SOME PLAYERS OR EDITORS MAY STILL EXPOSE FRAMES OUTSIDE YOUR SELECTION.";
    let galley = ui
        .painter()
        .layout(text.to_owned(), mono(T_LABEL), fg, (w - 24.0).max(80.0));
    let (r, _) = ui.allocate_exact_size(vec2(w, galley.size().y + 14.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 0.0, BG_SUNKEN);
    p.rect_stroke(r, 0.0, Stroke::new(1.0, border), StrokeKind::Inside);
    p.galley(r.min + vec2(12.0, 7.0), galley, fg);
}

fn draw_encoder_status(ui: &mut egui::Ui, s: &mut AppState, w: f32) {
    s.ensure_encoders();
    let (k, v) = if s.probing_encoders {
        ("ENCODERS", "CHECKING HARDWARE…".to_owned())
    } else if s.available_hw_encoders.is_empty() {
        ("ENCODERS", "SOFTWARE  /  X264, X265".to_owned())
    } else {
        (
            "HW ENCODERS",
            s.available_hw_encoders
                .iter()
                .map(|e| e.split('@').next().unwrap_or(e))
                .collect::<Vec<_>>()
                .join(", ")
                .to_uppercase(),
        )
    };
    let inner_w = (w - 24.0).max(80.0);
    let key_g = ui
        .painter()
        .layout_no_wrap(k.to_owned(), mono(T_LABEL), INK_MUTED);
    let val_g = ui
        .painter()
        .layout(v, mono(T_CONTROL), INK_PRIMARY, inner_w);
    let single_line = val_g.rows.len() <= 1 && key_g.size().x + 16.0 + val_g.size().x <= inner_w;
    let total_h = if single_line {
        30.0
    } else {
        8.0 + key_g.size().y + 4.0 + val_g.size().y + 8.0
    };
    let (rect, _) = ui.allocate_exact_size(vec2(w, total_h), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 0.0, BG_SUNKEN);
    p.rect_stroke(rect, 0.0, Stroke::new(1.0, LINE_SOLID), StrokeKind::Inside);
    if single_line {
        p.galley(
            pos2(rect.min.x + 12.0, rect.center().y - key_g.size().y * 0.5),
            key_g,
            INK_MUTED,
        );
        p.galley(
            pos2(
                rect.max.x - 12.0 - val_g.size().x,
                rect.center().y - val_g.size().y * 0.5,
            ),
            val_g,
            INK_PRIMARY,
        );
    } else {
        let top = rect.min.y + 8.0;
        p.galley(pos2(rect.min.x + 12.0, top), key_g.clone(), INK_MUTED);
        p.galley(
            pos2(rect.min.x + 12.0, top + key_g.size().y + 4.0),
            val_g,
            INK_PRIMARY,
        );
    }
}

fn draw_shortcuts_header(ui: &mut egui::Ui, s: &mut AppState, w: f32) {
    page_title(ui, "SHORTCUTS");
    let confirm_active = s
        .player
        .shortcuts_confirm_reset_until
        .is_some_and(|until| Instant::now() < until);
    if !confirm_active {
        s.player.shortcuts_confirm_reset_until = None;
    } else if let Some(until) = s.player.shortcuts_confirm_reset_until {
        ui.ctx()
            .request_repaint_after(until.saturating_duration_since(Instant::now()));
    }
    let has_custom = !s.settings.preferences.bindings.is_empty();
    let btn_w = 132.0;
    let gap = 8.0;
    let (row, _) = ui.allocate_exact_size(vec2(w, H_FORM_ROW), Sense::hover());
    let search_rect = Rect::from_min_size(row.min, vec2((w - btn_w - gap).max(80.0), H_FORM_ROW));
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(search_rect), |ui| {
        field(
            ui,
            "shortcuts_filter",
            &mut s.player.shortcuts_search,
            "FILTER SHORTCUTS OR KEYS…",
            search_rect.width(),
        );
    });
    let btn_rect = Rect::from_min_size(pos2(row.max.x - btn_w, row.min.y), vec2(btn_w, H_FORM_ROW));
    if confirm_active {
        if danger_btn_at(ui, btn_rect, "shortcuts_confirm_reset", "CONFIRM RESET?").clicked() {
            s.settings.preferences.bindings.clear();
            s.player.remapping = None;
            s.player.conflict = None;
            s.player.shortcuts_confirm_reset_until = None;
            s.save_settings();
        }
    } else if artcraft_secondary_btn_at(
        ui,
        btn_rect,
        "shortcuts_reset_all",
        "RESTORE DEFAULTS",
        has_custom,
    )
    .clicked()
    {
        s.player.shortcuts_confirm_reset_until = Some(Instant::now() + Duration::from_secs(3));
    }
}

fn draw_shortcuts_list(ui: &mut egui::Ui, s: &mut AppState, w: f32) -> bool {
    let mut changed = false;
    let filter = s.player.shortcuts_search.trim().to_lowercase();
    let find_default = |name: &str| {
        crate::input::KEYS
            .iter()
            .find(|&&(n, _)| n == name)
            .map(|&(_, d)| d)
    };
    let matches_filter = |s: &AppState, name: &str, default: &str| {
        if filter.is_empty() {
            return true;
        }
        let chord = crate::input::display(crate::input::binding(s, name, default));
        name.to_lowercase().contains(&filter) || chord.to_lowercase().contains(&filter)
    };

    let mut any_match = false;
    for (gi, &(group_title, commands)) in SHORTCUT_GROUPS.iter().enumerate() {
        let items: Vec<(&'static str, &'static str)> = commands
            .iter()
            .filter_map(|&name| find_default(name).map(|d| (name, d)))
            .filter(|&(name, d)| matches_filter(s, name, d))
            .collect();
        if items.is_empty() {
            continue;
        }
        any_match = true;
        if gi > 0 {
            ui.add_space(12.0);
        }
        section_heading(ui, group_title);
        for (name, default) in items {
            changed |= draw_shortcut_row(ui, s, name, default, w, false);
        }
    }

    let jump_items: Vec<(&'static str, &'static str)> = PERCENT_JUMPS
        .iter()
        .filter_map(|&name| find_default(name).map(|d| (name, d)))
        .filter(|&(name, d)| matches_filter(s, name, d))
        .collect();
    if !jump_items.is_empty() {
        any_match = true;
        ui.add_space(12.0);
        let expanded = !filter.is_empty() || s.player.shortcuts_jumps_expanded;
        let chevron = if expanded { "▾" } else { "▸" };
        if menus::row(
            ui,
            "shortcuts_jumps_toggle",
            &format!("{chevron}  PERCENTAGE JUMPS (0%–90%)"),
            "0–9",
            false,
            w,
        ) {
            s.player.shortcuts_jumps_expanded = !s.player.shortcuts_jumps_expanded;
        }
        let expand_t = ease_out_cubic(ui.ctx().animate_bool_with_time(
            Id::new("shortcuts_jumps_expand"),
            expanded,
            0.14,
        ));
        if expand_t > 0.01 {
            let full_h = jump_items.len() as f32 * 32.0;
            let (slot, _) = ui.allocate_exact_size(vec2(w, full_h * expand_t), Sense::hover());
            let inner = Rect::from_min_size(slot.min, vec2(w, full_h));
            ui.allocate_new_ui(
                egui::UiBuilder::new()
                    .max_rect(inner)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.set_clip_rect(ui.clip_rect().intersect(slot));
                    ui.multiply_opacity(expand_t);
                    if !expanded {
                        ui.disable();
                    }
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    for (name, default) in jump_items {
                        changed |= draw_shortcut_row(ui, s, name, default, w, false);
                    }
                },
            );
        }
    }

    if !any_match {
        ui.add_space(28.0);
        caption(ui, "NO MATCHING SHORTCUTS", INK_MUTED);
    }
    changed
}

fn draw_shortcut_row(
    ui: &mut egui::Ui,
    s: &mut AppState,
    name: &'static str,
    default: &'static str,
    w: f32,
    from_global_search: bool,
) -> bool {
    let mut changed = false;
    let pick = s.player.remapping == Some(name);
    let custom = s.settings.preferences.bindings.contains_key(name);
    let reset_w = if custom && !pick { 28.0 } else { 0.0 };
    let row_w = w - if reset_w > 0.0 { reset_w + 4.0 } else { 0.0 };
    let chord = if pick {
        "PRESS KEY  ·  ESC TO CANCEL".into()
    } else {
        crate::input::display(crate::input::binding(s, name, default)).to_uppercase()
    };

    let (slot, _) = ui.allocate_exact_size(vec2(w, 32.0), Sense::hover());
    let main_rect = Rect::from_min_size(slot.min, vec2(row_w, 32.0));
    let clicked = ui
        .allocate_new_ui(egui::UiBuilder::new().max_rect(main_rect), |ui| {
            menus::row(ui, ("key", name), name, &chord, pick, row_w)
        })
        .inner;
    if clicked {
        if from_global_search {
            s.settings_category = SettingsCategory::Shortcuts;
        }
        s.player.remapping = (!pick).then_some(name);
        s.player.conflict = None;
    }
    if custom && !pick {
        let rr = Rect::from_min_size(
            pos2(slot.max.x - reset_w, slot.min.y + 2.0),
            vec2(reset_w, 28.0),
        );
        let resp = artcraft_secondary_btn_at(ui, rr, &format!("reset_{name}"), "↺", true);
        resp.clone().artcraft_tip("RESET SHORTCUT TO DEFAULT");
        if resp.clicked() {
            s.settings.preferences.bindings.remove(name);
            changed = true;
        }
    }
    if pick && let Some(err) = &s.player.conflict {
        ui.add_space(2.0);
        caption(ui, &err.to_uppercase(), DANGER_RED);
        ui.add_space(4.0);
    }
    changed
}

fn update_button(ui: &mut egui::Ui, state: &mut AppState, pop_w: f32) {
    let ver = env!("CARGO_PKG_VERSION");
    let update_label = match &state.update_ui {
        UpdateUi::Idle => format!("UPDATES  /  V{ver}"),
        UpdateUi::Checking => "CHECKING…".to_string(),
        UpdateUi::UpToDate => format!("UP TO DATE  /  V{ver}"),
        UpdateUi::NoReleases => "NO RELEASES YET".to_string(),
        UpdateUi::Available { version, .. } => format!("VIDE {version}  ↗"),
        UpdateUi::Failed => "CHECK FAILED  /  RETRY".to_string(),
    };
    let (rect, _) = ui.allocate_exact_size(vec2(pop_w, 26.0), Sense::hover());
    let resp = artcraft_secondary_btn_at(
        ui,
        rect,
        "update_check_btn",
        &update_label,
        state.update_ui != UpdateUi::Checking,
    );
    if resp.clicked() {
        if let UpdateUi::Available { url, .. } = &state.update_ui {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        } else {
            state.check_for_updates();
        }
    }
}
