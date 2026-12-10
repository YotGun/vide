use crate::icons;
use crate::state::{ActivePopover, AppState};
use crate::window_win::show_in_folder;
use egui::{
    Align, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Id,
    LayerId, Layout, Order, Pos2, Rect, Sense, Stroke, StrokeKind, pos2, vec2,
};
use media_core::{
    ExportMode, GifDither, PlaybackCommand, PlaybackState, QualityPreset, RequestedExportMode,
    ResolutionCap, SeekMode, StepDirection, TrackKind, VideoFitMode, time::format_micros_hms_ms,
    time::format_secs_compact,
};

// ArtCraft verified dark-mode design tokens (from getartcraft.com & specification)
const BG_CANVAS: Color32 = Color32::from_rgb(18, 19, 22); // #121316
const BG_RAISED: Color32 = Color32::from_rgb(16, 16, 20); // #101014
const BG_SUNKEN: Color32 = Color32::from_rgb(6, 6, 7); // #060607
const BG_HOVER: Color32 = Color32::from_rgb(31, 31, 36); // #1F1F24

const INK_STRONG: Color32 = Color32::from_rgb(255, 255, 255); // #FFFFFF
const INK_PRIMARY: Color32 = Color32::from_rgb(242, 241, 238); // #F2F1EE
const INK_MUTED: Color32 = Color32::from_rgb(160, 160, 158); // ~63% #F2F1EE
const INK_FAINT: Color32 = Color32::from_rgb(106, 106, 108); // ~40% #F2F1EE

const LINE: Color32 = Color32::from_rgba_premultiplied(242, 241, 238, 38); // #F2F1EE26
const LINE_SOLID: Color32 = Color32::from_rgb(44, 44, 48); // Solid equivalent for opaque panels
const LINE_STRONG: Color32 = Color32::from_rgb(84, 84, 90);

const ACCENT_BLUE: Color32 = Color32::from_rgb(45, 129, 255); // #2D81FF
const ACCENT_CYAN: Color32 = Color32::from_rgb(0, 170, 186); // #00AABA
const DANGER_RED: Color32 = Color32::from_rgb(232, 68, 68);

const INVERT_BG: Color32 = Color32::from_rgb(246, 246, 244); // High-contrast primary CTA
const INVERT_BG_HOVER: Color32 = Color32::from_rgb(255, 255, 255);
const INVERT_FG: Color32 = Color32::from_rgb(11, 11, 12); // #0B0B0C

pub struct UiOutput {
    pub pointer_over_controls: bool,
    pub pointer_in_left_edge: bool,
    pub pointer_in_right_edge: bool,
    pub video_clicked: bool,
    pub video_double_clicked: bool,
    pub start_window_drag: bool,
}

fn with_alpha(c: Color32, alpha_mul: f32) -> Color32 {
    let a = ((c.a() as f32) * alpha_mul.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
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
    visuals.extreme_bg_color = BG_SUNKEN; // TextEdit background: deep #060607 well!
    visuals.faint_bg_color = BG_CANVAS;
    visuals.window_corner_radius = CornerRadius::same(0);
    visuals.window_stroke = Stroke::new(1.0, LINE_SOLID);

    visuals.widgets.noninteractive.bg_fill = BG_RAISED;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, INK_PRIMARY);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE_SOLID);

    visuals.widgets.inactive.bg_fill = BG_SUNKEN;
    visuals.widgets.inactive.weak_bg_fill = BG_RAISED;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, INK_PRIMARY);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, LINE_SOLID);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(2);

    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_HOVER;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, INK_STRONG);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, LINE_STRONG);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(2);

    visuals.widgets.active.bg_fill = BG_HOVER;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, INK_STRONG);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_BLUE);
    visuals.widgets.active.corner_radius = CornerRadius::same(2);

    visuals.selection.bg_fill = ACCENT_BLUE;
    visuals.selection.stroke = Stroke::new(1.0, INK_STRONG);
    ctx.set_visuals(visuals);
}

