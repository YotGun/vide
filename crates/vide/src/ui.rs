use crate::icons;
use crate::state::{ActivePopover, AppState};
use crate::window_win::show_in_folder;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily,
    FontId, Id, LayerId, Layout, Order, Pos2, Rect, Sense, Stroke, StrokeKind, pos2, vec2,
};
use media_core::{
    ExportMode, FpsChoice, GifDither, PlaybackCommand, PlaybackState, QualityPreset,
    RequestedExportMode, ResolutionCap, SeekMode, StepDirection, StreamAction, TrackKind,
    VideoCodecChoice, VideoFitMode, time::format_micros_hms_ms, time::format_secs_compact,
};

// ============================================================================
// ArtCraft Swiss-Editorial Design Tokens (getartcraft.com)
// ============================================================================

// Surfaces
const BG_CANVAS: Color32 = Color32::from_rgb(18, 19, 22); // #121316
const BG_RAISED: Color32 = Color32::from_rgb(16, 16, 20); // #101014
const BG_SUNKEN: Color32 = Color32::from_rgb(6, 6, 7); // #060607
const BG_HOVER: Color32 = Color32::from_rgb(31, 31, 36); // #1F1F24

// Ink hierarchy
const INK_STRONG: Color32 = Color32::from_rgb(255, 255, 255); // #FFFFFF
const INK_PRIMARY: Color32 = Color32::from_rgb(242, 241, 238); // #F2F1EE
const INK_MUTED: Color32 = Color32::from_rgb(160, 160, 158); // ~63% #F2F1EE
const INK_FAINT: Color32 = Color32::from_rgb(106, 106, 108); // ~40% #F2F1EE

// Hairlines
const LINE: Color32 = Color32::from_rgba_premultiplied(242, 241, 238, 38); // #F2F1EE26
const LINE_SOLID: Color32 = Color32::from_rgb(44, 44, 48); // Solid equivalent for opaque panels
const LINE_STRONG: Color32 = Color32::from_rgb(84, 84, 90);

// Accents & semantic
const ACCENT_BLUE: Color32 = Color32::from_rgb(45, 129, 255); // #2D81FF
const ACCENT_BLUE_HOVER: Color32 = Color32::from_rgb(31, 102, 214); // #1F66D6 darkened cobalt on hover
const DANGER_RED: Color32 = Color32::from_rgb(232, 68, 68);

// Inverted high-contrast CTA (darkens cleanly on hover!)
const INVERT_BG: Color32 = Color32::from_rgb(246, 246, 244);
const INVERT_BG_HOVER: Color32 = Color32::from_rgb(206, 205, 202);
const INVERT_FG: Color32 = Color32::from_rgb(11, 11, 12); // #0B0B0C

// Typography scale (strictly quantized for visual consistency)
const T_MICRO: f32 = 9.5;
const T_LABEL: f32 = 10.5;
const T_CONTROL: f32 = 11.0;
const T_INPUT: f32 = 11.5;
const T_BODY: f32 = 13.0;
const T_SHEET_TITLE: f32 = 16.0;

// 4px architectural spacing scale
const S_XS: f32 = 4.0;
const S_SM: f32 = 8.0;
const S_MD: f32 = 12.0;
const S_LG: f32 = 16.0;
const S_XL: f32 = 20.0;

// Standardized control heights
const H_TOGGLE: f32 = 20.0;
const H_BAR_BTN: f32 = 28.0;
const H_FORM_ROW: f32 = 28.0;
const H_CTA: f32 = 32.0;

// Standardized smooth hover animation timings
const HOVER_ANIM_SECS: f32 = 0.12;
const ICON_HOVER_SECS: f32 = 0.15;

#[inline]
fn ease_hover(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub struct UiOutput {
    pub pointer_over_controls: bool,
    pub pointer_in_left_edge: bool,
    pub pointer_in_right_edge: bool,
    pub video_clicked: bool,
    pub video_double_clicked: bool,
    pub start_window_drag: bool,
}

#[inline]
fn with_alpha(c: Color32, alpha_mul: f32) -> Color32 {
    let a = ((c.a() as f32) * alpha_mul.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

#[inline]
fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Color32::from_rgba_unmultiplied(
        (a.r() as f32 * inv + b.r() as f32 * t).round() as u8,
        (a.g() as f32 * inv + b.g() as f32 * t).round() as u8,
        (a.b() as f32 * inv + b.b() as f32 * t).round() as u8,
        (a.a() as f32 * inv + b.a() as f32 * t).round() as u8,
    )
}

#[inline]
fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

#[inline]
fn sans(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

/// Apply ArtCraft's Swiss-editorial dark design tokens and crisp system typography.
pub fn apply_artcraft_theme(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let sans_candidates = [
        r"C:\Windows\Fonts\SegUIVar.ttf",
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
    ];
    for path in sans_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("sys_sans".to_owned(), FontData::from_owned(bytes).into());
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "sys_sans".to_owned());
            break;
        }
    }

    let mono_candidates = [
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
    ];
    for path in mono_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("sys_mono".to_owned(), FontData::from_owned(bytes).into());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, "sys_mono".to_owned());
            break;
        }
    }

    ctx.set_fonts(fonts);

    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(INK_PRIMARY);
    visuals.window_fill = BG_RAISED;
    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.extreme_bg_color = BG_SUNKEN;
    visuals.faint_bg_color = BG_CANVAS;
    visuals.window_corner_radius = CornerRadius::same(0);
    visuals.window_stroke = Stroke::new(1.0, LINE_SOLID);
    visuals.popup_shadow = egui::Shadow::NONE;
    visuals.window_shadow = egui::Shadow::NONE;

    visuals.widgets.noninteractive.bg_fill = BG_RAISED;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, INK_PRIMARY);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE_SOLID);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(0);

    visuals.widgets.inactive.bg_fill = BG_SUNKEN;
    visuals.widgets.inactive.weak_bg_fill = BG_RAISED;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, INK_PRIMARY);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, LINE_SOLID);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(0);

    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_HOVER;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, INK_STRONG);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, LINE_STRONG);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(0);

    visuals.widgets.active.bg_fill = BG_HOVER;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, INK_STRONG);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_BLUE);
    visuals.widgets.active.corner_radius = CornerRadius::same(0);

    visuals.selection.bg_fill = ACCENT_BLUE;
    visuals.selection.stroke = Stroke::new(1.0, INK_STRONG);
    ctx.set_visuals(visuals);

    // Crisp monochrome tooltips matching ArtCraft
    ctx.style_mut(|style| {
        style.interaction.tooltip_delay = 0.42;
    });
}

pub fn draw_ui(ctx: &egui::Context, state: &mut AppState) -> UiOutput {
    let screen = ctx.screen_rect();
    let pointer_pos = ctx.input(|i| i.pointer.hover_pos());
    let video_active = state.is_video_view_active();

    let edge_w = (screen.width() * 0.11).clamp(56.0, 124.0);
    let edge_top = screen.min.y + 48.0;
    let bar_h_cur = 108.0 + (136.0 - 108.0) * state.trim_anim;
    let edge_bot = screen.max.y - (bar_h_cur + 24.0);
    let (in_left_edge, in_right_edge) =
        if video_active && !state.save_sheet_open && edge_bot > edge_top + 40.0 {
            let lz = Rect::from_min_max(
                pos2(screen.min.x, edge_top),
                pos2(screen.min.x + edge_w, edge_bot),
            );
            let rz = Rect::from_min_max(
                pos2(screen.max.x - edge_w, edge_top),
                pos2(screen.max.x, edge_bot),
            );
            (
                pointer_pos.is_some_and(|p| lz.contains(p)),
                pointer_pos.is_some_and(|p| rz.contains(p)),
            )
        } else {
            (false, false)
        };

    let mut out = UiOutput {
        pointer_over_controls: false,
        pointer_in_left_edge: in_left_edge,
        pointer_in_right_edge: in_right_edge,
        video_clicked: false,
        video_double_clicked: false,
        start_window_drag: false,
    };

    // Main menu stays displayed until the first real video frame is loaded;
    // once ready, aspect fit settles behind a flat #121316 veil and simply fades cleanly into the video!
    if !video_active {
        if !state.direct_launch_loading {
            draw_empty_landing(ctx, state, screen);
        }
        out.pointer_over_controls = true;
    } else if state.load_fade_alpha > 0.005 {
        egui::Area::new(Id::new("video_load_fade_veil"))
            .fixed_pos(screen.min)
            .interactable(false)
            .order(Order::Middle)
            .show(ctx, |ui| {
                ui.painter()
                    .rect_filled(screen, 0.0, with_alpha(BG_CANVAS, state.load_fade_alpha));
            });
    }

    // Transparent top-right minimize/maximize/close strip (flush to sharp 90° window edge)
    let top_btns_rect = Rect::from_min_max(
        pos2(screen.max.x - 124.0, screen.min.y),
        pos2(screen.max.x, screen.min.y + 36.0),
    );
    let top_strip = Rect::from_min_max(screen.min, pos2(screen.max.x, screen.min.y + 40.0));
    let top_btns_hovered = pointer_pos.is_some_and(|p| top_btns_rect.contains(p));
    let top_hovered = pointer_pos.is_some_and(|p| top_strip.contains(p));
    if top_hovered && !state.ui_manually_hidden {
        out.pointer_over_controls = true;
    }
    let top_alpha = if !video_active {
        1.0
    } else if state.ui_manually_hidden {
        if top_btns_hovered { 0.96 } else { 0.0 }
    } else if top_hovered {
        1.0
    } else {
        state.hud_alpha
    };
    if top_alpha > 0.01 {
        draw_top_overlay(ctx, state, screen, top_alpha, &mut out);
    }

    // Side folder arrows (invisible by default; pop in only on open / switch / side approach)
    if video_active && !state.save_sheet_open && draw_edge_arrows(ctx, state, screen) {
        out.pointer_over_controls = true;
    }

    // Dynamic-width ArtCraft bottom control bar (smoothly morphs between Playback & Trim!)
    if video_active && state.hud_alpha > 0.01 && draw_bottom_bar(ctx, state, screen, pointer_pos) {
        out.pointer_over_controls = true;
    }

    // Crisp hairline-bordered popovers (smooth open AND close animations!)
    if video_active
        && state.rendered_popover != ActivePopover::None
        && state.popover_alpha > 0.01
        && draw_active_popover(ctx, state, screen, pointer_pos)
    {
        out.pointer_over_controls = true;
    }

    // High-contrast ArtCraft 3-mode Export Sheet (smooth open AND close animations!)
    if state.sheet_alpha > 0.01 {
        draw_export_sheet(ctx, state, screen);
        if state.save_sheet_open {
            out.pointer_over_controls = true;
        }
    }

    // Toast or subtle ephemeral keyboard/wheel OSD pill (never overlap!)
    if state.toast.is_some() {
        draw_toast(ctx, state, screen);
    } else if video_active && state.osd_flash.is_some() && !state.save_sheet_open {
        draw_osd_flash(ctx, state);
    }

    // Subtle cinema darken veil during fullscreen enter/exit transitions
    if state.fs_veil_alpha > 0.005 {
        egui::Area::new(Id::new("fullscreen_transition_veil"))
            .fixed_pos(screen.min)
            .interactable(false)
            .order(Order::Debug)
            .show(ctx, |ui| {
                ui.painter().rect_filled(
                    screen,
                    0.0,
                    Color32::from_rgba_unmultiplied(
                        6,
                        6,
                        7,
                        (state.fs_veil_alpha * 255.0).round() as u8,
                    ),
                );
            });
    }

    // Background video interaction: Click = hide/show UI (NOT pause), Double-click = FS, Drag = move
    if video_active && !state.save_sheet_open {
        let bg_layer = LayerId::new(Order::Background, Id::new("video_bg_interact"));
        let bg_ui = egui::Ui::new(
            ctx.clone(),
            Id::new("video_bg_interact_ui"),
            egui::UiBuilder::new().max_rect(screen).layer_id(bg_layer),
        );
        let resp = bg_ui.interact(
            screen,
            Id::new("video_surface_sense"),
            Sense::click_and_drag(),
        );
        if resp.double_clicked() && !out.pointer_over_controls {
            out.video_double_clicked = true;
        } else if resp.clicked() && !out.pointer_over_controls {
            out.video_clicked = true;
        } else if resp.drag_started() && !out.pointer_over_controls && !state.is_fullscreen {
            out.start_window_drag = true;
        }
    }

    out
}

/// Editorial ArtCraft empty landing canvas (`#121316`, geometric VIDE logo, exact hairline alignment).
fn draw_empty_landing(ctx: &egui::Context, state: &mut AppState, screen: Rect) {
    let interactive = !state.loading_from_landing;

    egui::Area::new(Id::new("empty_landing"))
        .fixed_pos(screen.min)
        .interactable(interactive)
        .order(Order::Background)
        .show(ctx, |ui| {
            let painter = ui.painter().clone();
            painter.rect_filled(screen, 0.0, BG_CANVAS);

            let content_w = (screen.width() - 96.0).clamp(360.0, 620.0);
            let recents_count = state.recent_files.len().min(5);
            let has_err = state.backend_error.is_some();

            // Exact deterministic height calculation (zero vertical centering drift!)
            let header_h =
                16.0 + 14.0 + 38.0 + 12.0 + 18.0 + if has_err { 28.0 } else { 0.0 } + 22.0 + 34.0;
            let recents_h = if recents_count > 0 {
                28.0 + 1.0 + 16.0 + 16.0 + 10.0 + (recents_count as f32) * 32.0
            } else {
                0.0
            };
            let total_h = (header_h + recents_h).min(screen.height() - 64.0);
            let content_rect = Rect::from_center_size(screen.center(), vec2(content_w, total_h));

            let inner_resp =
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(content_rect), |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                    ui.label(
                        egui::RichText::new("01 / MEDIA VIEWER")
                            .size(T_LABEL)
                            .family(FontFamily::Monospace)
                            .color(INK_FAINT),
                    );
                    ui.add_space(14.0);

                    // Bespoke Swiss-modernist geometric vector `VIDE▪` wordmark
                    let (logo_rect, _) =
                        ui.allocate_exact_size(vec2(content_w, 38.0), Sense::hover());
                    icons::paint_vide_logo(
                        ui.painter(),
                        logo_rect.min,
                        36.0,
                        INK_STRONG,
                        ACCENT_BLUE,
                    );

                    ui.add_space(12.0);
                    ui.label(
                        egui::RichText::new("Drop any media file anywhere to start.")
                            .size(T_BODY)
                            .color(INK_MUTED),
                    );

                    if let Some(err) = &state.backend_error {
                        ui.add_space(S_MD);
                        ui.label(
                            egui::RichText::new(err)
                                .size(T_INPUT)
                                .family(FontFamily::Monospace)
                                .color(DANGER_RED),
                        );
                    }

                    ui.add_space(22.0);
                    // Explicitly centered CTA + format/loading metadata strip
                    let (cta_row, _) =
                        ui.allocate_exact_size(vec2(content_w, 34.0), Sense::hover());
                    let btn_rect = Rect::from_min_size(cta_row.min, vec2(138.0, 34.0));
                    if artcraft_primary_btn_at(
                        ui,
                        btn_rect,
                        "landing_open_btn",
                        if state.loading_from_landing {
                            "LOADING…"
                        } else {
                            "OPEN FILE ↗"
                        },
                        !state.loading_from_landing,
                    )
                    .clicked()
                    {
                        state.open_file_dialog();
                    }
                    let meta_txt = if state.loading_from_landing {
                        "LOADING VIDEO FRAME…"
                    } else {
                        "MP4 · MKV · MOV · WEBM · GIF EXPORT"
                    };
                    let meta_col = if state.loading_from_landing {
                        ACCENT_BLUE
                    } else {
                        INK_FAINT
                    };
                    ui.painter().text(
                        pos2(btn_rect.max.x + 14.0, cta_row.center().y),
                        Align2::LEFT_CENTER,
                        meta_txt,
                        mono(T_LABEL),
                        meta_col,
                    );

                    if recents_count > 0 {
                        ui.add_space(28.0);
                        draw_hairline(ui, content_w);
                        ui.add_space(S_LG);
                        let (hdr_row, _) =
                            ui.allocate_exact_size(vec2(content_w, 16.0), Sense::hover());
                        ui.painter().text(
                            pos2(hdr_row.min.x, hdr_row.center().y),
                            Align2::LEFT_CENTER,
                            "02 / RECENT",
                            mono(T_LABEL),
                            INK_FAINT,
                        );
                        let clr_rect = Rect::from_min_size(
                            pos2(hdr_row.max.x - 52.0, hdr_row.center().y - 9.0),
                            vec2(52.0, 18.0),
                        );
                        let clr_resp = ui
                            .interact(clr_rect, Id::new("landing_clear_recents"), Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand);
                        let clr_ht = ease_hover(ui.ctx().animate_bool_with_time(
                            Id::new("landing_clear_recents_h"),
                            clr_resp.hovered() && !state.loading_from_landing,
                            HOVER_ANIM_SECS,
                        ));
                        if clr_ht > 0.01 {
                            ui.painter()
                                .rect_filled(clr_rect, 0.0, with_alpha(INVERT_BG, clr_ht));
                        }
                        ui.painter().rect_stroke(
                            clr_rect,
                            0.0,
                            Stroke::new(1.0, lerp_color(LINE_SOLID, INVERT_BG, clr_ht)),
                            StrokeKind::Inside,
                        );
                        ui.painter().text(
                            clr_rect.center(),
                            Align2::CENTER_CENTER,
                            "CLEAR",
                            mono(10.0),
                            lerp_color(INK_MUTED, INVERT_FG, clr_ht),
                        );
                        let clear_clicked = !state.loading_from_landing && clr_resp.clicked();
                        ui.add_space(10.0);

                        let mut open_recent = None;
                        for (idx, item) in state.recent_files.iter().take(5).enumerate() {
                            let is_loading_item =
                                state.loading_path.as_ref().is_some_and(|p| p == &item.path);
                            let row_resp = artcraft_numbered_row(
                                ui,
                                idx,
                                &format!("{:02}", idx + 1),
                                &item.display_name,
                                content_w,
                                is_loading_item,
                            );
                            if !state.loading_from_landing && row_resp.clicked() {
                                open_recent = Some(item.path.clone());
                            }
                        }
                        if clear_clicked {
                            state.clear_recent_files();
                        } else if let Some(p) = open_recent {
                            state.open_single_file(p, false, true);
                        }
                    }
                });

            // Left vertical architectural rule aligned pixel-exact to top of 01 / MEDIA VIEWER and bottom of content
            let used = inner_resp.response.rect;
            let rule_x = (content_rect.min.x - 20.0).round() + 0.5;
            painter.line_segment(
                [pos2(rule_x, used.min.y), pos2(rule_x, used.max.y)],
                Stroke::new(1.0, LINE),
            );
        });
}

fn draw_top_overlay(
    ctx: &egui::Context,
    state: &mut AppState,
    screen: Rect,
    alpha: f32,
    out: &mut UiOutput,
) {
    egui::Area::new(Id::new("top_overlay"))
        .fixed_pos(screen.min)
        .order(Order::Foreground)
        .show(ctx, |ui| {
            let painter = ui.painter();

            // Invisible top drag strip (excluding top-right 120px window buttons)
            let drag_rect = Rect::from_min_max(
                screen.min,
                pos2(
                    (screen.max.x - 120.0).max(screen.min.x),
                    screen.min.y + 32.0,
                ),
            );
            let drag_resp = ui.interact(
                drag_rect,
                Id::new("top_drag_strip"),
                Sense::click_and_drag(),
            );
            if drag_resp.drag_started() && !state.is_fullscreen {
                out.start_window_drag = true;
            }
            if drag_resp.double_clicked() {
                state.req_toggle_maximize = true;
            }

            // Transparent-background top-right window controls flush to sharp 90° window edge
            let btn_w = 40.0;
            let btn_h = 32.0;
            let top_y = screen.min.y;
            let right_x = screen.max.x;

            let close_rect = Rect::from_min_size(pos2(right_x - btn_w, top_y), vec2(btn_w, btn_h));
            let max_rect =
                Rect::from_min_size(pos2(close_rect.min.x - btn_w, top_y), vec2(btn_w, btn_h));
            let min_rect =
                Rect::from_min_size(pos2(max_rect.min.x - btn_w, top_y), vec2(btn_w, btn_h));

            let icon_col = with_alpha(INK_PRIMARY, alpha);

            let r_min = ui
                .interact(min_rect, Id::new("win_min_btn"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let min_ht =
                ctx.animate_bool_with_time(Id::new("win_min_h"), r_min.hovered(), HOVER_ANIM_SECS);
            if min_ht > 0.01 {
                painter.rect_filled(
                    min_rect,
                    0.0,
                    with_alpha(
                        Color32::from_rgba_unmultiplied(242, 241, 238, 28),
                        alpha * min_ht,
                    ),
                );
            }
            icons::paint_win_minimize(painter, min_rect.center(), icon_col);
            if r_min.clicked() {
                state.req_minimize = true;
            }

            let r_max = ui
                .interact(max_rect, Id::new("win_max_btn"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let max_ht =
                ctx.animate_bool_with_time(Id::new("win_max_h"), r_max.hovered(), HOVER_ANIM_SECS);
            if max_ht > 0.01 {
                painter.rect_filled(
                    max_rect,
                    0.0,
                    with_alpha(
                        Color32::from_rgba_unmultiplied(242, 241, 238, 28),
                        alpha * max_ht,
                    ),
                );
            }
            icons::paint_win_maximize(
                painter,
                max_rect.center(),
                state.is_maximized || state.is_fullscreen,
                icon_col,
            );
            if r_max.clicked() {
                if state.is_fullscreen {
                    state.req_toggle_fullscreen = true;
                } else {
                    state.req_toggle_maximize = true;
                }
            }

            let r_close = ui
                .interact(close_rect, Id::new("win_close_btn"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let close_ht = ctx.animate_bool_with_time(
                Id::new("win_close_h"),
                r_close.hovered(),
                HOVER_ANIM_SECS,
            );
            if close_ht > 0.01 {
                painter.rect_filled(
                    close_rect,
                    0.0,
                    with_alpha(DANGER_RED, alpha * 0.92 * close_ht),
                );
            }
            icons::paint_win_close(
                painter,
                close_rect.center(),
                lerp_color(icon_col, with_alpha(INK_STRONG, alpha), close_ht),
            );
            if r_close.clicked() {
                state.req_close = true;
            }
        });
}

/// Sharp architectural ArtCraft edge arrows — invisible until opening/switching videos OR approaching sides.
fn draw_edge_arrows(ctx: &egui::Context, state: &mut AppState, screen: Rect) -> bool {
    let a_left = if state.prev_tooltip_upper.is_some() {
        state.left_arrow_alpha
    } else {
        0.0
    };
    let a_right = if state.next_tooltip_upper.is_some() {
        state.right_arrow_alpha
    } else {
        0.0
    };
    if a_left < 0.02 && a_right < 0.02 {
        return false;
    }

    let mut hovered_any = false;
    let mut go_prev = false;
    let mut go_next = false;
    let cy = screen.center().y - 12.0;

    egui::Area::new(Id::new("folder_edge_arrows"))
        .fixed_pos(screen.min)
        .order(Order::Foreground)
        .show(ctx, |ui| {
            let painter = ui.painter();

            if let Some(tip) = &state.prev_tooltip_upper
                && a_left > 0.02
            {
                let slide = (1.0 - a_left) * 8.0;
                let btn_rect =
                    Rect::from_center_size(pos2(screen.min.x + 28.0 - slide, cy), vec2(36.0, 44.0));
                let resp = ui
                    .interact(btn_rect, Id::new("edge_prev_btn"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                if resp.hovered() {
                    hovered_any = true;
                }
                let ht = ctx.animate_bool_with_time(
                    Id::new("edge_prev_h"),
                    resp.hovered(),
                    HOVER_ANIM_SECS,
                );
                let fill = lerp_color(
                    Color32::from_rgba_unmultiplied(16, 16, 20, 224),
                    Color32::from_rgba_unmultiplied(246, 246, 244, 248),
                    ht,
                );
                let border = lerp_color(LINE_STRONG, INK_STRONG, ht);
                let icon_c = lerp_color(INK_STRONG, INVERT_FG, ht);
                painter.rect_filled(btn_rect, 0.0, with_alpha(fill, a_left));
                painter.rect_stroke(
                    btn_rect,
                    0.0,
                    Stroke::new(1.0, with_alpha(border, a_left)),
                    StrokeKind::Inside,
                );
                icons::paint_chevron_left(
                    painter,
                    btn_rect.center() - vec2(1.0, 0.0),
                    14.0,
                    1.75,
                    with_alpha(icon_c, a_left),
                );
                if ht > 0.01 {
                    let tip_a = ease_hover(ht) * a_left;
                    let tip_slide = (1.0 - tip_a) * 4.0;
                    paint_artcraft_tooltip_alpha(
                        painter,
                        pos2(btn_rect.max.x + S_SM - tip_slide, btn_rect.center().y),
                        tip,
                        Align2::LEFT_CENTER,
                        tip_a,
                    );
                }
                if resp.clicked() {
                    go_prev = true;
                }
            }

            if let Some(tip) = &state.next_tooltip_upper
                && a_right > 0.02
            {
                let slide = (1.0 - a_right) * 8.0;
                let btn_rect =
                    Rect::from_center_size(pos2(screen.max.x - 28.0 + slide, cy), vec2(36.0, 44.0));
                let resp = ui
                    .interact(btn_rect, Id::new("edge_next_btn"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                if resp.hovered() {
                    hovered_any = true;
                }
                let ht = ctx.animate_bool_with_time(
                    Id::new("edge_next_h"),
                    resp.hovered(),
                    HOVER_ANIM_SECS,
                );
                let fill = lerp_color(
                    Color32::from_rgba_unmultiplied(16, 16, 20, 224),
                    Color32::from_rgba_unmultiplied(246, 246, 244, 248),
                    ht,
                );
                let border = lerp_color(LINE_STRONG, INK_STRONG, ht);
                let icon_c = lerp_color(INK_STRONG, INVERT_FG, ht);
                painter.rect_filled(btn_rect, 0.0, with_alpha(fill, a_right));
                painter.rect_stroke(
                    btn_rect,
                    0.0,
                    Stroke::new(1.0, with_alpha(border, a_right)),
                    StrokeKind::Inside,
                );
                icons::paint_chevron_right(
                    painter,
                    btn_rect.center() + vec2(1.0, 0.0),
                    14.0,
                    1.75,
                    with_alpha(icon_c, a_right),
                );
                if ht > 0.01 {
                    let tip_a = ease_hover(ht) * a_right;
                    let tip_slide = (1.0 - tip_a) * 4.0;
                    paint_artcraft_tooltip_alpha(
                        painter,
                        pos2(btn_rect.min.x - S_SM + tip_slide, btn_rect.center().y),
                        tip,
                        Align2::RIGHT_CENTER,
                        tip_a,
                    );
                }
                if resp.clicked() {
                    go_next = true;
                }
            }
        });

    if go_prev {
        state.navigate_prev();
    } else if go_next {
        state.navigate_next();
    }

    hovered_any
}

fn paint_artcraft_tooltip(painter: &egui::Painter, anchor: Pos2, text: &str, align: Align2) {
    paint_artcraft_tooltip_alpha(painter, anchor, text, align, 1.0);
}

fn paint_artcraft_tooltip_alpha(
    painter: &egui::Painter,
    anchor: Pos2,
    text: &str,
    align: Align2,
    alpha: f32,
) {
    if alpha < 0.02 {
        return;
    }
    let font = mono(T_LABEL);
    let galley = painter.layout_no_wrap(text.to_string(), font, with_alpha(INK_PRIMARY, alpha));
    let pad = vec2(9.0, 5.0);
    let size = galley.size() + pad * 2.0;
    let rect = align.anchor_size(anchor, size);
    painter.rect_filled(rect, 0.0, with_alpha(BG_RAISED, alpha));
    painter.rect_stroke(
        rect,
        0.0,
        Stroke::new(1.0, with_alpha(LINE_STRONG, alpha)),
        StrokeKind::Inside,
    );
    painter.galley(rect.min + pad, galley, with_alpha(INK_PRIMARY, alpha));
}

/// ArtCraft-styled sharp 0px uppercase monospace hover tooltip rendered on the Tooltip layer
/// with a deliberate 750 ms dwell delay so quick mouse passes never create visual clutter.
fn artcraft_hover_tip(ctx: &egui::Context, resp: &egui::Response, id_salt: &str, text: &str) {
    const TOOLTIP_DELAY_MS: u64 = 750;
    let delay = std::time::Duration::from_millis(TOOLTIP_DELAY_MS);
    let hover_id = Id::new(("ac_tip_since", id_salt));

    let show_tip = if resp.hovered() {
        let now = std::time::Instant::now();
        let since = ctx.data_mut(|d| {
            let entry = d.get_temp_mut_or_insert_with(hover_id, || now);
            *entry
        });
        let elapsed = now.saturating_duration_since(since);
        if elapsed >= delay {
            true
        } else {
            // Schedule exact wakeup when dwell threshold completes (works even when video is paused!)
            ctx.request_repaint_after(delay - elapsed);
            false
        }
    } else {
        ctx.data_mut(|d| d.remove::<std::time::Instant>(hover_id));
        false
    };

    let raw = ctx.animate_bool_with_time(
        Id::new(("ac_tip", id_salt)),
        show_tip,
        if show_tip { 0.12 } else { 0.08 },
    );
    let a = ease_hover(raw);
    if a < 0.02 {
        return;
    }
    let screen = ctx.screen_rect();
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new(("ac_tip_l", id_salt))));
    let font = mono(T_LABEL);
    let galley = painter.layout_no_wrap(text.to_string(), font, with_alpha(INK_PRIMARY, a));
    let pad = vec2(9.0, 5.0);
    let size = galley.size() + pad * 2.0;
    let half_w = size.x * 0.5;
    let cx = resp
        .rect
        .center()
        .x
        .clamp(screen.min.x + half_w + 8.0, screen.max.x - half_w - 8.0);
    let slide = (1.0 - a) * 3.0;
    let anchor = pos2(cx, resp.rect.min.y - 8.0 + slide);
    let rect = Align2::CENTER_BOTTOM.anchor_size(anchor, size);
    painter.rect_filled(rect, 0.0, with_alpha(BG_RAISED, a));
    painter.rect_stroke(
        rect,
        0.0,
        Stroke::new(1.0, with_alpha(LINE_STRONG, a)),
        StrokeKind::Inside,
    );
    painter.galley(rect.min + pad, galley, with_alpha(INK_PRIMARY, a));
}

/// Dynamic-width ArtCraft bottom control bar: smoothly morphs height & cross-fades between Playback and Trim.
fn draw_bottom_bar(
    ctx: &egui::Context,
    state: &mut AppState,
    screen: Rect,
    pointer_pos: Option<Pos2>,
) -> bool {
    let alpha = state.hud_alpha;
    let trim_anim = state.trim_anim;
    let margin_x = (screen.width() * 0.035).clamp(14.0, 48.0);
    let bar_w = (screen.width() - margin_x * 2.0).clamp(360.0, 1440.0);
    let bar_h = 108.0 + (136.0 - 108.0) * trim_anim;
    let bottom_margin = S_LG;

    let bar_rect = Rect::from_min_size(
        pos2(
            screen.center().x - bar_w * 0.5,
            screen.max.y - bar_h - bottom_margin,
        ),
        vec2(bar_w, bar_h),
    );
    let is_hovered = pointer_pos.is_some_and(|p| bar_rect.expand(6.0).contains(p));

    egui::Area::new(Id::new("artcraft_bottom_bar"))
        .fixed_pos(bar_rect.min)
        .order(Order::Foreground)
        .show(ctx, |ui| {
            let painter = ui.painter();
            painter.rect_filled(
                bar_rect,
                0.0,
                with_alpha(Color32::from_rgba_unmultiplied(16, 16, 20, 238), alpha),
            );
            painter.rect_stroke(
                bar_rect,
                0.0,
                Stroke::new(1.0, with_alpha(LINE_STRONG, alpha * 0.72)),
                StrokeKind::Inside,
            );

            // Cross-fade Playback bar <-> Trim bar smoothly inside the morphing container
            let normal_a = ((0.5 - trim_anim) / 0.5).clamp(0.0, 1.0);
            let trim_a = ((trim_anim - 0.5) / 0.5).clamp(0.0, 1.0);

            if normal_a > 0.01 {
                let shift_y = (1.0 - normal_a) * 4.0;
                let r = Rect::from_min_size(
                    pos2(bar_rect.min.x, bar_rect.min.y + shift_y),
                    vec2(bar_w, 108.0),
                );
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(r), |ui| {
                    ui.set_clip_rect(bar_rect);
                    ui.multiply_opacity(normal_a);
                    draw_normal_bar_contents(ui, state, r, alpha);
                });
            }
            if trim_a > 0.01 {
                let shift_y = (1.0 - trim_a) * 4.0;
                let r = Rect::from_min_size(
                    pos2(bar_rect.min.x, bar_rect.min.y + shift_y),
                    vec2(bar_w, 136.0),
                );
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(r), |ui| {
                    ui.set_clip_rect(bar_rect);
                    ui.multiply_opacity(trim_a);
                    draw_trim_bar_contents(ui, state, r, alpha);
                });
            }
        });

    is_hovered
}

fn draw_normal_bar_contents(ui: &mut egui::Ui, state: &mut AppState, bar_rect: Rect, alpha: f32) {
    let ctx = ui.ctx().clone();
    let painter = ui.painter().clone();
    let muted_col = with_alpha(INK_MUTED, alpha);
    let pad_x = 18.0;
    let inner_x0 = bar_rect.min.x + pad_x;
    let inner_x1 = bar_rect.max.x - pad_x;
    let inner_w = inner_x1 - inner_x0;

    // Row 1 (18px): Clickable inline-editable uppercase monospace filename + folder counter
    let meta_row = Rect::from_min_size(pos2(inner_x0, bar_rect.min.y + 11.0), vec2(inner_w, 18.0));
    let right_reserved = if state.folder_pos_cached.is_some() {
        68.0
    } else {
        0.0
    };
    let max_title_w = (inner_w - right_reserved).max(80.0);

    if state.editing_title || state.title_edit_alpha > 0.01 {
        let ta = state.title_edit_alpha.clamp(0.0, 1.0);
        let ext_suffix = state
            .snapshot
            .path
            .as_ref()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .filter(|e| !e.is_empty())
            .map(|e| format!(".{}", e.to_uppercase()))
            .unwrap_or_default();
        let ext_w = if ext_suffix.is_empty() {
            0.0
        } else {
            (ext_suffix.len() as f32) * 7.0 + 8.0
        };
        let text_galley =
            painter.layout_no_wrap(state.title_upper.clone(), mono(T_CONTROL), INK_PRIMARY);
        let start_w = (text_galley.size().x + 12.0).clamp(80.0, (max_title_w - ext_w).max(80.0));
        let full_w = (max_title_w - ext_w).clamp(start_w, 420.0);
        let input_w = start_w + (full_w - start_w) * ta;
        let box_rect = Rect::from_min_size(
            pos2(meta_row.min.x, meta_row.min.y - 1.0),
            vec2(input_w, 20.0),
        );
        painter.rect_filled(box_rect, 0.0, with_alpha(BG_SUNKEN, alpha * ta));

        if state.editing_title {
            let inner = box_rect.shrink2(vec2(6.0, 0.0));
            let edit_resp = ui
                .allocate_new_ui(
                    egui::UiBuilder::new()
                        .max_rect(inner)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        let edit = egui::TextEdit::singleline(&mut state.title_edit_buf)
                            .id(Id::new("inline_title_edit"))
                            .frame(false)
                            .text_color(INK_STRONG)
                            .font(mono(T_CONTROL))
                            .desired_width(inner.width())
                            .vertical_align(Align::Center);
                        ui.add(edit)
                    },
                )
                .inner;
            if state.title_edit_just_opened {
                edit_resp.request_focus();
                state.title_edit_just_opened = false;
            }
            let enter = ctx.input(|i| i.key_pressed(egui::Key::Enter));
            let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            if esc {
                state.cancel_title_edit();
            } else if enter || edit_resp.lost_focus() {
                state.commit_title_edit();
            }
        } else if !state.title_upper.is_empty() {
            // Smoothly settle title text back to left edge as edit box closes
            let title_clip =
                Rect::from_min_size(meta_row.min, vec2(max_title_w, meta_row.height()));
            painter.with_clip_rect(title_clip).text(
                pos2(meta_row.min.x + 6.0 * ta, meta_row.center().y),
                Align2::LEFT_CENTER,
                &state.title_upper,
                mono(T_CONTROL),
                with_alpha(INK_PRIMARY, alpha),
            );
        }

        painter.rect_stroke(
            box_rect,
            0.0,
            Stroke::new(1.0, with_alpha(ACCENT_BLUE, alpha * ta)),
            StrokeKind::Inside,
        );
        if state.editing_title && !ext_suffix.is_empty() {
            painter.text(
                pos2(box_rect.max.x + 5.0, meta_row.center().y),
                Align2::LEFT_CENTER,
                &ext_suffix,
                mono(T_LABEL),
                with_alpha(INK_FAINT, alpha * ta),
            );
        }
    } else if !state.title_upper.is_empty() {
        let galley =
            painter.layout_no_wrap(state.title_upper.clone(), mono(T_CONTROL), INK_PRIMARY);
        let hit_w = (galley.size().x + 6.0).min(max_title_w);
        let title_hit = Rect::from_min_size(meta_row.min, vec2(hit_w, meta_row.height()));
        let title_resp = ui
            .interact(title_hit, Id::new("osc_title_rename"), Sense::click())
            .on_hover_cursor(CursorIcon::Text);
        let title_ht = ease_hover(ctx.animate_bool_with_time(
            Id::new("osc_title_h"),
            title_resp.hovered(),
            ICON_HOVER_SECS,
        ));
        let title_clip = Rect::from_min_size(meta_row.min, vec2(max_title_w, meta_row.height()));
        let title_col = lerp_color(
            with_alpha(INK_PRIMARY, alpha),
            with_alpha(INK_STRONG, alpha),
            title_ht,
        );
        painter.with_clip_rect(title_clip).text(
            pos2(meta_row.min.x, meta_row.center().y),
            Align2::LEFT_CENTER,
            &state.title_upper,
            mono(T_CONTROL),
            title_col,
        );
        if title_ht > 0.02 {
            let uy = meta_row.max.y.round() - 0.5;
            painter.line_segment(
                [pos2(title_hit.min.x, uy), pos2(title_hit.max.x - 4.0, uy)],
                Stroke::new(1.0, with_alpha(LINE_STRONG, alpha * title_ht)),
            );
        }
        artcraft_hover_tip(&ctx, &title_resp, "title_rename", "CLICK TO RENAME");
        if title_resp.clicked() {
            state.begin_title_edit();
        }
    }
    if let Some(pos_text) = &state.folder_pos_cached {
        painter.text(
            pos2(meta_row.max.x, meta_row.center().y),
            Align2::RIGHT_CENTER,
            pos_text,
            mono(T_LABEL),
            with_alpha(INK_FAINT, alpha),
        );
    }

    // Row 2 (28px): Full dynamic-width seekbar with balanced breathing room
    let seek_strip = Rect::from_min_size(pos2(inner_x0, meta_row.max.y + 7.0), vec2(inner_w, 28.0));
    draw_artcraft_seekbar(ui, state, seek_strip, alpha);

    // Row 3 (28px): Transport & utility strip aligned cleanly to inner_x0..inner_x1
    let ctrl_row = Rect::from_min_size(
        pos2(inner_x0, seek_strip.max.y + S_SM),
        vec2(inner_w, H_BAR_BTN),
    );
    let cy = ctrl_row.center().y;

    // --- Center transport ---
    let cx = ctrl_row.center().x;
    let play_rect = Rect::from_center_size(pos2(cx, cy), vec2(34.0, H_BAR_BTN));
    let back_rect = Rect::from_center_size(pos2(cx - 39.0, cy), vec2(H_BAR_BTN, H_BAR_BTN));
    let fwd_rect = Rect::from_center_size(pos2(cx + 39.0, cy), vec2(H_BAR_BTN, H_BAR_BTN));

    let back_resp = flat_icon_btn(ui, back_rect, "osc_back", alpha, false, |p, c, col| {
        icons::paint_skip_back(p, c, 13.0, col);
    });
    let skip_secs = state.settings.skip_interval_secs.max(1);
    artcraft_hover_tip(&ctx, &back_resp, "osc_back", &format!("BACK {skip_secs}S"));
    if back_resp.clicked() {
        state.send_cmd(PlaybackCommand::SeekRelative {
            delta_secs: -(skip_secs as f64),
            mode: SeekMode::Accurate,
        });
    }

    let is_playing = state.snapshot.state == PlaybackState::Playing;
    let play_resp = flat_icon_btn(ui, play_rect, "osc_play", alpha, false, |p, c, col| {
        if is_playing {
            icons::paint_pause(p, c, 16.0, col);
        } else {
            icons::paint_play(p, c, 17.0, col);
        }
    });
    artcraft_hover_tip(
        &ctx,
        &play_resp,
        "osc_play",
        if is_playing {
            "PAUSE  [SPACE]"
        } else {
            "PLAY  [SPACE]"
        },
    );
    if play_resp.clicked() {
        state.toggle_play_pause();
    }

    let fwd_resp = flat_icon_btn(ui, fwd_rect, "osc_fwd", alpha, false, |p, c, col| {
        icons::paint_skip_forward(p, c, 13.0, col);
    });
    artcraft_hover_tip(&ctx, &fwd_resp, "osc_fwd", &format!("FORWARD {skip_secs}S"));
    if fwd_resp.clicked() {
        state.send_cmd(PlaybackCommand::SeekRelative {
            delta_secs: skip_secs as f64,
            mode: SeekMode::Accurate,
        });
    }

    // --- Left: Mute + animated ArtCraft volume slider (glyph left edge aligned visually with inner_x0) ---
    let vol_btn_rect = Rect::from_min_size(
        pos2(inner_x0 - 5.0, ctrl_row.min.y),
        vec2(H_BAR_BTN, H_BAR_BTN),
    );
    let mute_resp = flat_icon_btn(ui, vol_btn_rect, "osc_mute", alpha, false, |p, c, col| {
        icons::paint_volume(p, c, 14.5, state.snapshot.muted, state.snapshot.volume, col);
    });
    artcraft_hover_tip(
        &ctx,
        &mute_resp,
        "osc_mute",
        if state.snapshot.muted {
            "UNMUTE  [M]"
        } else {
            "MUTE  [M]"
        },
    );
    if mute_resp.clicked() {
        let next = !state.snapshot.muted;
        state.send_cmd(PlaybackCommand::SetMute(next));
    }

    let vol_w = (bar_rect.width() * 0.10).clamp(60.0, 112.0);
    let vol_track =
        Rect::from_min_size(pos2(vol_btn_rect.max.x + 6.0, cy - 10.0), vec2(vol_w, 20.0));
    let vol_resp = ui.interact(
        vol_track,
        Id::new("osc_vol_slider"),
        Sense::click_and_drag(),
    );
    let vol_dragged = vol_resp.dragged();
    let vol_resp = vol_resp.on_hover_cursor(if vol_dragged {
        CursorIcon::Grabbing
    } else {
        CursorIcon::PointingHand
    });
    let vol_active = vol_resp.hovered() || vol_resp.dragged();
    let vol_ht =
        ease_hover(ctx.animate_bool_with_time(Id::new("osc_vol_ht"), vol_active, ICON_HOVER_SECS));
    let cur_vol_frac = if state.snapshot.muted {
        0.0
    } else {
        (state.snapshot.volume / 100.0).clamp(0.0, 1.0) as f32
    };
    let vh = 2.5 + 1.5 * vol_ht;
    let vbar = Rect::from_min_size(
        pos2(vol_track.min.x, cy - vh * 0.5),
        vec2(vol_track.width(), vh),
    );
    painter.rect_filled(vbar, 0.0, with_alpha(LINE_STRONG, alpha * 0.7));
    painter.rect_filled(
        Rect::from_min_size(vbar.min, vec2(vbar.width() * cur_vol_frac, vh)),
        0.0,
        with_alpha(INK_STRONG, alpha),
    );
    let vx = vbar.min.x + vbar.width() * cur_vol_frac;
    let needle_h = 9.0 + 4.0 * vol_ht;
    painter.rect_filled(
        Rect::from_center_size(pos2(vx, cy), vec2(3.0, needle_h)),
        0.0,
        with_alpha(INK_STRONG, alpha),
    );
    if vol_ht > 0.02 {
        let vol_label = if state.snapshot.muted {
            "MUTE".to_string()
        } else {
            format!("{}%", state.snapshot.volume.round() as i32)
        };
        paint_artcraft_tooltip_alpha(
            &painter,
            pos2(
                vx.clamp(vbar.min.x + 14.0, vbar.max.x - 14.0),
                vbar.min.y - 10.0,
            ),
            &vol_label,
            Align2::CENTER_BOTTOM,
            vol_ht,
        );
    }
    if (vol_resp.clicked() || vol_resp.dragged())
        && let Some(pos) = vol_resp.interact_pointer_pos()
    {
        let frac = ((pos.x - vbar.min.x) / vbar.width()).clamp(0.0, 1.0);
        if state.snapshot.muted && frac > 0.01 {
            state.send_cmd(PlaybackCommand::SetMute(false));
        }
        state.send_cmd(PlaybackCommand::SetVolume((frac * 100.0) as f64));
    }

    // --- Right utility controls (uniform 4px rhythm + subtle 1px hairline separator before Speed) ---
    let mut rx = inner_x1 + 5.0; // Glyph right edge aligns flush with duration & folder counter

    let fs_rect = Rect::from_min_size(
        pos2(rx - H_BAR_BTN, ctrl_row.min.y),
        vec2(H_BAR_BTN, H_BAR_BTN),
    );
    rx = fs_rect.min.x - S_XS;
    let fs_resp = flat_icon_btn(ui, fs_rect, "osc_fs", alpha, false, |p, c, col| {
        icons::paint_fullscreen(p, c, 13.5, state.is_fullscreen, col);
    });
    artcraft_hover_tip(
        &ctx,
        &fs_resp,
        "osc_fs",
        if state.is_fullscreen {
            "EXIT FULLSCREEN  [F]"
        } else {
            "FULLSCREEN  [F]"
        },
    );
    if fs_resp.clicked() {
        state.req_toggle_fullscreen = true;
    }

    let set_rect = Rect::from_min_size(
        pos2(rx - H_BAR_BTN, ctrl_row.min.y),
        vec2(H_BAR_BTN, H_BAR_BTN),
    );
    rx = set_rect.min.x - S_XS;
    let set_active = state.active_popover == ActivePopover::Settings;
    let set_resp = flat_icon_btn(
        ui,
        set_rect,
        "osc_settings",
        alpha,
        set_active,
        |p, c, col| {
            icons::paint_sliders(p, c, 14.0, col);
        },
    );
    artcraft_hover_tip(&ctx, &set_resp, "osc_settings", "SETTINGS");
    if set_resp.clicked() {
        state.active_popover = if set_active {
            ActivePopover::None
        } else {
            ActivePopover::Settings
        };
    }

    let sub_rect = Rect::from_min_size(
        pos2(rx - H_BAR_BTN, ctrl_row.min.y),
        vec2(H_BAR_BTN, H_BAR_BTN),
    );
    rx = sub_rect.min.x - S_XS;
    let sub_active = state.active_popover == ActivePopover::Tracks;
    let sub_resp = flat_icon_btn(
        ui,
        sub_rect,
        "osc_tracks",
        alpha,
        sub_active,
        |p, c, col| {
            icons::paint_subtitles(p, c, 14.5, col);
        },
    );
    artcraft_hover_tip(&ctx, &sub_resp, "osc_tracks", "AUDIO & SUBTITLES  [V]");
    if sub_resp.clicked() {
        state.active_popover = if sub_active {
            ActivePopover::None
        } else {
            ActivePopover::Tracks
        };
    }

    let trim_rect = Rect::from_min_size(
        pos2(rx - H_BAR_BTN, ctrl_row.min.y),
        vec2(H_BAR_BTN, H_BAR_BTN),
    );
    rx = trim_rect.min.x;
    let trim_tip = if state.indexing_in_progress {
        "TRIM  [T] · INDEXING…"
    } else {
        "TRIM & EXPORT  [T]"
    };
    let trim_resp = flat_icon_btn(ui, trim_rect, "osc_trim_icon", alpha, false, |p, c, col| {
        icons::paint_scissors(p, c, 14.0, col);
    });
    artcraft_hover_tip(&ctx, &trim_resp, "osc_trim_icon", trim_tip);
    if trim_resp.clicked() {
        state.toggle_trim_mode();
    }

    // Subtle vertical architectural hairline separating Speed badge from icon cluster
    let sep_x = (rx - 6.0).round() + 0.5;
    painter.line_segment(
        [pos2(sep_x, cy - 7.0), pos2(sep_x, cy + 7.0)],
        Stroke::new(1.0, with_alpha(LINE_SOLID, alpha)),
    );

    let speed_str = if (state.snapshot.rate - 1.0).abs() < 0.01 {
        "1.0X".to_string()
    } else {
        format!("{:.2}X", state.snapshot.rate)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    };
    let spd_w = 42.0;
    let spd_rect = Rect::from_min_size(
        pos2(rx - 12.0 - spd_w, ctrl_row.min.y),
        vec2(spd_w, H_BAR_BTN),
    );
    let spd_active = state.active_popover == ActivePopover::Speed;
    let spd_resp = ui
        .interact(spd_rect, Id::new("osc_speed"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let spd_ht = ease_hover(ctx.animate_bool_with_time(
        Id::new("osc_spd_h"),
        spd_resp.hovered(),
        ICON_HOVER_SECS,
    ));
    if spd_active {
        painter.rect_filled(
            spd_rect,
            0.0,
            with_alpha(lerp_color(INVERT_BG, INVERT_BG_HOVER, spd_ht), alpha),
        );
    } else if spd_ht > 0.01 {
        painter.rect_filled(spd_rect, 0.0, with_alpha(INVERT_BG, alpha * spd_ht));
    }
    painter.text(
        spd_rect.center(),
        Align2::CENTER_CENTER,
        speed_str,
        mono(T_CONTROL),
        if spd_active {
            with_alpha(INVERT_FG, alpha)
        } else if (state.snapshot.rate - 1.0).abs() > 0.01 {
            lerp_color(
                with_alpha(ACCENT_BLUE, alpha),
                with_alpha(INVERT_FG, alpha),
                spd_ht,
            )
        } else {
            lerp_color(muted_col, with_alpha(INVERT_FG, alpha), spd_ht)
        },
    );
    artcraft_hover_tip(&ctx, &spd_resp, "osc_speed", "PLAYBACK SPEED");
    if spd_resp.clicked() {
        state.active_popover = if spd_active {
            ActivePopover::None
        } else {
            ActivePopover::Speed
        };
    }
}

fn draw_artcraft_seekbar(ui: &mut egui::Ui, state: &mut AppState, rect: Rect, alpha: f32) {
    let ctx = ui.ctx().clone();
    let dur = state.snapshot.duration_secs.max(0.001);

    // Fixed time column width (always reserves space for leading `-`) so toggling remaining time
    // NEVER shifts the seekbar width or cursor position!
    let has_hours = dur >= 3600.0;
    let left_w = if has_hours { 56.0 } else { 40.0 };
    let right_w = if has_hours { 62.0 } else { 48.0 };
    let time_gap = 10.0;

    let cy = rect.center().y;
    let track_outer = Rect::from_min_max(
        pos2(rect.min.x + left_w + time_gap, rect.min.y),
        pos2(rect.max.x - right_w - time_gap, rect.max.y),
    );
    let resp = ui
        .interact(track_outer, Id::new("osc_seekbar"), Sense::click_and_drag())
        .on_hover_cursor(if state.scrubbing_seek {
            CursorIcon::Grabbing
        } else {
            CursorIcon::PointingHand
        });

    // Process click/drag interaction BEFORE painting playhead & timestamps so jumps land on the
    // exact same frame with ZERO mouse-up delay and ZERO 1-frame snap-back!
    let press_id = Id::new("osc_seek_press_x");
    if resp.drag_started()
        && let Some(p) = resp.interact_pointer_pos()
    {
        ctx.data_mut(|d| d.insert_temp(press_id, p.x));
        let f = ((p.x - track_outer.min.x) / track_outer.width()).clamp(0.0, 1.0) as f64;
        state.click_seek_timeline(f * dur);
    }
    if resp.dragged()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let origin_x = ctx.data(|d| d.get_temp::<f32>(press_id)).unwrap_or(p.x);
        if state.scrubbing_seek || (p.x - origin_x).abs() >= 3.0 {
            if !state.scrubbing_seek {
                state.begin_scrub();
                state.scrubbing_seek = true;
            }
            let f = ((p.x - track_outer.min.x) / track_outer.width()).clamp(0.0, 1.0) as f64;
            let target = f * dur;
            if (target - state.scrub_preview_secs).abs() > 0.004 {
                state.scrub_to_adaptive(target);
            }
        }
    } else if resp.drag_stopped() {
        ctx.data_mut(|d| d.remove::<f32>(press_id));
        if state.scrubbing_seek {
            let target = state.scrub_preview_secs;
            state.end_scrub(Some(target));
        }
    } else if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let f = ((p.x - track_outer.min.x) / track_outer.width()).clamp(0.0, 1.0) as f64;
        state.click_seek_timeline(f * dur);
    }

    let pos = state.display_position_secs();
    let frac = (pos / dur).clamp(0.0, 1.0) as f32;
    let time_font = mono(T_CONTROL);
    let time_col = with_alpha(INK_MUTED, alpha);

    ui.painter().text(
        pos2(rect.min.x, cy),
        Align2::LEFT_CENTER,
        format_secs_compact(pos),
        time_font.clone(),
        with_alpha(INK_PRIMARY, alpha),
    );

    let right_rect = Rect::from_min_max(pos2(rect.max.x - right_w, rect.min.y), rect.max);
    let right_text = if state.show_remaining_time {
        format!("-{}", format_secs_compact((dur - pos).max(0.0)))
    } else {
        format_secs_compact(dur)
    };
    let r_time = ui
        .interact(right_rect, Id::new("osc_time_toggle"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    ui.painter().text(
        pos2(rect.max.x, cy),
        Align2::RIGHT_CENTER,
        right_text,
        time_font,
        if r_time.hovered() {
            with_alpha(INK_STRONG, alpha)
        } else {
            time_col
        },
    );
    if r_time.clicked() {
        state.show_remaining_time = !state.show_remaining_time;
    }

    let hovered = resp.hovered() || resp.dragged() || state.scrubbing_seek;
    let ht = ctx.animate_bool_with_time(Id::new("osc_seek_ht"), hovered, HOVER_ANIM_SECS);
    let bar_h = 2.5 + 2.0 * ht;
    let bar_rect = Rect::from_min_size(
        pos2(track_outer.min.x, cy - bar_h * 0.5),
        vec2(track_outer.width(), bar_h),
    );

    let painter = ui.painter();
    painter.rect_filled(
        bar_rect,
        0.0,
        with_alpha(Color32::from_rgb(56, 56, 62), alpha),
    );
    painter.rect_filled(
        Rect::from_min_size(bar_rect.min, vec2(bar_rect.width() * frac, bar_h)),
        0.0,
        with_alpha(ACCENT_BLUE, alpha),
    );

    for ch in &state.snapshot.chapters {
        let cf = (ch.start_secs / dur).clamp(0.0, 1.0) as f32;
        if cf > 0.01 && cf < 0.99 {
            let x = (bar_rect.min.x + bar_rect.width() * cf).round() + 0.5;
            painter.line_segment(
                [pos2(x, bar_rect.min.y - 2.0), pos2(x, bar_rect.max.y + 2.0)],
                Stroke::new(1.0, with_alpha(BG_SUNKEN, alpha)),
            );
        }
    }

    // Crisp animated ArtCraft vertical scrubber needle
    let knob_x = bar_rect.min.x + bar_rect.width() * frac;
    let needle_h = 10.0 + 4.0 * ht;
    painter.rect_filled(
        Rect::from_center_size(pos2(knob_x, cy), vec2(3.0, needle_h)),
        0.0,
        with_alpha(INK_STRONG, alpha),
    );

    let tip_x_id = Id::new("osc_seek_tip_x");
    if resp.hovered()
        && let Some(hp) = resp.hover_pos()
    {
        ctx.data_mut(|d| d.insert_temp(tip_x_id, hp.x));
    }
    let tip_raw =
        ctx.animate_bool_with_time(Id::new("osc_seek_tip_a"), resp.hovered(), HOVER_ANIM_SECS);
    let tip_a = ease_hover(tip_raw) * alpha;
    if tip_a > 0.01
        && let Some(hx) = ctx.data(|d| d.get_temp::<f32>(tip_x_id))
    {
        let hf = ((hx - bar_rect.min.x) / bar_rect.width()).clamp(0.0, 1.0) as f64;
        let tip_slide = (1.0 - ease_hover(tip_raw)) * 3.0;
        paint_artcraft_tooltip_alpha(
            painter,
            pos2(
                hx.clamp(bar_rect.min.x + 28.0, bar_rect.max.x - 28.0),
                bar_rect.min.y - 12.0 + tip_slide,
            ),
            &format_secs_compact(hf * dur),
            Align2::CENTER_BOTTOM,
            tip_a,
        );
    }
}

/// ArtCraft FilmCraft-inspired inline Trim bar with precision ruler ticks & inverted white Export CTA.
fn draw_trim_bar_contents(ui: &mut egui::Ui, state: &mut AppState, bar_rect: Rect, alpha: f32) {
    let painter = ui.painter().clone();
    let pad_x = 18.0;
    let inner_x0 = bar_rect.min.x + pad_x;
    let inner_x1 = bar_rect.max.x - pad_x;
    let inner_w = inner_x1 - inner_x0;

    // Row 1 (18px): Technical mono metadata strip (mode readout removed — shown in Export Clip menu)
    let row1 = Rect::from_min_size(pos2(inner_x0, bar_rect.min.y + 12.0), vec2(inner_w, 18.0));
    let (in_str, out_str, len_str) = if let Some(idx) = &state.current_index {
        let in_us = idx
            .timestamp(state.trim_in_idx)
            .map(|t| t.to_micros())
            .unwrap_or(0);
        let out_us = idx
            .timestamp(state.trim_out_idx)
            .map(|t| t.to_micros())
            .unwrap_or(0);
        let excl_us = idx
            .exclusive_end(state.trim_out_idx)
            .map(|t| t.to_micros())
            .unwrap_or(out_us);
        let dur_s = (excl_us - in_us).max(0) as f64 / 1_000_000.0;
        (
            format_micros_hms_ms(in_us),
            format_micros_hms_ms(out_us),
            format!("{dur_s:.2}S"),
        )
    } else {
        ("—".into(), "—".into(), "—".into())
    };

    painter.text(
        pos2(row1.min.x, row1.center().y),
        Align2::LEFT_CENTER,
        format!("IN {in_str}   /   OUT {out_str}   /   DUR {len_str}"),
        mono(T_CONTROL),
        with_alpha(INK_PRIMARY, alpha),
    );

    if state.indexing_in_progress || state.current_index.is_none() {
        painter.text(
            pos2(row1.max.x, row1.center().y),
            Align2::RIGHT_CENTER,
            "INDEXING FRAMES…",
            mono(T_LABEL),
            with_alpha(INK_MUTED, alpha),
        );
    }

    // Row 2 (36px): Precision Sunken Trim Timeline (exact inner_x0..inner_x1 edges)
    let row2 = Rect::from_min_size(pos2(inner_x0, row1.max.y + 10.0), vec2(inner_w, 36.0));
    draw_artcraft_trim_timeline(ui, state, row2, alpha);

    // Row 3 (28px): Action strip with exact 0px default spacing (zero double-gap drift!)
    let ctx = ui.ctx().clone();
    let row3 = Rect::from_min_size(pos2(inner_x0, row2.max.y + S_MD), vec2(inner_w, H_BAR_BTN));
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(row3), |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let is_playing = state.snapshot.state == PlaybackState::Playing;
            let p_rect = ui
                .allocate_exact_size(vec2(H_BAR_BTN, H_BAR_BTN), Sense::click())
                .0;
            let p_resp = flat_icon_btn(ui, p_rect, "trim_play", alpha, false, |p, c, col| {
                if is_playing {
                    icons::paint_pause(p, c, 12.5, col);
                } else {
                    icons::paint_play(p, c, 13.5, col);
                }
            });
            artcraft_hover_tip(
                &ctx,
                &p_resp,
                "trim_play",
                if is_playing {
                    "PAUSE  [SPACE]"
                } else {
                    "PLAY  [SPACE]"
                },
            );
            if p_resp.clicked() {
                state.toggle_play_pause();
            }

            ui.add_space(S_XS);
            let sb_rect = ui
                .allocate_exact_size(vec2(H_BAR_BTN, H_BAR_BTN), Sense::click())
                .0;
            let sb_resp = flat_icon_btn(ui, sb_rect, "trim_step_b", alpha, false, |p, c, col| {
                icons::paint_step_back(p, c, 11.5, col);
            });
            artcraft_hover_tip(&ctx, &sb_resp, "trim_step_b", "PREVIOUS FRAME  [,]");
            if sb_resp.clicked() {
                state.step_frame(StepDirection::Backward);
            }

            ui.add_space(S_XS);
            let sf_rect = ui
                .allocate_exact_size(vec2(H_BAR_BTN, H_BAR_BTN), Sense::click())
                .0;
            let sf_resp = flat_icon_btn(ui, sf_rect, "trim_step_f", alpha, false, |p, c, col| {
                icons::paint_step_forward(p, c, 11.5, col);
            });
            artcraft_hover_tip(&ctx, &sf_resp, "trim_step_f", "NEXT FRAME  [.]");
            if sf_resp.clicked() {
                state.step_frame(StepDirection::Forward);
            }

            ui.add_space(S_MD);
            let in_resp = artcraft_secondary_btn(
                ui,
                "SET IN",
                state.current_index.is_some(),
                vec2(66.0, H_BAR_BTN),
            );
            artcraft_hover_tip(&ctx, &in_resp, "trim_set_in", "SET TRIM START  [I]");
            if in_resp.clicked() {
                state.set_trim_in_to_current();
            }
            ui.add_space(6.0);
            let out_resp = artcraft_secondary_btn(
                ui,
                "SET OUT",
                state.current_index.is_some(),
                vec2(72.0, H_BAR_BTN),
            );
            artcraft_hover_tip(&ctx, &out_resp, "trim_set_out", "SET TRIM END  [O]");
            if out_resp.clicked() {
                state.set_trim_out_to_current();
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let can_export = state.current_index.is_some() && !state.export_running;
                if artcraft_primary_btn(ui, "EXPORT ↗", can_export, vec2(100.0, H_BAR_BTN))
                    .clicked()
                {
                    state.open_save_sheet();
                }
                ui.add_space(S_SM);
                if artcraft_secondary_btn(ui, "DONE", true, vec2(64.0, H_BAR_BTN)).clicked() {
                    state.toggle_trim_mode();
                }
            });
        });
    });
}

fn draw_artcraft_trim_timeline(ui: &mut egui::Ui, state: &mut AppState, rect: Rect, alpha: f32) {
    let handle_w = 11.0;
    let track_rect = Rect::from_min_max(
        pos2(rect.min.x, rect.center().y - 14.0),
        pos2(rect.max.x, rect.center().y + 14.0),
    );
    let painter = ui.painter();

    // Sunken #060607 technical well + crisp 1px border
    painter.rect_filled(track_rect, 0.0, with_alpha(BG_SUNKEN, alpha));
    painter.rect_stroke(
        track_rect,
        0.0,
        Stroke::new(1.0, with_alpha(LINE_SOLID, alpha)),
        StrokeKind::Inside,
    );

    // Architectural ruler ticks across timeline
    let tick_count = ((track_rect.width() / 24.0) as usize).clamp(12, 60);
    for i in 1..tick_count {
        let t = i as f32 / tick_count as f32;
        let x = (track_rect.min.x + track_rect.width() * t).round() + 0.5;
        let major = i % 5 == 0;
        let th = if major { 7.0 } else { 4.0 };
        painter.line_segment(
            [
                pos2(x, track_rect.max.y - th),
                pos2(x, track_rect.max.y - 1.0),
            ],
            Stroke::new(
                1.0,
                with_alpha(if major { LINE_STRONG } else { LINE }, alpha * 0.75),
            ),
        );
    }

    let total_frames = state.current_index.as_ref().map(|i| i.len()).unwrap_or(0);
    let max_idx = total_frames.saturating_sub(1).max(1) as f32;
    let in_f = (state.trim_in_idx as f32 / max_idx).clamp(0.0, 1.0);
    let out_f = (state.trim_out_idx as f32 / max_idx).clamp(in_f, 1.0);
    let dur = state.snapshot.duration_secs.max(0.001);

    let in_x = track_rect.min.x + track_rect.width() * in_f;
    let out_x = track_rect.min.x + track_rect.width() * out_f;

    // Cobalt Blue #2D81FF selection region
    let sel_rect = Rect::from_min_max(
        pos2(in_x, track_rect.min.y),
        pos2(out_x.max(in_x + 2.0), track_rect.max.y),
    );
    painter.rect_filled(
        sel_rect,
        0.0,
        with_alpha(Color32::from_rgba_unmultiplied(45, 129, 255, 58), alpha),
    );
    painter.line_segment(
        [
            pos2(in_x, track_rect.min.y + 1.0),
            pos2(out_x, track_rect.min.y + 1.0),
        ],
        Stroke::new(2.0, with_alpha(ACCENT_BLUE, alpha)),
    );
    painter.line_segment(
        [
            pos2(in_x, track_rect.max.y - 1.0),
            pos2(out_x, track_rect.max.y - 1.0),
        ],
        Stroke::new(2.0, with_alpha(ACCENT_BLUE, alpha)),
    );

    // Track body scrub — handle BEFORE painting playhead so clicks land on the exact same frame!
    let ctx = ui.ctx().clone();
    let track_resp = ui
        .interact(
            track_rect,
            Id::new("trim_track_scrub"),
            Sense::click_and_drag(),
        )
        .on_hover_cursor(if state.dragging_trim_handle {
            CursorIcon::Grabbing
        } else {
            CursorIcon::PointingHand
        });
    let trim_press_id = Id::new("trim_track_press_x");
    let seek_trim_at = |state: &mut AppState, px: f32, is_drag: bool| {
        let f = ((px - track_rect.min.x) / track_rect.width()).clamp(0.0, 1.0);
        if total_frames > 0 {
            // Clamp strictly inside [trim_in_idx, trim_out_idx] so clicking left/right of trim snaps to IN/OUT!
            let raw_idx = (f * max_idx).round() as usize;
            let idx = raw_idx.clamp(state.trim_in_idx, state.trim_out_idx);
            if is_drag {
                state.seek_to_frame(idx, SeekMode::Keyframe);
            } else if let Some(ts) = state.current_index.as_ref().and_then(|i| i.timestamp(idx)) {
                state.current_frame_idx = idx;
                state.click_seek_timeline(ts.to_secs_f64());
            }
        } else {
            let mut target = f as f64 * dur;
            if let Some((in_s, out_s)) = state.trim_bounds_secs() {
                target = target.clamp(in_s, out_s);
            }
            if is_drag {
                state.scrub_to_adaptive(target);
            } else {
                state.click_seek_timeline(target);
            }
        }
    };
    if track_resp.drag_started()
        && let Some(p) = track_resp.interact_pointer_pos()
    {
        ctx.data_mut(|d| d.insert_temp(trim_press_id, p.x));
        seek_trim_at(state, p.x, false);
    }
    if track_resp.dragged()
        && let Some(p) = track_resp.interact_pointer_pos()
    {
        let origin_x = ctx
            .data(|d| d.get_temp::<f32>(trim_press_id))
            .unwrap_or(p.x);
        if state.dragging_trim_handle || (p.x - origin_x).abs() >= 3.0 {
            if !state.dragging_trim_handle {
                state.begin_scrub();
                state.dragging_trim_handle = true;
            }
            seek_trim_at(state, p.x, true);
        }
    } else if track_resp.drag_stopped() {
        ctx.data_mut(|d| d.remove::<f32>(trim_press_id));
        if state.dragging_trim_handle {
            let target = state.scrub_preview_secs;
            state.end_scrub(Some(target));
        }
    } else if track_resp.clicked()
        && let Some(p) = track_resp.interact_pointer_pos()
    {
        seek_trim_at(state, p.x, false);
    }

    // Playhead vertical indicator (reads unified display_position_secs — ZERO 1-frame snap-back!)
    let play_f = (state.display_position_secs() / dur).clamp(0.0, 1.0) as f32;
    let play_x = track_rect.min.x + track_rect.width() * play_f;
    painter.line_segment(
        [
            pos2(play_x, track_rect.min.y - 3.0),
            pos2(play_x, track_rect.max.y + 3.0),
        ],
        Stroke::new(1.8, with_alpha(INK_STRONG, alpha)),
    );

    // Keep handles separable even when IN and OUT sit very close together!
    let mut in_cx = in_x.clamp(
        track_rect.min.x + handle_w * 0.5,
        track_rect.max.x - handle_w * 0.5,
    );
    let mut out_cx = out_x.clamp(
        track_rect.min.x + handle_w * 0.5,
        track_rect.max.x - handle_w * 0.5,
    );
    if out_cx - in_cx < handle_w {
        let mid = (in_cx + out_cx) * 0.5;
        in_cx = (mid - handle_w * 0.5).max(track_rect.min.x + handle_w * 0.5);
        out_cx = (in_cx + handle_w).min(track_rect.max.x - handle_w * 0.5);
    }

    // Sharp inverted white IN handle
    let in_handle = Rect::from_center_size(
        pos2(in_cx, track_rect.center().y),
        vec2(handle_w, track_rect.height()),
    );
    let in_resp = ui
        .interact(
            in_handle.expand2(vec2(4.0, 4.0)),
            Id::new("trim_in_handle"),
            Sense::drag(),
        )
        .on_hover_cursor(CursorIcon::ResizeHorizontal);
    let in_col = if in_resp.hovered() || in_resp.dragged() {
        INK_STRONG
    } else {
        INVERT_BG
    };
    painter.rect_filled(in_handle, 0.0, with_alpha(in_col, alpha));
    painter.line_segment(
        [
            pos2(in_handle.center().x, in_handle.min.y + 8.0),
            pos2(in_handle.center().x, in_handle.max.y - 8.0),
        ],
        Stroke::new(1.5, with_alpha(INVERT_FG, alpha)),
    );
    if in_resp.drag_started() {
        state.begin_scrub();
        state.dragging_trim_handle = true;
    }
    if in_resp.dragged()
        && total_frames > 0
        && let Some(p) = in_resp.interact_pointer_pos()
    {
        let f = ((p.x - track_rect.min.x) / track_rect.width()).clamp(0.0, 1.0);
        let target = (f * max_idx).round() as usize;
        state.drag_trim_in(target);
    }
    if in_resp.drag_stopped() {
        let exact = state
            .current_index
            .as_ref()
            .and_then(|i| i.timestamp(state.trim_in_idx))
            .map(|t| t.to_secs_f64());
        state.end_scrub(exact);
    }
    if (in_resp.hovered() || in_resp.dragged())
        && let Some(us) = state
            .current_index
            .as_ref()
            .and_then(|i| i.timestamp(state.trim_in_idx))
            .map(|t| t.to_micros())
    {
        paint_artcraft_tooltip(
            painter,
            pos2(
                in_cx.clamp(track_rect.min.x + 52.0, track_rect.max.x - 52.0),
                track_rect.min.y - 10.0,
            ),
            &format!("IN {}", format_micros_hms_ms(us)),
            Align2::CENTER_BOTTOM,
        );
    }

    // Sharp inverted white OUT handle
    let out_handle = Rect::from_center_size(
        pos2(out_cx, track_rect.center().y),
        vec2(handle_w, track_rect.height()),
    );
    let out_resp = ui
        .interact(
            out_handle.expand2(vec2(4.0, 4.0)),
            Id::new("trim_out_handle"),
            Sense::drag(),
        )
        .on_hover_cursor(CursorIcon::ResizeHorizontal);
    let out_col = if out_resp.hovered() || out_resp.dragged() {
        INK_STRONG
    } else {
        INVERT_BG
    };
    painter.rect_filled(out_handle, 0.0, with_alpha(out_col, alpha));
    painter.line_segment(
        [
            pos2(out_handle.center().x, out_handle.min.y + 8.0),
            pos2(out_handle.center().x, out_handle.max.y - 8.0),
        ],
        Stroke::new(1.5, with_alpha(INVERT_FG, alpha)),
    );
    if out_resp.drag_started() {
        state.begin_scrub();
        state.dragging_trim_handle = true;
    }
    if out_resp.dragged()
        && total_frames > 0
        && let Some(p) = out_resp.interact_pointer_pos()
    {
        let f = ((p.x - track_rect.min.x) / track_rect.width()).clamp(0.0, 1.0);
        let target = (f * max_idx).round() as usize;
        state.drag_trim_out(target);
    }
    if out_resp.drag_stopped() {
        let exact = state
            .current_index
            .as_ref()
            .and_then(|i| i.timestamp(state.trim_out_idx))
            .map(|t| t.to_secs_f64());
        state.end_scrub(exact);
    }
    if (out_resp.hovered() || out_resp.dragged())
        && let Some(us) = state
            .current_index
            .as_ref()
            .and_then(|i| i.timestamp(state.trim_out_idx))
            .map(|t| t.to_micros())
    {
        paint_artcraft_tooltip(
            painter,
            pos2(
                out_cx.clamp(track_rect.min.x + 56.0, track_rect.max.x - 56.0),
                track_rect.min.y - 10.0,
            ),
            &format!("OUT {}", format_micros_hms_ms(us)),
            Align2::CENTER_BOTTOM,
        );
    }
}

fn draw_active_popover(
    ctx: &egui::Context,
    state: &mut AppState,
    screen: Rect,
    pointer_pos: Option<Pos2>,
) -> bool {
    let pop_kind = state.rendered_popover;
    let pop_w = match pop_kind {
        ActivePopover::Speed => 224.0,
        ActivePopover::Tracks => 296.0,
        ActivePopover::Settings => 324.0,
        ActivePopover::None => return false,
    };
    let a = state.popover_alpha.clamp(0.0, 1.0);
    let interactive = state.active_popover != ActivePopover::None;
    let slide_y = (1.0 - a) * 6.0;

    let margin_x = (screen.width() * 0.035).clamp(14.0, 48.0);
    let bar_w = (screen.width() - margin_x * 2.0).clamp(360.0, 1440.0);
    let bar_h = 108.0 + (136.0 - 108.0) * state.trim_anim;
    let bar_right = screen.center().x + bar_w * 0.5;
    let anchor_x = (bar_right - pop_w - 28.0).max(16.0);
    let bottom_y = screen.max.y - (bar_h + 24.0) + slide_y;

    let mut hovered = false;
    egui::Area::new(Id::new("osc_popover"))
        .pivot(Align2::LEFT_BOTTOM)
        .fixed_pos(pos2(anchor_x, bottom_y))
        .interactable(interactive)
        .order(Order::Tooltip)
        .show(ctx, |ui| {
            ui.multiply_opacity(a);
            let frame = egui::Frame::NONE
                .fill(BG_RAISED)
                .stroke(Stroke::new(1.0, LINE_STRONG))
                .corner_radius(CornerRadius::same(0))
                .inner_margin(egui::Margin::same(14));

            let resp = frame.show(ui, |ui| {
                ui.set_width(pop_w);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                match pop_kind {
                    ActivePopover::Speed => {
                        ui.label(
                            egui::RichText::new("01 / PLAYBACK SPEED")
                                .size(T_LABEL)
                                .family(FontFamily::Monospace)
                                .color(INK_FAINT),
                        );
                        ui.add_space(10.0);

                        // Crisp 4×2 equal-width ArtCraft hairline grid (zero ragged edges!)
                        let rows = [
                            [
                                (0.25, "0.25X"),
                                (0.5, "0.5X"),
                                (0.75, "0.75X"),
                                (1.0, "1.0X"),
                            ],
                            [(1.25, "1.25X"), (1.5, "1.5X"), (2.0, "2.0X"), (3.0, "3.0X")],
                        ];
                        let cell_h = 28.0;
                        let grid_h = cell_h * 2.0;
                        let (grid_rect, _) =
                            ui.allocate_exact_size(vec2(pop_w, grid_h), Sense::hover());
                        let p = ui.painter();
                        p.rect_filled(grid_rect, 0.0, BG_SUNKEN);
                        p.rect_stroke(
                            grid_rect,
                            0.0,
                            Stroke::new(1.0, LINE_SOLID),
                            StrokeKind::Inside,
                        );

                        let inner_w = grid_rect.width() - 2.0;
                        for (r_idx, row) in rows.iter().enumerate() {
                            let y0 = grid_rect.min.y + 1.0 + r_idx as f32 * (cell_h - 1.0);
                            let y1 = if r_idx == 1 {
                                grid_rect.max.y - 1.0
                            } else {
                                grid_rect.min.y + cell_h
                            };
                            if r_idx == 1 {
                                p.line_segment(
                                    [
                                        pos2(grid_rect.min.x + 1.0, y0),
                                        pos2(grid_rect.max.x - 1.0, y0),
                                    ],
                                    Stroke::new(1.0, LINE_SOLID),
                                );
                            }
                            for (c_idx, &(rate, lbl)) in row.iter().enumerate() {
                                let x0 =
                                    grid_rect.min.x + 1.0 + (inner_w * c_idx as f32 / 4.0).round();
                                let x1 = if c_idx == 3 {
                                    grid_rect.max.x - 1.0
                                } else {
                                    grid_rect.min.x
                                        + 1.0
                                        + (inner_w * (c_idx + 1) as f32 / 4.0).round()
                                };
                                let cell = Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));
                                let resp = ui
                                    .interact(
                                        cell,
                                        Id::new(("spd_grid", r_idx, c_idx)),
                                        Sense::click(),
                                    )
                                    .on_hover_cursor(CursorIcon::PointingHand);
                                let selected = (state.snapshot.rate - rate).abs() < 0.02;
                                let ht = ease_hover(ui.ctx().animate_bool_with_time(
                                    Id::new(("spd_grid_h", r_idx, c_idx)),
                                    resp.hovered(),
                                    HOVER_ANIM_SECS,
                                ));
                                if selected {
                                    p.rect_filled(
                                        cell,
                                        0.0,
                                        lerp_color(INVERT_BG, INVERT_BG_HOVER, ht),
                                    );
                                } else if ht > 0.01 {
                                    p.rect_filled(cell, 0.0, lerp_color(BG_SUNKEN, INVERT_BG, ht));
                                }
                                if c_idx > 0 {
                                    p.line_segment(
                                        [pos2(x0, y0), pos2(x0, y1)],
                                        Stroke::new(1.0, LINE_SOLID),
                                    );
                                }
                                p.text(
                                    cell.center(),
                                    Align2::CENTER_CENTER,
                                    lbl,
                                    mono(T_CONTROL),
                                    if selected {
                                        INVERT_FG
                                    } else {
                                        lerp_color(INK_MUTED, INVERT_FG, ht)
                                    },
                                );
                                if resp.clicked() {
                                    state.send_cmd(PlaybackCommand::SetRate(rate));
                                    state.flash_osd(format!("SPEED  {lbl}"));
                                    state.active_popover = ActivePopover::None;
                                }
                            }
                        }
                    }
                    ActivePopover::Tracks => {
                        ui.label(
                            egui::RichText::new("01 / AUDIO")
                                .size(T_LABEL)
                                .family(FontFamily::Monospace)
                                .color(INK_FAINT),
                        );
                        ui.add_space(6.0);

                        let mut picked_audio = None;
                        let mut audio_count = 0usize;
                        for t in &state.snapshot.tracks {
                            if t.kind != TrackKind::Audio {
                                continue;
                            }
                            audio_count += 1;
                            if artcraft_select_row(
                                ui,
                                ("aud", t.id),
                                &t.display_label().to_uppercase(),
                                t.selected,
                                pop_w,
                            )
                            .clicked()
                            {
                                picked_audio = Some(t.id);
                            }
                        }
                        if audio_count == 0 {
                            ui.label(
                                egui::RichText::new("NO AUDIO TRACKS")
                                    .size(T_LABEL)
                                    .family(FontFamily::Monospace)
                                    .color(INK_FAINT),
                            );
                        }
                        if let Some(id) = picked_audio {
                            state.send_cmd(PlaybackCommand::SelectAudioTrack(Some(id)));
                        }

                        ui.add_space(S_MD);
                        draw_hairline(ui, pop_w);
                        ui.add_space(10.0);
                        ui.label(
                            egui::RichText::new("02 / SUBTITLES")
                                .size(T_LABEL)
                                .family(FontFamily::Monospace)
                                .color(INK_FAINT),
                        );
                        ui.add_space(6.0);

                        let any_sub = state
                            .snapshot
                            .tracks
                            .iter()
                            .any(|t| t.kind == TrackKind::Subtitle && t.selected);
                        let mut picked_sub: Option<Option<i64>> = None;
                        if artcraft_select_row(ui, ("sub_off", 0i64), "OFF", !any_sub, pop_w)
                            .clicked()
                        {
                            picked_sub = Some(None);
                        }
                        for t in &state.snapshot.tracks {
                            if t.kind != TrackKind::Subtitle {
                                continue;
                            }
                            if artcraft_select_row(
                                ui,
                                ("sub", t.id),
                                &t.display_label().to_uppercase(),
                                t.selected,
                                pop_w,
                            )
                            .clicked()
                            {
                                picked_sub = Some(Some(t.id));
                            }
                        }
                        if let Some(sel) = picked_sub {
                            state.send_cmd(PlaybackCommand::SelectSubtitleTrack(sel));
                        }

                        ui.add_space(S_SM);
                        if artcraft_secondary_btn(
                            ui,
                            "LOAD SUBTITLE FILE…",
                            true,
                            vec2(pop_w, H_BAR_BTN),
                        )
                        .clicked()
                        {
                            state.open_subtitle_dialog();
                        }

                        // Aligned subtitle delay stepper row
                        ui.add_space(10.0);
                        let (delay_rect, _) =
                            ui.allocate_exact_size(vec2(pop_w, 26.0), Sense::hover());
                        ui.painter().text(
                            pos2(delay_rect.min.x, delay_rect.center().y),
                            Align2::LEFT_CENTER,
                            format!("DELAY  {:+.1}S", state.snapshot.subtitle_delay),
                            mono(T_LABEL),
                            INK_MUTED,
                        );
                        let step_rect = Rect::from_min_size(
                            pos2(delay_rect.max.x - 126.0, delay_rect.min.y),
                            vec2(126.0, 26.0),
                        );
                        let p = ui.painter();
                        p.rect_filled(step_rect, 0.0, BG_SUNKEN);
                        p.rect_stroke(
                            step_rect,
                            0.0,
                            Stroke::new(1.0, LINE_SOLID),
                            StrokeKind::Inside,
                        );
                        let step_items: [(&str, f64); 3] =
                            [("-0.1", -0.1), ("0", 0.0), ("+0.1", 0.1)];
                        let sw = (step_rect.width() - 2.0) / 3.0;
                        for (idx, (lbl, delta)) in step_items.iter().enumerate() {
                            let x0 = step_rect.min.x + 1.0 + (sw * idx as f32).round();
                            let x1 = if idx == 2 {
                                step_rect.max.x - 1.0
                            } else {
                                step_rect.min.x + 1.0 + (sw * (idx + 1) as f32).round()
                            };
                            let cell = Rect::from_min_max(
                                pos2(x0, step_rect.min.y + 1.0),
                                pos2(x1, step_rect.max.y - 1.0),
                            );
                            let r = ui
                                .interact(cell, Id::new(("sub_delay", idx)), Sense::click())
                                .on_hover_cursor(CursorIcon::PointingHand);
                            let ht = ease_hover(ui.ctx().animate_bool_with_time(
                                Id::new(("sub_delay_h", idx)),
                                r.hovered(),
                                HOVER_ANIM_SECS,
                            ));
                            if ht > 0.01 {
                                p.rect_filled(cell, 0.0, lerp_color(BG_SUNKEN, INVERT_BG, ht));
                            }
                            if idx > 0 {
                                p.line_segment(
                                    [
                                        pos2(x0, step_rect.min.y + 1.0),
                                        pos2(x0, step_rect.max.y - 1.0),
                                    ],
                                    Stroke::new(1.0, LINE_SOLID),
                                );
                            }
                            p.text(
                                cell.center(),
                                Align2::CENTER_CENTER,
                                *lbl,
                                mono(T_LABEL),
                                lerp_color(INK_PRIMARY, INVERT_FG, ht),
                            );
                            if r.clicked() {
                                let next = if *delta == 0.0 {
                                    0.0
                                } else {
                                    state.snapshot.subtitle_delay + *delta
                                };
                                state.send_cmd(PlaybackCommand::SetSubtitleDelay(next));
                            }
                        }

                        ui.add_space(S_MD);
                        draw_hairline(ui, pop_w);
                        ui.add_space(10.0);
                        ui.label(
                            egui::RichText::new("03 / VIDEO FIT")
                                .size(T_LABEL)
                                .family(FontFamily::Monospace)
                                .color(INK_FAINT),
                        );
                        ui.add_space(6.0);
                        let mut fit = state.snapshot.fit_mode;
                        if artcraft_segmented_strip(
                            ui,
                            "pop_fit_seg",
                            &[
                                (VideoFitMode::Fit, "FIT"),
                                (VideoFitMode::Fill, "FILL"),
                                (VideoFitMode::Original, "1:1"),
                            ],
                            &mut fit,
                            true,
                            false,
                        ) {
                            state.send_cmd(PlaybackCommand::SetVideoFitMode(fit));
                        }
                    }
                    ActivePopover::Settings => {
                        ui.label(
                            egui::RichText::new("01 / PLAYBACK")
                                .size(T_LABEL)
                                .family(FontFamily::Monospace)
                                .color(INK_FAINT),
                        );
                        ui.add_space(S_SM);
                        let mut changed = false;
                        changed |= artcraft_mono_toggle_row(
                            ui,
                            "WRAP FOLDER NAVIGATION",
                            pop_w,
                            &mut state.settings.wrap_folder_navigation,
                        );
                        ui.add_space(6.0);
                        changed |= artcraft_mono_toggle_row(
                            ui,
                            "AUTO-PLAY NEXT IN FOLDER",
                            pop_w,
                            &mut state.settings.auto_advance_folder,
                        );
                        ui.add_space(6.0);
                        let mut hw = state.snapshot.hwdec_enabled;
                        if artcraft_mono_toggle_row(ui, "HARDWARE VIDEO DECODING", pop_w, &mut hw) {
                            state.send_cmd(PlaybackCommand::SetHardwareDecode(hw));
                            state.settings.hardware_decode = hw;
                            changed = true;
                        }
                        ui.add_space(10.0);
                        ui.label(
                            egui::RichText::new("SKIP INTERVAL")
                                .size(T_LABEL)
                                .family(FontFamily::Monospace)
                                .color(INK_MUTED),
                        );
                        ui.add_space(6.0);
                        if artcraft_segmented_strip(
                            ui,
                            "pop_skip_seg",
                            &[(5u32, "5"), (10, "10"), (15, "15"), (30, "30")],
                            &mut state.settings.skip_interval_secs,
                            true,
                            false,
                        ) {
                            changed = true;
                        }
                        if changed {
                            state.save_settings();
                        }

                        ui.add_space(S_MD);
                        draw_hairline(ui, pop_w);
                        ui.add_space(10.0);
                        ui.label(
                            egui::RichText::new("02 / DIAGNOSTICS")
                                .size(T_LABEL)
                                .family(FontFamily::Monospace)
                                .color(INK_FAINT),
                        );
                        ui.add_space(6.0);
                        let codec_info = if state.snapshot.video_width > 0 {
                            format!(
                                "{}×{} · {} ({})",
                                state.snapshot.video_width,
                                state.snapshot.video_height,
                                state.snapshot.video_codec.to_uppercase(),
                                if state.snapshot.active_hwdec.is_empty() {
                                    "SW".to_string()
                                } else {
                                    state.snapshot.active_hwdec.to_uppercase()
                                }
                            )
                        } else {
                            "NO VIDEO".into()
                        };
                        ui.label(
                            egui::RichText::new(codec_info)
                                .size(T_CONTROL)
                                .family(FontFamily::Monospace)
                                .color(INK_PRIMARY),
                        );
                        ui.add_space(S_XS);
                        let enc_info = if state.available_hw_encoders.is_empty() {
                            "ENCODERS: SOFTWARE (X264/X265)".to_string()
                        } else {
                            format!(
                                "HW ENCODERS: {}",
                                state
                                    .available_hw_encoders
                                    .iter()
                                    .map(|enc| enc.split('@').next().unwrap_or(enc))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                                    .to_uppercase()
                            )
                        };
                        ui.label(
                            egui::RichText::new(enc_info)
                                .size(T_LABEL)
                                .family(FontFamily::Monospace)
                                .color(INK_MUTED),
                        );

                        ui.add_space(S_MD);
                        // Two equal-width full-bleed action buttons spanning exact pop_w
                        let half_w = ((pop_w - S_SM) * 0.5).floor();
                        let right_w = pop_w - half_w - S_SM;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                            if artcraft_secondary_btn(
                                ui,
                                "OPEN FILE…",
                                true,
                                vec2(half_w, H_BAR_BTN),
                            )
                            .clicked()
                            {
                                state.active_popover = ActivePopover::None;
                                state.open_file_dialog();
                            }
                            ui.add_space(S_SM);
                            if artcraft_secondary_btn(
                                ui,
                                "COPY DIAGNOSTICS",
                                true,
                                vec2(right_w, H_BAR_BTN),
                            )
                            .clicked()
                            {
                                state.req_copy_diagnostics = Some(state.build_diagnostics_text());
                                state.show_toast("DIAGNOSTICS COPIED".into(), false, None);
                            }
                        });
                    }
                    ActivePopover::None => {}
                }
            });
            if pointer_pos.is_some_and(|p| resp.response.rect.contains(p)) {
                hovered = true;
            }
        });
    hovered
}