pub fn draw_ui(ctx: &egui::Context, state: &mut AppState) -> UiOutput {
    let screen = ctx.screen_rect();
    let pointer_pos = ctx.input(|i| i.pointer.hover_pos());
    let has_media = state.snapshot.path.is_some();

    let edge_w = (screen.width() * 0.11).clamp(56.0, 124.0);
    let edge_top = screen.min.y + 52.0;
    let edge_bot = screen.max.y - if state.trim_mode { 156.0 } else { 112.0 };
    let (in_left_edge, in_right_edge) =
        if has_media && !state.save_sheet_open && edge_bot > edge_top + 40.0 {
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

    if !has_media {
        draw_empty_landing(ctx, state, screen);
        out.pointer_over_controls = true;
    }

    // Top bar (transparent top-right minimize/maximize/close + minimal title)
    let top_btns_rect = Rect::from_min_max(
        pos2(screen.max.x - 128.0, screen.min.y),
        pos2(screen.max.x, screen.min.y + 40.0),
    );
    let top_strip = Rect::from_min_max(screen.min, pos2(screen.max.x, screen.min.y + 44.0));
    let top_btns_hovered = pointer_pos.is_some_and(|p| top_btns_rect.contains(p));
    let top_hovered = pointer_pos.is_some_and(|p| top_strip.contains(p));
    if top_hovered && !state.ui_manually_hidden {
        out.pointer_over_controls = true;
    }
    let top_alpha = if !has_media {
        1.0
    } else if state.ui_manually_hidden {
        if top_btns_hovered { 0.95 } else { 0.0 }
    } else if top_hovered {
        1.0
    } else {
        state.hud_alpha
    };
    if top_alpha > 0.01 {
        draw_top_overlay(ctx, state, screen, top_alpha, &mut out);
    }

    // Side folder navigation arrows (only pop in on first open / video switch / edge approach)
    if has_media && !state.save_sheet_open {
        if draw_edge_arrows(ctx, state, screen) {
            out.pointer_over_controls = true;
        }
    }

    // Dynamic-width ArtCraft bottom control bar (normal or inline Trim mode)
    if has_media && state.hud_alpha > 0.01 {
        if draw_bottom_bar(ctx, state, screen, pointer_pos) {
            out.pointer_over_controls = true;
        }
    }

    // Crisp hairline-bordered popovers
    if has_media && state.active_popover != ActivePopover::None {
        if draw_active_popover(ctx, state, screen, pointer_pos) {
            out.pointer_over_controls = true;
        }
    }

    // High-contrast ArtCraft 3-mode Export Sheet (Native | Custom | GIF)
    if state.save_sheet_open {
        draw_export_sheet(ctx, state, screen);
        out.pointer_over_controls = true;
    }

    if state.toast.is_some() {
        draw_toast(ctx, state, screen);
    }

    // Background video interaction: Click = hide/show UI (NOT pause), Double-click = FS, Drag = move
    if has_media && !state.save_sheet_open {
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

/// Editorial ArtCraft empty landing canvas (`#121316`, numbered chapters, thin hairlines, inverted white CTA).
fn draw_empty_landing(ctx: &egui::Context, state: &mut AppState, screen: Rect) {
    egui::Area::new(Id::new("empty_landing"))
        .fixed_pos(screen.min)
        .order(Order::Background)
        .show(ctx, |ui| {
            let painter = ui.painter().clone();
            painter.rect_filled(screen, 0.0, BG_CANVAS);

            let content_w = (screen.width() - 96.0).clamp(360.0, 620.0);
            let recents_count = state.recent_files.len().min(5);
            let approx_h = if recents_count > 0 {
                196.0 + (recents_count as f32) * 32.0 + 36.0
            } else {
                165.0
            };
            let content_rect = Rect::from_center_size(
                screen.center(),
                vec2(content_w, approx_h.min(screen.height() - 80.0)),
            );

            let inner_resp = ui.allocate_new_ui(egui::UiBuilder::new().max_rect(content_rect), |ui| {
                ui.label(
                    egui::RichText::new("01 / MEDIA VIEWER")
                        .size(11.0)
                        .family(FontFamily::Monospace)
                        .color(INK_FAINT),
                );
                ui.add_space(10.0);
                ui.label(
                    egui::RichText::new("VIDE")
                        .size(40.0)
                        .strong()
                        .color(INK_STRONG),
                );
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(
                        "Fast native playback with frame-exact clipping. Drop any media file anywhere to start.",
                    )
                    .size(13.5)
                    .color(INK_MUTED),
                );

                if let Some(err) = &state.backend_error {
                    ui.add_space(12.0);
                    ui.label(egui::RichText::new(err).size(12.0).color(DANGER_RED));
                }

                ui.add_space(22.0);
                ui.horizontal(|ui| {
                    if artcraft_primary_btn(ui, "OPEN FILE ↗", true, vec2(138.0, 34.0)).clicked() {
                        state.open_file_dialog();
                    }
                    ui.add_space(10.0);
                    ui.label(
                        egui::RichText::new("MP4 · MKV · MOV · WEBM · GIF EXPORT")
                            .size(10.5)
                            .family(FontFamily::Monospace)
                            .color(INK_FAINT),
                    );
                });

                if !state.recent_files.is_empty() {
                    ui.add_space(28.0);
                    draw_hairline(ui, content_w);
                    ui.add_space(14.0);
                    ui.label(
                        egui::RichText::new("02 / RECENT")
                            .size(11.0)
                            .family(FontFamily::Monospace)
                            .color(INK_FAINT),
                    );
                    ui.add_space(8.0);

                    let mut open_recent = None;
                    for (idx, item) in state.recent_files.iter().take(5).enumerate() {
                        let row_resp = artcraft_numbered_row(
                            ui,
                            &format!("{:02}", idx + 1),
                            &item.display_name,
                            content_w,
                        );
                        if row_resp.clicked() {
                            open_recent = Some(item.path.clone());
                        }
                    }
                    if let Some(p) = open_recent {
                        state.open_single_file(p, false, true);
                    }
                }
            });

            // Draw left vertical hairline aligned to exact rendered top & bottom of content/recents!
            let used = inner_resp.response.rect;
            painter.line_segment(
                [
                    pos2(content_rect.min.x - 20.0, used.min.y),
                    pos2(content_rect.min.x - 20.0, used.max.y),
                ],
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

            // Invisible top drag strip (excluding top-right 124px window buttons)
            let drag_rect = Rect::from_min_max(
                screen.min,
                pos2((screen.max.x - 124.0).max(screen.min.x), screen.min.y + 36.0),
            );
            let drag_resp = ui.interact(drag_rect, Id::new("top_drag_strip"), Sense::click_and_drag());
            if drag_resp.drag_started() && !state.is_fullscreen {
                out.start_window_drag = true;
            }
            if drag_resp.double_clicked() {
                state.req_toggle_maximize = true;
            }

            // Transparent-background top-right window controls flush to sharp 90° window corner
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

            let r_min = ui.interact(min_rect, Id::new("win_min_btn"), Sense::click());
            if r_min.hovered() {
                painter.rect_filled(
                    min_rect,
                    0.0,
                    with_alpha(Color32::from_rgba_unmultiplied(242, 241, 238, 28), alpha),
                );
            }
            icons::paint_win_minimize(painter, min_rect.center(), icon_col);
            if r_min.clicked() {
                state.req_minimize = true;
            }

            let r_max = ui.interact(max_rect, Id::new("win_max_btn"), Sense::click());
            if r_max.hovered() {
                painter.rect_filled(
                    max_rect,
                    0.0,
                    with_alpha(Color32::from_rgba_unmultiplied(242, 241, 238, 28), alpha),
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

            let r_close = ui.interact(close_rect, Id::new("win_close_btn"), Sense::click());
            if r_close.hovered() {
                painter.rect_filled(close_rect, 0.0, with_alpha(DANGER_RED, alpha * 0.92));
            }
            icons::paint_win_close(painter, close_rect.center(), icon_col);
            if r_close.clicked() {
                state.req_close = true;
            }
        });
}

/// Sharp architectural ArtCraft edge arrows — invisible until opening/switching videos OR approaching sides!
fn draw_edge_arrows(ctx: &egui::Context, state: &mut AppState, screen: Rect) -> bool {
    let wrap = state.settings.wrap_folder_navigation;
    let prev_tip = state.folder.prev_tooltip(wrap);
    let next_tip = state.folder.next_tooltip(wrap);

    let a_left = if prev_tip.is_some() { state.left_arrow_alpha } else { 0.0 };
    let a_right = if next_tip.is_some() { state.right_arrow_alpha } else { 0.0 };
    if a_left < 0.02 && a_right < 0.02 {
        return false;
    }

    let mut hovered_any = false;
    let cy = screen.center().y - 10.0;

    egui::Area::new(Id::new("folder_edge_arrows"))
        .fixed_pos(screen.min)
        .order(Order::Foreground)
        .show(ctx, |ui| {
            let painter = ui.painter();

            if let Some(tip) = prev_tip
                && a_left > 0.02
            {
                let slide = (1.0 - a_left) * 8.0;
                let btn_rect = Rect::from_center_size(pos2(screen.min.x + 28.0 - slide, cy), vec2(36.0, 44.0));
                let resp = ui.interact(btn_rect, Id::new("edge_prev_btn"), Sense::click());
                if resp.hovered() {
                    hovered_any = true;
                }
                let fill = if resp.hovered() {
                    Color32::from_rgba_unmultiplied(246, 246, 244, 245)
                } else {
                    Color32::from_rgba_unmultiplied(16, 16, 20, 224)
                };
                painter.rect_filled(btn_rect, 0.0, with_alpha(fill, a_left));
                painter.rect_stroke(
                    btn_rect,
                    0.0,
                    Stroke::new(
                        1.0,
                        with_alpha(if resp.hovered() { INK_STRONG } else { LINE_STRONG }, a_left),
                    ),
                    StrokeKind::Inside,
                );
                icons::paint_chevron_left(
                    painter,
                    btn_rect.center() - vec2(1.0, 0.0),
                    14.0,
                    1.8,
                    with_alpha(if resp.hovered() { INVERT_FG } else { INK_STRONG }, a_left),
                );
                if resp.hovered() {
                    paint_artcraft_tooltip(
                        painter,
                        pos2(btn_rect.max.x + 8.0, btn_rect.center().y),
                        &tip.to_uppercase(),
                        Align2::LEFT_CENTER,
                    );
                }
                if resp.clicked() {
                    state.navigate_prev();
                }
            }

            if let Some(tip) = next_tip
                && a_right > 0.02
            {
                let slide = (1.0 - a_right) * 8.0;
                let btn_rect = Rect::from_center_size(pos2(screen.max.x - 28.0 + slide, cy), vec2(36.0, 44.0));
                let resp = ui.interact(btn_rect, Id::new("edge_next_btn"), Sense::click());
                if resp.hovered() {
                    hovered_any = true;
                }
                let fill = if resp.hovered() {
                    Color32::from_rgba_unmultiplied(246, 246, 244, 245)
                } else {
                    Color32::from_rgba_unmultiplied(16, 16, 20, 224)
                };
                painter.rect_filled(btn_rect, 0.0, with_alpha(fill, a_right));
                painter.rect_stroke(
                    btn_rect,
                    0.0,
                    Stroke::new(
                        1.0,
                        with_alpha(if resp.hovered() { INK_STRONG } else { LINE_STRONG }, a_right),
                    ),
                    StrokeKind::Inside,
                );
                icons::paint_chevron_right(
                    painter,
                    btn_rect.center() + vec2(1.0, 0.0),
                    14.0,
                    1.8,
                    with_alpha(if resp.hovered() { INVERT_FG } else { INK_STRONG }, a_right),
                );
                if resp.hovered() {
                    paint_artcraft_tooltip(
                        painter,
                        pos2(btn_rect.min.x - 8.0, btn_rect.center().y),
                        &tip.to_uppercase(),
                        Align2::RIGHT_CENTER,
                    );
                }
                if resp.clicked() {
                    state.navigate_next();
                }
            }
        });

    hovered_any
}

fn paint_artcraft_tooltip(painter: &egui::Painter, anchor: Pos2, text: &str, align: Align2) {
    let font = FontId::new(10.8, FontFamily::Monospace);
    let galley = painter.layout_no_wrap(text.to_string(), font, INK_PRIMARY);
    let pad = vec2(9.0, 5.0);
    let size = galley.size() + pad * 2.0;
    let rect = align.anchor_size(anchor, size);
    painter.rect_filled(rect, 0.0, BG_RAISED);
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, LINE_STRONG), StrokeKind::Inside);
    painter.galley(rect.min + pad, galley, INK_PRIMARY);
}

/// Dynamic-width ArtCraft bottom control bar: stretches cleanly as the window grows (up to 1440px!).
fn draw_bottom_bar(
    ctx: &egui::Context,
    state: &mut AppState,
    screen: Rect,
    pointer_pos: Option<Pos2>,
) -> bool {
    let alpha = state.hud_alpha;
    let margin_x = (screen.width() * 0.035).clamp(14.0, 48.0);
    let bar_w = (screen.width() - margin_x * 2.0).clamp(360.0, 1440.0);
    let bar_h = if state.trim_mode { 132.0 } else { 104.0 };
    let bottom_margin = 16.0;

    let bar_rect = Rect::from_min_size(
        pos2(screen.center().x - bar_w * 0.5, screen.max.y - bar_h - bottom_margin),
        vec2(bar_w, bar_h),
    );
    let is_hovered = pointer_pos.is_some_and(|p| bar_rect.expand(6.0).contains(p));

    egui::Area::new(Id::new("artcraft_bottom_bar"))
        .fixed_pos(bar_rect.min)
        .order(Order::Foreground)
        .show(ctx, |ui| {
            let painter = ui.painter();
            // Flat ArtCraft architectural panel: #101014 @ 93% + crisp 1px hairline border, zero blur/shadow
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

            if state.trim_mode {
                draw_trim_bar_contents(ui, state, bar_rect, alpha);
            } else {
                draw_normal_bar_contents(ui, state, bar_rect, alpha);
            }
        });

    is_hovered
}

fn draw_normal_bar_contents(ui: &mut egui::Ui, state: &mut AppState, bar_rect: Rect, alpha: f32) {
    let painter = ui.painter().clone();
    let icon_col = with_alpha(INK_PRIMARY, alpha);
    let muted_col = with_alpha(INK_MUTED, alpha);
    let pad_x = 18.0;
    let inner_w = bar_rect.width() - pad_x * 2.0;

    // Row 1: Unified ArtCraft Monospace filename + folder counter inside the timeline bar
    let meta_row = Rect::from_min_size(
        pos2(bar_rect.min.x + pad_x, bar_rect.min.y + 10.0),
        vec2(inner_w, 16.0),
    );
    let pos_str = state.folder.position_display();
    let right_reserved = if pos_str.is_some() { 64.0 } else { 0.0 };
    if !state.snapshot.title.is_empty() {
        let title_upper = state.snapshot.title.to_uppercase();
        let max_title_w = (inner_w - right_reserved).max(80.0);
        let title_clip = Rect::from_min_size(meta_row.min, vec2(max_title_w, meta_row.height()));
        painter.with_clip_rect(title_clip).text(
            pos2(meta_row.min.x, meta_row.center().y),
            Align2::LEFT_CENTER,
            title_upper,
            FontId::new(10.8, FontFamily::Monospace),
            with_alpha(INK_PRIMARY, alpha),
        );
    }
    if let Some(pos_text) = pos_str {
        painter.text(
            pos2(meta_row.max.x, meta_row.center().y),
            Align2::RIGHT_CENTER,
            pos_text,
            FontId::new(10.5, FontFamily::Monospace),
            with_alpha(INK_FAINT, alpha),
        );
    }

    // Row 2: full dynamic-width seekbar with generous breathing room
    let seek_strip = Rect::from_min_size(
        pos2(bar_rect.min.x + pad_x, meta_row.max.y + 6.0),
        vec2(inner_w, 26.0),
    );
    draw_artcraft_seekbar(ui, state, seek_strip, alpha);

    // Row 3: Transport & utilities
    let ctrl_row = Rect::from_min_max(
        pos2(bar_rect.min.x + pad_x - 2.0, seek_strip.max.y + 6.0),
        pos2(bar_rect.max.x - pad_x + 2.0, bar_rect.max.y - 8.0),
    );
    let cy = ctrl_row.center().y;

    // --- Center transport ---
    let cx = ctrl_row.center().x;
    let play_rect = Rect::from_center_size(pos2(cx, cy), vec2(34.0, 30.0));
    let back_rect = Rect::from_center_size(pos2(cx - 40.0, cy), vec2(30.0, 28.0));
    let fwd_rect = Rect::from_center_size(pos2(cx + 40.0, cy), vec2(30.0, 28.0));

    if flat_icon_btn(ui, back_rect, "osc_back", alpha, false, |p, c| {
        icons::paint_skip_back(p, c, 13.0, icon_col);
    })
    .on_hover_text("Back 10s")
    .clicked()
    {
        state.send_cmd(PlaybackCommand::SeekRelative {
            delta_secs: -10.0,
            mode: SeekMode::Keyframe,
        });
    }

    let is_playing = state.snapshot.state == PlaybackState::Playing;
    if flat_icon_btn(ui, play_rect, "osc_play", alpha, false, |p, c| {
        if is_playing {
            icons::paint_pause(p, c, 16.0, with_alpha(INK_STRONG, alpha));
        } else {
            icons::paint_play(p, c, 17.0, with_alpha(INK_STRONG, alpha));
        }
    })
    .on_hover_text(if is_playing { "Pause (Space)" } else { "Play (Space)" })
    .clicked()
    {
        state.toggle_play_pause();
    }

    if flat_icon_btn(ui, fwd_rect, "osc_fwd", alpha, false, |p, c| {
        icons::paint_skip_forward(p, c, 13.0, icon_col);
    })
    .on_hover_text("Forward 10s")
    .clicked()
    {
        state.send_cmd(PlaybackCommand::SeekRelative {
            delta_secs: 10.0,
            mode: SeekMode::Keyframe,
        });
    }

    // --- Left: Mute + rectangular ArtCraft volume slider (scales smoothly with width) ---
    let vol_btn_rect = Rect::from_center_size(pos2(ctrl_row.min.x + 15.0, cy), vec2(28.0, 28.0));
    if flat_icon_btn(ui, vol_btn_rect, "osc_mute", alpha, false, |p, c| {
        icons::paint_volume(p, c, 14.5, state.snapshot.muted, state.snapshot.volume, icon_col);
    })
    .on_hover_text("Mute (M)")
    .clicked()
    {
        let next = !state.snapshot.muted;
        state.send_cmd(PlaybackCommand::SetMute(next));
    }

    let vol_w = (bar_rect.width() * 0.10).clamp(58.0, 110.0);
    let vol_track = Rect::from_min_size(pos2(vol_btn_rect.max.x + 6.0, cy - 10.0), vec2(vol_w, 20.0));
    let vol_resp = ui.interact(vol_track, Id::new("osc_vol_slider"), Sense::click_and_drag());
    let cur_vol_frac = if state.snapshot.muted {
        0.0
    } else {
        (state.snapshot.volume / 100.0).clamp(0.0, 1.0) as f32
    };
    let vbar = Rect::from_min_size(pos2(vol_track.min.x, cy - 1.5), vec2(vol_track.width(), 3.0));
    painter.rect_filled(vbar, 0.0, with_alpha(LINE_STRONG, alpha * 0.7));
    painter.rect_filled(
        Rect::from_min_size(vbar.min, vec2(vbar.width() * cur_vol_frac, 3.0)),
        0.0,
        with_alpha(INK_STRONG, alpha),
    );
    let vx = vbar.min.x + vbar.width() * cur_vol_frac;
    painter.rect_filled(
        Rect::from_center_size(pos2(vx, cy), vec2(3.0, if vol_resp.hovered() || vol_resp.dragged() { 12.0 } else { 9.0 })),
        0.0,
        with_alpha(INK_STRONG, alpha),
    );
    if (vol_resp.clicked() || vol_resp.dragged())
        && let Some(pos) = vol_resp.interact_pointer_pos()
    {
        let frac = ((pos.x - vbar.min.x) / vbar.width()).clamp(0.0, 1.0);
        if state.snapshot.muted && frac > 0.01 {
            state.send_cmd(PlaybackCommand::SetMute(false));
        }
        state.send_cmd(PlaybackCommand::SetVolume((frac * 100.0) as f64));
    }

    // --- Right utility controls ---
    let mut rx = ctrl_row.max.x;

    let fs_rect = Rect::from_center_size(pos2(rx - 14.0, cy), vec2(28.0, 28.0));
    rx = fs_rect.min.x - 2.0;
    if flat_icon_btn(ui, fs_rect, "osc_fs", alpha, false, |p, c| {
        icons::paint_fullscreen(p, c, 13.5, state.is_fullscreen, icon_col);
    })
    .on_hover_text("Fullscreen (F)")
    .clicked()
    {
        state.req_toggle_fullscreen = true;
    }

    let set_rect = Rect::from_center_size(pos2(rx - 14.0, cy), vec2(28.0, 28.0));
    rx = set_rect.min.x - 2.0;
    let set_active = state.active_popover == ActivePopover::Settings;
    if flat_icon_btn(ui, set_rect, "osc_settings", alpha, set_active, |p, c| {
        icons::paint_sliders(p, c, 14.0, if set_active { INVERT_FG } else { icon_col });
    })
    .on_hover_text("Settings & Diagnostics")
    .clicked()
    {
        state.active_popover = if set_active {
            ActivePopover::None
        } else {
            ActivePopover::Settings
        };
    }

    let sub_rect = Rect::from_center_size(pos2(rx - 14.0, cy), vec2(28.0, 28.0));
    rx = sub_rect.min.x - 2.0;
    let sub_active = state.active_popover == ActivePopover::Tracks;
    if flat_icon_btn(ui, sub_rect, "osc_tracks", alpha, sub_active, |p, c| {
        icons::paint_subtitles(p, c, 14.5, if sub_active { INVERT_FG } else { icon_col });
    })
    .on_hover_text("Audio & Subtitles (V)")
    .clicked()
    {
        state.active_popover = if sub_active {
            ActivePopover::None
        } else {
            ActivePopover::Tracks
        };
    }

    // Scissors Trim trigger
    let trim_rect = Rect::from_center_size(pos2(rx - 14.0, cy), vec2(28.0, 28.0));
    rx = trim_rect.min.x - 6.0;
    let trim_tip = if state.indexing_in_progress {
        "Trim (T) — Indexing frames…"
    } else {
        "Trim & Export (T)"
    };
    if flat_icon_btn(ui, trim_rect, "osc_trim_icon", alpha, false, |p, c| {
        icons::paint_scissors(p, c, 14.0, icon_col);
    })
    .on_hover_text(trim_tip)
    .clicked()
    {
        state.toggle_trim_mode();
    }

    // Speed mono readout
    let speed_str = if (state.snapshot.rate - 1.0).abs() < 0.01 {
        "1.0X".to_string()
    } else {
        format!("{:.2}X", state.snapshot.rate)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    };
    let spd_rect = Rect::from_center_size(pos2(rx - 18.0, cy), vec2(36.0, 24.0));
    let spd_active = state.active_popover == ActivePopover::Speed;
    let spd_resp = ui.interact(spd_rect, Id::new("osc_speed"), Sense::click());
    if spd_active {
        painter.rect_filled(spd_rect, 0.0, with_alpha(INVERT_BG, alpha));
    } else if spd_resp.hovered() {
        painter.rect_filled(spd_rect, 0.0, with_alpha(BG_HOVER, alpha));
    }
    painter.text(
        spd_rect.center(),
        Align2::CENTER_CENTER,
        speed_str,
        FontId::new(10.8, FontFamily::Monospace),
        if spd_active {
            with_alpha(INVERT_FG, alpha)
        } else if (state.snapshot.rate - 1.0).abs() > 0.01 {
            with_alpha(ACCENT_BLUE, alpha)
        } else {
            muted_col
        },
    );
    if spd_resp.on_hover_text("Speed").clicked() {
        state.active_popover = if spd_active {
            ActivePopover::None
        } else {
            ActivePopover::Speed
        };
    }
}

fn draw_artcraft_seekbar(ui: &mut egui::Ui, state: &mut AppState, rect: Rect, alpha: f32) {
    let dur = state.snapshot.duration_secs.max(0.001);
    let pos = if state.scrubbing_seek {
        state.scrub_preview_secs
    } else {
        state.snapshot.position_secs
    };
    let frac = (pos / dur).clamp(0.0, 1.0) as f32;

    let time_w = 54.0;
    let cy = rect.center().y;
    let time_font = FontId::new(11.0, FontFamily::Monospace);
    let time_col = with_alpha(INK_MUTED, alpha);

    ui.painter().text(
        pos2(rect.min.x, cy),
        Align2::LEFT_CENTER,
        format_secs_compact(pos),
        time_font.clone(),
        with_alpha(INK_PRIMARY, alpha),
    );

    let right_rect = Rect::from_min_max(pos2(rect.max.x - time_w, rect.min.y), rect.max);
    let right_text = if state.show_remaining_time {
        format!("-{}", format_secs_compact((dur - pos).max(0.0)))
    } else {
        format_secs_compact(dur)
    };
    let r_time = ui.interact(right_rect, Id::new("osc_time_toggle"), Sense::click());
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

    let track_outer = Rect::from_min_max(
        pos2(rect.min.x + time_w + 8.0, rect.min.y),
        pos2(rect.max.x - time_w - 8.0, rect.max.y),
    );
    let resp = ui.interact(track_outer, Id::new("osc_seekbar"), Sense::click_and_drag());
    let hovered = resp.hovered() || resp.dragged();
    let bar_h = if hovered { 4.5 } else { 2.5 };
    let bar_rect = Rect::from_min_size(
        pos2(track_outer.min.x, cy - bar_h * 0.5),
        vec2(track_outer.width(), bar_h),
    );

    let painter = ui.painter();
    painter.rect_filled(bar_rect, 0.0, with_alpha(Color32::from_rgb(56, 56, 62), alpha));
    painter.rect_filled(
        Rect::from_min_size(bar_rect.min, vec2(bar_rect.width() * frac, bar_h)),
        0.0,
        with_alpha(ACCENT_BLUE, alpha),
    );

    for ch in &state.snapshot.chapters {
        let cf = (ch.start_secs / dur).clamp(0.0, 1.0) as f32;
        if cf > 0.01 && cf < 0.99 {
            let x = bar_rect.min.x + bar_rect.width() * cf;
            painter.line_segment(
                [pos2(x, bar_rect.min.y - 2.0), pos2(x, bar_rect.max.y + 2.0)],
                Stroke::new(1.0, with_alpha(BG_SUNKEN, alpha)),
            );
        }
    }

    // Crisp ArtCraft vertical scrubber needle
    let knob_x = bar_rect.min.x + bar_rect.width() * frac;
    let needle_h = if hovered || state.scrubbing_seek { 14.0 } else { 10.0 };
    painter.rect_filled(
        Rect::from_center_size(pos2(knob_x, cy), vec2(3.0, needle_h)),
        0.0,
        with_alpha(INK_STRONG, alpha),
    );

    if resp.hovered()
        && let Some(hp) = resp.hover_pos()
    {
        let hf = ((hp.x - bar_rect.min.x) / bar_rect.width()).clamp(0.0, 1.0) as f64;
        paint_artcraft_tooltip(
            painter,
            pos2(hp.x.clamp(bar_rect.min.x + 28.0, bar_rect.max.x - 28.0), bar_rect.min.y - 12.0),
            &format_secs_compact(hf * dur),
            Align2::CENTER_BOTTOM,
        );
    }

    // Adaptive dual-speed scrubbing (10ms keyframe preview on fast drag + auto exact refine!)
    if resp.drag_started() {
        state.begin_scrub();
        state.scrubbing_seek = true;
    }
    if resp.dragged()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let f = ((p.x - bar_rect.min.x) / bar_rect.width()).clamp(0.0, 1.0) as f64;
        let target = f * dur;
        if (target - state.scrub_preview_secs).abs() > 0.004 || !state.scrubbing_seek {
            state.scrubbing_seek = true;
            state.scrub_to_adaptive(target);
        }
    } else if resp.drag_stopped() {
        let target = state.scrub_preview_secs;
        state.end_scrub(Some(target));
    } else if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let f = ((p.x - bar_rect.min.x) / bar_rect.width()).clamp(0.0, 1.0) as f64;
        state.seek_to(f * dur, SeekMode::Accurate);
    }
}

/// ArtCraft FilmCraft-inspired inline Trim bar with precision ruler ticks & inverted white Export CTA.
fn draw_trim_bar_contents(ui: &mut egui::Ui, state: &mut AppState, bar_rect: Rect, alpha: f32) {
    let painter = ui.painter().clone();
    let pad_x = 18.0;
    let inner_x0 = bar_rect.min.x + pad_x;
    let inner_x1 = bar_rect.max.x - pad_x;
    let inner_w = inner_x1 - inner_x0;

    // Row 1: Technical mono metadata strip (aligned to inner_x0..inner_x1)
    let row1 = Rect::from_min_size(pos2(inner_x0, bar_rect.min.y + 10.0), vec2(inner_w, 20.0));
    let (in_str, out_str, len_str, reliable) = if let Some(idx) = &state.current_index {
        let in_us = idx.timestamp(state.trim_in_idx).map(|t| t.to_micros()).unwrap_or(0);
        let out_us = idx.timestamp(state.trim_out_idx).map(|t| t.to_micros()).unwrap_or(0);
        let excl_us = idx
            .exclusive_end(state.trim_out_idx)
            .map(|t| t.to_micros())
            .unwrap_or(out_us);
        let dur_s = (excl_us - in_us).max(0) as f64 / 1_000_000.0;
        (
            format_micros_hms_ms(in_us),
            format_micros_hms_ms(out_us),
            format!("{dur_s:.2}S"),
            idx.reliable,
        )
    } else {
        ("—".into(), "—".into(), "—".into(), true)
    };

    painter.text(
        pos2(row1.min.x, row1.center().y),
        Align2::LEFT_CENTER,
        format!("IN {in_str}   /   OUT {out_str}   /   DUR {len_str}"),
        FontId::new(11.0, FontFamily::Monospace),
        with_alpha(INK_PRIMARY, alpha),
    );

    let (status_text, status_col) = if state.indexing_in_progress || state.current_index.is_none() {
        ("INDEXING FRAMES…".to_string(), INK_MUTED)
    } else if !reliable {
        ("APPROXIMATE".to_string(), ACCENT_BLUE)
    } else if let Some(plan) = &state.cached_plan {
        let col = match plan.mode {
            ExportMode::Copy => ACCENT_CYAN,
            ExportMode::Smart => ACCENT_BLUE,
            ExportMode::Full => INK_MUTED,
            ExportMode::Gif => ACCENT_CYAN,
        };
        (plan.ui_label.to_uppercase(), col)
    } else {
        ("READY".into(), INK_MUTED)
    };
    painter.text(
        pos2(row1.max.x, row1.center().y),
        Align2::RIGHT_CENTER,
        status_text,
        FontId::new(10.5, FontFamily::Monospace),
        with_alpha(status_col, alpha),
    );

    // Row 2: Precision Sunken Trim Timeline (exact inner_x0..inner_x1 edges!)
    let row2 = Rect::from_min_size(pos2(inner_x0, row1.max.y + 8.0), vec2(inner_w, 36.0));
    draw_artcraft_trim_timeline(ui, state, row2, alpha);

    // Row 3: Action strip (exact same inner_x0..inner_x1 so EXPORT right edge aligns pixel-perfect!)
    let row3 = Rect::from_min_max(
        pos2(inner_x0, row2.max.y + 10.0),
        pos2(inner_x1, bar_rect.max.y - 10.0),
    );
    let icon_col = with_alpha(INK_PRIMARY, alpha);
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(row3), |ui| {
        ui.horizontal_centered(|ui| {
            let is_playing = state.snapshot.state == PlaybackState::Playing;
            let p_rect = ui.allocate_exact_size(vec2(28.0, 26.0), Sense::click()).0;
            if flat_icon_btn(ui, p_rect, "trim_play", alpha, false, |p, c| {
                if is_playing {
                    icons::paint_pause(p, c, 12.5, icon_col);
                } else {
                    icons::paint_play(p, c, 13.5, icon_col);
                }
            })
            .on_hover_text("Play / Pause (Space)")
            .clicked()
            {
                state.toggle_play_pause();
            }

            let sb_rect = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click()).0;
            if flat_icon_btn(ui, sb_rect, "trim_step_b", alpha, false, |p, c| {
                icons::paint_step_back(p, c, 11.5, icon_col);
            })
            .on_hover_text("Previous frame (,)")
            .clicked()
            {
                state.step_frame(StepDirection::Backward);
            }

            let sf_rect = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click()).0;
            if flat_icon_btn(ui, sf_rect, "trim_step_f", alpha, false, |p, c| {
                icons::paint_step_forward(p, c, 11.5, icon_col);
            })
            .on_hover_text("Next frame (.)")
            .clicked()
            {
                state.step_frame(StepDirection::Forward);
            }

            ui.add_space(6.0);
            if artcraft_secondary_btn(ui, "SET IN", state.current_index.is_some(), vec2(64.0, 25.0))
                .on_hover_text("Set trim start to current frame (I)")
                .clicked()
            {
                state.set_trim_in_to_current();
            }
            if artcraft_secondary_btn(ui, "SET OUT", state.current_index.is_some(), vec2(70.0, 25.0))
                .on_hover_text("Set trim end to current frame (O)")
                .clicked()
            {
                state.set_trim_out_to_current();
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let can_export = state.current_index.is_some() && !state.export_running;
                if artcraft_primary_btn(ui, "EXPORT ↗", can_export, vec2(96.0, 26.0)).clicked() {
                    state.open_save_sheet();
                }
                ui.add_space(6.0);
                if artcraft_secondary_btn(ui, "DONE", true, vec2(60.0, 26.0)).clicked() {
                    state.toggle_trim_mode();
                }
            });
        });
    });
}