/// High-Contrast ArtCraft 3-Mode Export Sheet (`NATIVE` | `CUSTOM` | `GIF`).
/// Exact 180px fixed-height body across all 3 tabs (zero vertical jump, zero overflow!).
fn draw_export_sheet(ctx: &egui::Context, state: &mut AppState, screen: Rect) {
    let interactive = state.save_sheet_open;
    let enter_pressed =
        interactive && !state.export_running && ctx.input(|i| i.key_pressed(egui::Key::Enter));
    let a = state.sheet_alpha.clamp(0.0, 1.0);
    let slide_y = (1.0 - a) * 8.0;

    egui::Area::new(Id::new("export_sheet_backdrop"))
        .fixed_pos(screen.min)
        .interactable(interactive)
        .order(Order::Middle)
        .show(ctx, |ui| {
            let resp = ui.interact(screen, Id::new("export_backdrop_sense"), Sense::click());
            ui.painter().rect_filled(
                screen,
                0.0,
                Color32::from_rgba_unmultiplied(6, 6, 7, (175.0 * a).round() as u8),
            );
            if interactive && resp.clicked() && !state.export_running {
                state.save_sheet_open = false;
            }
        });

    egui::Area::new(Id::new("export_sheet_modal"))
        .anchor(Align2::CENTER_CENTER, vec2(0.0, -6.0 + slide_y))
        .interactable(interactive)
        .order(Order::Foreground)
        .show(ctx, |ui| {
            ui.multiply_opacity(a);
            let sheet_w = 468.0f32.min(screen.width() - 32.0);
            let frame = egui::Frame::NONE
                .fill(BG_RAISED)
                .stroke(Stroke::new(1.0, LINE_STRONG))
                .corner_radius(CornerRadius::same(0))
                .inner_margin(egui::Margin::same(S_XL as i8));

            frame.show(ui, |ui| {
                ui.set_width(sheet_w);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                // Editorial Header
                ui.label(
                    egui::RichText::new("01 / EXPORT")
                        .size(T_LABEL)
                        .family(FontFamily::Monospace)
                        .color(INK_FAINT),
                );
                ui.add_space(S_XS);
                ui.label(
                    egui::RichText::new("EXPORT CLIP")
                        .size(T_SHEET_TITLE)
                        .family(FontFamily::Monospace)
                        .strong()
                        .color(INK_STRONG),
                );

                ui.add_space(S_MD);

                // Standardized live metrics strip: DURATION | FRAMES | EST. SIZE
                if let Some(plan) = &state.cached_plan {
                    let (stat_rect, _) =
                        ui.allocate_exact_size(vec2(sheet_w, 38.0), Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(stat_rect, 0.0, BG_SUNKEN);
                    p.rect_stroke(
                        stat_rect,
                        0.0,
                        Stroke::new(1.0, LINE_SOLID),
                        StrokeKind::Inside,
                    );

                    let cols = [
                        (
                            "DURATION",
                            format!("{:.2}S", plan.expected_duration_us as f64 / 1_000_000.0),
                        ),
                        ("FRAMES", format!("{}", plan.expected_frame_count)),
                        ("EST. SIZE", plan.formatted_estimated_size().to_uppercase()),
                    ];
                    let cw = stat_rect.width() / 3.0;
                    for (i, (k, v)) in cols.iter().enumerate() {
                        let x0 = stat_rect.min.x + (cw * i as f32).round();
                        if i > 0 {
                            p.line_segment(
                                [
                                    pos2(x0, stat_rect.min.y + 1.0),
                                    pos2(x0, stat_rect.max.y - 1.0),
                                ],
                                Stroke::new(1.0, LINE_SOLID),
                            );
                        }
                        let cell_cx = x0 + cw * 0.5;
                        p.text(
                            pos2(cell_cx, stat_rect.min.y + 11.0),
                            Align2::CENTER_CENTER,
                            *k,
                            mono(T_MICRO),
                            INK_FAINT,
                        );
                        p.text(
                            pos2(cell_cx, stat_rect.max.y - 11.5),
                            Align2::CENTER_CENTER,
                            v,
                            mono(T_CONTROL),
                            INK_PRIMARY,
                        );
                    }
                }

                ui.add_space(S_MD);

                // Primary 3-mode strip: NATIVE | CUSTOM | GIF
                let mut plan_dirty = false;
                let mut mode = state.export_requested_mode;
                if artcraft_segmented_strip(
                    ui,
                    "export_mode_seg",
                    &[
                        (RequestedExportMode::Native, "NATIVE"),
                        (RequestedExportMode::Custom, "CUSTOM"),
                        (RequestedExportMode::Gif, "GIF"),
                    ],
                    &mut mode,
                    !state.export_running,
                    true,
                ) {
                    state.export_requested_mode = mode;
                    plan_dirty = true;
                }

                ui.add_space(14.0);

                // EXACT 240.0px fixed-height mode body across ALL 3 tabs + smooth tab switch fade/settle!
                const BODY_H: f32 = 240.0;
                let tab_a = state.export_tab_alpha.clamp(0.0, 1.0);
                let tab_slide = (1.0 - tab_a) * 5.0;
                let (body_rect, _) = ui.allocate_exact_size(vec2(sheet_w, BODY_H), Sense::hover());
                let animated_body = Rect::from_min_size(
                    pos2(body_rect.min.x, body_rect.min.y + tab_slide),
                    body_rect.size(),
                );
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(animated_body), |ui| {
                    ui.set_clip_rect(body_rect);
                    ui.multiply_opacity(tab_a);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                    match state.export_requested_mode {
                        RequestedExportMode::Native => {
                            // Pure native technical specs (METHOD and PRECISION omitted as implied)
                            if let Some(plan) = &state.cached_plan {
                                let video_spec =
                                    match plan.probe.as_ref().and_then(|p| p.video.as_ref()) {
                                        Some(v) => format!(
                                            "{}×{} · {}",
                                            v.width,
                                            v.height,
                                            v.codec_name.to_uppercase()
                                        ),
                                        None => "SOURCE".to_string(),
                                    };
                                let audio_spec =
                                    match plan.probe.as_ref().and_then(|p| p.audio_streams.first())
                                    {
                                        Some(a) => match plan
                                            .streams
                                            .iter()
                                            .find(|s| s.kind == "audio")
                                            .map(|s| &s.action)
                                        {
                                            Some(StreamAction::Copy) => {
                                                format!("{} · COPY", a.codec_name.to_uppercase())
                                            }
                                            Some(StreamAction::Reencode { encoder })
                                                if encoder.contains("opus") =>
                                            {
                                                format!(
                                                    "OPUS {}",
                                                    plan.quality.audio_bitrate().to_uppercase()
                                                )
                                            }
                                            Some(StreamAction::Reencode { .. }) => {
                                                format!(
                                                    "AAC {}",
                                                    plan.quality.audio_bitrate().to_uppercase()
                                                )
                                            }
                                            _ => "NONE".to_string(),
                                        },
                                        None => "NONE".to_string(),
                                    };
                                let rows = [
                                    ("FORMAT", plan.container.to_uppercase()),
                                    ("VIDEO", video_spec),
                                    ("AUDIO", audio_spec),
                                ];
                                draw_artcraft_spec_table(ui, sheet_w, 42.0, &rows);
                            }
                        }
                        RequestedExportMode::Custom => {
                            // 5×28 + 4×8 + 10 + 24 + 8 + 26 = exact 240px!
                            plan_dirty |= artcraft_form_row(ui, "QUALITY", sheet_w, |ui| {
                                artcraft_segmented_strip(
                                    ui,
                                    "custom_qual_seg",
                                    &[
                                        (QualityPreset::Native, "NATIVE"),
                                        (QualityPreset::High, "HIGH"),
                                        (QualityPreset::Medium, "MEDIUM"),
                                        (QualityPreset::Low, "LOW"),
                                    ],
                                    &mut state.export_quality,
                                    !state.export_running,
                                    false,
                                )
                            });
                            ui.add_space(S_SM);
                            let codec_changed = artcraft_form_row(ui, "CODEC", sheet_w, |ui| {
                                artcraft_segmented_strip(
                                    ui,
                                    "custom_codec_seg",
                                    &[
                                        (VideoCodecChoice::Auto, "AUTO"),
                                        (VideoCodecChoice::H264, "H.264"),
                                        (VideoCodecChoice::Hevc, "H.265"),
                                        (VideoCodecChoice::Av1, "AV1"),
                                        (VideoCodecChoice::Vp9, "VP9"),
                                    ],
                                    &mut state.export_codec,
                                    !state.export_running,
                                    false,
                                )
                            });
                            if codec_changed {
                                // Keep container compatible with explicitly chosen codec
                                match state.export_codec {
                                    VideoCodecChoice::H264 | VideoCodecChoice::Hevc
                                        if state.export_container_override == "webm" =>
                                    {
                                        state.export_container_override = "mp4".into();
                                    }
                                    VideoCodecChoice::Vp9
                                        if matches!(
                                            state.export_container_override.as_str(),
                                            "mp4" | "mov"
                                        ) =>
                                    {
                                        state.export_container_override = "webm".into();
                                    }
                                    VideoCodecChoice::Av1
                                        if state.export_container_override == "mov" =>
                                    {
                                        state.export_container_override = "mp4".into();
                                    }
                                    _ => {}
                                }
                                plan_dirty = true;
                            }
                            ui.add_space(S_SM);
                            plan_dirty |= artcraft_form_row(ui, "SCALE", sheet_w, |ui| {
                                artcraft_segmented_strip(
                                    ui,
                                    "custom_res_seg",
                                    &[
                                        (ResolutionCap::Original, "ORIGINAL"),
                                        (ResolutionCap::P1080, "1080P"),
                                        (ResolutionCap::P720, "720P"),
                                        (ResolutionCap::P480, "480P"),
                                    ],
                                    &mut state.export_resolution,
                                    !state.export_running,
                                    false,
                                )
                            });
                            ui.add_space(S_SM);
                            plan_dirty |= artcraft_form_row(ui, "FPS", sheet_w, |ui| {
                                artcraft_segmented_strip(
                                    ui,
                                    "custom_fps_seg",
                                    &[
                                        (FpsChoice::Source, "SOURCE"),
                                        (FpsChoice::Fps60, "60"),
                                        (FpsChoice::Fps30, "30"),
                                        (FpsChoice::Fps24, "24"),
                                    ],
                                    &mut state.export_fps,
                                    !state.export_running,
                                    false,
                                )
                            });
                            ui.add_space(S_SM);
                            let fmt_changed = artcraft_form_row(ui, "FORMAT", sheet_w, |ui| {
                                let mut fmt = state.export_container_override.clone();
                                let changed = artcraft_segmented_strip(
                                    ui,
                                    "custom_fmt_seg",
                                    &[
                                        (String::new(), "SOURCE"),
                                        ("mp4".to_string(), "MP4"),
                                        ("mkv".to_string(), "MKV"),
                                        ("mov".to_string(), "MOV"),
                                        ("webm".to_string(), "WEBM"),
                                    ],
                                    &mut fmt,
                                    !state.export_running,
                                    false,
                                );
                                if changed {
                                    state.export_container_override = fmt;
                                }
                                changed
                            });
                            if fmt_changed {
                                // Keep codec compatible when user switches container
                                match state.export_container_override.as_str() {
                                    "webm"
                                        if matches!(
                                            state.export_codec,
                                            VideoCodecChoice::H264 | VideoCodecChoice::Hevc
                                        ) =>
                                    {
                                        state.export_codec = VideoCodecChoice::Av1;
                                    }
                                    "mov"
                                        if matches!(
                                            state.export_codec,
                                            VideoCodecChoice::Vp9 | VideoCodecChoice::Av1
                                        ) =>
                                    {
                                        state.export_codec = VideoCodecChoice::H264;
                                    }
                                    "mp4" if state.export_codec == VideoCodecChoice::Vp9 => {
                                        state.export_codec = VideoCodecChoice::H264;
                                    }
                                    _ => {}
                                }
                                plan_dirty = true;
                            }
                            ui.add_space(10.0);
                            if artcraft_mono_toggle_row(
                                ui,
                                "KEEP ORIGINAL AUDIO",
                                sheet_w,
                                &mut state.export_copy_audio,
                            ) {
                                plan_dirty = true;
                            }
                            ui.add_space(S_SM);
                            if let Some(plan) = &state.cached_plan {
                                let pipeline_txt = match plan.mode {
                                    ExportMode::Copy => format!(
                                        "LOSSLESS REMUX · {}",
                                        plan.container.to_uppercase()
                                    ),
                                    ExportMode::Smart => {
                                        format!("SMART RENDER · {}", plan.container.to_uppercase())
                                    }
                                    _ => {
                                        let enc = plan
                                            .video_encoder
                                            .as_deref()
                                            .unwrap_or("LIBX264")
                                            .to_uppercase();
                                        let mut parts = vec![enc];
                                        if let Some(rate) = plan.rate_control_label() {
                                            parts.push(rate);
                                        }
                                        if let Some(fps) = plan.target_fps {
                                            parts.push(format!("{fps}FPS"));
                                        }
                                        let aud = if plan.container == "webm" {
                                            format!(
                                                "OPUS {}",
                                                plan.quality.audio_bitrate().to_uppercase()
                                            )
                                        } else if state.export_copy_audio {
                                            "AUDIO COPY".to_string()
                                        } else {
                                            format!(
                                                "AAC {}",
                                                plan.quality.audio_bitrate().to_uppercase()
                                            )
                                        };
                                        parts.push(aud);
                                        parts.join(" · ")
                                    }
                                };
                                draw_artcraft_spec_table(
                                    ui,
                                    sheet_w,
                                    26.0,
                                    &[("PIPELINE", pipeline_txt)],
                                );
                            }
                        }
                        RequestedExportMode::Gif => {
                            // 4×28 + 3×10 + 14 + 24 = exact 180px!
                            plan_dirty |= artcraft_form_row(ui, "FPS", sheet_w, |ui| {
                                artcraft_segmented_strip(
                                    ui,
                                    "gif_fps_seg",
                                    &[(10, "10"), (15, "15"), (20, "20"), (24, "24"), (30, "30")],
                                    &mut state.export_gif.fps,
                                    !state.export_running,
                                    false,
                                )
                            });
                            ui.add_space(10.0);
                            plan_dirty |= artcraft_form_row(ui, "WIDTH", sheet_w, |ui| {
                                artcraft_segmented_strip(
                                    ui,
                                    "gif_w_seg",
                                    &[
                                        (None, "ORIGINAL"),
                                        (Some(720), "720PX"),
                                        (Some(480), "480PX"),
                                        (Some(360), "360PX"),
                                    ],
                                    &mut state.export_gif.max_width,
                                    !state.export_running,
                                    false,
                                )
                            });
                            ui.add_space(10.0);
                            plan_dirty |= artcraft_form_row(ui, "COLORS", sheet_w, |ui| {
                                artcraft_segmented_strip(
                                    ui,
                                    "gif_col_seg",
                                    &[(256, "256"), (128, "128"), (64, "64")],
                                    &mut state.export_gif.max_colors,
                                    !state.export_running,
                                    false,
                                )
                            });
                            ui.add_space(10.0);
                            plan_dirty |= artcraft_form_row(ui, "DITHER", sheet_w, |ui| {
                                artcraft_segmented_strip(
                                    ui,
                                    "gif_dither_seg",
                                    &[
                                        (GifDither::FloydSteinberg, "FLOYD"),
                                        (GifDither::Sierra24a, "SIERRA"),
                                        (GifDither::Bayer, "BAYER"),
                                        (GifDither::None, "NONE"),
                                    ],
                                    &mut state.export_gif.dither,
                                    !state.export_running,
                                    false,
                                )
                            });
                            ui.add_space(14.0);
                            if artcraft_mono_toggle_row(
                                ui,
                                "LOOP FOREVER",
                                sheet_w,
                                &mut state.export_gif.loop_forever,
                            ) {
                                plan_dirty = true;
                            }
                        }
                    }
                });

                if plan_dirty {
                    state.recompute_export_plan();
                    state.refresh_default_output_path();
                }

                ui.add_space(14.0);
                draw_hairline(ui, sheet_w);
                ui.add_space(S_MD);

                ui.label(
                    egui::RichText::new("02 / DESTINATION")
                        .size(T_LABEL)
                        .family(FontFamily::Monospace)
                        .color(INK_FAINT),
                );
                ui.add_space(S_SM);
                let (dest_row_rect, _) =
                    ui.allocate_exact_size(vec2(sheet_w, H_CTA), Sense::hover());
                let browse_w = 88.0;
                let input_rect = Rect::from_min_size(
                    dest_row_rect.min,
                    vec2((sheet_w - browse_w - S_SM).max(120.0), H_CTA),
                );
                let browse_rect = Rect::from_min_size(
                    pos2(input_rect.max.x + S_SM, dest_row_rect.min.y),
                    vec2(browse_w, H_CTA),
                );

                // Sunken path input box with dead-centered singleline TextEdit
                ui.painter().rect_filled(input_rect, 0.0, BG_SUNKEN);
                let mut buf = state.export_output_path.to_string_lossy().into_owned();
                let edit_inner = input_rect.shrink2(vec2(10.0, 0.0));
                let edit_resp = ui
                    .allocate_new_ui(
                        egui::UiBuilder::new()
                            .max_rect(edit_inner)
                            .layout(Layout::left_to_right(Align::Center)),
                        |ui| {
                            let edit = egui::TextEdit::singleline(&mut buf)
                                .frame(false)
                                .text_color(INK_STRONG)
                                .font(mono(T_INPUT))
                                .desired_width(edit_inner.width())
                                .vertical_align(Align::Center)
                                .interactive(!state.export_running);
                            ui.add(edit)
                        },
                    )
                    .inner;
                if edit_resp.changed() {
                    state.export_output_path = buf.into();
                    state.export_path_custom = true;
                }
                if edit_resp.lost_focus() {
                    state.enforce_export_output_extension();
                }
                ui.painter().rect_stroke(
                    input_rect,
                    0.0,
                    Stroke::new(
                        1.0,
                        if edit_resp.has_focus() {
                            ACCENT_BLUE
                        } else {
                            LINE_SOLID
                        },
                    ),
                    StrokeKind::Inside,
                );

                if artcraft_secondary_btn_at(
                    ui,
                    browse_rect,
                    "export_browse_btn",
                    "BROWSE",
                    !state.export_running,
                )
                .clicked()
                {
                    state.pick_export_output_path();
                }

                // Inline Progress Bar
                if state.export_running {
                    ui.add_space(14.0);
                    let (frac, text) = match &state.export_progress {
                        Some(p) if !p.speed.is_empty() => (
                            p.fraction,
                            format!(
                                "{}  {:.0}%  ·  {}",
                                p.stage.to_uppercase(),
                                p.fraction * 100.0,
                                p.speed
                            ),
                        ),
                        Some(p) => (
                            p.fraction,
                            format!("{}  {:.0}%", p.stage.to_uppercase(), p.fraction * 100.0),
                        ),
                        None => (0.0, "PREPARING…".into()),
                    };
                    draw_artcraft_progress(ui, sheet_w, frac, &text);
                }

                ui.add_space(S_LG);
                let (footer_rect, _) = ui.allocate_exact_size(vec2(sheet_w, H_CTA), Sense::hover());
                ui.allocate_new_ui(
                    egui::UiBuilder::new()
                        .max_rect(footer_rect)
                        .layout(Layout::right_to_left(Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        if state.export_running {
                            if artcraft_secondary_btn(ui, "CANCEL EXPORT", true, vec2(128.0, H_CTA))
                                .clicked()
                            {
                                state.cancel_export();
                            }
                        } else {
                            let start =
                                artcraft_primary_btn(ui, "EXPORT CLIP ↗", true, vec2(132.0, H_CTA))
                                    .clicked()
                                    || enter_pressed;
                            if start {
                                state.start_export();
                            }
                            ui.add_space(S_SM);
                            if artcraft_secondary_btn(ui, "CANCEL", true, vec2(84.0, H_CTA))
                                .clicked()
                            {
                                state.save_sheet_open = false;
                            }
                        }
                    },
                );
            });
        });
}

/// Subtle, unobtrusive ArtCraft OSD readout for keyboard/wheel shortcuts (VOL, PLAY/PAUSE, SEEK, SPEED).
fn draw_osd_flash(ctx: &egui::Context, state: &AppState) {
    let Some(osd) = &state.osd_flash else {
        return;
    };
    let elapsed_ms = osd.created_at.elapsed().as_secs_f32() * 1000.0;
    let alpha = if elapsed_ms < 80.0 {
        (elapsed_ms / 80.0).clamp(0.0, 1.0)
    } else if elapsed_ms > 560.0 {
        ((760.0 - elapsed_ms) / 200.0).clamp(0.0, 1.0)
    } else {
        1.0
    };
    if alpha < 0.02 {
        return;
    }

    egui::Area::new(Id::new("vide_osd_flash"))
        .anchor(Align2::CENTER_TOP, vec2(0.0, 22.0))
        .interactable(false)
        .order(Order::Tooltip)
        .show(ctx, |ui| {
            let frame = egui::Frame::NONE
                .fill(with_alpha(
                    Color32::from_rgba_unmultiplied(16, 16, 20, 232),
                    alpha,
                ))
                .stroke(Stroke::new(1.0, with_alpha(LINE_STRONG, alpha * 0.85)))
                .corner_radius(CornerRadius::same(0))
                .inner_margin(egui::Margin::symmetric(12, 6));
            frame.show(ui, |ui| {
                ui.label(
                    egui::RichText::new(&osd.text)
                        .size(T_CONTROL)
                        .family(FontFamily::Monospace)
                        .color(with_alpha(INK_STRONG, alpha)),
                );
            });
        });
}

fn draw_toast(ctx: &egui::Context, state: &mut AppState, screen: Rect) {
    let Some(toast) = state.toast.clone() else {
        return;
    };
    let ttl_ms = if toast.reveal_path.is_some() {
        9000.0
    } else {
        5000.0
    };
    let elapsed_ms = toast.created_at.elapsed().as_secs_f32() * 1000.0;
    let alpha = if elapsed_ms < 140.0 {
        ease_hover((elapsed_ms / 140.0).clamp(0.0, 1.0))
    } else if elapsed_ms > ttl_ms - 220.0 {
        ease_hover(((ttl_ms - elapsed_ms) / 220.0).clamp(0.0, 1.0))
    } else {
        1.0
    };
    if alpha < 0.01 {
        return;
    }
    let slide_y = (1.0 - alpha) * 6.0;
    let accent = if toast.is_error {
        DANGER_RED
    } else {
        ACCENT_BLUE
    };
    let border = if toast.is_error {
        DANGER_RED
    } else {
        LINE_STRONG
    };

    // Sleek 34px architectural notification strip anchored cleanly at top-center
    let h = 34.0;
    let close_w = 34.0;
    let has_reveal = toast.reveal_path.is_some();
    let reveal_label = "SHOW IN FOLDER ↗";

    let mut dismiss = false;
    let mut reveal = false;
    egui::Area::new(Id::new("vide_toast"))
        .anchor(Align2::CENTER_TOP, vec2(0.0, 20.0 - slide_y))
        .order(Order::Tooltip)
        .show(ctx, |ui| {
            let p = ui.painter().clone();
            let reveal_w = if has_reveal {
                let rg = p.layout_no_wrap(reveal_label.to_string(), mono(T_LABEL), INK_PRIMARY);
                (rg.size().x + 24.0).ceil()
            } else {
                0.0
            };

            let max_total_w = (screen.width() - 164.0).max(260.0);
            let max_msg_w = (max_total_w - 2.0 - 14.0 - 16.0 - reveal_w - close_w).max(110.0);

            // Split "SAVED  filename.mp4" into a subtle status tag + crisp uppercase filename
            let (tag_opt, body_raw) = if let Some(rest) = toast.message.strip_prefix("SAVED  ") {
                (Some("SAVED"), rest.to_uppercase())
            } else {
                (None, toast.message.to_uppercase())
            };

            let tag_galley = tag_opt.map(|t| {
                p.layout_no_wrap(t.to_string(), mono(T_LABEL), with_alpha(INK_FAINT, alpha))
            });
            let tag_space = tag_galley.as_ref().map_or(0.0, |g| g.size().x + 10.0);

            let mut body_txt = body_raw;
            let body_max_w = (max_msg_w - tag_space).max(60.0);
            let mut body_galley = p.layout_no_wrap(
                body_txt.clone(),
                mono(T_CONTROL),
                with_alpha(INK_STRONG, alpha),
            );
            if body_galley.size().x > body_max_w {
                while body_txt.chars().count() > 6 && body_galley.size().x > body_max_w {
                    body_txt.pop();
                    body_galley = p.layout_no_wrap(
                        format!("{body_txt}…"),
                        mono(T_CONTROL),
                        with_alpha(INK_STRONG, alpha),
                    );
                }
            }

            let msg_w = 2.0 + 14.0 + tag_space + body_galley.size().x + 16.0;
            let total_w = (msg_w + reveal_w + close_w).ceil();
            let (bar_rect, _) = ui.allocate_exact_size(vec2(total_w, h), Sense::hover());

            // Base fill + 1px architectural border + 2px left status accent rule
            p.rect_filled(
                bar_rect,
                0.0,
                with_alpha(Color32::from_rgba_unmultiplied(16, 16, 20, 244), alpha),
            );
            p.rect_filled(
                Rect::from_min_size(bar_rect.min, vec2(2.0, h)),
                0.0,
                with_alpha(accent, alpha),
            );

            // Message text (dead-centered vertically)
            let mut tx = bar_rect.min.x + 16.0;
            if let Some(tg) = tag_galley {
                let ty = bar_rect.center().y - tg.size().y * 0.5;
                p.galley(pos2(tx, ty), tg, with_alpha(INK_FAINT, alpha));
                tx += tag_space;
            }
            let by = bar_rect.center().y - body_galley.size().y * 0.5;
            p.galley(pos2(tx, by), body_galley, with_alpha(INK_STRONG, alpha));

            // Optional flush "SHOW IN FOLDER ↗" cell with smooth ArtCraft white-hover inversion
            let mut ax = bar_rect.min.x + msg_w;
            if has_reveal {
                let r_rect = Rect::from_min_size(pos2(ax, bar_rect.min.y), vec2(reveal_w, h));
                let r_resp = ui
                    .interact(r_rect, Id::new("toast_reveal_btn"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                let r_ht = ease_hover(ctx.animate_bool_with_time(
                    Id::new("toast_reveal_h"),
                    r_resp.hovered(),
                    HOVER_ANIM_SECS,
                ));
                if r_ht > 0.01 {
                    p.rect_filled(r_rect, 0.0, with_alpha(INVERT_BG, alpha * r_ht));
                }
                let vx = ax.round() + 0.5;
                p.line_segment(
                    [
                        pos2(vx, bar_rect.min.y + 1.0),
                        pos2(vx, bar_rect.max.y - 1.0),
                    ],
                    Stroke::new(1.0, with_alpha(LINE_SOLID, alpha)),
                );
                p.text(
                    r_rect.center(),
                    Align2::CENTER_CENTER,
                    reveal_label,
                    mono(T_LABEL),
                    lerp_color(
                        with_alpha(INK_PRIMARY, alpha),
                        with_alpha(INVERT_FG, alpha),
                        r_ht,
                    ),
                );
                if r_resp.clicked() {
                    reveal = true;
                    dismiss = true;
                }
                ax += reveal_w;
            }

            // Flush 34×34 vector close button
            let c_rect = Rect::from_min_size(pos2(ax, bar_rect.min.y), vec2(close_w, h));
            let c_resp = ui
                .interact(c_rect, Id::new("toast_close_btn"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let c_ht = ease_hover(ctx.animate_bool_with_time(
                Id::new("toast_close_h"),
                c_resp.hovered(),
                HOVER_ANIM_SECS,
            ));
            if c_ht > 0.01 {
                p.rect_filled(c_rect, 0.0, with_alpha(INVERT_BG, alpha * c_ht));
            }
            let cx_line = ax.round() + 0.5;
            p.line_segment(
                [
                    pos2(cx_line, bar_rect.min.y + 1.0),
                    pos2(cx_line, bar_rect.max.y - 1.0),
                ],
                Stroke::new(1.0, with_alpha(LINE_SOLID, alpha)),
            );
            let x_col = lerp_color(
                with_alpha(INK_MUTED, alpha),
                with_alpha(INVERT_FG, alpha),
                c_ht,
            );
            let xc = c_rect.center();
            let xr = 4.0;
            p.line_segment(
                [pos2(xc.x - xr, xc.y - xr), pos2(xc.x + xr, xc.y + xr)],
                Stroke::new(1.4, x_col),
            );
            p.line_segment(
                [pos2(xc.x + xr, xc.y - xr), pos2(xc.x - xr, xc.y + xr)],
                Stroke::new(1.4, x_col),
            );
            if c_resp.clicked() {
                dismiss = true;
            }

            // Crisp outer 1px border
            p.rect_stroke(
                bar_rect,
                0.0,
                Stroke::new(1.0, with_alpha(border, alpha * 0.85)),
                StrokeKind::Inside,
            );
        });

    if reveal && let Some(p) = &toast.reveal_path {
        show_in_folder(p);
    }
    if dismiss {
        state.toast = None;
    }
}

// ============================================================================
// Reusable Swiss-Editorial ArtCraft Controls
// ============================================================================

fn draw_hairline(ui: &mut egui::Ui, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    let y = rect.center().y.round() + 0.5;
    ui.painter().line_segment(
        [pos2(rect.min.x, y), pos2(rect.max.x, y)],
        Stroke::new(1.0, LINE_SOLID),
    );
}

/// Fixed-grid two-column ArtCraft form row: guarantees pixel-exact left & right alignment.
fn artcraft_form_row<F: FnOnce(&mut egui::Ui) -> bool>(
    ui: &mut egui::Ui,
    label: &str,
    total_w: f32,
    content: F,
) -> bool {
    let label_col_w = 78.0;
    let (row_rect, _) = ui.allocate_exact_size(vec2(total_w, H_FORM_ROW), Sense::hover());

    ui.painter().text(
        pos2(row_rect.min.x, row_rect.center().y),
        Align2::LEFT_CENTER,
        label,
        mono(T_LABEL),
        INK_MUTED,
    );

    let ctrl_rect = Rect::from_min_max(
        pos2(row_rect.min.x + label_col_w, row_rect.min.y),
        row_rect.max,
    );
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(ctrl_rect), content)
        .inner
}

/// Zero-gap hairline-divided ArtCraft segmented strip (inverted white active or cobalt active).
fn artcraft_segmented_strip<T: PartialEq + Clone>(
    ui: &mut egui::Ui,
    id_salt: &str,
    options: &[(T, &str)],
    current: &mut T,
    enabled: bool,
    invert_active: bool,
) -> bool {
    let w = ui.available_width().max(120.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, H_FORM_ROW), Sense::hover());
    let painter = ui.painter();
    let ctx = ui.ctx().clone();

    painter.rect_filled(rect, 0.0, BG_SUNKEN);
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, LINE_SOLID), StrokeKind::Inside);

    let count = options.len().max(1);
    let inner_w = rect.width() - 2.0;
    let mut changed = false;

    // Smooth sliding active pill background across segments!
    let sel_idx = options
        .iter()
        .position(|(v, _)| *current == *v)
        .unwrap_or(0);
    let anim_idx =
        ctx.animate_value_with_time(Id::new((id_salt, "slide_idx")), sel_idx as f32, 0.13);
    let slide_x0 = rect.min.x + 1.0 + inner_w * (anim_idx / count as f32);
    let slide_x1 = rect.min.x + 1.0 + inner_w * ((anim_idx + 1.0) / count as f32);
    let slide_rect = Rect::from_min_max(
        pos2(slide_x0.max(rect.min.x + 1.0), rect.min.y + 1.0),
        pos2(slide_x1.min(rect.max.x - 1.0), rect.max.y - 1.0),
    );
    let active_fill = if invert_active {
        INVERT_BG
    } else {
        ACCENT_BLUE
    };

    // First pass: hover fills beneath the sliding active indicator
    let mut responses = Vec::with_capacity(count);
    for (idx, (val, _)) in options.iter().enumerate() {
        let x0 = rect.min.x + 1.0 + (inner_w * idx as f32 / count as f32).round();
        let x1 = if idx + 1 == count {
            rect.max.x - 1.0
        } else {
            rect.min.x + 1.0 + (inner_w * (idx + 1) as f32 / count as f32).round()
        };
        let seg_rect = Rect::from_min_max(pos2(x0, rect.min.y + 1.0), pos2(x1, rect.max.y - 1.0));
        let resp = ui.interact(
            seg_rect,
            Id::new((id_salt, idx)),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let resp = if enabled {
            resp.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            resp
        };
        let selected = *current == *val;
        let ht = ease_hover(ctx.animate_bool_with_time(
            Id::new((id_salt, "h", idx)),
            enabled && resp.hovered() && !selected,
            HOVER_ANIM_SECS,
        ));
        if ht > 0.01 {
            painter.rect_filled(seg_rect, 0.0, lerp_color(BG_SUNKEN, INVERT_BG, ht));
        }
        responses.push((seg_rect, x0, resp, selected, ht));
    }

    // Paint sliding active highlight (darkens cleanly on hover for BOTH inverted white and cobalt blue!)
    let sel_hovered = responses
        .get(sel_idx)
        .is_some_and(|(_, _, r, _, _)| enabled && r.hovered());
    let sel_ht = ease_hover(ctx.animate_bool_with_time(
        Id::new((id_salt, "sel_h")),
        sel_hovered,
        HOVER_ANIM_SECS,
    ));
    let final_active_fill = if invert_active {
        lerp_color(active_fill, INVERT_BG_HOVER, sel_ht)
    } else {
        lerp_color(ACCENT_BLUE, ACCENT_BLUE_HOVER, sel_ht)
    };
    painter.rect_filled(slide_rect, 0.0, final_active_fill);

    // Second pass: crisp hairline dividers + labels + click handling
    for (idx, ((val, label), (seg_rect, x0, resp, selected, ht))) in
        options.iter().zip(responses).enumerate()
    {
        if idx > 0 {
            painter.line_segment(
                [pos2(x0, rect.min.y + 1.0), pos2(x0, rect.max.y - 1.0)],
                Stroke::new(1.0, LINE_SOLID),
            );
        }

        let text_col = if !enabled {
            INK_FAINT
        } else if selected {
            if invert_active { INVERT_FG } else { INK_STRONG }
        } else {
            lerp_color(INK_MUTED, INVERT_FG, ht)
        };

        painter.text(
            seg_rect.center(),
            Align2::CENTER_CENTER,
            *label,
            mono(T_CONTROL),
            text_col,
        );

        if enabled && resp.clicked() && !selected {
            *current = val.clone();
            changed = true;
        }
    }
    changed
}

/// High-contrast inverted primary CTA button (`#F6F6F4` background, `#0B0B0C` black ink).
fn artcraft_primary_btn(
    ui: &mut egui::Ui,
    label: &str,
    enabled: bool,
    size: egui::Vec2,
) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    artcraft_primary_btn_at(ui, rect, label, label, enabled)
}

fn artcraft_primary_btn_at(
    ui: &mut egui::Ui,
    rect: Rect,
    id_salt: &str,
    label: &str,
    enabled: bool,
) -> egui::Response {
    let resp = ui.interact(
        rect,
        Id::new(("pri_btn", id_salt)),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let resp = if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    let ht = ease_hover(ui.ctx().animate_bool_with_time(
        Id::new(("pri_btn_h", id_salt)),
        enabled && resp.hovered(),
        HOVER_ANIM_SECS,
    ));
    let painter = ui.painter();
    let bg = if !enabled {
        BG_HOVER
    } else {
        lerp_color(INVERT_BG, INVERT_BG_HOVER, ht)
    };
    painter.rect_filled(rect, 0.0, bg);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        mono(T_CONTROL),
        if enabled { INVERT_FG } else { INK_FAINT },
    );
    resp
}

/// Flat hairline-bordered secondary button (`#060607`, `1px solid`, crisp off-white text).
fn artcraft_secondary_btn(
    ui: &mut egui::Ui,
    label: &str,
    enabled: bool,
    size: egui::Vec2,
) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    artcraft_secondary_btn_at(ui, rect, label, label, enabled)
}