fn draw_artcraft_trim_timeline(ui: &mut egui::Ui, state: &mut AppState, rect: Rect, alpha: f32) {
    let handle_w = 11.0;
    // Track occupies exact rect.min.x..rect.max.x so it aligns flush with Row 1 and Row 3 buttons!
    let track_rect = Rect::from_min_max(
        pos2(rect.min.x, rect.center().y - 14.0),
        pos2(rect.max.x, rect.center().y + 14.0),
    );
    let painter = ui.painter();

    // Sunken #060607 technical well + 1px border
    painter.rect_filled(track_rect, 0.0, with_alpha(BG_SUNKEN, alpha));
    painter.rect_stroke(
        track_rect,
        0.0,
        Stroke::new(1.0, with_alpha(LINE_SOLID, alpha)),
        StrokeKind::Inside,
    );

    // Subtle ArtCraft ruler ticks across the timeline
    let tick_count = ((track_rect.width() / 24.0) as usize).clamp(12, 60);
    for i in 1..tick_count {
        let t = i as f32 / tick_count as f32;
        let x = track_rect.min.x + track_rect.width() * t;
        let major = i % 5 == 0;
        let th = if major { 7.0 } else { 4.0 };
        painter.line_segment(
            [pos2(x, track_rect.max.y - th), pos2(x, track_rect.max.y - 1.0)],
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
    let play_f = (state.snapshot.position_secs / dur).clamp(0.0, 1.0) as f32;

    let in_x = track_rect.min.x + track_rect.width() * in_f;
    let out_x = track_rect.min.x + track_rect.width() * out_f;
    let play_x = track_rect.min.x + track_rect.width() * play_f;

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
        [pos2(in_x, track_rect.min.y + 1.0), pos2(out_x, track_rect.min.y + 1.0)],
        Stroke::new(2.0, with_alpha(ACCENT_BLUE, alpha)),
    );
    painter.line_segment(
        [pos2(in_x, track_rect.max.y - 1.0), pos2(out_x, track_rect.max.y - 1.0)],
        Stroke::new(2.0, with_alpha(ACCENT_BLUE, alpha)),
    );

    // Click/drag inside track body to scrub playhead adaptively
    let track_resp = ui.interact(track_rect, Id::new("trim_track_scrub"), Sense::click_and_drag());
    if track_resp.drag_started() {
        state.begin_scrub();
        state.dragging_trim_handle = true;
    }
    if (track_resp.clicked() || track_resp.dragged())
        && let Some(p) = track_resp.interact_pointer_pos()
    {
        let f = ((p.x - track_rect.min.x) / track_rect.width()).clamp(0.0, 1.0);
        if total_frames > 0 {
            let idx = (f * max_idx).round() as usize;
            let mode = if track_resp.dragged() {
                SeekMode::Keyframe
            } else {
                SeekMode::Accurate
            };
            state.seek_to_frame(idx, mode);
        } else {
            state.scrub_to_adaptive(f as f64 * dur);
        }
    }
    if track_resp.drag_stopped() {
        let target = state.scrub_preview_secs;
        state.end_scrub(Some(target));
    }

    // Playhead vertical line
    painter.line_segment(
        [pos2(play_x, track_rect.min.y - 3.0), pos2(play_x, track_rect.max.y + 3.0)],
        Stroke::new(1.8, with_alpha(INK_STRONG, alpha)),
    );

    // Sharp inverted white IN handle (clamped cleanly inside track bounds!)
    let in_cx = in_x.clamp(track_rect.min.x + handle_w * 0.5, track_rect.max.x - handle_w * 0.5);
    let in_handle = Rect::from_center_size(
        pos2(in_cx, track_rect.center().y),
        vec2(handle_w, track_rect.height()),
    );
    let in_resp = ui.interact(in_handle.expand2(vec2(5.0, 4.0)), Id::new("trim_in_handle"), Sense::drag());
    let in_col = if in_resp.hovered() || in_resp.dragged() {
        INK_STRONG
    } else {
        INVERT_BG
    };
    painter.rect_filled(in_handle, 0.0, with_alpha(in_col, alpha));
    painter.line_segment(
        [pos2(in_handle.center().x, in_handle.min.y + 8.0), pos2(in_handle.center().x, in_handle.max.y - 8.0)],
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

    // Sharp inverted white OUT handle (clamped cleanly inside track bounds!)
    let out_cx = out_x.clamp(track_rect.min.x + handle_w * 0.5, track_rect.max.x - handle_w * 0.5);
    let out_handle = Rect::from_center_size(
        pos2(out_cx, track_rect.center().y),
        vec2(handle_w, track_rect.height()),
    );
    let out_resp = ui.interact(out_handle.expand2(vec2(5.0, 4.0)), Id::new("trim_out_handle"), Sense::drag());
    let out_col = if out_resp.hovered() || out_resp.dragged() {
        INK_STRONG
    } else {
        INVERT_BG
    };
    painter.rect_filled(out_handle, 0.0, with_alpha(out_col, alpha));
    painter.line_segment(
        [pos2(out_handle.center().x, out_handle.min.y + 8.0), pos2(out_handle.center().x, out_handle.max.y - 8.0)],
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
}

fn draw_active_popover(
    ctx: &egui::Context,
    state: &mut AppState,
    screen: Rect,
    pointer_pos: Option<Pos2>,
) -> bool {
    let pop_w = match state.active_popover {
        ActivePopover::Speed => 204.0,
        ActivePopover::Tracks => 290.0,
        ActivePopover::Settings => 320.0,
        ActivePopover::None => return false,
    };
    let margin_x = (screen.width() * 0.035).clamp(14.0, 48.0);
    let bar_w = (screen.width() - margin_x * 2.0).clamp(360.0, 1440.0);
    let bar_right = screen.center().x + bar_w * 0.5;
    let anchor_x = (bar_right - pop_w).max(16.0);
    let bottom_y = screen.max.y - if state.trim_mode { 156.0 } else { 128.0 };

    let mut hovered = false;
    egui::Area::new(Id::new("osc_popover"))
        .pivot(Align2::LEFT_BOTTOM)
        .fixed_pos(pos2(anchor_x, bottom_y))
        .order(Order::Tooltip)
        .show(ctx, |ui| {
            let frame = egui::Frame::NONE
                .fill(BG_RAISED)
                .stroke(Stroke::new(1.0, LINE_STRONG))
                .corner_radius(CornerRadius::same(0))
                .inner_margin(egui::Margin::same(14));

            let resp = frame.show(ui, |ui| {
                ui.set_width(pop_w);
                match state.active_popover {
                    ActivePopover::Speed => {
                        ui.label(
                            egui::RichText::new("PLAYBACK SPEED")
                                .size(10.5)
                                .family(FontFamily::Monospace)
                                .color(INK_FAINT),
                        );
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                            for &r in &[0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0] {
                                let sel = (state.snapshot.rate - r).abs() < 0.02;
                                if artcraft_tag_btn(ui, &format!("{r}X"), sel).clicked() {
                                    state.send_cmd(PlaybackCommand::SetRate(r));
                                    state.active_popover = ActivePopover::None;
                                }
                            }
                        });
                    }
                    ActivePopover::Tracks => {
                        ui.label(
                            egui::RichText::new("01 / AUDIO")
                                .size(10.5)
                                .family(FontFamily::Monospace)
                                .color(INK_FAINT),
                        );
                        ui.add_space(4.0);
                        let audio_tracks: Vec<_> = state
                            .snapshot
                            .tracks
                            .iter()
                            .filter(|t| t.kind == TrackKind::Audio)
                            .cloned()
                            .collect();
                        if audio_tracks.is_empty() {
                            ui.label(egui::RichText::new("No audio tracks").size(12.0).color(INK_FAINT));
                        } else {
                            for t in audio_tracks {
                                if artcraft_select_row(ui, &t.display_label(), t.selected).clicked() {
                                    state.send_cmd(PlaybackCommand::SelectAudioTrack(Some(t.id)));
                                }
                            }
                        }

                        ui.add_space(8.0);
                        draw_hairline(ui, pop_w);
                        ui.add_space(8.0);
                        ui.label(
                            egui::RichText::new("02 / SUBTITLES")
                                .size(10.5)
                                .family(FontFamily::Monospace)
                                .color(INK_FAINT),
                        );
                        ui.add_space(4.0);
                        let sub_tracks: Vec<_> = state
                            .snapshot
                            .tracks
                            .iter()
                            .filter(|t| t.kind == TrackKind::Subtitle)
                            .cloned()
                            .collect();
                        let any_sub = sub_tracks.iter().any(|t| t.selected);
                        if artcraft_select_row(ui, "Off", !any_sub).clicked() {
                            state.send_cmd(PlaybackCommand::SelectSubtitleTrack(None));
                        }
                        for t in sub_tracks {
                            if artcraft_select_row(ui, &t.display_label(), t.selected).clicked() {
                                state.send_cmd(PlaybackCommand::SelectSubtitleTrack(Some(t.id)));
                            }
                        }
                        ui.add_space(6.0);
                        if artcraft_secondary_btn(ui, "LOAD SUBTITLE FILE…", true, vec2(pop_w, 26.0))
                            .clicked()
                        {
                            state.open_subtitle_dialog();
                        }

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "DELAY  {:+.1}S",
                                    state.snapshot.subtitle_delay
                                ))
                                .size(11.0)
                                .family(FontFamily::Monospace)
                                .color(INK_MUTED),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if artcraft_tag_btn(ui, "0", false).clicked() {
                                    state.send_cmd(PlaybackCommand::SetSubtitleDelay(0.0));
                                }
                                if artcraft_tag_btn(ui, "+0.1", false).clicked() {
                                    let v = state.snapshot.subtitle_delay + 0.1;
                                    state.send_cmd(PlaybackCommand::SetSubtitleDelay(v));
                                }
                                if artcraft_tag_btn(ui, "-0.1", false).clicked() {
                                    let v = state.snapshot.subtitle_delay - 0.1;
                                    state.send_cmd(PlaybackCommand::SetSubtitleDelay(v));
                                }
                            });
                        });

                        ui.add_space(10.0);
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
                                .size(10.5)
                                .family(FontFamily::Monospace)
                                .color(INK_FAINT),
                        );
                        ui.add_space(6.0);
                        let mut changed = false;
                        changed |= artcraft_toggle_row(
                            ui,
                            "Wrap folder navigation",
                            &mut state.settings.wrap_folder_navigation,
                        );
                        changed |= artcraft_toggle_row(
                            ui,
                            "Auto-play next in folder",
                            &mut state.settings.auto_advance_folder,
                        );
                        changed |= artcraft_toggle_row(
                            ui,
                            "Resume on arrow navigation",
                            &mut state.settings.resume_on_arrow_nav,
                        );
                        let mut hw = state.snapshot.hwdec_enabled;
                        if artcraft_toggle_row(ui, "Hardware video decoding", &mut hw) {
                            state.send_cmd(PlaybackCommand::SetHardwareDecode(hw));
                            state.settings.hardware_decode = hw;
                            changed = true;
                        }
                        if changed {
                            state.save_settings();
                        }

                        ui.add_space(10.0);
                        draw_hairline(ui, pop_w);
                        ui.add_space(8.0);
                        ui.label(
                            egui::RichText::new("02 / DIAGNOSTICS")
                                .size(10.5)
                                .family(FontFamily::Monospace)
                                .color(INK_FAINT),
                        );
                        ui.add_space(4.0);
                        let codec_info = if state.snapshot.video_width > 0 {
                            format!(
                                "{}×{}  ·  {}  ({})",
                                state.snapshot.video_width,
                                state.snapshot.video_height,
                                state.snapshot.video_codec.to_uppercase(),
                                if state.snapshot.active_hwdec.is_empty() {
                                    "SW"
                                } else {
                                    &state.snapshot.active_hwdec
                                }
                            )
                        } else {
                            "NO VIDEO".into()
                        };
                        ui.label(
                            egui::RichText::new(codec_info)
                                .size(11.5)
                                .family(FontFamily::Monospace)
                                .color(INK_PRIMARY),
                        );
                        let enc_info = if state.available_hw_encoders.is_empty() {
                            "ENCODERS: SOFTWARE (X264/X265)".to_string()
                        } else {
                            format!("HW ENCODERS: {}", state.available_hw_encoders.join(", ").to_uppercase())
                        };
                        ui.label(
                            egui::RichText::new(enc_info)
                                .size(10.5)
                                .family(FontFamily::Monospace)
                                .color(INK_MUTED),
                        );

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if artcraft_secondary_btn(ui, "OPEN FILE…", true, vec2(106.0, 26.0))
                                .clicked()
                            {
                                state.active_popover = ActivePopover::None;
                                state.open_file_dialog();
                            }
                            if artcraft_secondary_btn(ui, "COPY DIAGNOSTICS", true, vec2(138.0, 26.0))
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
/// Zero readability issues: solid #101014 panel, #060607 sunken inputs, #FFFFFF/#0B0B0C inverted active tabs & CTA.
fn draw_export_sheet(ctx: &egui::Context, state: &mut AppState, screen: Rect) {
    let enter_pressed = !state.export_running && ctx.input(|i| i.key_pressed(egui::Key::Enter));

    egui::Area::new(Id::new("export_sheet_backdrop"))
        .fixed_pos(screen.min)
        .order(Order::Middle)
        .show(ctx, |ui| {
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(6, 6, 7, 175));
        });

    egui::Area::new(Id::new("export_sheet_modal"))
        .anchor(Align2::CENTER_CENTER, vec2(0.0, -6.0))
        .order(Order::Foreground)
        .show(ctx, |ui| {
            let sheet_w = 468.0f32.min(screen.width() - 32.0);
            let frame = egui::Frame::NONE
                .fill(BG_RAISED)
                .stroke(Stroke::new(1.0, LINE_STRONG))
                .corner_radius(CornerRadius::same(0))
                .inner_margin(egui::Margin::same(20));

            frame.show(ui, |ui| {
                ui.set_width(sheet_w);

                // Editorial Header (unified uppercase monospace hierarchy)
                ui.vertical(|ui| {
                    ui.label(
                        egui::RichText::new("01 / EXPORT")
                            .size(10.5)
                            .family(FontFamily::Monospace)
                            .color(INK_FAINT),
                    );
                    ui.add_space(2.0);
                    ui.label(
                        egui::RichText::new("EXPORT CLIP")
                            .size(16.0)
                            .family(FontFamily::Monospace)
                            .strong()
                            .color(INK_STRONG),
                    );
                });

                ui.add_space(12.0);

                // Standardized live metrics strip: DURATION | FRAMES | EST. SIZE
                if let Some(plan) = &state.cached_plan {
                    let (stat_rect, _) =
                        ui.allocate_exact_size(vec2(sheet_w, 36.0), Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(stat_rect, 0.0, BG_SUNKEN);
                    p.rect_stroke(stat_rect, 0.0, Stroke::new(1.0, LINE_SOLID), StrokeKind::Inside);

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
                                [pos2(x0, stat_rect.min.y + 1.0), pos2(x0, stat_rect.max.y - 1.0)],
                                Stroke::new(1.0, LINE_SOLID),
                            );
                        }
                        let cell_cx = x0 + cw * 0.5;
                        p.text(
                            pos2(cell_cx, stat_rect.min.y + 10.5),
                            Align2::CENTER_CENTER,
                            *k,
                            FontId::new(9.5, FontFamily::Monospace),
                            INK_FAINT,
                        );
                        p.text(
                            pos2(cell_cx, stat_rect.max.y - 11.0),
                            Align2::CENTER_CENTER,
                            v,
                            FontId::new(11.2, FontFamily::Monospace),
                            INK_PRIMARY,
                        );
                    }
                }

                ui.add_space(12.0);

                // Primary 3-mode strip: NATIVE | CUSTOM | GIF (high-contrast inverted active tab!)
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

                // Standardized fixed-height mode body (178 px) so all 3 tabs have IDENTICAL layout & button position!
                let (body_rect, _) =
                    ui.allocate_exact_size(vec2(sheet_w, 178.0), Sense::hover());
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(body_rect), |ui| {
                    match state.export_requested_mode {
                        RequestedExportMode::Native => {
                            if let Some(plan) = &state.cached_plan {
                                let method = match plan.mode {
                                    ExportMode::Copy => "LOSSLESS COPY".to_string(),
                                    ExportMode::Smart => {
                                        let s = plan.reencoded_duration_us as f64 / 1_000_000.0;
                                        format!("SMART RENDER ({s:.1}S ENDS)")
                                    }
                                    _ => format!(
                                        "NEAR-NATIVE ({})",
                                        plan.video_encoder
                                            .as_deref()
                                            .unwrap_or("X264")
                                            .to_uppercase()
                                    ),
                                };
                                let video_spec = match plan
                                    .probe
                                    .as_ref()
                                    .and_then(|p| p.video.as_ref())
                                {
                                    Some(v) => format!(
                                        "{}×{} · {}",
                                        v.width,
                                        v.height,
                                        v.codec_name.to_uppercase()
                                    ),
                                    None => "SOURCE".to_string(),
                                };
                                let audio_spec = match plan
                                    .probe
                                    .as_ref()
                                    .and_then(|p| p.audio_streams.first())
                                {
                                    Some(a) => match plan.mode {
                                        ExportMode::Copy => {
                                            format!("{} · COPY", a.codec_name.to_uppercase())
                                        }
                                        _ => "AAC · 192K".to_string(),
                                    },
                                    None => "NONE".to_string(),
                                };
                                let rows = [
                                    ("METHOD", method),
                                    ("FORMAT", plan.container.to_uppercase()),
                                    ("VIDEO", video_spec),
                                    ("AUDIO", audio_spec),
                                    ("PRECISION", "EXACT FRAME CUT".to_string()),
                                ];
                                draw_artcraft_spec_table(ui, sheet_w, &rows);
                            }
                        }
                        RequestedExportMode::Custom => {
                            plan_dirty |= artcraft_form_row(ui, "QUALITY", sheet_w, |ui| {
                                artcraft_segmented_strip(
                                    ui,
                                    "custom_qual_seg",
                                    &[
                                        (QualityPreset::NearNative, "NEAR NATIVE"),
                                        (QualityPreset::High, "HIGH"),
                                        (QualityPreset::Medium, "MEDIUM"),
                                        (QualityPreset::Low, "LOW"),
                                    ],
                                    &mut state.export_quality,
                                    !state.export_running,
                                    false,
                                )
                            });
                            ui.add_space(8.0);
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
                            ui.add_space(8.0);
                            plan_dirty |= artcraft_form_row(ui, "FORMAT", sheet_w, |ui| {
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
                            ui.add_space(10.0);
                            if artcraft_mono_toggle_row(
                                ui,
                                "KEEP ORIGINAL AUDIO",
                                sheet_w,
                                &mut state.export_copy_audio,
                            ) {
                                plan_dirty = true;
                            }
                        }
                        RequestedExportMode::Gif => {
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
                            ui.add_space(8.0);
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
                            ui.add_space(8.0);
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
                            ui.add_space(8.0);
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
                            ui.add_space(10.0);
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
                ui.add_space(12.0);

                ui.label(
                    egui::RichText::new("02 / DESTINATION")
                        .size(10.5)
                        .family(FontFamily::Monospace)
                        .color(INK_FAINT),
                );
                ui.add_space(6.0);
                let (dest_row_rect, _) =
                    ui.allocate_exact_size(vec2(sheet_w, 32.0), Sense::hover());
                let browse_w = 84.0;
                let gap = 8.0;
                let input_rect = Rect::from_min_size(
                    dest_row_rect.min,
                    vec2((sheet_w - browse_w - gap).max(120.0), 32.0),
                );
                let browse_rect = Rect::from_min_size(
                    pos2(input_rect.max.x + gap, dest_row_rect.min.y),
                    vec2(browse_w, 32.0),
                );

                // Custom sunken input box with vertically dead-centered singleline TextEdit
                ui.painter().rect_filled(input_rect, 0.0, BG_SUNKEN);
                let mut buf = state.export_output_path.to_string_lossy().into_owned();
                let edit_inner = input_rect.shrink2(vec2(10.0, 0.0));
                let edit_resp = ui.allocate_new_ui(
                    egui::UiBuilder::new()
                        .max_rect(edit_inner)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        let edit = egui::TextEdit::singleline(&mut buf)
                            .frame(false)
                            .text_color(INK_STRONG)
                            .font(FontId::new(12.0, FontFamily::Monospace))
                            .desired_width(edit_inner.width())
                            .vertical_align(Align::Center)
                            .interactive(!state.export_running);
                        ui.add(edit)
                    },
                ).inner;
                if edit_resp.changed() {
                    state.export_output_path = buf.into();
                }
                ui.painter().rect_stroke(
                    input_rect,
                    0.0,
                    Stroke::new(
                        1.0,
                        if edit_resp.has_focus() { ACCENT_BLUE } else { LINE_SOLID },
                    ),
                    StrokeKind::Inside,
                );

                let browse_resp = ui.interact(
                    browse_rect,
                    Id::new("export_browse_btn"),
                    if !state.export_running { Sense::click() } else { Sense::hover() },
                );
                let b_bg = if !state.export_running && browse_resp.hovered() {
                    BG_HOVER
                } else {
                    BG_SUNKEN
                };
                let b_border = if !state.export_running && browse_resp.hovered() {
                    LINE_STRONG
                } else {
                    LINE_SOLID
                };
                ui.painter().rect_filled(browse_rect, 0.0, b_bg);
                ui.painter().rect_stroke(
                    browse_rect,
                    0.0,
                    Stroke::new(1.0, b_border),
                    StrokeKind::Inside,
                );
                ui.painter().text(
                    browse_rect.center(),
                    Align2::CENTER_CENTER,
                    "BROWSE",
                    FontId::new(10.8, FontFamily::Monospace),
                    if state.export_running {
                        INK_FAINT
                    } else if browse_resp.hovered() {
                        INK_STRONG
                    } else {
                        INK_PRIMARY
                    },
                );
                if !state.export_running && browse_resp.clicked() {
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

                ui.add_space(16.0);
                let (footer_rect, _) =
                    ui.allocate_exact_size(vec2(sheet_w, 32.0), Sense::hover());
                ui.allocate_new_ui(
                    egui::UiBuilder::new()
                        .max_rect(footer_rect)
                        .layout(Layout::right_to_left(Align::Center)),
                    |ui| {
                        if state.export_running {
                            if artcraft_secondary_btn(ui, "CANCEL EXPORT", true, vec2(124.0, 32.0))
                                .clicked()
                            {
                                state.cancel_export();
                            }
                        } else {
                            let start =
                                artcraft_primary_btn(ui, "EXPORT CLIP ↗", true, vec2(128.0, 32.0))
                                    .clicked()
                                    || enter_pressed;
                            if start {
                                state.start_export();
                            }
                            ui.add_space(8.0);
                            if artcraft_secondary_btn(ui, "CANCEL", true, vec2(82.0, 32.0))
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

fn draw_toast(ctx: &egui::Context, state: &mut AppState, screen: Rect) {
    let Some(toast) = state.toast.clone() else {
        return;
    };
    let mut dismiss = false;
    egui::Area::new(Id::new("vide_toast"))
        .anchor(Align2::CENTER_TOP, vec2(0.0, 48.0))
        .order(Order::Tooltip)
        .show(ctx, |ui| {
            let border = if toast.is_error { DANGER_RED } else { LINE_STRONG };
            let frame = egui::Frame::NONE
                .fill(BG_RAISED)
                .stroke(Stroke::new(1.0, border))
                .corner_radius(CornerRadius::same(0))
                .inner_margin(egui::Margin::symmetric(14, 8));
            frame.show(ui, |ui| {
                ui.set_max_width((screen.width() - 80.0).max(260.0));
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(&toast.message)
                            .size(11.5)
                            .family(FontFamily::Monospace)
                            .color(INK_STRONG),
                    );
                    if let Some(p) = &toast.reveal_path {
                        ui.add_space(8.0);
                        if artcraft_tag_btn(ui, "SHOW IN FOLDER ↗", true).clicked() {
                            show_in_folder(p);
                            dismiss = true;
                        }
                    }
                    if artcraft_tag_btn(ui, "×", false).clicked() {
                        dismiss = true;
                    }
                });
            });
        });
    if dismiss {
        state.toast = None;
    }
}

// ---------- ArtCraft Reusable Swiss-Editorial Controls ----------

fn draw_hairline(ui: &mut egui::Ui, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    ui.painter().line_segment(
        [pos2(rect.min.x, rect.center().y), pos2(rect.max.x, rect.center().y)],
        Stroke::new(1.0, LINE_SOLID),
    );
}

/// Fixed-grid two-column ArtCraft form row: guarantees pixel-exact left & right alignment
/// across all rows regardless of label character length!
fn artcraft_form_row<F: FnOnce(&mut egui::Ui) -> bool>(
    ui: &mut egui::Ui,
    label: &str,
    total_w: f32,
    content: F,
) -> bool {
    let row_h = 28.0;
    let label_col_w = 78.0;
    let (row_rect, _) = ui.allocate_exact_size(vec2(total_w, row_h), Sense::hover());

    ui.painter().text(
        pos2(row_rect.min.x, row_rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(10.5, FontFamily::Monospace),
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
    let h = 28.0;
    let w = ui.available_width().max(120.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let painter = ui.painter();

    painter.rect_filled(rect, 0.0, BG_SUNKEN);
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, LINE_SOLID), StrokeKind::Inside);

    let count = options.len().max(1);
    let inner_w = rect.width() - 2.0;
    let mut changed = false;

    for (idx, (val, label)) in options.iter().enumerate() {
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
            if enabled { Sense::click() } else { Sense::hover() },
        );
        let selected = *current == *val;

        if selected {
            let fill = if invert_active { INVERT_BG } else { ACCENT_BLUE };
            painter.rect_filled(seg_rect, 0.0, fill);
        } else if enabled && resp.hovered() {
            painter.rect_filled(seg_rect, 0.0, BG_HOVER);
        }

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
        } else if resp.hovered() {
            INK_STRONG
        } else {
            INK_MUTED
        };

        painter.text(
            seg_rect.center(),
            Align2::CENTER_CENTER,
            *label,
            FontId::new(10.8, FontFamily::Monospace),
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
    let (rect, resp) =
        ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let painter = ui.painter();
    let bg = if !enabled {
        BG_HOVER
    } else if resp.hovered() {
        INVERT_BG_HOVER
    } else {
        INVERT_BG
    };
    painter.rect_filled(rect, 0.0, bg);
    let fg = if enabled { INVERT_FG } else { INK_FAINT };
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::new(11.0, FontFamily::Monospace),
        fg,
    );
    resp
}

/// Flat hairline-bordered secondary button (`#101014`, `1px solid #54545A`, crisp off-white text).
fn artcraft_secondary_btn(
    ui: &mut egui::Ui,
    label: &str,
    enabled: bool,
    size: egui::Vec2,
) -> egui::Response {
    let (rect, resp) =
        ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let painter = ui.painter();
    let bg = if enabled && resp.hovered() { BG_HOVER } else { BG_SUNKEN };
    let border = if enabled && resp.hovered() { LINE_STRONG } else { LINE_SOLID };
    painter.rect_filled(rect, 0.0, bg);
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, border), StrokeKind::Inside);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::new(10.8, FontFamily::Monospace),
        if !enabled {
            INK_FAINT
        } else if resp.hovered() {
            INK_STRONG
        } else {
            INK_PRIMARY
        },
    );
    resp
}

fn artcraft_tag_btn(ui: &mut egui::Ui, label: &str, inverted: bool) -> egui::Response {
    let font = FontId::new(10.5, FontFamily::Monospace);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font.clone(), INK_STRONG);
    let size = galley.size() + vec2(14.0, 8.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let painter = ui.painter();
    let (bg, fg, border) = if inverted {
        (
            if resp.hovered() { INVERT_BG_HOVER } else { INVERT_BG },
            INVERT_FG,
            INVERT_BG,
        )
    } else if resp.hovered() {
        (BG_HOVER, INK_STRONG, LINE_STRONG)
    } else {
        (BG_SUNKEN, INK_PRIMARY, LINE_SOLID)
    };
    painter.rect_filled(rect, 0.0, bg);
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, border), StrokeKind::Inside);
    painter.text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    resp
}

/// Hairline-divided technical spec table (used in Native export tab — pure specs, zero prose).
fn draw_artcraft_spec_table(ui: &mut egui::Ui, width: f32, rows: &[(&str, String)]) {
    let row_h = 33.0;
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
            pos2(rect.min.x + 12.0, cy),
            Align2::LEFT_CENTER,
            *k,
            FontId::new(10.5, FontFamily::Monospace),
            INK_MUTED,
        );
        p.text(
            pos2(rect.max.x - 12.0, cy),
            Align2::RIGHT_CENTER,
            v,
            FontId::new(10.8, FontFamily::Monospace),
            INK_PRIMARY,
        );
    }
}

/// Fixed-width uppercase monospace toggle row matching `artcraft_form_row` typography.
fn artcraft_mono_toggle_row(
    ui: &mut egui::Ui,
    label: &str,
    total_w: f32,
    value: &mut bool,
) -> bool {
    let (row_rect, _) = ui.allocate_exact_size(vec2(total_w, 24.0), Sense::hover());
    ui.painter().text(
        pos2(row_rect.min.x, row_rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(10.5, FontFamily::Monospace),
        INK_MUTED,
    );

    let toggle_rect = Rect::from_min_size(
        pos2(row_rect.max.x - 44.0, row_rect.center().y - 10.0),
        vec2(44.0, 20.0),
    );
    let resp = ui.interact(toggle_rect, Id::new(("mono_toggle", label)), Sense::click());
    let mut changed = false;
    if resp.clicked() {
        *value = !*value;
        changed = true;
    }
    let p = ui.painter();
    let (bg, fg, txt) = if *value {
        (ACCENT_BLUE, INK_STRONG, "ON")
    } else {
        (BG_SUNKEN, INK_MUTED, "OFF")
    };
    p.rect_filled(toggle_rect, 0.0, bg);
    p.rect_stroke(
        toggle_rect,
        0.0,
        Stroke::new(1.0, if *value { ACCENT_BLUE } else { LINE_SOLID }),
        StrokeKind::Inside,
    );
    p.text(
        toggle_rect.center(),
        Align2::CENTER_CENTER,
        txt,
        FontId::new(10.0, FontFamily::Monospace),
        fg,
    );
    changed
}

fn artcraft_toggle_row(ui: &mut egui::Ui, label: &str, value: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(label).size(12.2).color(INK_PRIMARY));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let size = vec2(44.0, 20.0);
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            if resp.clicked() {
                *value = !*value;
                changed = true;
            }
            let painter = ui.painter();
            let (bg, fg, txt) = if *value {
                (ACCENT_BLUE, INK_STRONG, "ON")
            } else {
                (BG_SUNKEN, INK_MUTED, "OFF")
            };
            painter.rect_filled(rect, 0.0, bg);
            painter.rect_stroke(
                rect,
                0.0,
                Stroke::new(1.0, if *value { ACCENT_BLUE } else { LINE_SOLID }),
                StrokeKind::Inside,
            );
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                txt,
                FontId::new(10.0, FontFamily::Monospace),
                fg,
            );
        });
    });
    changed
}