fn artcraft_secondary_btn_at(
    ui: &mut egui::Ui,
    rect: Rect,
    id_salt: &str,
    label: &str,
    enabled: bool,
) -> egui::Response {
    let resp = ui.interact(
        rect,
        Id::new(("sec_btn", id_salt)),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let resp = if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    let ht = ease_hover(ui.ctx().animate_bool_with_time(
        Id::new(("sec_btn_h", id_salt)),
        enabled && resp.hovered(),
        HOVER_ANIM_SECS,
    ));
    let painter = ui.painter();
    let bg = lerp_color(BG_SUNKEN, INVERT_BG, ht);
    let border = lerp_color(LINE_SOLID, INVERT_BG, ht);
    let fg = if !enabled {
        INK_FAINT
    } else {
        lerp_color(INK_PRIMARY, INVERT_FG, ht)
    };
    painter.rect_filled(rect, 0.0, bg);
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, border), StrokeKind::Inside);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        mono(T_CONTROL),
        fg,
    );
    resp
}

/// Hairline-divided technical spec table (pure technical specs, zero prose).
fn draw_artcraft_spec_table(ui: &mut egui::Ui, width: f32, row_h: f32, rows: &[(&str, String)]) {
    let total_h = row_h * rows.len() as f32;
    let (rect, _) = ui.allocate_exact_size(vec2(width, total_h), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 0.0, BG_SUNKEN);
    p.rect_stroke(rect, 0.0, Stroke::new(1.0, LINE_SOLID), StrokeKind::Inside);

    for (idx, (k, v)) in rows.iter().enumerate() {
        let y0 = rect.min.y + idx as f32 * row_h;
        let cy = y0 + row_h * 0.5;
        if idx > 0 {
            p.line_segment(
                [pos2(rect.min.x + 1.0, y0), pos2(rect.max.x - 1.0, y0)],
                Stroke::new(1.0, LINE_SOLID),
            );
        }
        p.text(
            pos2(rect.min.x + S_MD, cy),
            Align2::LEFT_CENTER,
            *k,
            mono(T_LABEL),
            INK_MUTED,
        );
        p.text(
            pos2(rect.max.x - S_MD, cy),
            Align2::RIGHT_CENTER,
            v,
            mono(T_CONTROL),
            INK_PRIMARY,
        );
    }
}