fn artcraft_select_row(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 25.0), Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 0.0, INVERT_BG);
    } else if resp.hovered() {
        painter.rect_filled(rect, 0.0, BG_HOVER);
    }
    let fg = if selected {
        INVERT_FG
    } else if resp.hovered() {
        INK_STRONG
    } else {
        INK_PRIMARY
    };
    painter.text(
        pos2(rect.min.x + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(12.0, FontFamily::Proportional),
        fg,
    );
    resp
}

fn artcraft_numbered_row(
    ui: &mut egui::Ui,
    num: &str,
    label: &str,
    width: f32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
    let painter = ui.painter();
    if resp.hovered() {
        painter.rect_filled(rect, 0.0, BG_HOVER);
    }
    painter.line_segment(
        [pos2(rect.min.x, rect.max.y), pos2(rect.max.x, rect.max.y)],
        Stroke::new(1.0, LINE_SOLID),
    );
    painter.text(
        pos2(rect.min.x + 4.0, rect.center().y),
        Align2::LEFT_CENTER,
        num,
        FontId::new(10.8, FontFamily::Monospace),
        if resp.hovered() { ACCENT_BLUE } else { INK_FAINT },
    );
    painter.text(
        pos2(rect.min.x + 34.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(12.5, FontFamily::Proportional),
        if resp.hovered() { INK_STRONG } else { INK_PRIMARY },
    );
    painter.text(
        pos2(rect.max.x - 6.0, rect.center().y),
        Align2::RIGHT_CENTER,
        "↗",
        FontId::new(11.5, FontFamily::Monospace),
        if resp.hovered() { INK_STRONG } else { INK_FAINT },
    );
    resp
}

fn draw_artcraft_progress(ui: &mut egui::Ui, width: f32, fraction: f32, label: &str) {
    ui.label(
        egui::RichText::new(label)
            .size(10.8)
            .family(FontFamily::Monospace)
            .color(INK_PRIMARY),
    );
    ui.add_space(5.0);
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
    paint: impl FnOnce(&egui::Painter, Pos2),
) -> egui::Response {
    let resp = ui.interact(rect, Id::new(id), Sense::click());
    if active {
        ui.painter().rect_filled(rect, 0.0, with_alpha(INVERT_BG, alpha));
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 0.0, with_alpha(BG_HOVER, alpha));
    }
    paint(ui.painter(), rect.center());
    resp
}