/// Fixed-width uppercase monospace toggle row (24px tall, full-row clickable).
fn artcraft_mono_toggle_row(
    ui: &mut egui::Ui,
    label: &str,
    total_w: f32,
    value: &mut bool,
) -> bool {
    let (row_rect, _) = ui.allocate_exact_size(vec2(total_w, 24.0), Sense::hover());
    let toggle_rect = Rect::from_min_size(
        pos2(row_rect.max.x - 44.0, row_rect.center().y - H_TOGGLE * 0.5),
        vec2(44.0, H_TOGGLE),
    );
    let resp = ui
        .interact(row_rect, Id::new(("mono_toggle", label)), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let mut changed = false;
    if resp.clicked() {
        *value = !*value;
        changed = true;
    }
    let ht = ease_hover(ui.ctx().animate_bool_with_time(
        Id::new(("mono_toggle_h", label)),
        resp.hovered(),
        HOVER_ANIM_SECS,
    ));
    let p = ui.painter();
    p.text(
        pos2(row_rect.min.x, row_rect.center().y),
        Align2::LEFT_CENTER,
        label,
        mono(T_LABEL),
        lerp_color(INK_MUTED, INK_PRIMARY, ht),
    );
    let (bg, fg, border, txt) = if *value {
        let b = lerp_color(ACCENT_BLUE, ACCENT_BLUE_HOVER, ht);
        (b, INK_STRONG, b, "ON")
    } else {
        (
            lerp_color(BG_SUNKEN, INVERT_BG, ht),
            lerp_color(INK_MUTED, INVERT_FG, ht),
            lerp_color(LINE_SOLID, INVERT_BG, ht),
            "OFF",
        )
    };
    p.rect_filled(toggle_rect, 0.0, bg);
    p.rect_stroke(
        toggle_rect,
        0.0,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    p.text(
        toggle_rect.center(),
        Align2::CENTER_CENTER,
        txt,
        mono(10.0),
        fg,
    );
    changed
}

fn artcraft_select_row(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    label: &str,
    selected: bool,
    width: f32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let ht = ease_hover(ui.ctx().animate_bool_with_time(
        Id::new(("sel_row_h", id_salt)),
        resp.hovered() && !selected,
        HOVER_ANIM_SECS,
    ));
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 0.0, INVERT_BG);
    } else if ht > 0.01 {
        painter.rect_filled(rect, 0.0, lerp_color(BG_RAISED, INVERT_BG, ht));
    }
    let fg = if selected {
        INVERT_FG
    } else {
        lerp_color(INK_PRIMARY, INVERT_FG, ht)
    };
    let clip = rect.shrink2(vec2(10.0, 0.0));
    painter.with_clip_rect(clip).text(
        pos2(rect.min.x + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        mono(T_CONTROL),
        fg,
    );
    resp
}

fn artcraft_numbered_row(
    ui: &mut egui::Ui,
    idx: usize,
    num: &str,
    label: &str,
    width: f32,
    is_loading: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 32.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let ht = ui.ctx().animate_bool_with_time(
        Id::new(("recent_row_h", idx)),
        resp.hovered() || is_loading,
        HOVER_ANIM_SECS,
    );
    let painter = ui.painter();
    if ht > 0.01 {
        painter.rect_filled(rect, 0.0, lerp_color(BG_CANVAS, BG_HOVER, ht));
    }
    // Paint top hairline on row #1 AFTER hover fill so hovering #1 never obscures its top border!
    if idx == 0 {
        let top_y = rect.min.y.round() + 0.5;
        painter.line_segment(
            [pos2(rect.min.x, top_y), pos2(rect.max.x, top_y)],
            Stroke::new(1.0, LINE_SOLID),
        );
    }
    let bot_y = rect.max.y.round() - 0.5;
    painter.line_segment(
        [pos2(rect.min.x, bot_y), pos2(rect.max.x, bot_y)],
        Stroke::new(1.0, LINE_SOLID),
    );
    painter.text(
        pos2(rect.min.x + 6.0, rect.center().y),
        Align2::LEFT_CENTER,
        num,
        mono(T_LABEL),
        lerp_color(INK_FAINT, ACCENT_BLUE, ht),
    );
    let right_pad = if is_loading { 76.0 } else { 24.0 };
    let name_clip = Rect::from_min_max(
        pos2(rect.min.x + 34.0, rect.min.y),
        pos2(rect.max.x - right_pad, rect.max.y),
    );
    painter.with_clip_rect(name_clip).text(
        pos2(rect.min.x + 34.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        sans(T_BODY),
        lerp_color(INK_PRIMARY, INK_STRONG, ht),
    );
    if is_loading {
        painter.text(
            pos2(rect.max.x - 6.0, rect.center().y),
            Align2::RIGHT_CENTER,
            "LOADING…",
            mono(T_MICRO),
            ACCENT_BLUE,
        );
    } else {
        painter.text(
            pos2(rect.max.x - 6.0, rect.center().y),
            Align2::RIGHT_CENTER,
            "↗",
            mono(T_INPUT),
            lerp_color(INK_FAINT, INK_STRONG, ht),
        );
    }
    resp
}

fn draw_artcraft_progress(ui: &mut egui::Ui, width: f32, fraction: f32, label: &str) {
    ui.label(
        egui::RichText::new(label)
            .size(T_LABEL)
            .family(FontFamily::Monospace)
            .color(INK_PRIMARY),
    );
    ui.add_space(6.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, BG_SUNKEN);
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, LINE_SOLID), StrokeKind::Inside);
    let fill_w = (rect.width() * fraction.clamp(0.0, 1.0)).max(2.0);
    painter.rect_filled(
        Rect::from_min_size(rect.min, vec2(fill_w, rect.height())),
        0.0,
        ACCENT_BLUE,
    );
}

fn flat_icon_btn(
    ui: &mut egui::Ui,
    rect: Rect,
    id: &str,
    alpha: f32,
    active: bool,
    paint: impl FnOnce(&egui::Painter, Pos2, Color32),
) -> egui::Response {
    let resp = ui
        .interact(rect, Id::new(id), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let ht = ease_hover(ui.ctx().animate_bool_with_time(
        Id::new(("flat_ico_h", id)),
        resp.hovered(),
        ICON_HOVER_SECS,
    ));
    let fg = if active {
        let bg = lerp_color(INVERT_BG, INVERT_BG_HOVER, ht);
        ui.painter().rect_filled(rect, 0.0, with_alpha(bg, alpha));
        with_alpha(INVERT_FG, alpha)
    } else {
        if ht > 0.01 {
            ui.painter()
                .rect_filled(rect, 0.0, with_alpha(INVERT_BG, alpha * ht));
        }
        lerp_color(
            with_alpha(INK_PRIMARY, alpha),
            with_alpha(INVERT_FG, alpha),
            ht,
        )
    };
    paint(ui.painter(), rect.center(), fg);
    resp
}
