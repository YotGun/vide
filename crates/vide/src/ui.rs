mod context_menu;
mod diagnostics;
mod forms;
mod hud;
mod menus;
mod osd;
mod segments;
mod settings;
use crate::icons;
use crate::platform::show_in_folder;
use crate::state::{
    ActivePopover, AppState, FrameDestination, SettingsCategory, UpdateUi, ease_out_cubic,
    ease_out_quad,
};
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily,
    FontId, Id, LayerId, Layout, Order, Pos2, Rect, Sense, Stroke, StrokeKind, pos2, vec2,
};
use media_core::{
    GifDither, NATIVE_AUDIO_BITRATE, PlaybackCommand, PlaybackState, RequestedExportMode, SeekMode,
    StepDirection, StreamAction, TrackKind, VideoFitMode, time::format_micros_hms_ms,
    time::format_secs_compact,
};
use media_library::DefaultVideoSize;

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
const INK_FAINT: Color32 = Color32::from_rgb(134, 134, 138); // ~5.7:1 WCAG AA on #101014

// Hairlines
const LINE: Color32 = Color32::from_rgba_premultiplied(242, 241, 238, 38); // #F2F1EE26
const LINE_SOLID: Color32 = Color32::from_rgb(44, 44, 48); // Solid equivalent for opaque panels
const LINE_STRONG: Color32 = Color32::from_rgb(84, 84, 90);

// Violet from the app icon's play glyph. White stays the action color;
// this marks the trim range, text focus, and a speed other than 1.0×.
const ACCENT: Color32 = Color32::from_rgb(147, 51, 234); // #9333EA
const ACCENT_HOVER: Color32 = Color32::from_rgb(126, 34, 206); // #7E22CE
const DANGER_RED: Color32 = Color32::from_rgb(232, 68, 68);

// Inverted high-contrast CTA (darkens cleanly on hover!)
const INVERT_BG: Color32 = Color32::from_rgb(246, 246, 244);
const INVERT_BG_HOVER: Color32 = Color32::from_rgb(206, 205, 202);
const INVERT_FG: Color32 = Color32::from_rgb(11, 11, 12); // #0B0B0C

// The only two text sizes. Ink, not size, tells a label from its value.
const T_TEXT: f32 = 11.0;
const T_TITLE: f32 = 16.0;

// Dedicated right scrollbar gutter carved out of panel padding (never resizes menus or content)
const SCROLL_GUTTER: f32 = 10.0;

// 4px architectural spacing scale
const S_XS: f32 = 4.0;
const S_SM: f32 = 8.0;
const S_MD: f32 = 12.0;
const S_LG: f32 = 16.0;
const S_XL: f32 = 20.0;

// Standardized control heights
const H_TOGGLE: f32 = 20.0;
const H_BAR_BTN: f32 = 28.0;
/// Popovers stay this far inside the window when it's too small to hang them above the bar.
const POPOVER_SCREEN_MARGIN: f32 = 12.0;
const H_FORM_ROW: f32 = 28.0;
const H_CTA: f32 = 32.0;
const PLAYBACK_BAR_H: f32 = 108.0;

const SPEED_BADGE_W: f32 = 42.0;
const TRIM_IN_W: f32 = 66.0;
const TRIM_OUT_W: f32 = 72.0;
const TRIM_DONE_W: f32 = 48.0;
const TRIM_EXPORT_W: f32 = 64.0;
const TRIM_SPLIT_W: f32 = 56.0;
/// Room for every Trim control at full size.
const TRIM_FULL_ROW_W: f32 = 566.0;
const TRIM_BTN_GAP: f32 = 4.0;
const TRIM_SPEED_GAP: f32 = 10.0;

// Standardized smooth hover animation timings
const HOVER_ANIM_SECS: f32 = 0.10;
const ICON_HOVER_SECS: f32 = 0.12;

#[inline]
fn ease_hover(t: f32) -> f32 {
    ease_out_quad(t)
}

/// Whether `id` was on screen a moment ago. egui only advances an animation while its widget is
/// drawn, so one that went away mid-hover would come back lit and fade from there.
fn seen_last_pass(ctx: &egui::Context, id: Id) -> bool {
    let pass = ctx.cumulative_pass_nr();
    let last = ctx.data_mut(|d| {
        let slot = d.get_temp_mut_or_insert_with(id.with("anim_pass"), || pass);
        std::mem::replace(slot, pass)
    });
    pass.saturating_sub(last) <= 1
}

/// Take input away from something that is fading out. `Ui::disable` also halves every colour, so
/// a closing panel would go dark at once; egui skips that only while a pass is being thrown away.
fn deactivate(ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    ctx.request_discard("deactivate");
    ui.disable();
    ctx.output_mut(|o| o.request_discard_reasons.pop());
}

/// `animate_bool_with_time` for widgets that come and go: they reappear settled.
fn anim_bool(ctx: &egui::Context, id: Id, on: bool, secs: f32) -> f32 {
    let secs = if seen_last_pass(ctx, id) { secs } else { 0.0 };
    ctx.animate_bool_with_time(id, on, secs)
}

/// `animate_value_with_time` for widgets that come and go: they reappear settled.
fn anim_value(ctx: &egui::Context, id: Id, to: f32, secs: f32) -> f32 {
    if seen_last_pass(ctx, id) {
        ctx.animate_value_with_time(id, to, secs)
    } else {
        ctx.animate_value_with_time(id, to, 0.0);
        to
    }
}

const SCRUBBER_TAU_CLICK: f32 = 0.045;
const SCRUBBER_TAU_DRAG: f32 = 0.022;
const SCRUBBER_EPS: f32 = 0.00025;

/// A panel of `size` around `center` with its corner on the pixel grid. In a window of odd size a
/// centred one sits on half pixels, and its rules and fills then round apart.
fn centered_panel(center: Pos2, size: egui::Vec2) -> Rect {
    Rect::from_min_size((center - size * 0.5).round(), size)
}

/// Time to advance hand-stepped motion by; nothing when the same frame is laid out again.
fn frame_dt(ctx: &egui::Context, max: f32) -> f32 {
    if ctx.output(|o| o.num_completed_passes) > 0 {
        0.0
    } else {
        ctx.input(|i| i.stable_dt).clamp(0.001, max)
    }
}

/// Frame-rate-independent exponential ease-out for scrubbers, trim handles, and progress bars.
/// Keeps requesting repaints until settled within `SCRUBBER_EPS`, then snaps cleanly to idle.
fn smooth_scrubber(ctx: &egui::Context, id: Id, target: f32, tau_secs: f32, reset: bool) -> f32 {
    let prev = ctx.data(|d| d.get_temp::<f32>(id));
    let next = match prev {
        Some(cur) if !reset => {
            let diff = target - cur;
            if diff.abs() <= SCRUBBER_EPS {
                target
            } else {
                let dt = frame_dt(ctx, 0.033);
                let step = 1.0 - (-dt / tau_secs.max(0.001)).exp();
                let v = cur + diff * step;
                if (target - v).abs() <= SCRUBBER_EPS {
                    target
                } else {
                    ctx.request_repaint();
                    v
                }
            }
        }
        _ => target,
    };
    ctx.data_mut(|d| d.insert_temp(id, next));
    next
}

fn path_hash(path: Option<&std::path::Path>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    h.finish()
}

fn clear_trim_handle_anims(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        d.remove::<f32>(Id::new("trim_in_anim"));
        d.remove::<f32>(Id::new("trim_out_anim"));
    });
}

fn clear_timeline_scrubber_anims(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        d.remove::<f32>(Id::new("timeline_playhead_anim"));
        d.remove::<f32>(Id::new("trim_in_anim"));
        d.remove::<f32>(Id::new("trim_out_anim"));
        d.remove::<f32>(Id::new("trim_view_lo_anim"));
        d.remove::<f32>(Id::new("trim_view_hi_anim"));
    });
    segments::clear(ctx);
}

fn clear_hud_scrubber_anims(ctx: &egui::Context) {
    clear_timeline_scrubber_anims(ctx);
    ctx.data_mut(|d| {
        d.remove::<f32>(Id::new("osc_vol_anim"));
    });
}

pub struct UiOutput {
    pub pointer_over_controls: bool,
    /// The pointer is where the bar should stay up, or come up.
    pub keep_hud: bool,
    pub pointer_in_left_edge: bool,
    pub pointer_in_right_edge: bool,
    pub video_clicked: bool,
    pub video_double_clicked: bool,
    pub video_right_clicked: Option<Pos2>,
    pub start_window_drag: bool,
}

impl UiOutput {
    /// This pass, with what was clicked in an earlier pass of the same frame.
    pub fn after(mut self, earlier: &Self) -> Self {
        self.video_clicked |= earlier.video_clicked;
        self.video_double_clicked |= earlier.video_double_clicked;
        self.video_right_clicked = self.video_right_clicked.or(earlier.video_right_clicked);
        self.start_window_drag |= earlier.start_window_drag;
        self
    }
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

/// Apply ArtCraft's Swiss-editorial dark design tokens and crisp JetBrains Mono typography.
pub fn apply_artcraft_theme(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    // Bundled JetBrains Mono powers every font family so every platform renders
    // byte-identical all-caps monospace typography (SIL OFL 1.1).
    static JETBRAINS_MONO: &[u8] =
        include_bytes!("../../../resources/fonts/JetBrainsMono-Medium.ttf");

    fonts.font_data.insert(
        "vide_mono".to_owned(),
        FontData::from_static(JETBRAINS_MONO).into(),
    );
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "vide_mono".to_owned());
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "vide_mono".to_owned());

    ctx.set_fonts(fonts);

    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(INK_PRIMARY);
    visuals.window_fill = BG_RAISED;
    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.extreme_bg_color = BG_SUNKEN;
    visuals.faint_bg_color = BG_CANVAS;
    visuals.window_corner_radius = CornerRadius::same(0);
    visuals.window_stroke = Stroke::new(1.0_f32, LINE_SOLID);
    visuals.popup_shadow = egui::Shadow::NONE;
    visuals.window_shadow = egui::Shadow::NONE;

    visuals.widgets.noninteractive.bg_fill = BG_RAISED;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, INK_PRIMARY);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, LINE_SOLID);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(0);

    visuals.widgets.inactive.bg_fill = BG_SUNKEN;
    visuals.widgets.inactive.weak_bg_fill = BG_RAISED;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, INK_PRIMARY);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, LINE_SOLID);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(0);

    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_HOVER;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, INK_STRONG);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, LINE_STRONG);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(0);

    visuals.widgets.active.bg_fill = BG_HOVER;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, INK_STRONG);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.active.corner_radius = CornerRadius::same(0);

    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0_f32, INK_STRONG);
    ctx.set_visuals(visuals);

    // Crisp monochrome tooltips matching ArtCraft
    ctx.style_mut(|style| {
        style.interaction.tooltip_delay = TIP_DELAY as f32;
        let scroll = &mut style.spacing.scroll;
        scroll.floating = true;
        scroll.bar_width = 4.0;
        scroll.floating_width = 2.0;
        scroll.bar_outer_margin = 1.0;
        scroll.dormant_handle_opacity = 0.45;
        scroll.foreground_color = true;
    });
}

pub fn draw_ui(ctx: &egui::Context, state: &mut AppState) -> UiOutput {
    ctx.data_mut(|d| {
        d.insert_temp(Id::new("osc_control_click"), false);
        d.insert_temp(Id::new("osc_bar_ready"), false);
    });

    state.previews.begin(ctx);
    let screen = ctx.screen_rect();
    let pointer_pos = ctx.input(|i| i.pointer.hover_pos());
    let video_active = state.is_video_view_active();
    let diagnostics_open = state.rendered_popover == ActivePopover::Info;

    let edge_w = (screen.width() * 0.11).clamp(56.0, 124.0);
    let edge_top = screen.min.y + 48.0;
    let bar_h_cur = PLAYBACK_BAR_H + (136.0 - PLAYBACK_BAR_H) * state.trim_anim;
    let edge_bot = screen.max.y - (bar_h_cur + 24.0);
    let (in_left_edge, in_right_edge) = if video_active
        && !diagnostics_open
        && !state.save_sheet_open
        && !state.settings_open
        && state.settings_alpha <= 0.01
        && edge_bot > edge_top + 40.0
    {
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
        keep_hud: false,
        pointer_in_left_edge: in_left_edge,
        pointer_in_right_edge: in_right_edge,
        video_clicked: false,
        video_double_clicked: false,
        video_right_clicked: None,
        start_window_drag: false,
    };

    if video_active && state.is_audio_only() {
        draw_audio_backdrop(ctx, state, screen);
    }

    // Main menu stays displayed until the first real video frame is loaded;
    // once ready, the video simply fades in cleanly from a flat #121316 veil!
    if !video_active {
        if !state.direct_launch_loading {
            draw_empty_landing(ctx, state, screen);
        }
        out.pointer_over_controls = true;
    } else if state.load_fade_alpha > 0.005 {
        // An `Area` would be invisible in its first frame.
        ctx.layer_painter(LayerId::background()).rect_filled(
            screen,
            0.0,
            with_alpha(BG_CANVAS, state.load_fade_alpha),
        );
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
    // They fade with the bar, and alone when the pointer comes for them.
    let top_wanted = !video_active
        || if state.ui_manually_hidden {
            top_btns_hovered
        } else {
            top_hovered
        };
    let top_t = ctx.animate_bool_with_time(
        Id::new("top_overlay_alone"),
        top_wanted,
        if top_wanted { 0.125 } else { 0.155 },
    );
    let top_alpha = state.hud_alpha.max(ease_out_quad(top_t)) * (1.0 - state.pip_alpha);
    if top_alpha > 0.01 {
        draw_top_overlay(ctx, state, screen, top_alpha, &mut out);
    }

    // Side folder arrows (invisible by default; pop in only on open / switch / side approach)
    if video_active && draw_edge_arrows(ctx, state, screen) {
        out.pointer_over_controls = true;
    }

    // Dynamic-width ArtCraft bottom control bar (smoothly crossfades with PiP compact bar!)
    if video_active && state.hud_alpha > 0.01 && !(diagnostics_open && screen.height() < 420.) {
        let mut bar_hovered = false;
        let full_bar_alpha = state.hud_alpha * (1.0 - state.pip_alpha * 1.6).clamp(0.0, 1.0);
        if full_bar_alpha > 0.01 && screen.width() >= 380.0 {
            bar_hovered |= draw_bottom_bar(ctx, state, screen, pointer_pos);
        }
        if state.pip_alpha > 0.01 {
            bar_hovered |= hud::compact(ctx, state, screen);
        }
        if bar_hovered {
            out.pointer_over_controls = true;
        }
    } else {
        clear_hud_scrubber_anims(ctx);
    }
    if video_active
        && (state.settings.preferences.progress_line || state.player.compact)
        && state.hud_alpha < 0.99
        && !state.save_sheet_open
        && !state.settings_open
    {
        let f = (state.display_position_secs() / state.snapshot.duration_secs.max(0.001))
            .clamp(0., 1.) as f32;
        ctx.layer_painter(LayerId::background()).rect_filled(
            Rect::from_min_size(
                screen.left_bottom() - vec2(0., 2.),
                vec2(screen.width() * f, 2.),
            ),
            0.,
            with_alpha(INK_PRIMARY, 0.72 * (1. - state.hud_alpha)),
        );
    }
    dismiss_popover_on_bar_click(ctx, state);

    // Crisp hairline-bordered popovers (Info also accessible from Landing via Settings footer!)
    if (video_active || state.rendered_popover == ActivePopover::Info)
        && state.rendered_popover != ActivePopover::None
        && state.popover_alpha > 0.01
        && draw_active_popover(ctx, state, screen, pointer_pos)
    {
        out.pointer_over_controls = true;
    }

    // Delete confirmation: bottom-left above the title, mirroring the settings popover.
    if video_active
        && state.delete_confirm_alpha > 0.01
        && draw_delete_confirm(ctx, state, screen, pointer_pos)
    {
        out.pointer_over_controls = true;
    }

    // Centered Two-Pane Searchable Settings Modal (works on Landing Screen, Playback & Trim!)
    if state.settings_alpha > 0.01 {
        settings::draw_modal(ctx, state, screen);
        out.pointer_over_controls = true;
    }

    // Native / Custom / GIF export sheet (smooth open AND close animations!)
    if state.sheet_alpha > 0.01 {
        draw_export_sheet(ctx, state, screen);
        out.pointer_over_controls = true;
    } else {
        ctx.data_mut(|d| {
            d.remove::<f32>(Id::new("export_progress_anim"));
            d.remove::<String>(Id::new("export_progress_label"));
        });
    }

    // Reserve interruptive notifications for errors and exceptional conditions.
    if state.toast.is_some() {
        draw_toast(ctx, state, screen);
    }
    if state.drag_hover_alpha > 0.01 {
        osd::draw_drag_hover(ctx, state, screen);
    }
    draw_hover_tips(ctx);

    // Subtle cinema darken veil during fullscreen enter/exit transitions
    if state.fs_veil_alpha > 0.005 {
        egui::Area::new(Id::new("fullscreen_transition_veil"))
            .fade_in(false)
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

    // Background video interaction: Click = hide/show UI (or pause), Double-click = FS,
    // Right-click = Context menu, Drag = move window.
    if video_active
        && !state.save_sheet_open
        && state.sheet_alpha <= 0.01
        && !state.settings_open
        && state.settings_alpha <= 0.01
    {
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
        if resp.secondary_clicked() && !out.pointer_over_controls {
            out.video_right_clicked = resp
                .interact_pointer_pos()
                .or(pointer_pos)
                .or(Some(screen.center()));
        } else if resp.double_clicked() && !out.pointer_over_controls {
            out.video_double_clicked = true;
        } else if resp.clicked() && !out.pointer_over_controls {
            out.video_clicked = true;
        } else if resp.drag_started() && !out.pointer_over_controls && !state.is_fullscreen {
            out.start_window_drag = true;
        }
    }

    out.keep_hud = out.pointer_over_controls;
    if video_active && state.settings.preferences.bar_area {
        // The docked bar and the strip below it, so the window's bottom edge always finds it. The
        // window buttons come up alone.
        let zone = docked_bar(screen, state.trim_anim).expand(6.0);
        let zone = Rect::from_min_max(zone.min, pos2(zone.max.x, screen.max.y));
        out.keep_hud = (out.pointer_over_controls && !top_hovered)
            || (pointer_pos.is_some_and(|p| zone.contains(p)) && !state.player.compact);
    }

    if !state.previews.requested {
        state.previews.cancel_hover()
    }
    state.end_hover();
    if state.active_popover == ActivePopover::None
        && state.rendered_popover != ActivePopover::None
        && ctx.input(|i| i.key_pressed(egui::Key::Escape))
        && let Some(trigger) = state.player.trigger.take()
    {
        ctx.memory_mut(|m| m.request_focus(trigger))
    }
    out
}

fn draw_audio_backdrop(ctx: &egui::Context, state: &AppState, screen: Rect) {
    let painter = ctx.layer_painter(LayerId::background());
    let side = icon_size(screen);
    let center = screen.center();
    icons::paint_app_icon(&painter, center, side);

    // Subtle ArtCraft track & audio spec strip beneath the icon when space permits.
    let info_top = center.y + side * 0.5 + 16.0;
    let bar_top = screen.max.y - PLAYBACK_BAR_H - S_LG - 12.0;
    if bar_top - info_top < 36.0 {
        return;
    }
    let stem = state
        .snapshot
        .path
        .as_deref()
        .and_then(|p| p.file_stem())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut next_y = info_top;
    if !stem.is_empty() {
        let max_w = (screen.width() - 80.0).max(120.0);
        let g = painter.layout(stem.to_uppercase(), mono(T_TEXT), INK_PRIMARY, max_w);
        next_y = info_top + g.size().y + 8.0;
        painter.galley(pos2(center.x - g.size().x * 0.5, info_top), g, INK_PRIMARY);
    }
    let mut specs = Vec::new();
    if let Some(a) = state
        .current_probe
        .as_ref()
        .and_then(|p| p.audio_streams.first())
    {
        specs.push(a.codec_name.to_uppercase());
        if let Some(hz) = a.sample_rate {
            if hz % 1000 == 0 {
                specs.push(format!("{} KHZ", hz / 1000));
            } else {
                specs.push(format!("{:.1} KHZ", hz as f64 / 1000.0));
            }
        }
        if let Some(ch) = a.channels {
            specs.push(format!("{ch} CH"));
        }
    } else if !state.snapshot.audio_codec.is_empty() {
        specs.push(state.snapshot.audio_codec.to_uppercase());
    }
    if let Some(bps) = state.current_probe.as_ref().and_then(|p| p.bit_rate) {
        specs.push(format!("{} KB/S", bps / 1000));
    }
    if !specs.is_empty() {
        let spec_g = painter.layout_no_wrap(specs.join("  /  "), mono(T_TEXT), INK_MUTED);
        if next_y + spec_g.size().y <= bar_top {
            painter.galley(
                pos2(center.x - spec_g.size().x * 0.5, next_y),
                spec_g,
                INK_MUTED,
            );
        }
    }
}

fn icon_size(screen: Rect) -> f32 {
    (screen.size().min_elem() * 0.22).clamp(72.0, 176.0)
}

const MAX_RECENTS: usize = 5;
const RECENT_ROW_H: f32 = 32.0;
const LANDING_ICON: f32 = 64.0;
const LANDING_PAD: f32 = 20.0;
const LANDING_MAX_W: f32 = 480.0;
const LANDING_ROW_H: f32 = 36.0;
const LANDING_FOOTER_H: f32 = 32.0;

fn landing_width(screen_w: f32) -> f32 {
    (screen_w - 80.0).clamp(320.0, LANDING_MAX_W)
}

fn landing_body_height(count: usize, error_h: f32) -> f32 {
    let err = if error_h > 0.0 {
        S_SM + error_h + S_SM
    } else {
        0.0
    };
    let mut height = LANDING_PAD + LANDING_ICON + LANDING_PAD + LANDING_ROW_H + err;
    if count > 0 {
        height += LANDING_ROW_H + count.min(MAX_RECENTS) as f32 * RECENT_ROW_H;
    }
    height + LANDING_FOOTER_H
}

pub fn landing_min_height(count: usize) -> u32 {
    (landing_body_height(count, 0.0).ceil() as u32 + 48).max(340)
}

enum LandingAction {
    Open,
    Clear,
    Recent(std::path::PathBuf),
    Settings,
    Shortcuts,
}

fn landing_open_bar(ui: &mut egui::Ui, rect: Rect, loading: bool) -> bool {
    let enabled = !loading;
    let resp = ui.interact(
        rect,
        Id::new("landing_open_btn"),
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
    let ht = ease_hover(anim_bool(
        ui.ctx(),
        Id::new("landing_open_btn_h"),
        enabled && (resp.hovered() || resp.has_focus()),
        HOVER_ANIM_SECS,
    ));
    let bg = if enabled {
        lerp_color(INVERT_BG, INVERT_BG_HOVER, ht)
    } else {
        BG_HOVER
    };
    let fg = if enabled { INVERT_FG } else { INK_FAINT };
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, bg);
    if resp.has_focus() {
        painter.rect_stroke(rect, 0.0, Stroke::new(1.0_f32, ACCENT), StrokeKind::Inside);
    }
    painter.text(
        pos2(rect.min.x + LANDING_PAD, rect.center().y),
        Align2::LEFT_CENTER,
        if loading { "LOADING" } else { "OPEN FILE" },
        mono(T_TEXT),
        fg,
    );
    if enabled {
        painter.text(
            pos2(rect.max.x - LANDING_PAD, rect.center().y),
            Align2::RIGHT_CENTER,
            "↗",
            mono(T_TEXT),
            fg,
        );
    }
    if resp.clicked() {
        note_control_click(ui.ctx());
    }
    enabled && resp.clicked()
}

fn landing_content(
    ui: &mut egui::Ui,
    screen: Rect,
    recents: &[media_library::RecentItem],
    loading_path: Option<&std::path::Path>,
    error: Option<&str>,
) -> Option<LandingAction> {
    let mut action = None;
    let loading = loading_path.is_some();
    let painter = ui.painter().clone();
    painter.rect_filled(screen, 0.0, BG_CANVAS);

    let width = landing_width(screen.width());
    let err_w = width - LANDING_PAD * 2.0;
    let message =
        error.map(|text| painter.layout(text.to_uppercase(), mono(T_TEXT), DANGER_RED, err_w));
    let error_h = message
        .as_ref()
        .map(|galley| galley.size().y)
        .unwrap_or(0.0);
    let shown = recents.len().min(MAX_RECENTS);
    let height = landing_body_height(shown, error_h);
    let panel = centered_panel(screen.center(), vec2(width, height));

    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(panel), |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let (mast, _) = ui.allocate_exact_size(
            vec2(width, LANDING_PAD + LANDING_ICON + LANDING_PAD),
            Sense::hover(),
        );
        let icon_center = pos2(
            mast.min.x + LANDING_PAD + LANDING_ICON * 0.5,
            mast.center().y,
        );
        icons::paint_app_icon(&painter, icon_center, LANDING_ICON);

        let text_x = icon_center.x + LANDING_ICON * 0.5 + S_LG;
        let eyebrow_g =
            painter.layout_no_wrap("01  /  MEDIA VIEWER".to_owned(), mono(T_TEXT), INK_FAINT);
        let ver_g = painter.layout_no_wrap(
            concat!("V", env!("CARGO_PKG_VERSION")).to_owned(),
            mono(T_TEXT),
            INK_FAINT,
        );
        let title_g = painter.layout_no_wrap("VIDE".to_owned(), mono(T_TITLE), INK_STRONG);
        let sub_g = painter.layout_no_wrap(
            "DROP A VIDEO OR AUDIO FILE ANYWHERE.".to_owned(),
            mono(T_TEXT),
            INK_MUTED,
        );
        let gap = 6.0;
        let text_block = eyebrow_g.size().y + gap + title_g.size().y + gap + sub_g.size().y;
        let mut text_y = mast.center().y - text_block * 0.5;
        painter.galley(pos2(text_x, text_y), eyebrow_g.clone(), INK_FAINT);
        painter.galley(
            pos2(mast.max.x - LANDING_PAD - ver_g.size().x, text_y),
            ver_g,
            INK_FAINT,
        );
        text_y += eyebrow_g.size().y + gap;
        painter.galley(pos2(text_x, text_y), title_g.clone(), INK_STRONG);
        text_y += title_g.size().y + gap;
        painter.galley(pos2(text_x, text_y), sub_g, INK_MUTED);

        let (open, _) = ui.allocate_exact_size(vec2(width, LANDING_ROW_H), Sense::hover());
        if landing_open_bar(ui, open, loading) {
            action = Some(LandingAction::Open);
        }
        let open_line_y = open.min.y.round() - 0.5;
        painter.line_segment(
            [pos2(open.min.x, open_line_y), pos2(open.max.x, open_line_y)],
            Stroke::new(1.0_f32, LINE_SOLID),
        );

        if let Some(message) = message {
            let err_h = S_SM + message.size().y + S_SM;
            let (row, _) = ui.allocate_exact_size(vec2(width, err_h), Sense::hover());
            painter.galley(
                pos2(row.min.x + LANDING_PAD, row.min.y + S_SM),
                message,
                DANGER_RED,
            );
        }

        if shown > 0 {
            let (hdr, _) = ui.allocate_exact_size(vec2(width, LANDING_ROW_H), Sense::hover());
            let hdr_line_y = hdr.min.y.round() + 0.5;
            painter.line_segment(
                [pos2(hdr.min.x, hdr_line_y), pos2(hdr.max.x, hdr_line_y)],
                Stroke::new(1.0_f32, LINE_SOLID),
            );
            painter.text(
                pos2(hdr.min.x + LANDING_PAD, hdr.center().y),
                Align2::LEFT_CENTER,
                "02  /  RECENT",
                mono(T_TEXT),
                INK_FAINT,
            );
            let clr_rect = Rect::from_min_size(
                pos2(hdr.max.x - LANDING_PAD - 52.0, hdr.center().y - 9.0),
                vec2(52.0, 18.0),
            );
            let clr_resp = ui
                .interact(clr_rect, Id::new("landing_clear_recents"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let clr_ht = ease_hover(anim_bool(
                ui.ctx(),
                Id::new("landing_clear_recents_h"),
                clr_resp.hovered() && !loading,
                HOVER_ANIM_SECS,
            ));
            if clr_ht > 0.01 {
                ui.painter()
                    .rect_filled(clr_rect, 0.0, with_alpha(INVERT_BG, clr_ht));
            }
            ui.painter().rect_stroke(
                clr_rect,
                0.0,
                Stroke::new(1.0_f32, lerp_color(LINE_SOLID, INVERT_BG, clr_ht)),
                StrokeKind::Inside,
            );
            ui.painter().text(
                clr_rect.center(),
                Align2::CENTER_CENTER,
                "CLEAR",
                mono(T_TEXT),
                lerp_color(INK_PRIMARY, INVERT_FG, clr_ht),
            );
            let clear_clicked = !loading && clr_resp.clicked();

            let mut open_recent = None;
            for (idx, item) in recents.iter().take(MAX_RECENTS).enumerate() {
                let is_loading_item = loading_path == Some(item.path.as_path());
                let num = format!("{:02}", idx + 1);
                let parent = item
                    .path
                    .parent()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned());
                let row_resp = artcraft_numbered_row(
                    ui,
                    idx,
                    &num,
                    &item.display_name,
                    parent.as_deref(),
                    width,
                    is_loading_item,
                );
                if !loading && row_resp.clicked() {
                    open_recent = Some(item.path.clone());
                }
            }
            if clear_clicked {
                action = Some(LandingAction::Clear);
            } else if let Some(path) = open_recent {
                action = Some(LandingAction::Recent(path));
            }
        }

        // Settings & Keybinds footer strip on the Start Screen
        let (foot, _) = ui.allocate_exact_size(vec2(width, LANDING_FOOTER_H), Sense::hover());
        let mid_x = foot.center().x.round() + 0.5;
        let left_r = Rect::from_min_max(foot.min, pos2(mid_x - 0.5, foot.max.y));
        let right_r = Rect::from_min_max(pos2(mid_x + 0.5, foot.min.y), foot.max);
        let settings_lbl = if cfg!(target_os = "macos") {
            "SETTINGS   [CMD+,]"
        } else {
            "SETTINGS   [CTRL+,]"
        };
        for (rect, id, label, act) in [
            (
                left_r,
                "landing_settings",
                settings_lbl,
                LandingAction::Settings,
            ),
            (
                right_r,
                "landing_shortcuts",
                "KEYBINDS   [?]",
                LandingAction::Shortcuts,
            ),
        ] {
            let resp = ui
                .interact(rect, Id::new(id), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let ht = ease_out_quad(anim_bool(
                ui.ctx(),
                Id::new((id, "h")),
                resp.hovered() && !loading,
                0.10,
            ));
            if ht > 0.01 {
                ui.painter()
                    .rect_filled(rect, 0.0, lerp_color(BG_CANVAS, BG_HOVER, ht));
            }
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                label,
                mono(T_TEXT),
                lerp_color(INK_MUTED, INK_STRONG, ht),
            );
            if !loading && resp.clicked() && action.is_none() {
                action = Some(act);
            }
        }
        // Paint footer hairlines AFTER hover fills so hovering never erases 1px borders.
        let foot_top_y = foot.min.y.round() + 0.5;
        painter.line_segment(
            [pos2(foot.min.x, foot_top_y), pos2(foot.max.x, foot_top_y)],
            Stroke::new(1.0_f32, LINE_SOLID),
        );
        painter.line_segment(
            [
                pos2(mid_x, foot.top() + 1.0),
                pos2(mid_x, foot.bottom() - 1.0),
            ],
            Stroke::new(1.0_f32, LINE_SOLID),
        );
    });

    painter.rect_stroke(
        panel,
        0.0,
        Stroke::new(1.0_f32, LINE_SOLID),
        StrokeKind::Inside,
    );
    action
}

fn draw_empty_landing(ctx: &egui::Context, state: &mut AppState, screen: Rect) {
    egui::Area::new(Id::new("empty_landing"))
        .fixed_pos(screen.min)
        .interactable(
            !state.loading_from_landing && !state.settings_open && state.settings_alpha <= 0.01,
        )
        .order(Order::Background)
        .show(ctx, |ui| {
            match landing_content(
                ui,
                screen,
                &state.recent_files,
                state.loading_path.as_deref(),
                state.backend_error.as_deref(),
            ) {
                Some(LandingAction::Open) => state.open_file_dialog(),
                Some(LandingAction::Clear) => state.clear_recent_files(),
                Some(LandingAction::Recent(path)) => state.open_single_file(path, false, true),
                Some(LandingAction::Settings) => state.open_settings(None),
                Some(LandingAction::Shortcuts) => {
                    state.open_settings(Some(SettingsCategory::Shortcuts))
                }
                None => {}
            }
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
        .fade_in(false)
        .fixed_pos(screen.min)
        .interactable(
            !state.player.compact
                && !state.save_sheet_open
                && state.sheet_alpha <= 0.01
                && !state.settings_open
                && state.settings_alpha <= 0.01,
        )
        .order(Order::Middle)
        .show(ctx, |ui| {
            let painter = ui.painter();

            // Linux: the desktop's own title bar sits above the content and handles dragging.
            if cfg!(all(unix, not(target_os = "macos"))) {
                return;
            }
            // Invisible top drag strip (excluding top-right 120px window buttons on Windows;
            // on macOS it is the transparent title bar under the traffic lights)
            let buttons_w = if crate::platform::NATIVE_DECORATIONS {
                0.0
            } else {
                120.0
            };
            let drag_rect = Rect::from_min_max(
                screen.min,
                pos2(
                    (screen.max.x - buttons_w).max(screen.min.x),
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
            if crate::platform::NATIVE_DECORATIONS {
                return;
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
            let min_ht = ease_hover(anim_bool(
                ctx,
                Id::new("win_min_h"),
                r_min.hovered(),
                HOVER_ANIM_SECS,
            ));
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
            icons::paint_win_minimize(
                painter,
                min_rect.center(),
                lerp_color(icon_col, with_alpha(INK_STRONG, alpha), min_ht),
            );
            if r_min.clicked() {
                state.req_minimize = true;
            }

            let r_max = ui
                .interact(max_rect, Id::new("win_max_btn"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let max_ht = ease_hover(anim_bool(
                ctx,
                Id::new("win_max_h"),
                r_max.hovered(),
                HOVER_ANIM_SECS,
            ));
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
                lerp_color(icon_col, with_alpha(INK_STRONG, alpha), max_ht),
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
            let close_ht = ease_hover(anim_bool(
                ctx,
                Id::new("win_close_h"),
                r_close.hovered(),
                HOVER_ANIM_SECS,
            ));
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
    let in_view = 1.0 - state.pip_alpha;
    let a_left = state.left_arrow_alpha * in_view;
    let a_right = state.right_arrow_alpha * in_view;
    if a_left < 0.02 && a_right < 0.02 {
        return false;
    }

    let mut hovered_any = false;
    let mut go_prev = false;
    let mut go_next = false;
    let cy = (screen.center().y - 12.0).round();

    // What hides them must not pull them away mid-fade.
    let live = !state.player.compact
        && !state.save_sheet_open
        && !state.settings_open
        && state.active_popover != ActivePopover::Info;
    egui::Area::new(Id::new("folder_edge_arrows"))
        .fade_in(false)
        .fixed_pos(screen.min)
        .interactable(live)
        .order(Order::Middle)
        .show(ctx, |ui| {
            if !live {
                deactivate(ui);
            }
            let painter = ui.painter();

            if a_left > 0.02 {
                let tip = state.prev_tooltip_upper.as_deref();
                let slide = (1.0 - a_left) * 8.0;
                let btn_rect =
                    Rect::from_center_size(pos2(screen.min.x + 28.0 - slide, cy), vec2(36.0, 44.0));
                let resp = ui
                    .interact(btn_rect, Id::new("edge_prev_btn"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                if resp.hovered() && live {
                    hovered_any = true;
                }
                let ht = ease_hover(anim_bool(
                    ctx,
                    Id::new("edge_prev_h"),
                    resp.hovered(),
                    HOVER_ANIM_SECS,
                ));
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
                    Stroke::new(1.0_f32, with_alpha(border, a_left)),
                    StrokeKind::Inside,
                );
                icons::paint_chevron_left(
                    painter,
                    btn_rect.center() - vec2(1.0, 0.0),
                    14.0,
                    1.75,
                    with_alpha(icon_c, a_left),
                );
                if let Some(tip) = tip {
                    let at = TipAt::beside(btn_rect, TipSide::Right);
                    hover_tip_at(ctx, &resp, at, || tip.to_string());
                }
                if resp.clicked() && tip.is_some() {
                    state.active_popover = ActivePopover::None;
                    go_prev = true;
                }
            }

            if a_right > 0.02 {
                let tip = state.next_tooltip_upper.as_deref();
                let slide = (1.0 - a_right) * 8.0;
                let btn_rect =
                    Rect::from_center_size(pos2(screen.max.x - 28.0 + slide, cy), vec2(36.0, 44.0));
                let resp = ui
                    .interact(btn_rect, Id::new("edge_next_btn"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                if resp.hovered() && live {
                    hovered_any = true;
                }
                let ht = ease_hover(anim_bool(
                    ctx,
                    Id::new("edge_next_h"),
                    resp.hovered(),
                    HOVER_ANIM_SECS,
                ));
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
                    Stroke::new(1.0_f32, with_alpha(border, a_right)),
                    StrokeKind::Inside,
                );
                icons::paint_chevron_right(
                    painter,
                    btn_rect.center() + vec2(1.0, 0.0),
                    14.0,
                    1.75,
                    with_alpha(icon_c, a_right),
                );
                if let Some(tip) = tip {
                    let at = TipAt::beside(btn_rect, TipSide::Left);
                    hover_tip_at(ctx, &resp, at, || tip.to_string());
                }
                if resp.clicked() && tip.is_some() {
                    state.active_popover = ActivePopover::None;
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

/// Hover tip for a control, with its shortcut.
fn artcraft_hover_tip(
    state: &AppState,
    ctx: &egui::Context,
    resp: &egui::Response,
    id_salt: &str,
    text: &str,
) {
    hover_tip(ctx, resp, || {
        let command = match id_salt {
            "osc_delete" => "Delete file",
            "osc_play" | "trim_play" => crate::input::PLAY,
            "osc_fwd" => "Forward",
            "osc_back" => "Back",
            "osc_mute" => "Mute",
            "osc_fs" => "Fullscreen",
            "osc_settings" => "Settings",
            "osc_tracks" => "Tracks",
            "osc_trim_icon" => "Trim",
            "osc_elapsed" => "Go to",
            "trim_set_in" => "Set IN",
            "trim_set_out" => "Set OUT",
            "trim_step_b" => "Previous frame",
            "trim_step_f" => "Next frame",
            "trim_split" => "Split segment",
            "trim_add" => "New segment",
            "trim_delete" => "Delete file",
            "trim_export" => "Export clip",
            "trim_undo_btn" => "Undo trim",
            "trim_redo_btn" => "Redo trim",
            "trim_zoom_chip" => "Full timeline",
            "folder_count" => "Folder",
            "capture" if state.player.capture_error.is_none() => "Copy frame",
            "capture_menu" => "Save frame",
            "pip" => "Picture in picture",
            "pin_win" => "Pin window",
            "chapters_chip" => "Chapters",
            "loop_chip" => "Loop file",
            "ab_chip" => "A–B repeat",
            "quick_export" => "Quick export",
            "cut_actions" => "Trim tools",
            "jobs" => "Queue",
            _ => "",
        };
        match crate::input::label_for(state, command) {
            Some(key) => format!("{text}  [{key}]"),
            None => text.to_string(),
        }
    });
}

// Menu labels and HUD shortcuts use the same painter, timing and screen bounds.
trait HoverTip {
    fn artcraft_tip(self, text: impl ToString) -> Self;
}

impl HoverTip for egui::Response {
    fn artcraft_tip(self, text: impl ToString) -> Self {
        hover_tip(&self.ctx, &self, || text.to_string());
        self
    }
}

/// Seconds the pointer rests on a control before its tip shows.
const TIP_DELAY: f64 = 0.8;
/// The same for a control reached within `TIP_WARM_WINDOW` of the last tip.
const TIP_WARM_DELAY: f64 = 0.2;
const TIP_WARM_WINDOW: f64 = 0.5;

#[derive(Clone, Copy, PartialEq)]
enum TipSide {
    Above,
    Left,
    Right,
}

/// Where a tip stands.
#[derive(Clone, Copy)]
struct TipAt {
    rect: Rect,
    side: TipSide,
    /// A value the pointer is changing shows without the dwell.
    now: bool,
}

impl TipAt {
    fn beside(rect: Rect, side: TipSide) -> Self {
        Self {
            rect,
            side,
            now: false,
        }
    }
}

/// A hover tip from the first dwell to the last frame of its fade. It lives apart from the
/// control, which may be gone or no longer asking by the time the tip fades out.
#[derive(Clone)]
struct Tip {
    id: Id,
    at: TipAt,
    text: String,
    since: f64,
    /// The control asked for its tip this pass.
    pointed: bool,
    /// Pressing the control puts the tip away until the pointer has left.
    pressed: bool,
    shown: f32,
}

#[derive(Clone, Default)]
struct Tips {
    list: Vec<Tip>,
    last_open: Option<f64>,
}

fn hover_tip(ctx: &egui::Context, resp: &egui::Response, hint: impl FnOnce() -> String) {
    hover_tip_at(ctx, resp, TipAt::beside(resp.rect, TipSide::Above), hint);
}

/// Every tip goes through here; `draw_hover_tips` times and paints them all.
fn hover_tip_at(
    ctx: &egui::Context,
    resp: &egui::Response,
    at: TipAt,
    hint: impl FnOnce() -> String,
) {
    if !(resp.hovered() || at.now) || !resp.enabled() {
        return;
    }
    let text = hint();
    if text.is_empty() {
        return;
    }
    let now = ctx.input(|i| i.time);
    ctx.data_mut(|d| {
        let tips = d.get_temp_mut_or_default::<Tips>(Id::new("hover_tips"));
        let known = tips.list.iter().position(|t| t.id == resp.id);
        let known = known.unwrap_or_else(|| {
            tips.list.push(Tip {
                id: resp.id,
                at,
                text: String::new(),
                since: now,
                pointed: false,
                pressed: false,
                shown: 0.0,
            });
            tips.list.len() - 1
        });
        let tip = &mut tips.list[known];
        tip.at = at;
        tip.text = text;
        tip.pointed = true;
        tip.pressed = !at.now && (tip.pressed || resp.is_pointer_button_down_on());
    });
}

/// Advance and paint every hover tip, once all controls have been drawn.
fn draw_hover_tips(ctx: &egui::Context) {
    let key = Id::new("hover_tips");
    let tips = ctx.data(|d| d.get_temp::<Tips>(key));
    let Some(mut tips) = tips.filter(|t| !t.list.is_empty()) else {
        return;
    };
    let (now, dt) = (ctx.input(|i| i.time), frame_dt(ctx, 0.1));
    let last_open = tips.last_open;
    let mut any_open = false;
    tips.list.retain_mut(|tip| {
        let pointed = std::mem::take(&mut tip.pointed);
        let wants = pointed && !tip.pressed;
        let waited = now - tip.since;
        let warm = last_open.is_some_and(|at| tip.since - at <= TIP_WARM_WINDOW);
        let delay = if warm { TIP_WARM_DELAY } else { TIP_DELAY };
        // Coming back while the tip still fades brings it straight back.
        let open = wants && (tip.at.now || tip.shown > 0.0 || waited >= delay);
        if wants && !open {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(delay - waited));
        }
        tip.shown = if open {
            (tip.shown + dt / 0.10).min(1.0)
        } else {
            (tip.shown - dt / 0.075).max(0.0)
        };
        if tip.shown != if open { 1.0 } else { 0.0 } {
            ctx.request_repaint();
        }
        any_open |= open;
        if !pointed {
            tip.pressed = false;
        }
        let a = ease_out_quad(tip.shown);
        if a >= 0.02 {
            paint_hover_tip(ctx, tip, a);
        }
        pointed || tip.shown > 0.0
    });
    if any_open {
        tips.last_open = Some(now);
    }
    ctx.data_mut(|d| d.insert_temp(key, tips));
}

fn paint_hover_tip(ctx: &egui::Context, tip: &Tip, a: f32) {
    let screen = ctx.screen_rect();
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("hover_tip_layer")));
    let anchor = tip.at.rect;
    let room = match tip.at.side {
        TipSide::Above => screen.width() - 40.,
        TipSide::Left => anchor.left() - screen.left() - 34.,
        TipSide::Right => screen.right() - anchor.right() - 34.,
    };
    let galley = painter.layout(
        tip.text.clone(),
        mono(T_TEXT),
        with_alpha(INK_PRIMARY, a),
        room.clamp(1., 320.),
    );
    let pad = vec2(9.0, 5.0);
    let size = galley.size() + pad * 2.0;
    let gap = 8. - (1.0 - a) * 3.0;
    let mut min = match tip.at.side {
        TipSide::Above => pos2(
            anchor.center().x - size.x * 0.5,
            anchor.top() - gap - size.y,
        ),
        TipSide::Left => pos2(
            anchor.left() - gap - size.x,
            anchor.center().y - size.y * 0.5,
        ),
        TipSide::Right => pos2(anchor.right() + gap, anchor.center().y - size.y * 0.5),
    };
    if tip.at.side == TipSide::Above && min.y < screen.top() + 8. {
        min.y = anchor.bottom() + gap;
    }
    let far = screen.max - size - vec2(8.0, 8.0);
    let near = screen.min + vec2(8.0, 8.0);
    let min = min.min(far).max(near);
    let rect = Rect::from_min_size(min, size);
    painter.rect_filled(rect, 0.0, with_alpha(BG_RAISED, a));
    painter.rect_stroke(
        rect,
        0.0,
        Stroke::new(1.0_f32, with_alpha(LINE_STRONG, a)),
        StrokeKind::Inside,
    );
    painter.galley(rect.min + pad, galley, with_alpha(INK_PRIMARY, a));
}

/// Where the bar rests once fully shown.
fn docked_bar(screen: Rect, trim_anim: f32) -> Rect {
    // Whole points, so everything placed from its edges lands on the pixel grid.
    let margin_x = (screen.width() * 0.035).clamp(14.0, 48.0).round();
    let bar_w = (screen.width() - margin_x * 2.0)
        .clamp(360.0, 1440.0)
        .floor();
    let bar_h = PLAYBACK_BAR_H + (136.0 - PLAYBACK_BAR_H) * trim_anim;
    Rect::from_min_size(
        pos2(
            (screen.center().x - bar_w * 0.5).round(),
            screen.max.y - bar_h - S_LG,
        ),
        vec2(bar_w, bar_h),
    )
}

/// Dynamic-width ArtCraft bottom control bar: smoothly morphs height & cross-fades between Playback and Trim.
fn draw_bottom_bar(
    ctx: &egui::Context,
    state: &mut AppState,
    screen: Rect,
    pointer_pos: Option<Pos2>,
) -> bool {
    let alpha = state.hud_alpha * (1.0 - state.pip_alpha * 1.6).clamp(0.0, 1.0);
    let trim_anim = state.trim_anim;

    // Same 8px travel as the previous/next arrows, aimed down as the bar fades.
    // Hover uses the docked rect so the sliding bar cannot catch the cursor in
    // the bottom margin and bounce back up.
    let slide = (1.0 - alpha) * 8.0;
    let rest_rect = docked_bar(screen, trim_anim);
    let bar_w = rest_rect.width();
    let bar_rect = rest_rect.translate(vec2(0.0, slide));
    let is_hovered = !state.save_sheet_open
        && !state.settings_open
        && pointer_pos.is_some_and(|p| rest_rect.expand(6.0).contains(p));

    // Snap playhead/trim scrubbers when switching media files so a new file never
    // slides from the previous file's position.
    let cur_path_hash = path_hash(state.snapshot.path.as_deref());
    let path_id = Id::new("scrubber_path_hash");
    let prev_path_hash = ctx.data(|d| d.get_temp::<u64>(path_id));
    if prev_path_hash != Some(cur_path_hash) {
        clear_timeline_scrubber_anims(ctx);
        ctx.data_mut(|d| d.insert_temp(path_id, cur_path_hash));
    }

    egui::Area::new(Id::new("artcraft_bottom_bar"))
        .fade_in(false)
        .fixed_pos(bar_rect.min)
        .interactable(
            !state.player.compact
                && !state.save_sheet_open
                && state.sheet_alpha <= 0.01
                && !state.settings_open
                && state.settings_alpha <= 0.01,
        )
        .order(Order::Middle)
        .show(ctx, |ui| {
            let _ = ui.allocate_exact_size(bar_rect.size(), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(
                bar_rect,
                0.0,
                with_alpha(Color32::from_rgba_unmultiplied(16, 16, 20, 238), alpha),
            );
            painter.rect_stroke(
                bar_rect,
                0.0,
                Stroke::new(1.0_f32, with_alpha(LINE_STRONG, alpha * 0.72)),
                StrokeKind::Inside,
            );

            // Overlapped cross-fade so the bar never flashes empty at the 50% midpoint.
            let normal_a = ease_out_quad(((0.58 - trim_anim) / 0.58).clamp(0.0, 1.0));
            let trim_a = ease_out_quad(((trim_anim - 0.34) / 0.66).clamp(0.0, 1.0));

            if trim_a <= 0.01 {
                clear_trim_handle_anims(ctx);
            }

            if normal_a > 0.01 {
                let shift_y = (1.0 - normal_a) * 4.0;
                let r = Rect::from_min_size(
                    pos2(bar_rect.min.x, bar_rect.min.y + shift_y),
                    vec2(bar_w, PLAYBACK_BAR_H),
                );
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
                child.set_clip_rect(bar_rect);
                child.multiply_opacity(normal_a);
                if normal_a < 0.5 {
                    deactivate(&mut child);
                }
                draw_normal_bar_contents(&mut child, state, r, alpha);
            }
            if trim_a > 0.01 {
                let shift_y = (1.0 - trim_a) * -4.0;
                let r = Rect::from_min_size(
                    pos2(bar_rect.min.x, bar_rect.min.y + shift_y),
                    vec2(bar_w, 136.0),
                );
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
                child.set_clip_rect(bar_rect);
                // Fade the entire trim UI once, including buttons with their own fill and text.
                child.multiply_opacity(trim_a * alpha);
                if trim_a < 0.5 {
                    deactivate(&mut child);
                }
                draw_trim_bar_contents(&mut child, state, r);
            }
        });

    ctx.data_mut(|d| {
        d.insert_temp(Id::new("osc_bar_rect"), bar_rect);
        d.insert_temp(Id::new("osc_bar_ready"), true);
    });
    is_hovered
}

fn note_control_click(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(Id::new("osc_control_click"), true));
}

/// A click on the timeline's empty track closes an open menu.
/// Button clicks are marked and leave the menu to that button.
fn dismiss_popover_on_bar_click(ctx: &egui::Context, state: &mut AppState) {
    if (state.active_popover == ActivePopover::None && !state.delete_confirm_open)
        || !state.is_video_view_active()
    {
        return;
    }
    let clicked = ctx.input(|i| i.pointer.primary_clicked());
    if !clicked {
        return;
    }
    let keep = ctx
        .data(|d| d.get_temp::<bool>(Id::new("osc_control_click")))
        .unwrap_or(false);
    if keep {
        return;
    }
    let ready = ctx
        .data(|d| d.get_temp::<bool>(Id::new("osc_bar_ready")))
        .unwrap_or(false);
    let Some(bar) = ctx.data(|d| d.get_temp::<Rect>(Id::new("osc_bar_rect"))) else {
        return;
    };
    if !ready {
        return;
    }
    let Some(pos) = ctx.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.hover_pos()))
    else {
        return;
    };
    // In a short window the popovers are pushed down over the bar (egui keeps areas on
    // screen), so only count the click when nothing is drawn over the bar at that spot.
    if bar.contains(pos) && !is_overlay_layer_at(ctx, pos) {
        state.active_popover = ActivePopover::None;
        state.player.trigger = None;
        state.delete_confirm_open = false;
    }
}

/// True when a popover or the delete confirmation is the topmost layer at `pos`.
fn is_overlay_layer_at(ctx: &egui::Context, pos: Pos2) -> bool {
    ctx.layer_id_at(pos)
        .is_some_and(|l| l.id == Id::new("osc_popover") || l.id == Id::new("delete_confirm"))
}

fn remember_trim_drag(ctx: &egui::Context, salt: &str, x: f32, idx: usize) {
    ctx.data_mut(|d| {
        d.insert_temp(Id::new((salt, "x")), x);
        d.insert_temp(Id::new((salt, "idx")), idx);
    });
}

fn trim_drag_index(
    ctx: &egui::Context,
    salt: &str,
    x: f32,
    width: f32,
    max_idx: f32,
    fallback: usize,
) -> usize {
    let origin_x = ctx
        .data(|d| d.get_temp::<f32>(Id::new((salt, "x"))))
        .unwrap_or(x);
    let origin_idx = ctx
        .data(|d| d.get_temp::<usize>(Id::new((salt, "idx"))))
        .unwrap_or(fallback);
    let delta = ((x - origin_x) / width.max(1.0)) * max_idx;
    (origin_idx as f32 + delta).round().clamp(0.0, max_idx) as usize
}

fn format_rate_badge(rate: f64) -> String {
    const KNOWN: &[(f64, &str)] = &[
        (0.25, "0.25X"),
        (0.5, "0.5X"),
        (0.75, "0.75X"),
        (1.0, "1.0X"),
        (1.25, "1.25X"),
        (1.5, "1.5X"),
        (2.0, "2.0X"),
        (3.0, "3.0X"),
    ];
    for &(known, label) in KNOWN {
        if (rate - known).abs() < 0.02 {
            return label.to_string();
        }
    }
    format!("{rate:.2}X")
}

/// Right-edge of the playback icon cluster, then the hairline gap, then the badge.
fn playback_speed_badge_x(inner_x1: f32, audio_only: bool) -> f32 {
    let count = if audio_only { 3.0 } else { 4.0 };
    let icons = count * H_BAR_BTN + (count - 1.0) * S_XS;
    inner_x1 + 5.0 - icons - 12.0 - SPEED_BADGE_W
}

/// Responsive layout for Playback bar row 3: keeps transport dead-center on normal windows,
/// and smoothly slides it into the available space between the volume slider and right-hand
/// utility cluster on narrow windows so controls never overlap (down to 480 px and below).
fn playback_row3_layout(
    inner_x0: f32,
    inner_x1: f32,
    bar_w: f32,
    audio_only: bool,
) -> (f32, f32, f32) {
    let right_start = playback_speed_badge_x(inner_x1, audio_only);
    let vol_btn_right = inner_x0 - 5.0 + H_BAR_BTN;
    let mut vol_w = (bar_w * 0.10).clamp(60.0, 112.0);
    let mut step_dx = 39.0_f32;
    let gap = 10.0_f32;

    let avail = |vw: f32| right_start - (vol_btn_right + 6.0 + vw);
    let needed = |dx: f32| (dx + H_BAR_BTN * 0.5) * 2.0 + gap * 2.0;
    if avail(vol_w) < needed(step_dx) {
        let deficit = needed(step_dx) - avail(vol_w);
        vol_w = (vol_w - deficit).max(36.0);
    }
    if avail(vol_w) < needed(step_dx) {
        let deficit = needed(step_dx) - avail(vol_w);
        step_dx = (step_dx - deficit * 0.5).max(31.0);
    }

    let left_end = vol_btn_right + 6.0 + vol_w;
    let half = step_dx + H_BAR_BTN * 0.5;
    let min_cx = left_end + gap + half;
    let max_cx = right_start - gap - half;
    let cx = if min_cx <= max_cx {
        ((inner_x0 + inner_x1) * 0.5).clamp(min_cx, max_cx)
    } else {
        (left_end + right_start) * 0.5
    };
    (vol_w, cx, step_dx)
}

struct TrimRow3Layout {
    in_w: f32,
    out_w: f32,
    /// IN and OUT without "SET".
    short_marks: bool,
    split: Rect,
    /// Leaves first when space runs out; the timeline and the list also add segments.
    add: Option<Rect>,
    delete: Rect,
    transport_cx: f32,
    step_dx: f32,
    speed_x: f32,
    done_w: f32,
    export_w: f32,
}

/// Responsive layout for Trim bar row 3: exact full dimensions at `inner_w >= 566 px`, then an
/// icon for SPLIT, then shorter marks, so nothing overlaps in a 480 px window. `y` is its top.
fn trim_row3_layout(inner_x0: f32, inner_x1: f32, y: f32) -> TrimRow3Layout {
    let inner_w = (inner_x1 - inner_x0).max(0.0);
    let split_label = inner_w >= TRIM_FULL_ROW_W;
    let short_marks = inner_w < TRIM_FULL_ROW_W - TRIM_SPLIT_W + H_BAR_BTN;
    let with_add = inner_w >= 444.0;
    // Everything that can give way does so at one pace, from the narrowest row that has all.
    let t = if short_marks {
        ((inner_w - 444.0) / 60.0).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let lerp = |a: f32, b: f32| a + (b - a) * t;

    let (in_w, out_w) = if short_marks {
        (lerp(36.0, 46.0), lerp(42.0, 52.0))
    } else {
        (TRIM_IN_W, TRIM_OUT_W)
    };
    let done_w = lerp(44.0, TRIM_DONE_W);
    let export_w = lerp(56.0, TRIM_EXPORT_W);
    let group_gap = lerp(6.0, TRIM_SPEED_GAP);
    let step_dx = lerp(33.0, 39.0);

    let mut x = inner_x0 + in_w + TRIM_BTN_GAP + out_w + group_gap;
    let mut slot = |w: f32| {
        let r = Rect::from_min_size(pos2(x, y), vec2(w, H_BAR_BTN));
        x += w + TRIM_BTN_GAP;
        r
    };
    let split = slot(if split_label { TRIM_SPLIT_W } else { H_BAR_BTN });
    let add = with_add.then(|| slot(H_BAR_BTN));
    let delete = slot(H_BAR_BTN);

    let speed_x = inner_x1 - (export_w + TRIM_BTN_GAP + done_w + group_gap + SPEED_BADGE_W);
    let left_end = delete.max.x;
    let half = step_dx + H_BAR_BTN * 0.5;
    let gap = lerp(6.0, 8.0);
    let min_cx = left_end + gap + half;
    let max_cx = speed_x - gap - half;
    let transport_cx = if min_cx <= max_cx {
        ((inner_x0 + inner_x1) * 0.5).clamp(min_cx, max_cx)
    } else {
        (left_end + speed_x) * 0.5
    };

    TrimRow3Layout {
        in_w,
        out_w,
        short_marks,
        split,
        add,
        delete,
        transport_cx,
        step_dx,
        speed_x,
        done_w,
        export_w,
    }
}

/// EXPORT, DONE, hairline, then the same badge, packed from the trim bar's right edge.
fn trim_speed_badge_x(inner_x0: f32, inner_x1: f32) -> f32 {
    trim_row3_layout(inner_x0, inner_x1, 0.0).speed_x
}

fn draw_speed_badge(ui: &mut egui::Ui, state: &mut AppState, rect: Rect, alpha: f32) {
    let ctx = ui.ctx().clone();
    let painter = ui.painter().clone();
    let active = state.active_popover == ActivePopover::Speed;
    let resp = ui
        .interact(rect, Id::new("osc_speed"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let ht = ease_hover(anim_bool(
        &ctx,
        Id::new("osc_spd_h"),
        resp.hovered() || resp.has_focus(),
        ICON_HOVER_SECS,
    ));
    if active {
        painter.rect_filled(
            rect,
            0.0,
            with_alpha(lerp_color(INVERT_BG, INVERT_BG_HOVER, ht), alpha),
        );
    } else if ht > 0.01 {
        painter.rect_filled(rect, 0.0, with_alpha(INVERT_BG, alpha * ht));
    }
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        format_rate_badge(state.snapshot.rate),
        mono(T_TEXT),
        if active {
            with_alpha(INVERT_FG, alpha)
        } else if (state.snapshot.rate - 1.0).abs() > 0.01 {
            lerp_color(with_alpha(ACCENT, alpha), with_alpha(INVERT_FG, alpha), ht)
        } else {
            lerp_color(
                with_alpha(INK_PRIMARY, alpha),
                with_alpha(INVERT_FG, alpha),
                ht,
            )
        },
    );
    artcraft_hover_tip(state, &ctx, &resp, "osc_speed", "PLAYBACK SPEED");
    if resp.clicked() {
        note_control_click(&ctx);
        if state.active_popover != ActivePopover::Speed {
            state.player.trigger = Some(resp.id);
            state.player.trigger_rect = Some(rect);
        }
        state.menu(ActivePopover::Speed);
    }
}

/// Keep the dim rule visible and sweep a highlight across it on hover or focus.
fn underline_text(painter: &egui::Painter, ink: Rect, bottom: f32, progress: f32, alpha: f32) {
    if !ink.is_positive() {
        return;
    }
    let ppp = painter.ctx().pixels_per_point();
    let y = (bottom * ppp).round() / ppp;
    let left = (ink.left() * ppp).round() / ppp;
    let right = (ink.right() * ppp).round() / ppp;
    let mut line = Rect::from_min_max(pos2(left, y - 1.0 / ppp), pos2(right, y));
    painter.rect_filled(line, 0.0, with_alpha(LINE_STRONG, alpha));
    let width = ((right - left) * progress * ppp).round() / ppp;
    if width > 0.0 {
        line.set_width(width);
        painter.rect_filled(line, 0.0, with_alpha(INK_PRIMARY, alpha));
    }
}

fn trim_spec(
    ui: &mut egui::Ui,
    state: &mut AppState,
    origin: Pos2,
    label: &str,
    value: &str,
    field: Option<usize>,
) -> f32 {
    let painter = ui.painter().clone();
    let font = mono(T_TEXT);
    let label_g = painter.layout_no_wrap(label.to_string(), font.clone(), INK_FAINT);
    let value_g = painter.layout_no_wrap(value.to_string(), font.clone(), INK_PRIMARY);
    let y = origin.y - label_g.size().y * 0.5;
    painter.galley(pos2(origin.x, y), label_g.clone(), INK_FAINT);
    let value_x = origin.x + label_g.size().x + 6.0;
    let width = value_x - origin.x + value_g.size().x;
    let Some(field) = field else {
        painter.galley(pos2(value_x, y), value_g, INK_PRIMARY);
        return width;
    };

    let id = Id::new(("trim_time", field));
    let rect = Rect::from_min_size(
        pos2(value_x, origin.y - 10.0),
        vec2(value_g.size().x + 3.0, 20.0),
    );
    let pre_focused = ui.memory(|m| m.has_focus(id));
    if pre_focused {
        painter.rect_filled(rect.expand2(vec2(4.0, 0.0)), 0.0, BG_SUNKEN);
    }
    let label_rect = Rect::from_min_max(pos2(origin.x, rect.top()), rect.left_bottom());
    let label_resp = ui
        .interact(label_rect, id.with("label"), Sense::click())
        .on_hover_cursor(CursorIcon::Text);
    let label_click = label_resp.clicked();
    let draft = &mut state.trim_time_edits[field];
    let mut text = draft.take().unwrap_or_else(|| value.to_owned());
    let mut edit = ui
        .allocate_new_ui(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                egui::TextEdit::singleline(&mut text)
                    .id(id)
                    .font(font)
                    .frame(false)
                    .margin(0.0)
                    .text_color(if pre_focused { INK_STRONG } else { INK_PRIMARY })
                    .desired_width(rect.width())
                    .vertical_align(Align::Center)
                    .show(ui)
            },
        )
        .inner;
    if label_click {
        edit.response.request_focus();
    }
    if label_click || edit.response.gained_focus() {
        state.cuts.error = None;
        use egui::text::{CCursor, CCursorRange};
        edit.state.cursor.set_char_range(Some(CCursorRange::two(
            CCursor::new(0),
            CCursor::new(text.chars().count()),
        )));
        edit.state.store(ui.ctx(), id);
    }
    let focused = edit.response.has_focus();
    let progress = ease_hover(anim_bool(
        ui.ctx(),
        id.with("underline"),
        focused || label_resp.hovered() || edit.response.hovered(),
        ICON_HOVER_SECS,
    ));
    if focused {
        let box_r = rect.expand2(vec2(4.0, 0.0));
        painter.rect_stroke(box_r, 0.0, Stroke::new(1.0_f32, ACCENT), StrokeKind::Inside);
    } else {
        let ink = edit
            .galley
            .mesh_bounds
            .translate(edit.galley_pos.to_vec2())
            .intersect(edit.text_clip_rect);
        underline_text(&painter, ink, ink.bottom() + 2.0, progress, 1.0);
        let tip = "TYPE A TIME";
        edit.response.clone().artcraft_tip(tip);
        label_resp.artcraft_tip(tip);
    }
    let cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
    if cancel {
        edit.response.surrender_focus();
    } else if focused {
        *draft = Some(text);
    } else if edit.response.lost_focus() && text != value {
        state.commit_trim_time(field == 1, &text);
    }
    width
}

/// Keep the final extension (including its dot) outside the rename target.
fn split_playback_title(title: &str) -> (&str, &str) {
    match std::path::Path::new(title).extension() {
        Some(ext) if !ext.is_empty() => title.split_at(title.len() - ext.len() - 1),
        _ => (title, ""),
    }
}

/// Only shorten the painted label. The rename editor reads the original path.
fn playback_title(
    painter: &egui::Painter,
    title: &str,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let layout = |text| painter.layout_no_wrap(text, mono(T_TEXT), INK_PRIMARY);
    let full = layout(title.to_owned());
    if full.size().x <= max_width {
        return full;
    }
    let available = max_width - layout("...".into()).size().x;
    let prefix: String = full.rows[0]
        .glyphs
        .iter()
        .take_while(|glyph| glyph.max_x() <= available)
        .map(|glyph| glyph.chr)
        .collect();
    layout(format!("{}...", prefix.trim_end_matches([' ', '.'])))
}

fn draw_normal_bar_contents(ui: &mut egui::Ui, state: &mut AppState, bar_rect: Rect, alpha: f32) {
    let ctx = ui.ctx().clone();
    let painter = ui.painter().clone();
    let pad_x = 18.0;
    let inner_x0 = bar_rect.min.x + pad_x;
    let inner_x1 = bar_rect.max.x - pad_x;
    let inner_w = inner_x1 - inner_x0;

    // Row 1 (22px): Clickable inline-editable uppercase monospace filename + folder counter
    // Symmetric vertical rhythm inside 108px: centers at y=22, 54, 86 (22 / 32 / 32 / 22).
    let meta_row = Rect::from_min_size(pos2(inner_x0, bar_rect.min.y + 11.0), vec2(inner_w, 22.0));
    let right_reserved = hud::metadata(ui, state, meta_row, alpha);
    // The delete button sits cleanly separated behind a centered hairline after the title.
    let delete_slot = 44.0;
    let max_title_w = (inner_w - right_reserved - delete_slot).max(80.0);

    let (stem, extension) = split_playback_title(&state.title_upper);
    const EXTENSION_GAP: f32 = 2.0;
    let suffix = painter.layout_no_wrap(extension.to_owned(), mono(T_TEXT), INK_FAINT);
    let ext_w = if extension.is_empty() {
        0.0
    } else {
        (EXTENSION_GAP + suffix.size().x).min(max_title_w - 80.0)
    };
    let draw_suffix = |x: f32| {
        if ext_w > 0.0 {
            let clip = Rect::from_min_size(pos2(x, meta_row.top()), vec2(ext_w, meta_row.height()));
            painter
                .with_clip_rect(clip)
                .galley_with_override_text_color(
                    pos2(
                        x + EXTENSION_GAP,
                        meta_row.center().y - suffix.size().y * 0.5,
                    ),
                    suffix.clone(),
                    with_alpha(INK_FAINT, alpha),
                );
        }
    };
    let label_width = ((inner_w * 0.5).min(300.0).min(max_title_w) - ext_w).max(80.0);
    let galley = playback_title(&painter, stem, label_width);

    if state.editing_title || state.title_edit_alpha > 0.01 {
        let ta = state.title_edit_alpha.clamp(0.0, 1.0);
        // Bound the editor before measuring its animation start. Long names
        // scroll inside the text field, including while the editor closes.
        let full_w = (max_title_w - ext_w).clamp(80.0, 420.0);
        let start_w = (galley.size().x + 12.0).clamp(80.0, full_w);
        let input_w = start_w + (full_w - start_w) * ta;
        let box_rect = Rect::from_min_size(
            pos2(meta_row.min.x, meta_row.center().y - 10.0),
            vec2(input_w, 20.0),
        );
        painter.rect_filled(box_rect, 0.0, with_alpha(BG_SUNKEN, alpha * ta));

        if state.editing_title {
            let inner = box_rect.shrink2(vec2(6.0, 0.0));
            let edit_id = Id::new("inline_title_edit");
            let mut edit_out = ui
                .allocate_new_ui(
                    egui::UiBuilder::new()
                        .max_rect(inner)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        egui::TextEdit::singleline(&mut state.title_edit_buf)
                            .id(edit_id)
                            .frame(false)
                            .text_color(INK_STRONG)
                            .font(mono(T_TEXT))
                            .desired_width(inner.width())
                            .vertical_align(Align::Center)
                            .show(ui)
                    },
                )
                .inner;
            if state.title_edit_just_opened {
                edit_out.response.request_focus();
                use egui::text::{CCursor, CCursorRange};
                let len = state.title_edit_buf.chars().count();
                edit_out
                    .state
                    .cursor
                    .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(len))));
                edit_out.state.store(&ctx, edit_id);
                state.title_edit_just_opened = false;
            }
            let enter = ctx.input(|i| i.key_pressed(egui::Key::Enter));
            let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            if esc {
                state.cancel_title_edit();
            } else if enter || edit_out.response.lost_focus() {
                state.commit_title_edit();
            }
        } else if !state.title_upper.is_empty() {
            // Smoothly settle title text back to left edge as edit box closes
            let title_clip =
                Rect::from_min_size(meta_row.min, vec2(max_title_w, meta_row.height()));
            let pos = pos2(
                meta_row.min.x + 6.0 * ta,
                meta_row.center().y - galley.size().y * 0.5,
            );
            painter
                .with_clip_rect(title_clip)
                .galley_with_override_text_color(
                    pos,
                    galley.clone(),
                    with_alpha(INK_PRIMARY, alpha),
                );
        }

        painter.rect_stroke(
            box_rect,
            0.0,
            Stroke::new(1.0_f32, with_alpha(ACCENT, alpha * ta)),
            StrokeKind::Inside,
        );
        let label_end = meta_row.left() + galley.size().x;
        let suffix_x = if state.editing_title {
            box_rect.right()
        } else {
            egui::lerp(label_end..=box_rect.right(), ta)
        };
        draw_suffix(suffix_x);
    } else if !state.title_upper.is_empty() {
        let hit_w = galley.size().x;
        let title_hit = Rect::from_min_size(meta_row.min, vec2(hit_w, meta_row.height()));
        let title_resp = ui
            .interact(title_hit, Id::new("osc_title_rename"), Sense::click())
            .on_hover_cursor(CursorIcon::Text);
        let title_ht = ease_hover(anim_bool(
            &ctx,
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
        let title_pos = pos2(meta_row.min.x, meta_row.center().y - galley.size().y * 0.5);
        painter
            .with_clip_rect(title_clip)
            .galley_with_override_text_color(title_pos, galley.clone(), title_col);
        // Include the full first and last character cells, even for narrow glyphs.
        let title_bounds = galley
            .rect
            .union(galley.mesh_bounds)
            .translate(title_pos.to_vec2())
            .intersect(title_clip);
        underline_text(
            &painter,
            title_bounds,
            title_bounds.bottom() + 2.0,
            title_ht,
            alpha,
        );
        artcraft_hover_tip(state, &ctx, &title_resp, "title_rename", "RENAME");
        if title_resp.clicked() {
            state.begin_title_edit();
        }

        draw_suffix(title_hit.right());

        // Delete: safely separated from the clickable rename stem by a dead-centered hairline (10px each side).
        let sep_x = (title_hit.right() + ext_w + 10.0).round() + 0.5;
        painter.line_segment(
            [
                pos2(sep_x, meta_row.center().y - 5.0),
                pos2(sep_x, meta_row.center().y + 5.0),
            ],
            Stroke::new(1.0_f32, with_alpha(LINE_SOLID, alpha)),
        );
        let del_rect =
            Rect::from_center_size(pos2(sep_x + 18.0, meta_row.center().y), vec2(20.0, 20.0));
        let del_resp = ui
            .interact(del_rect, Id::new("osc_delete_btn"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let del_ht = ease_hover(anim_bool(
            &ctx,
            Id::new("osc_delete_h"),
            del_resp.hovered() || state.delete_confirm_open,
            ICON_HOVER_SECS,
        ));
        let del_col = lerp_color(
            with_alpha(INK_MUTED, alpha),
            with_alpha(DANGER_RED, alpha),
            del_ht,
        );
        icons::paint_trash(&painter, del_rect.center(), 16.0, del_col);
        artcraft_hover_tip(
            state,
            &ctx,
            &del_resp,
            "osc_delete",
            if cfg!(windows) {
                "MOVE TO RECYCLE BIN"
            } else {
                "MOVE TO TRASH"
            },
        );
        if del_resp.clicked() {
            note_control_click(&ctx);
            if state.delete_confirm_open {
                state.cancel_delete();
            } else {
                state.request_delete_current();
            }
        }
    }
    // Row 2 (24px): Full dynamic-width seekbar dead-centered at bar_rect.center().y (y=54)
    let seek_strip = Rect::from_min_size(pos2(inner_x0, meta_row.max.y + 9.0), vec2(inner_w, 24.0));
    draw_artcraft_seekbar(ui, state, seek_strip, alpha);

    // Row 3 (28px): Transport & utility strip (center y=86, matching 22px bottom margin to top)
    let ctrl_row = Rect::from_min_size(
        pos2(inner_x0, seek_strip.max.y + 6.0),
        vec2(inner_w, H_BAR_BTN),
    );
    let cy = ctrl_row.center().y;

    // --- Center transport ---
    let (vol_w, cx, step_dx) =
        playback_row3_layout(inner_x0, inner_x1, bar_rect.width(), state.is_audio_only());
    let play_rect = Rect::from_center_size(pos2(cx, cy), vec2(34.0, H_BAR_BTN));
    let back_rect = Rect::from_center_size(pos2(cx - step_dx, cy), vec2(H_BAR_BTN, H_BAR_BTN));
    let fwd_rect = Rect::from_center_size(pos2(cx + step_dx, cy), vec2(H_BAR_BTN, H_BAR_BTN));

    let skip_secs = state.settings.skip_interval_secs.max(1);
    let back_resp = flat_icon_btn(ui, back_rect, "osc_back", alpha, false, |p, c, col| {
        icons::paint_time_jump(p, c, false, skip_secs, col);
    });
    artcraft_hover_tip(
        state,
        &ctx,
        &back_resp,
        "osc_back",
        &format!("BACK {skip_secs}S"),
    );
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
        state,
        &ctx,
        &play_resp,
        "osc_play",
        if is_playing { "PAUSE" } else { "PLAY" },
    );
    if play_resp.clicked() {
        state.toggle_play_pause();
    }

    let fwd_resp = flat_icon_btn(ui, fwd_rect, "osc_fwd", alpha, false, |p, c, col| {
        icons::paint_time_jump(p, c, true, skip_secs, col);
    });
    artcraft_hover_tip(
        state,
        &ctx,
        &fwd_resp,
        "osc_fwd",
        &format!("FORWARD {skip_secs}S"),
    );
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
        icons::paint_volume(
            p,
            c,
            16.0,
            state.snapshot.muted,
            state.volume_percent(),
            col,
        );
    });
    artcraft_hover_tip(
        state,
        &ctx,
        &mute_resp,
        "osc_mute",
        if state.snapshot.muted {
            "UNMUTE"
        } else {
            "MUTE"
        },
    );
    if mute_resp.clicked() {
        let next = !state.snapshot.muted;
        state.send_cmd(PlaybackCommand::SetMute(next));
    }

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
    // Handle click/drag BEFORE painting so volume changes start gliding on the exact same frame.
    if (vol_resp.drag_started() || vol_resp.dragged() || vol_resp.clicked())
        && let Some(pos) = vol_resp.interact_pointer_pos()
    {
        let frac = ((pos.x - vol_track.min.x) / vol_track.width()).clamp(0.0, 1.0);
        if state.snapshot.muted && frac > 0.0 {
            state.send_cmd(PlaybackCommand::SetMute(false));
        }
        state.set_volume_percent(
            f64::from(frac)
                * if state.settings.preferences.boost {
                    200.
                } else {
                    100.
                },
        );
    }
    let vol_active = vol_resp.hovered() || vol_resp.dragged();
    let vol_ht = ease_hover(anim_bool(
        &ctx,
        Id::new("osc_vol_ht"),
        vol_active,
        ICON_HOVER_SECS,
    ));
    let cur_vol_frac = if state.snapshot.muted {
        0.0
    } else {
        (state.volume_percent()
            / if state.settings.preferences.boost {
                200.
            } else {
                100.
            })
        .clamp(0.0, 1.0) as f32
    };
    let disp_vol_frac = smooth_scrubber(
        &ctx,
        Id::new("osc_vol_anim"),
        cur_vol_frac,
        if vol_dragged {
            SCRUBBER_TAU_DRAG
        } else {
            SCRUBBER_TAU_CLICK
        },
        false,
    );
    let vh = 2.5 + 1.5 * vol_ht;
    let vbar = Rect::from_min_size(
        pos2(vol_track.min.x, cy - vh * 0.5),
        vec2(vol_track.width(), vh),
    );
    painter.rect_filled(vbar, 0.0, with_alpha(LINE_STRONG, alpha * 0.7));
    if state.settings.preferences.boost {
        let half = vbar.width() * 0.5;
        let base_w = (vbar.width() * disp_vol_frac).min(half);
        painter.rect_filled(
            Rect::from_min_size(vbar.min, vec2(base_w, vh)),
            0.0,
            with_alpha(INK_STRONG, alpha),
        );
        if disp_vol_frac > 0.5 {
            let boost_w = vbar.width() * (disp_vol_frac - 0.5);
            painter.rect_filled(
                Rect::from_min_size(pos2(vbar.min.x + half, vbar.min.y), vec2(boost_w, vh)),
                0.0,
                with_alpha(ACCENT, alpha),
            );
        }
        // Crisp 100% unity notch at the midpoint so boost headroom is unmistakable.
        let notch_x = (vbar.min.x + half).round() + 0.5;
        painter.line_segment(
            [pos2(notch_x, cy - 4.5), pos2(notch_x, cy + 4.5)],
            Stroke::new(1.0_f32, with_alpha(INK_MUTED, alpha)),
        );
    } else {
        painter.rect_filled(
            Rect::from_min_size(vbar.min, vec2(vbar.width() * disp_vol_frac, vh)),
            0.0,
            with_alpha(INK_STRONG, alpha),
        );
    }
    let vx = vbar.min.x + vbar.width() * disp_vol_frac;
    let needle_h = 9.0 + 4.0 * vol_ht;
    let needle_col = if state.settings.preferences.boost && disp_vol_frac > 0.505 {
        ACCENT
    } else {
        INK_STRONG
    };
    painter.rect_filled(
        Rect::from_center_size(pos2(vx, cy), vec2(3.0, needle_h)),
        0.0,
        with_alpha(needle_col, alpha),
    );
    if vol_active {
        let pct = state.volume_percent().round() as i32;
        let vol_label = if state.snapshot.muted {
            "MUTE".to_string()
        } else if state.settings.preferences.boost && pct > 100 {
            format!("{pct}% BOOST")
        } else {
            format!("{pct}%")
        };
        let at = TipAt {
            rect: Rect::from_center_size(pos2(vx, cy), vec2(0.0, 8.0)),
            side: TipSide::Above,
            now: vol_dragged || vol_resp.is_pointer_button_down_on(),
        };
        hover_tip_at(&ctx, &vol_resp, at, || vol_label);
    }

    // --- Right utility controls (uniform 4px rhythm + subtle 1px hairline separator before Speed) ---
    let mut rx = inner_x1 + 5.0; // Glyph right edge aligns flush with duration & folder counter

    let fs_rect = Rect::from_min_size(
        pos2(rx - H_BAR_BTN, ctrl_row.min.y),
        vec2(H_BAR_BTN, H_BAR_BTN),
    );
    rx = fs_rect.min.x - S_XS;
    let fs_resp = flat_icon_btn(ui, fs_rect, "osc_fs", alpha, false, |p, c, col| {
        icons::paint_fullscreen(p, c, 16.0, state.is_fullscreen, col);
    });
    artcraft_hover_tip(
        state,
        &ctx,
        &fs_resp,
        "osc_fs",
        if state.is_fullscreen {
            "EXIT FULLSCREEN"
        } else {
            "FULLSCREEN"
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
    let set_active = state.settings_open;
    let set_resp = flat_icon_btn(
        ui,
        set_rect,
        "osc_settings",
        alpha,
        set_active,
        |p, c, col| {
            icons::paint_gear(p, c + egui::vec2(0.0, 0.5), 16.0, col);
        },
    );
    artcraft_hover_tip(state, &ctx, &set_resp, "osc_settings", "SETTINGS");
    if set_resp.clicked() {
        state.player.trigger = Some(set_resp.id);
        state.toggle_settings(None);
    }

    let sub_rect = Rect::from_min_size(
        pos2(rx - H_BAR_BTN, ctrl_row.min.y),
        vec2(H_BAR_BTN, H_BAR_BTN),
    );
    rx = sub_rect.min.x;
    let sub_active = state.active_popover == ActivePopover::Tracks;
    let sub_resp = flat_icon_btn(
        ui,
        sub_rect,
        "osc_tracks",
        alpha,
        sub_active,
        |p, c, col| {
            icons::paint_subtitles(p, c, 16.0, col);
        },
    );
    artcraft_hover_tip(state, &ctx, &sub_resp, "osc_tracks", "AUDIO & SUBTITLES");
    if sub_resp.clicked() {
        if state.active_popover != ActivePopover::Tracks {
            state.player.trigger = Some(sub_resp.id);
            state.player.trigger_rect = Some(sub_rect);
        }
        state.menu(ActivePopover::Tracks);
    }

    if !state.is_audio_only() {
        rx -= S_XS;
        let trim_rect = Rect::from_min_size(
            pos2(rx - H_BAR_BTN, ctrl_row.min.y),
            vec2(H_BAR_BTN, H_BAR_BTN),
        );
        rx = trim_rect.min.x;
        let trim_tip = if state.indexing_in_progress {
            "TRIM / INDEXING…"
        } else {
            "TRIM & EXPORT"
        };
        let trim_resp = flat_icon_btn(ui, trim_rect, "osc_trim_icon", alpha, false, |p, c, col| {
            icons::paint_scissors(p, c, 16.0, col);
        });
        artcraft_hover_tip(state, &ctx, &trim_resp, "osc_trim_icon", trim_tip);
        if trim_resp.clicked() {
            state.toggle_trim_mode();
        }
    }
    // Subtle vertical architectural hairline separating Speed badge from icon cluster
    let sep_x = (rx - 6.0).round() + 0.5;
    painter.line_segment(
        [pos2(sep_x, cy - 7.0), pos2(sep_x, cy + 7.0)],
        Stroke::new(1.0_f32, with_alpha(LINE_SOLID, alpha)),
    );

    let spd_rect = Rect::from_min_size(
        pos2(
            playback_speed_badge_x(inner_x1, state.is_audio_only()),
            ctrl_row.min.y,
        ),
        vec2(SPEED_BADGE_W, H_BAR_BTN),
    );
    draw_speed_badge(ui, state, spd_rect, alpha);
}

/// Width of the elapsed and duration columns. The minimums match the original `MM:SS` and
/// `H:MM:SS` slots; longer durations grow so `10:00:00` and beyond keep the same gap.
fn seek_time_columns(painter: &egui::Painter, dur: f64) -> (f32, f32) {
    let has_hours = dur >= 3600.0;
    let duration_label = format_secs_compact(dur);
    let measure = |text: String| {
        painter
            .layout_no_wrap(text, mono(T_TEXT), INK_PRIMARY)
            .size()
            .x
    };
    (
        measure(duration_label.clone()).max(if has_hours { 56.0 } else { 40.0 }),
        measure(format!("-{duration_label}")).max(if has_hours { 62.0 } else { 48.0 }),
    )
}

fn draw_artcraft_seekbar(ui: &mut egui::Ui, state: &mut AppState, rect: Rect, alpha: f32) {
    let ctx = ui.ctx().clone();
    let dur = state.snapshot.duration_secs.max(0.001);

    // Column width always reserves the leading `-` on the duration, so toggling remaining time
    // never shifts the seekbar or the cursor.
    let (left_w, right_w) = seek_time_columns(ui.painter(), dur);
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
    let frac = (state.playhead_position_secs() / dur).clamp(0.0, 1.0) as f32;
    let time_font = mono(T_TEXT);
    let time_col = with_alpha(INK_MUTED, alpha);

    let left_rect = Rect::from_min_size(rect.min, vec2(left_w, rect.height()));
    let l_time = ui
        .interact(left_rect, Id::new("osc_elapsed_goto"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let l_ht = ease_out_quad(anim_bool(
        &ctx,
        Id::new("osc_elapsed_h"),
        l_time.hovered() || state.active_popover == ActivePopover::Position,
        ICON_HOVER_SECS,
    ));
    let elapsed_galley = ui.painter().text(
        pos2(rect.min.x, cy),
        Align2::LEFT_CENTER,
        format_secs_compact(pos),
        time_font.clone(),
        lerp_color(
            with_alpha(INK_PRIMARY, alpha),
            with_alpha(INK_STRONG, alpha),
            l_ht,
        ),
    );
    if l_ht > 0.01 {
        underline_text(
            ui.painter(),
            elapsed_galley,
            elapsed_galley.bottom() + 2.0,
            l_ht,
            alpha,
        );
    }
    artcraft_hover_tip(state, &ctx, &l_time, "osc_elapsed", "GO TO POSITION");
    if l_time.clicked() {
        note_control_click(&ctx);
        if state.active_popover != ActivePopover::Position {
            state.player.trigger = Some(l_time.id);
            state.player.trigger_rect = Some(left_rect);
        }
        state.menu(ActivePopover::Position);
    }

    let right_rect = Rect::from_min_max(pos2(rect.max.x - right_w, rect.min.y), rect.max);
    let right_text = if state.show_remaining_time {
        format!("-{}", format_secs_compact((dur - pos).max(0.0)))
    } else {
        format_secs_compact(dur)
    };
    let r_time = ui
        .interact(right_rect, Id::new("osc_time_toggle"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let r_ht = ease_out_quad(anim_bool(
        &ctx,
        Id::new("osc_time_toggle_h"),
        r_time.hovered(),
        ICON_HOVER_SECS,
    ));
    let right_galley = ui.painter().text(
        pos2(rect.max.x, cy),
        Align2::RIGHT_CENTER,
        right_text,
        time_font,
        lerp_color(time_col, with_alpha(INK_STRONG, alpha), r_ht),
    );
    if r_ht > 0.01 {
        underline_text(
            ui.painter(),
            right_galley,
            right_galley.bottom() + 2.0,
            r_ht,
            alpha,
        );
    }
    artcraft_hover_tip(
        state,
        &ctx,
        &r_time,
        "osc_time_toggle",
        if state.show_remaining_time {
            "SHOW TOTAL"
        } else {
            "SHOW REMAINING"
        },
    );
    if r_time.clicked() {
        note_control_click(&ctx);
        state.show_remaining_time = !state.show_remaining_time;
    }

    let hovered = resp.hovered() || resp.dragged() || state.scrubbing_seek;
    let ht = ease_hover(anim_bool(
        &ctx,
        Id::new("osc_seek_ht"),
        hovered,
        HOVER_ANIM_SECS,
    ));
    let disp_frac = smooth_scrubber(
        &ctx,
        Id::new("timeline_playhead_anim"),
        frac,
        if state.scrubbing_seek {
            SCRUBBER_TAU_DRAG
        } else {
            SCRUBBER_TAU_CLICK
        },
        false,
    );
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
        Rect::from_min_size(bar_rect.min, vec2(bar_rect.width() * disp_frac, bar_h)),
        0.0,
        with_alpha(INK_STRONG, alpha),
    );

    // A–B Repeat visual highlight band and end brackets directly on the seekbar
    if let Some(a_secs) = state.player.repeat[0] {
        let af = (a_secs / dur).clamp(0.0, 1.0) as f32;
        let ax = bar_rect.min.x + bar_rect.width() * af;
        if let Some(b_secs) = state.player.repeat[1] {
            let bf = (b_secs / dur).clamp(f64::from(af), 1.0) as f32;
            let bx = bar_rect.min.x + bar_rect.width() * bf;
            let span_r = Rect::from_min_max(
                pos2(ax, bar_rect.min.y - 1.5),
                pos2(bx.max(ax + 2.0), bar_rect.max.y + 1.5),
            );
            painter.rect_filled(span_r, 0.0, with_alpha(ACCENT, alpha * 0.48));
            painter.rect_filled(
                Rect::from_center_size(pos2(bx, cy), vec2(2.0, 10.0)),
                0.0,
                with_alpha(ACCENT, alpha),
            );
        }
        painter.rect_filled(
            Rect::from_center_size(pos2(ax, cy), vec2(2.0, 10.0)),
            0.0,
            with_alpha(ACCENT, alpha),
        );
    }

    for ch in &state.snapshot.chapters {
        let cf = (ch.start_secs / dur).clamp(0.0, 1.0) as f32;
        if cf > 0.01 && cf < 0.99 {
            let x = (bar_rect.min.x + bar_rect.width() * cf).round() + 0.5;
            painter.line_segment(
                [pos2(x, bar_rect.min.y - 2.0), pos2(x, bar_rect.max.y + 2.0)],
                Stroke::new(1.0_f32, with_alpha(INK_MUTED, alpha * 0.72)),
            );
            painter.rect_filled(
                Rect::from_center_size(pos2(x, cy), vec2(2.0, bar_h)),
                0.0,
                with_alpha(BG_RAISED, alpha),
            );
        }
    }

    // Crisp animated ArtCraft vertical scrubber needle
    let knob_x = bar_rect.min.x + bar_rect.width() * disp_frac;
    let needle_h = 10.0 + 4.0 * ht;
    painter.rect_filled(
        Rect::from_center_size(pos2(knob_x, cy), vec2(3.0, needle_h)),
        0.0,
        with_alpha(INK_STRONG, alpha),
    );

    let tip_x_id = Id::new("osc_seek_tip_x");
    let show_tip = (resp.hovered() || state.scrubbing_seek)
        && !state.save_sheet_open
        && !state.settings_open
        && state.active_popover == ActivePopover::None;
    let pointer = resp.hover_pos().or_else(|| resp.interact_pointer_pos());
    if state.is_audio_only() {
        if show_tip && let Some(p) = pointer {
            let x = p.x.clamp(bar_rect.min.x, bar_rect.max.x);
            let at = TipAt {
                rect: Rect::from_center_size(pos2(x, cy), vec2(0.0, 12.0)),
                side: TipSide::Above,
                now: true,
            };
            let secs = f64::from((x - bar_rect.min.x) / bar_rect.width()) * dur;
            hover_tip_at(&ctx, &resp, at, || format_secs_compact(secs));
        }
        return;
    }
    if show_tip && let Some(hp) = pointer {
        ctx.data_mut(|d| d.insert_temp(tip_x_id, hp.x));
    }
    let tip_raw = anim_bool(
        &ctx,
        Id::new("osc_seek_tip_a"),
        show_tip,
        if show_tip { 0.055 } else { 0.095 },
    );
    let tip_a = if show_tip {
        ease_out_cubic(tip_raw)
    } else {
        ease_out_quad(tip_raw)
    } * alpha;
    if tip_a > 0.01
        && let Some(hx) = ctx.data(|d| d.get_temp::<f32>(tip_x_id))
    {
        let hf = ((hx - bar_rect.min.x) / bar_rect.width()).clamp(0.0, 1.0) as f64;
        hud::thumbnail(ui, state, hx, bar_rect.min.y - 12., hf * dur, tip_a, None);
    }
}

/// ArtCraft FilmCraft-inspired inline Trim bar with precision ruler ticks & inverted white Export CTA.
/// The segment's length in frames, next to its time.
fn duration_tip(state: &AppState) -> String {
    let frames = state.build_trim_selection().map_or(0, |s| s.frame_count());
    match frames {
        0 => String::new(),
        1 => "1 FRAME".into(),
        n => format!("{n} FRAMES"),
    }
}

/// What stands after IN and OUT.
#[derive(Clone, PartialEq)]
enum Readout {
    Empty,
    Duration,
    /// In full, and for narrow bars.
    Done(&'static str, &'static str),
    /// In full, for narrow bars, and the reason.
    Failed(String, &'static str, String),
}

impl Readout {
    const DONE: std::time::Duration = std::time::Duration::from_millis(1200);
    const FAILED: std::time::Duration = std::time::Duration::from_millis(4000);

    /// How the last frame capture ended, while that is news.
    fn capture(ctx: &egui::Context, state: &AppState) -> Option<Self> {
        let c = state.previews.captured?;
        let ttl = if c.failed { Self::FAILED } else { Self::DONE };
        let left = ttl.saturating_sub(c.at.elapsed());
        if left.is_zero() {
            return None;
        }
        ctx.request_repaint_after(left);
        Some(match (c.failed, c.copied) {
            (false, false) => Self::Done("FRAME SAVED", "SAVED"),
            (false, true) => Self::Done("FRAME COPIED", "COPIED"),
            (true, copied) => Self::Failed(
                if copied {
                    "COULDN'T COPY FRAME".into()
                } else {
                    "COULDN'T SAVE FRAME".into()
                },
                "FAILED",
                state
                    .player
                    .capture_error
                    .as_deref()
                    .unwrap_or_default()
                    .to_uppercase(),
            ),
        })
    }

    /// The one to draw on the way to `self`, and its opacity: the old one goes before the new
    /// one comes.
    fn swap(self, ctx: &egui::Context) -> (Self, f32) {
        let id = Id::new("trim_readout");
        let seen = seen_last_pass(ctx, id);
        let (mut shown, mut t) = ctx
            .data(|d| d.get_temp::<(Self, f32)>(id))
            .filter(|_| seen)
            .unwrap_or_else(|| (self.clone(), 1.0));
        let step = frame_dt(ctx, 0.033) / 0.08;
        if shown == self {
            t = (t + step).min(1.0);
        } else {
            t -= step;
            if t <= 0.0 || shown == Self::Empty {
                (shown, t) = (self, 0.0);
            }
        }
        if t < 1.0 {
            ctx.request_repaint();
        }
        ctx.data_mut(|d| d.insert_temp(id, (shown.clone(), t)));
        (shown, t)
    }
}

fn draw_trim_bar_contents(ui: &mut egui::Ui, state: &mut AppState, bar_rect: Rect) {
    let painter = ui.painter().clone();
    let pad_x = 18.0;
    let inner_x0 = bar_rect.min.x + pad_x;
    let inner_x1 = bar_rect.max.x - pad_x;
    let inner_w = inner_x1 - inner_x0;

    // Exact equal 14px vertical rhythm inside 136px: 14 + 24 (row1) + 14 + 28 (track) + 14 + 28 (row3) + 14
    let row1 = Rect::from_min_size(pos2(inner_x0, bar_rect.min.y + 14.0), vec2(inner_w, 24.0));
    let (in_str, out_str, len_str) = if state.trim_handles_placed()
        && let Some(idx) = &state.current_index
    {
        let origin = state.playback_origin_us;
        let in_us = crate::state::pb_micros(idx, state.trim_in_idx, origin).unwrap_or(0);
        let out_us = crate::state::pb_micros(idx, state.trim_out_idx, origin).unwrap_or(0);
        let excl_us = idx
            .exclusive_end(state.trim_out_idx)
            .map(|t| t.to_micros() - origin)
            .unwrap_or(out_us);
        (
            format_micros_hms_ms(in_us),
            format_micros_hms_ms(out_us),
            format_micros_hms_ms((excl_us - in_us).max(0)),
        )
    } else if let Some((in_s, out_s)) = state.trim_bounds_secs() {
        (
            format_micros_hms_ms((in_s * 1_000_000.0).round() as i64),
            format_micros_hms_ms((out_s * 1_000_000.0).round() as i64),
            format_micros_hms_ms(((out_s - in_s).max(0.0) * 1_000_000.0).round() as i64),
        )
    } else if state.snapshot.duration_secs > 0.05 {
        let end = format_micros_hms_ms((state.snapshot.duration_secs * 1_000_000.0).round() as i64);
        (format_micros_hms_ms(0), end.clone(), end)
    } else {
        ("—".into(), "—".into(), "—".into())
    };

    let indexing = state.indexing_in_progress || state.current_index.is_none();
    let actions = hud::trim_metadata(ui, state, row1, indexing);
    let index_label = if state.indexing_in_progress {
        "INDEXING FRAMES…"
    } else {
        "INDEX UNAVAILABLE"
    };
    let index_w = if indexing {
        painter
            .layout_no_wrap(index_label.to_string(), mono(T_TEXT), INK_MUTED)
            .size()
            .x
    } else {
        0.0
    };
    let specs_right = if indexing {
        row1.max.x - index_w - 12.0
    } else {
        row1.max.x - actions
    };
    let mut spec_x = row1.min.x;
    let separator = |x: f32, alpha: f32| {
        let sep = (x + 8.0).round() + 0.5;
        painter.line_segment(
            [
                pos2(sep, row1.center().y - 5.0),
                pos2(sep, row1.center().y + 5.0),
            ],
            Stroke::new(1.0_f32, with_alpha(LINE_SOLID, 0.9 * alpha)),
        );
    };
    for (i, (label, value)) in [("IN", in_str.as_str()), ("OUT", out_str.as_str())]
        .into_iter()
        .enumerate()
    {
        if spec_x >= specs_right {
            break;
        }
        if i > 0 {
            separator(spec_x, 1.0);
            spec_x += 16.0;
        }
        let field =
            (!indexing && state.trim_mode && state.trim_handles_placed() && !state.save_sheet_open)
                .then_some(i);
        spec_x += trim_spec(
            ui,
            state,
            pos2(spec_x, row1.center().y),
            label,
            value,
            field,
        );
    }

    let want = if let Some(note) = Readout::capture(ui.ctx(), state) {
        note
    } else if !indexing && let Some(err) = &state.cuts.error {
        let err = err.to_uppercase();
        Readout::Failed(err.clone(), "INVALID", err)
    } else if specs_right - spec_x >= 126.0 {
        Readout::Duration
    } else {
        Readout::Empty
    };
    let (shown, t) = want.clone().swap(ui.ctx());
    let slot = Rect::from_min_max(
        pos2((spec_x + 16.0).min(specs_right), row1.top()),
        pos2(specs_right, row1.bottom()),
    );
    const ICON: f32 = 14.0;
    if shown != Readout::Empty && slot.width() >= ICON {
        separator(spec_x, if want == Readout::Empty { t } else { 1.0 });
        let live = shown == want;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(slot));
        child.set_clip_rect(child.clip_rect().intersect(slot));
        child.multiply_opacity(t);
        let say = |ui: &egui::Ui, full: &str, short: &str, size: f32, ink: Color32| {
            let p = ui.painter();
            let mut text = p.layout_no_wrap(full.to_owned(), mono(size), ink);
            if text.size().x > slot.width() {
                text = p.layout_no_wrap(short.to_owned(), mono(size), ink);
            }
            if text.size().x > slot.width() {
                let r = Align2::LEFT_CENTER.anchor_size(slot.left_center(), vec2(ICON, ICON));
                if ink == DANGER_RED {
                    let c = r.center();
                    for y in [4.0, -4.0] {
                        let line = [c + vec2(-4.0, -y), c + vec2(4.0, y)];
                        p.line_segment(line, Stroke::new(1.4_f32, ink));
                    }
                } else {
                    icons::paint_capture(p, r.center(), ink, true);
                }
                return r;
            }
            let r = Align2::LEFT_CENTER.anchor_size(slot.left_center(), text.size());
            p.galley(r.min, text, ink);
            r.intersect(slot)
        };
        match shown {
            Readout::Empty => {}
            Readout::Duration => {
                let origin = pos2(slot.left(), row1.center().y);
                let w = trim_spec(&mut child, state, origin, "DUR", &len_str, None);
                if live && state.trim_handles_placed() {
                    let hit = Rect::from_min_size(slot.min, vec2(w, slot.height()));
                    let resp = ui.interact(hit, Id::new("trim_dur"), Sense::hover());
                    if resp.hovered() {
                        resp.artcraft_tip(duration_tip(state));
                    }
                }
            }
            Readout::Done(full, short) => {
                say(&child, full, short, T_TEXT, INK_MUTED);
            }
            Readout::Failed(full, short, reason) => {
                let r = say(&child, &full, short, T_TEXT, DANGER_RED);
                if live {
                    ui.interact(r, Id::new("mark_error"), Sense::hover())
                        .artcraft_tip(reason);
                }
            }
        }
    }
    if indexing {
        let status = painter.text(
            pos2(row1.max.x, row1.center().y),
            Align2::RIGHT_CENTER,
            index_label,
            mono(T_TEXT),
            if state.indexing_in_progress {
                INK_MUTED
            } else {
                DANGER_RED
            },
        );
        if !state.indexing_in_progress {
            ui.interact(status, Id::new("index_error"), Sense::hover())
                .artcraft_tip(
                    state
                        .cuts
                        .error
                        .as_deref()
                        .unwrap_or("REOPEN THE FILE")
                        .to_uppercase(),
                );
        }
    }

    // Row 2 (36px wrapper around the 28px visible track at y=52..80 -> exact 14px above & below track)
    let row2 = Rect::from_min_size(pos2(inner_x0, row1.max.y + 10.0), vec2(inner_w, 36.0));
    draw_artcraft_trim_timeline(ui, state, row2);

    // Row 3 (28px at y=94..122 -> exact 14px below track and 14px above bottom border)
    let ctx = ui.ctx().clone();
    let row3 = Rect::from_min_size(pos2(inner_x0, row2.max.y + 10.0), vec2(inner_w, H_BAR_BTN));
    let cy = row3.center().y;
    let layout = trim_row3_layout(inner_x0, inner_x1, row3.min.y);
    let cx = layout.transport_cx;
    let marks_ready = state.current_index.is_some();
    let is_playing = state.snapshot.state == PlaybackState::Playing;

    let in_rect = Rect::from_min_size(row3.min, vec2(layout.in_w, H_BAR_BTN));
    let out_rect = Rect::from_min_size(
        pos2(in_rect.max.x + TRIM_BTN_GAP, row3.min.y),
        vec2(layout.out_w, H_BAR_BTN),
    );
    let play_rect = Rect::from_center_size(pos2(cx, cy), vec2(34.0, H_BAR_BTN));
    let back_rect =
        Rect::from_center_size(pos2(cx - layout.step_dx, cy), vec2(H_BAR_BTN, H_BAR_BTN));
    let fwd_rect =
        Rect::from_center_size(pos2(cx + layout.step_dx, cy), vec2(H_BAR_BTN, H_BAR_BTN));
    let export_rect = Rect::from_min_size(
        pos2(row3.max.x - layout.export_w, row3.min.y),
        vec2(layout.export_w, H_BAR_BTN),
    );
    let done_rect = Rect::from_min_size(
        pos2(export_rect.min.x - TRIM_BTN_GAP - layout.done_w, row3.min.y),
        vec2(layout.done_w, H_BAR_BTN),
    );
    let speed_rect = Rect::from_min_size(
        pos2(layout.speed_x, row3.min.y),
        vec2(SPEED_BADGE_W, H_BAR_BTN),
    );

    let (in_label, out_label) = if layout.short_marks {
        ("IN", "OUT")
    } else {
        ("SET IN", "SET OUT")
    };
    let in_resp = artcraft_secondary_btn_at(ui, in_rect, "trim_set_in", in_label, marks_ready);
    artcraft_hover_tip(state, &ctx, &in_resp, "trim_set_in", "SET TRIM START");
    if in_resp.clicked() {
        state.set_trim_in_to_current();
    }
    let out_resp = artcraft_secondary_btn_at(ui, out_rect, "trim_set_out", out_label, marks_ready);
    artcraft_hover_tip(state, &ctx, &out_resp, "trim_set_out", "SET TRIM END");
    if out_resp.clicked() {
        state.set_trim_out_to_current();
    }

    // Segment tools, behind a hairline.
    let group_x = ((out_rect.max.x + layout.split.min.x) * 0.5).round() + 0.5;
    painter.line_segment(
        [pos2(group_x, cy - 7.0), pos2(group_x, cy + 7.0)],
        Stroke::new(1.0_f32, LINE_SOLID),
    );
    let can_split = marks_ready && state.can_split();
    let split = if layout.split.width() > H_BAR_BTN {
        artcraft_secondary_btn_at(ui, layout.split, "trim_split", "SPLIT", can_split)
    } else {
        artcraft_secondary_icon_btn_at(ui, layout.split, "trim_split", can_split, |p, r, fg| {
            icons::paint_split(p, r.center(), fg)
        })
    };
    artcraft_hover_tip(state, &ctx, &split, "trim_split", "SPLIT AT PLAYHEAD");
    if split.clicked() {
        state.split_segment();
    }
    if let Some(rect) = layout.add {
        let can_add = marks_ready && state.next_gap().is_some();
        let add = artcraft_secondary_icon_btn_at(ui, rect, "trim_add", can_add, |p, r, fg| {
            icons::paint_plus(p, r.center(), fg)
        });
        let tip = if can_add { "NEW SEGMENT" } else { "TRIM FIRST" };
        artcraft_hover_tip(state, &ctx, &add, "trim_add", tip);
        if add.clicked() {
            state.fill_next_gap();
        }
    }
    let can_delete = marks_ready && state.can_remove_segment();
    let delete =
        artcraft_secondary_icon_btn_at(ui, layout.delete, "trim_delete", can_delete, |p, r, fg| {
            icons::paint_trash(p, r.center(), 15.0, fg)
        });
    let tip = if can_delete {
        "DELETE SEGMENT"
    } else {
        "NEEDS TWO SEGMENTS"
    };
    artcraft_hover_tip(state, &ctx, &delete, "trim_delete", tip);
    if delete.clicked() {
        state.remove_segment(state.cuts.active);
    }

    let back_resp = flat_icon_btn(ui, back_rect, "trim_step_b", 1.0, false, |p, c, col| {
        icons::paint_frame_step(p, c, false, col);
    });
    artcraft_hover_tip(state, &ctx, &back_resp, "trim_step_b", "PREVIOUS FRAME");
    if back_resp.clicked() {
        state.step_frame(StepDirection::Backward);
    }
    let play_resp = flat_icon_btn(ui, play_rect, "trim_play", 1.0, false, |p, c, col| {
        if is_playing {
            icons::paint_pause(p, c, 16.0, col);
        } else {
            icons::paint_play(p, c, 17.0, col);
        }
    });
    artcraft_hover_tip(
        state,
        &ctx,
        &play_resp,
        "trim_play",
        if is_playing { "PAUSE" } else { "PLAY" },
    );
    if play_resp.clicked() {
        state.toggle_play_pause();
    }
    let fwd_resp = flat_icon_btn(ui, fwd_rect, "trim_step_f", 1.0, false, |p, c, col| {
        icons::paint_frame_step(p, c, true, col);
    });
    artcraft_hover_tip(state, &ctx, &fwd_resp, "trim_step_f", "NEXT FRAME");
    if fwd_resp.clicked() {
        state.step_frame(StepDirection::Forward);
    }

    draw_speed_badge(ui, state, speed_rect, 1.0);

    if artcraft_secondary_btn_at(ui, done_rect, "trim_done", "DONE", true).clicked() {
        state.toggle_trim_mode();
    }
    let can_export = marks_ready && !state.export_running;
    let export = artcraft_primary_btn_at(ui, export_rect, "trim_export", "EXPORT", can_export);
    artcraft_hover_tip(state, &ctx, &export, "trim_export", "EXPORT OPTIONS");
    if export.clicked() {
        state.open_save_sheet();
    }
}

fn draw_artcraft_trim_timeline(ui: &mut egui::Ui, state: &mut AppState, rect: Rect) {
    let handle_w = 11.0;
    let track_rect = Rect::from_min_max(
        pos2(rect.min.x, rect.center().y - 14.0),
        pos2(rect.max.x, rect.center().y + 14.0),
    );
    let ctx = ui.ctx().clone();
    let total_frames = state.current_index.as_ref().map(|i| i.len()).unwrap_or(0);
    let max_idx = total_frames.saturating_sub(1).max(1) as f32;
    let dur = state.snapshot.duration_secs.max(0.001);

    // Smoothly animate zoom/pan transitions (Ctrl+Scroll, Shift+Scroll, Fit Selection, Reset)
    // so both the timeline projection and the overview scrollbar resize & glide together.
    let (target_start, target_end) = state.cuts.viewport.unwrap_or((0., max_idx));
    let target_span = (target_end - target_start).max(1.);
    let target_lo_f = (target_start / max_idx).clamp(0.0, 1.0);
    let target_hi_f = (target_end / max_idx).clamp(target_lo_f, 1.0);
    let overview_dragging = ctx.dragged_id() == Some(Id::new("trim_overview"));
    let view_tau = if overview_dragging {
        SCRUBBER_TAU_DRAG
    } else {
        0.055
    };
    let disp_lo_f = smooth_scrubber(
        &ctx,
        Id::new("trim_view_lo_anim"),
        target_lo_f,
        view_tau,
        false,
    );
    let disp_hi_f = smooth_scrubber(
        &ctx,
        Id::new("trim_view_hi_anim"),
        target_hi_f,
        view_tau,
        false,
    )
    .max((disp_lo_f + 1.0 / max_idx).min(1.0));
    let view_start = disp_lo_f * max_idx;
    let view_end = disp_hi_f * max_idx;
    let span = (view_end - view_start).max(1.);
    let project = |i: usize| (i as f32 - view_start) / span;
    let project_norm = |norm: f32| (norm * max_idx - view_start) / span;
    let handle_centers = |in_f: f32, out_f: f32| -> (f32, f32) {
        let lo = track_rect.min.x + handle_w * 0.5;
        let hi = track_rect.max.x - handle_w * 0.5;
        let mut in_cx = (track_rect.min.x + track_rect.width() * in_f).clamp(lo, hi);
        let mut out_cx = (track_rect.min.x + track_rect.width() * out_f).clamp(lo, hi);
        if out_cx - in_cx < handle_w {
            let mid = (in_cx + out_cx) * 0.5;
            in_cx = (mid - handle_w * 0.5).clamp(lo, hi - handle_w);
            out_cx = (in_cx + handle_w).min(hi);
        }
        (in_cx, out_cx)
    };

    // --- 1. Process handle & track interactions BEFORE painting so handles, selection,
    //        and playhead update in lockstep on the exact same frame with zero jump! ---
    // Smooth IN/OUT in timeline space (0..=1 of full clip) and project through the live viewport
    // so zooming/panning never lags handles behind the timeline while handle edits glide smoothly.
    let (prev_in_norm, prev_out_norm) = if state.trim_handles_placed() && total_frames > 1 {
        let a = (state.trim_in_idx as f32 / max_idx).clamp(0.0, 1.0);
        let b = (state.trim_out_idx as f32 / max_idx).clamp(a, 1.0);
        (a, b)
    } else {
        (0.0, 1.0)
    };
    let prev_in_f = project_norm(prev_in_norm).clamp(0.0, 1.0);
    let prev_out_f = project_norm(prev_out_norm).clamp(prev_in_f, 1.0);
    let anim_in_norm = ctx
        .data(|d| d.get_temp::<f32>(Id::new("trim_in_anim")))
        .unwrap_or(prev_in_norm);
    let anim_out_norm = ctx
        .data(|d| d.get_temp::<f32>(Id::new("trim_out_anim")))
        .unwrap_or(prev_out_norm)
        .max(anim_in_norm);
    let anim_in_f = project_norm(anim_in_norm).clamp(0.0, 1.0);
    let anim_out_f = project_norm(anim_out_norm).clamp(anim_in_f, 1.0);
    let (hit_in_cx_t, hit_out_cx_t) = handle_centers(prev_in_f, prev_out_f);
    let (hit_in_cx_a, hit_out_cx_a) = handle_centers(anim_in_f, anim_out_f);
    let in_hit_rect = Rect::from_center_size(
        pos2(hit_in_cx_a, track_rect.center().y),
        vec2(handle_w, track_rect.height()),
    )
    .union(Rect::from_center_size(
        pos2(hit_in_cx_t, track_rect.center().y),
        vec2(handle_w, track_rect.height()),
    ))
    .expand2(vec2(4.0, 4.0));
    let out_hit_rect = Rect::from_center_size(
        pos2(hit_out_cx_a, track_rect.center().y),
        vec2(handle_w, track_rect.height()),
    )
    .union(Rect::from_center_size(
        pos2(hit_out_cx_t, track_rect.center().y),
        vec2(handle_w, track_rect.height()),
    ))
    .expand2(vec2(4.0, 4.0));

    // Register track first, handles after with click_and_drag so handles always win hits & clicks.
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
    let in_resp = ui
        .interact(
            if !(0.0..=1.0).contains(&project(state.trim_in_idx)) {
                Rect::NOTHING
            } else {
                in_hit_rect
            },
            Id::new("trim_in_handle"),
            Sense::click_and_drag(),
        )
        .on_hover_cursor(CursorIcon::ResizeHorizontal);
    let out_resp = ui
        .interact(
            if !(0.0..=1.0).contains(&project(state.trim_out_idx)) {
                Rect::NOTHING
            } else {
                out_hit_rect
            },
            Id::new("trim_out_handle"),
            Sense::click_and_drag(),
        )
        .on_hover_cursor(CursorIcon::ResizeHorizontal);

    // The segment or removed footage under the pointer. A gap offers its `+` above the track.
    let pointed = ctx
        .input(|i| i.pointer.hover_pos())
        .filter(|p| {
            track_rect.contains(*p)
                && ctx.layer_id_at(*p) == Some(ui.layer_id())
                && !in_resp.hovered()
                && !out_resp.hovered()
                && !state.dragging_trim_handle
                && state.trim_handles_placed()
        })
        .map(|p| {
            let f = ((p.x - track_rect.min.x) / track_rect.width()).clamp(0.0, 1.0);
            ((view_start + f * span).round() as usize).min(total_frames.saturating_sub(1))
        });
    let mut hover = segments::Hover::default();
    let mut add_resp = None;
    if let Some(frame) = pointed {
        hover.segment = state.cuts.segment_at(frame).map(|s| s.id);
        hover.gap = state
            .cuts
            .gaps(total_frames)
            .into_iter()
            .map(|(a, b)| [a, b])
            .find(|g| hover.segment.is_none() && (g[0]..=g[1]).contains(&frame));
        if let Some(rect) = hover
            .gap
            .and_then(|gap| segments::plate_rect(track_rect, gap, project))
        {
            add_resp = Some(
                ui.interact(rect, Id::new("trim_add_segment"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand),
            );
        }
    }

    let handle_claimed = in_resp.drag_started()
        || in_resp.dragged()
        || in_resp.drag_stopped()
        || in_resp.clicked()
        || out_resp.drag_started()
        || out_resp.dragged()
        || out_resp.drag_stopped()
        || out_resp.clicked();

    if in_resp.drag_started() {
        let x = ctx
            .input(|i| i.pointer.press_origin())
            .or_else(|| in_resp.interact_pointer_pos())
            .map(|p| p.x)
            .unwrap_or(hit_in_cx_t);
        remember_trim_drag(&ctx, "trim_in_drag", x, state.trim_in_idx);
        state.begin_scrub();
        state.dragging_trim_handle = true;
        if let Some(secs) = state
            .current_index
            .as_ref()
            .and_then(|i| crate::state::pb_secs(i, state.trim_in_idx, state.playback_origin_us))
        {
            state.scrub_preview_secs = secs;
            state.seek_display_lock = Some((secs, std::time::Instant::now()));
        }
    }
    if in_resp.dragged()
        && total_frames > 0
        && let Some(p) = in_resp.interact_pointer_pos()
    {
        let target = trim_drag_index(
            &ctx,
            "trim_in_drag",
            p.x,
            track_rect.width() * max_idx / span,
            max_idx,
            state.trim_in_idx,
        );
        state.drag_trim_in(target);
    }
    if in_resp.drag_stopped() {
        if ctx.input(|i| i.pointer.primary_clicked()) {
            note_control_click(&ctx);
        }
        let exact = state
            .current_index
            .as_ref()
            .and_then(|i| crate::state::pb_secs(i, state.trim_in_idx, state.playback_origin_us));
        state.end_scrub(exact);
    } else if in_resp.clicked() {
        note_control_click(&ctx);
        if let Some(exact) = state
            .current_index
            .as_ref()
            .and_then(|i| crate::state::pb_secs(i, state.trim_in_idx, state.playback_origin_us))
        {
            state.current_frame_idx = state.trim_in_idx;
            state.click_seek_timeline(exact);
        }
    }

    if out_resp.drag_started() {
        let x = ctx
            .input(|i| i.pointer.press_origin())
            .or_else(|| out_resp.interact_pointer_pos())
            .map(|p| p.x)
            .unwrap_or(hit_out_cx_t);
        remember_trim_drag(&ctx, "trim_out_drag", x, state.trim_out_idx);
        state.begin_scrub();
        state.dragging_trim_handle = true;
        if let Some(secs) = state
            .current_index
            .as_ref()
            .and_then(|i| crate::state::pb_secs(i, state.trim_out_idx, state.playback_origin_us))
        {
            state.scrub_preview_secs = secs;
            state.seek_display_lock = Some((secs, std::time::Instant::now()));
        }
    }
    if out_resp.dragged()
        && total_frames > 0
        && let Some(p) = out_resp.interact_pointer_pos()
    {
        let target = trim_drag_index(
            &ctx,
            "trim_out_drag",
            p.x,
            track_rect.width() * max_idx / span,
            max_idx,
            state.trim_out_idx,
        );
        state.drag_trim_out(target);
    }
    if out_resp.drag_stopped() {
        if ctx.input(|i| i.pointer.primary_clicked()) {
            note_control_click(&ctx);
        }
        let exact = state
            .current_index
            .as_ref()
            .and_then(|i| crate::state::pb_secs(i, state.trim_out_idx, state.playback_origin_us));
        state.end_scrub(exact);
    } else if out_resp.clicked() {
        note_control_click(&ctx);
        if let Some(exact) = state
            .current_index
            .as_ref()
            .and_then(|i| crate::state::pb_secs(i, state.trim_out_idx, state.playback_origin_us))
        {
            state.current_frame_idx = state.trim_out_idx;
            state.click_seek_timeline(exact);
        }
    }

    let trim_press_id = Id::new("trim_track_press_x");
    // Only kept footage plays: a click in a segment picks it, one in removed footage snaps to
    // the nearest edge.
    let target_at = |state: &AppState, px: f32| {
        let f = ((px - track_rect.min.x) / track_rect.width()).clamp(0.0, 1.0);
        let raw_idx = ((view_start + f * span).round() as usize).min(total_frames.max(1) - 1);
        let nearest = state.cuts.nearest(raw_idx);
        match nearest.filter(|_| state.trim_handles_placed()) {
            Some((id, frame)) => (Some(id), frame),
            None => (None, raw_idx),
        }
    };
    let secs_of = |state: &AppState, frame| {
        let index = state.current_index.as_ref()?;
        crate::state::pb_secs(index, frame, state.playback_origin_us)
    };
    let seek_trim_at = |state: &mut AppState, px: f32, is_drag: bool| {
        let f = ((px - track_rect.min.x) / track_rect.width()).clamp(0.0, 1.0);
        if total_frames > 0 {
            let (segment, idx) = target_at(state, px);
            if let Some(id) = segment
                && !is_drag
                && id != state.cuts.active
            {
                state.activate(id);
                state.recompute_export_plan();
            }
            if is_drag {
                state.seek_to_frame(idx, SeekMode::Keyframe);
            } else if let Some(secs) = secs_of(state, idx) {
                state.current_frame_idx = idx;
                state.click_seek_timeline(secs);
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
    if !handle_claimed {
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
                // Scrubbing may have crossed into another segment.
                if let Some((id, _)) = state
                    .playhead_frame()
                    .and_then(|frame| state.cuts.nearest(frame))
                    && id != state.cuts.active
                {
                    state.activate(id);
                    state.recompute_export_plan();
                }
            }
        } else if track_resp.clicked()
            && let Some(p) = track_resp.interact_pointer_pos()
        {
            seek_trim_at(state, p.x, false);
        }
    }

    // --- 2. Paint track, violet range, playhead, handles, and tooltips from updated state ---
    let painter = ui.painter();

    // Sunken #060607 technical well + crisp 1px border
    painter.rect_filled(track_rect, 0.0, BG_SUNKEN);
    painter.rect_stroke(
        track_rect,
        0.0,
        Stroke::new(1.0_f32, LINE_SOLID),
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
                1.0_f32,
                with_alpha(if major { LINE_STRONG } else { LINE }, 0.75),
            ),
        );
    }

    // Until the index places the handles, keep them on the whole clip.
    // Both indices start at 0, which would otherwise stack the end handle on 0:00.
    // Smooth in timeline space so zooming/panning keeps IN/OUT locked to their exact frames.
    let (in_norm, out_norm) = if state.trim_handles_placed() && total_frames > 1 {
        let a = (state.trim_in_idx as f32 / max_idx).clamp(0.0, 1.0);
        let b = (state.trim_out_idx as f32 / max_idx).clamp(a, 1.0);
        (a, b)
    } else {
        (0.0, 1.0)
    };
    let disp_in_norm = smooth_scrubber(
        &ctx,
        Id::new("trim_in_anim"),
        in_norm,
        if in_resp.dragged() {
            SCRUBBER_TAU_DRAG
        } else {
            SCRUBBER_TAU_CLICK
        },
        false,
    );
    let disp_out_norm = smooth_scrubber(
        &ctx,
        Id::new("trim_out_anim"),
        out_norm,
        if out_resp.dragged() {
            SCRUBBER_TAU_DRAG
        } else {
            SCRUBBER_TAU_CLICK
        },
        false,
    )
    .max(disp_in_norm);
    let raw_disp_in_f = project_norm(disp_in_norm);
    let raw_disp_out_f = project_norm(disp_out_norm);
    let disp_in_f = raw_disp_in_f.clamp(0.0, 1.0);
    let disp_out_f = raw_disp_out_f.clamp(disp_in_f, 1.0);

    let looks = segments::Looks::update(&ctx, state, Some(hover));
    let half_frame = 0.5 / max_idx;

    if !state.previews.peaks.is_empty() {
        let bins = &state.previews.peaks;
        for i in 0..(track_rect.width() / 2.) as usize {
            let x = track_rect.left() + i as f32 * 2. + 1.;
            let fraction =
                (view_start + span * (x - track_rect.left()) / track_rect.width()) / max_idx;
            let peak = bins[((fraction * bins.len() as f32) as usize).min(bins.len() - 1)];
            let h = 1. + 10. * (peak as f32 / 255.).sqrt();
            painter.line_segment(
                [
                    pos2(x, track_rect.center().y - h),
                    pos2(x, track_rect.center().y + h),
                ],
                Stroke::new(
                    1.0_f32,
                    with_alpha(INK_MUTED, looks.wave(fraction, half_frame)),
                ),
            );
        }
    }
    let zoomed = state.cuts.viewport.is_some();
    let overview_a = ease_out_cubic(anim_bool(&ctx, Id::new("trim_overview_vis"), zoomed, 0.135));
    if overview_a > 0.01 {
        let overview = Rect::from_min_size(
            track_rect.left_bottom() + vec2(0., 5.5),
            vec2(track_rect.width(), 3.),
        );
        let response = ui
            .interact(
                overview.expand2(vec2(0., 3.)),
                Id::new("trim_overview"),
                if zoomed {
                    Sense::click_and_drag()
                } else {
                    Sense::hover()
                },
            )
            .on_hover_cursor(CursorIcon::Grab);
        let ov_ht = ease_hover(anim_bool(
            &ctx,
            Id::new("trim_overview_h"),
            zoomed && (response.hovered() || response.dragged()),
            HOVER_ANIM_SECS,
        ));
        let thumb_rect = Rect::from_min_max(
            pos2(
                overview.left() + disp_lo_f * overview.width(),
                overview.top(),
            ),
            pos2(
                overview.left() + disp_hi_f * overview.width(),
                overview.bottom(),
            ),
        );
        painter.rect_filled(overview, 0., with_alpha(LINE_SOLID, overview_a));
        painter.rect_filled(
            thumb_rect,
            0.,
            with_alpha(lerp_color(INK_MUTED, INK_PRIMARY, ov_ht), overview_a),
        );
        let grab_id = Id::new("trim_overview_grab");
        if zoomed {
            if response.drag_started() {
                let press_x = ctx
                    .input(|i| i.pointer.press_origin())
                    .or_else(|| response.interact_pointer_pos())
                    .map(|p| p.x);
                let target_thumb_left = overview.left() + target_lo_f * overview.width();
                let target_thumb_right = overview.left() + target_hi_f * overview.width();
                let grab_offset_px = match press_x {
                    Some(px) if px >= target_thumb_left - 3.0 && px <= target_thumb_right + 3.0 => {
                        px - target_thumb_left
                    }
                    _ => (target_thumb_right - target_thumb_left) * 0.5,
                };
                ctx.data_mut(|d| d.insert_temp(grab_id, grab_offset_px));
            }
            if response.dragged()
                && let Some(p) = response.interact_pointer_pos()
            {
                let grab_offset_px = ctx
                    .data(|d| d.get_temp::<f32>(grab_id))
                    .unwrap_or((target_hi_f - target_lo_f) * overview.width() * 0.5);
                let left = ((p.x - grab_offset_px - overview.left()) / overview.width() * max_idx)
                    .clamp(0., (max_idx - target_span).max(0.));
                state.cuts.viewport = Some((left, left + target_span));
            } else if response.clicked()
                && let Some(p) = response.interact_pointer_pos()
            {
                let left = ((p.x - overview.left()) / overview.width() * max_idx
                    - target_span / 2.)
                    .clamp(0., (max_idx - target_span).max(0.));
                state.cuts.viewport = Some((left, left + target_span));
            }
            if response.drag_stopped() {
                ctx.data_mut(|d| d.remove::<f32>(grab_id));
            }
        }
    }
    // Kept footage in the violet of the app icon, the active segment brightest. Until the index
    // arrives, the whole clip.
    if looks.list.is_empty() {
        painter.rect_filled(track_rect, 0.0, with_alpha(ACCENT, 0.30));
        for y in [track_rect.min.y + 1.0, track_rect.max.y - 1.0] {
            painter.line_segment(
                [pos2(track_rect.min.x, y), pos2(track_rect.max.x, y)],
                Stroke::new(2.0_f32, ACCENT),
            );
        }
    } else {
        segments::paint(
            painter,
            track_rect,
            &looks,
            half_frame,
            handle_w,
            project_norm,
        );
    }

    // Playhead vertical indicator smoothed in timeline space so zooming/panning never lags it.
    let play_norm = state
        .current_index
        .as_ref()
        .and_then(|idx| {
            crate::state::frame_at(
                idx,
                state.playhead_position_secs(),
                state.playback_origin_us,
            )
        })
        .map(|i| (i as f32 / max_idx).clamp(0.0, 1.0))
        .unwrap_or_else(|| (state.playhead_position_secs() / dur).clamp(0.0, 1.0) as f32);
    let disp_play_norm = smooth_scrubber(
        &ctx,
        Id::new("timeline_playhead_anim"),
        play_norm,
        if state.dragging_trim_handle {
            SCRUBBER_TAU_DRAG
        } else {
            SCRUBBER_TAU_CLICK
        },
        false,
    );
    let disp_play_f = project_norm(disp_play_norm);
    let play_visible = (0.0..=1.0).contains(&disp_play_f);
    let track_active = (track_resp.hovered() && !in_resp.hovered() && !out_resp.hovered())
        || (state.dragging_trim_handle && !in_resp.dragged() && !out_resp.dragged());
    let track_ht = ease_hover(anim_bool(
        &ctx,
        Id::new("trim_track_ht"),
        track_active,
        HOVER_ANIM_SECS,
    ));
    // Its whole width stays inside the track, also at the first and last frame.
    let play_w = 1.8 + 0.8 * track_ht;
    let play_x = (track_rect.min.x + track_rect.width() * disp_play_f.clamp(0.0, 1.0)).clamp(
        track_rect.min.x + play_w * 0.5,
        track_rect.max.x - play_w * 0.5,
    );
    if play_visible {
        painter.line_segment(
            [
                pos2(play_x, track_rect.min.y - 3.0 - track_ht),
                pos2(play_x, track_rect.max.y + 3.0 + track_ht),
            ],
            Stroke::new(play_w, INK_STRONG),
        );
    }
    // Keep handles separable even when IN and OUT sit very close together!
    let (in_cx, out_cx) = handle_centers(disp_in_f, disp_out_f);

    // Sharp inverted white IN handle
    let in_handle = Rect::from_center_size(
        pos2(in_cx, track_rect.center().y),
        vec2(handle_w, track_rect.height()),
    );
    // A handle gliding past the pointer to another segment is not being pointed at.
    let settled =
        |shown: f32, to: f32| (shown - to).abs() * max_idx / span * track_rect.width() < handle_w;
    let in_active = in_resp.dragged() || in_resp.hovered() && settled(disp_in_norm, in_norm);
    let in_ht = ease_hover(anim_bool(
        &ctx,
        Id::new("trim_in_ht"),
        in_active,
        HOVER_ANIM_SECS,
    ));
    let in_tip_show = in_active && !state.save_sheet_open && !out_resp.hovered();
    let in_tip_raw = anim_bool(
        &ctx,
        Id::new("trim_in_tip_a"),
        in_tip_show,
        if in_tip_show { 0.055 } else { 0.095 },
    );
    let in_tip_a = if in_tip_show {
        ease_out_cubic(in_tip_raw)
    } else {
        ease_out_quad(in_tip_raw)
    };
    if (0.0..=1.0).contains(&raw_disp_in_f) {
        let in_col = lerp_color(INVERT_BG, INK_STRONG, in_ht);
        painter.rect_filled(in_handle, 0.0, in_col);
        painter.line_segment(
            [
                pos2(in_handle.center().x, in_handle.min.y + 8.0),
                pos2(in_handle.center().x, in_handle.max.y - 8.0),
            ],
            Stroke::new(1.5_f32, INVERT_FG),
        );
        if in_tip_a > 0.01
            && let Some(us) = state.current_index.as_ref().and_then(|i| {
                crate::state::pb_micros(i, state.trim_in_idx, state.playback_origin_us)
            })
        {
            hud::thumbnail(
                ui,
                state,
                in_cx,
                track_rect.min.y - 10.,
                us as f64 / 1e6,
                in_tip_a,
                Some("IN"),
            );
        }
    }
    // Sharp inverted white OUT handle
    let out_handle = Rect::from_center_size(
        pos2(out_cx, track_rect.center().y),
        vec2(handle_w, track_rect.height()),
    );
    let out_active = out_resp.dragged() || out_resp.hovered() && settled(disp_out_norm, out_norm);
    let out_ht = ease_hover(anim_bool(
        &ctx,
        Id::new("trim_out_ht"),
        out_active,
        HOVER_ANIM_SECS,
    ));
    let out_tip_show = out_active && !state.save_sheet_open && !in_resp.hovered();
    let out_tip_raw = anim_bool(
        &ctx,
        Id::new("trim_out_tip_a"),
        out_tip_show,
        if out_tip_show { 0.055 } else { 0.095 },
    );
    let out_tip_a = if out_tip_show {
        ease_out_cubic(out_tip_raw)
    } else {
        ease_out_quad(out_tip_raw)
    };
    if (0.0..=1.0).contains(&raw_disp_out_f) {
        let out_col = lerp_color(INVERT_BG, INK_STRONG, out_ht);
        painter.rect_filled(out_handle, 0.0, out_col);
        painter.line_segment(
            [
                pos2(out_handle.center().x, out_handle.min.y + 8.0),
                pos2(out_handle.center().x, out_handle.max.y - 8.0),
            ],
            Stroke::new(1.5_f32, INVERT_FG),
        );
        if out_tip_a > 0.01
            && let Some(us) = state.current_index.as_ref().and_then(|i| {
                crate::state::pb_micros(i, state.trim_out_idx, state.playback_origin_us)
            })
        {
            hud::thumbnail(
                ui,
                state,
                out_cx,
                track_rect.min.y - 10.,
                us as f64 / 1e6,
                out_tip_a,
                Some("OUT"),
            );
        }
    }
    segments::add_plates(ui, state, track_rect, &looks, add_resp.as_ref(), project);
    if track_resp.hovered()
        && !in_resp.hovered()
        && !out_resp.hovered()
        && !state.dragging_trim_handle
        && add_resp.as_ref().is_none_or(|r| !r.hovered())
    {
        if let Some(p) = track_resp.hover_pos()
            && let (_, frame) = target_at(state, p.x)
            && let Some(secs) = secs_of(state, frame)
        {
            state.hover_timeline(secs);
        }
        artcraft_hover_tip(
            state,
            &ctx,
            &track_resp,
            "trim_track_help",
            &format!(
                "{} TO ZOOM",
                crate::input::display("Ctrl+scroll").to_uppercase()
            ),
        );
    }
    // A name left open when the list goes away is kept.
    if state.cuts.renaming.is_some() && state.active_popover != ActivePopover::Segments {
        state.finish_segment_name();
    }
}

// Reset both the offset and any remaining kinetic or keyboard scroll on entry.
fn menu_scroll(ui: &egui::Ui, salt: impl std::hash::Hash, reset: bool) -> egui::ScrollArea {
    let id = ui.make_persistent_id(Id::new(&salt));
    if reset {
        egui::scroll_area::State::default().store(ui.ctx(), id);
    }
    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(Id::new("last_menu_scroll"), id);
        d.get_temp_mut_or_default::<Vec<Id>>(Id::new("menu_scrolls"))
            .push(id);
    });
    egui::ScrollArea::vertical().id_salt(salt)
}

fn draw_active_popover(
    ctx: &egui::Context,
    state: &mut AppState,
    screen: Rect,
    pointer_pos: Option<Pos2>,
) -> bool {
    let pop_kind = state.rendered_popover;
    if pop_kind == ActivePopover::Info {
        return diagnostics::draw(ctx, state, screen, pointer_pos);
    }
    if pop_kind == ActivePopover::ContextMenu {
        return context_menu::draw(ctx, state, screen, pointer_pos);
    }
    let pop_w = match pop_kind {
        ActivePopover::Speed => 228.0,
        ActivePopover::Tracks => 300.0,
        ActivePopover::Frame => 228.,
        ActivePopover::None => return false,
        ActivePopover::Quick => {
            if screen.width() < 520. {
                408.
            } else {
                448.
            }
        }
        ActivePopover::Folder | ActivePopover::Queue | ActivePopover::Segments => 360.,
        _ => 324.,
    };
    let pop_w = f32::min(pop_w, screen.width() - 2. * POPOVER_SCREEN_MARGIN - 30.).floor();
    let a = state.popover_alpha.clamp(0.0, 1.0);
    let interactive = state.active_popover == pop_kind && !state.save_sheet_open;
    let slide_y = (1.0 - a) * 6.0;

    let bar = docked_bar(screen, state.trim_anim);
    let (bar_left, bar_right) = (bar.left(), bar.right());
    let inner_x0 = bar_left + 18.0;
    let inner_x1 = bar_right - 18.0;
    let badge_x = if state.trim_anim > 0.5 {
        trim_speed_badge_x(inner_x0, inner_x1)
    } else {
        playback_speed_badge_x(inner_x1, state.is_audio_only())
    };
    let bottom_y = bar.top() - S_SM + slide_y;

    // Anchor each popover over its frozen rendered trigger button (clamped cleanly inside
    // bar_right and screen margins) using a single stable LEFT_BOTTOM pivot so closing
    // or switching popovers never glitches horizontally.
    // Total outer frame width = 14 (left) + pop_w + 10 (gutter) + 4 (right) + 2 (1px strokes) = pop_w + 30.
    let frame_outer_w = pop_w + 30.0;
    let min_x = screen.min.x + POPOVER_SCREEN_MARGIN;
    let max_x = (screen.max.x - frame_outer_w - POPOVER_SCREEN_MARGIN).max(min_x);
    let bar_max_x = (bar_right - frame_outer_w).clamp(min_x, max_x);
    let base_x = if let Some(tr) = state.player.rendered_trigger_rect {
        (tr.center().x - frame_outer_w * 0.5).clamp(min_x, bar_max_x)
    } else if pop_kind == ActivePopover::Speed {
        (badge_x + SPEED_BADGE_W * 0.5 - frame_outer_w * 0.5).clamp(min_x, max_x)
    } else {
        bar_max_x
    };
    let anchor = pos2(base_x.round(), bottom_y);
    let constrain_rect = Rect::from_min_max(
        pos2(screen.min.x, screen.min.y + POPOVER_SCREEN_MARGIN),
        pos2(screen.max.x, screen.max.y - POPOVER_SCREEN_MARGIN),
    )
    // A page as tall as the window rests against its top, and still has to move.
    .translate(vec2(0.0, slide_y));

    let mut hovered = false;
    let area = Id::new("osc_popover");
    let size_before = ctx.memory(|m| m.area_rect(area)).map(|r| r.size());
    let shown = egui::Area::new(area)
        .fade_in(false)
        .pivot(Align2::LEFT_BOTTOM)
        .fixed_pos(anchor)
        .interactable(interactive)
        .order(Order::Tooltip)
        .constrain_to(constrain_rect)
        .show(ctx, |ui| {
            ui.multiply_opacity(a);
            if !interactive {
                deactivate(ui)
            }
            // Carve SCROLL_GUTTER (10px) from the right 14px margin so scrollbars sit cleanly
            // outside all content borders without resizing menus or inner controls!
            // Popovers starting with a bordered `page_header` get exact 14px top margin;
            // popovers starting with a text `draw_section_header` get 12px (+2px cap inset = 14px).
            let starts_with_box = pop_kind == ActivePopover::Segments
                || (state.trim_mode
                    && matches!(pop_kind, ActivePopover::Quick | ActivePopover::Queue));
            let frame = egui::Frame::NONE
                .fill(BG_RAISED)
                .stroke(Stroke::new(1.0_f32, LINE_STRONG))
                .corner_radius(CornerRadius::same(0))
                .inner_margin(egui::Margin {
                    left: 14,
                    right: 4,
                    top: if starts_with_box { 14 } else { 12 },
                    bottom: 14,
                });
            let resp = frame.show(ui, |ui| {
                ui.set_width(pop_w + SCROLL_GUTTER);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                let max_height = (screen.height() - 2. * POPOVER_SCREEN_MARGIN - 30.).max(96.);
                ui.set_max_height(max_height.min(500.));
                let reset = interactive && state.player.reset_menu_scroll == Some(pop_kind);
                if reset {
                    state.player.reset_menu_scroll = None;
                }
                // Keep the back action and commit button pinned on short displays, while letting
                // normal windows show the entire Quick Export form with zero scrolling.
                if pop_kind == ActivePopover::Quick {
                    if state.trim_mode {
                        menus::page_header(ui, state, "QUICK EXPORT", pop_w, ActivePopover::Cuts);
                    } else {
                        draw_section_header(ui, 1, "QUICK EXPORT", None, pop_w);
                        ui.add_space(10.0);
                    }
                    let remaining = max_height - if state.trim_mode { 36. } else { 26. };
                    forms::quick(ui, state, pop_w, remaining.clamp(60., 440.), reset);
                    return;
                }
                menu_scroll(ui, ("menu_scroll", pop_kind as u8), reset)
                    .auto_shrink([false, true])
                    .max_height(max_height.min(480.))
                    .show(ui, |ui| {
                        ui.set_max_width(pop_w);
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        match pop_kind {
                            ActivePopover::Speed => {
                                draw_section_header(ui, 1, "PLAYBACK SPEED", None, pop_w);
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
                                    Stroke::new(1.0_f32, LINE_SOLID),
                                    StrokeKind::Inside,
                                );

                                let inner_w = grid_rect.width() - 2.0;
                                let mid_y = (grid_rect.min.y + cell_h).round();
                                for (r_idx, row) in rows.iter().enumerate() {
                                    let y0 = if r_idx == 0 {
                                        grid_rect.min.y + 1.0
                                    } else {
                                        mid_y
                                    };
                                    let y1 = if r_idx == 1 {
                                        grid_rect.max.y - 1.0
                                    } else {
                                        mid_y
                                    };
                                    for (c_idx, &(rate, lbl)) in row.iter().enumerate() {
                                        let x0 = grid_rect.min.x
                                            + 1.0
                                            + (inner_w * c_idx as f32 / 4.0).round();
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
                                        let ht = ease_hover(anim_bool(
                                            ui.ctx(),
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
                                            p.rect_filled(
                                                cell,
                                                0.0,
                                                lerp_color(BG_SUNKEN, INVERT_BG, ht),
                                            );
                                        }
                                        p.text(
                                            cell.center(),
                                            Align2::CENTER_CENTER,
                                            lbl,
                                            mono(T_TEXT),
                                            if selected {
                                                INVERT_FG
                                            } else {
                                                lerp_color(INK_PRIMARY, INVERT_FG, ht)
                                            },
                                        );
                                        if resp.clicked() {
                                            state.send_cmd(PlaybackCommand::SetRate(rate));
                                            state.active_popover = ActivePopover::None;
                                        }
                                    }
                                }
                                // Paint internal 1px hairlines AFTER cell fills so active/hover cells never dim them.
                                p.line_segment(
                                    [
                                        pos2(grid_rect.min.x + 1.0, mid_y + 0.5),
                                        pos2(grid_rect.max.x - 1.0, mid_y + 0.5),
                                    ],
                                    Stroke::new(1.0_f32, LINE_SOLID),
                                );
                                for c_idx in 1..4 {
                                    let vx = (grid_rect.min.x
                                        + 1.0
                                        + (inner_w * c_idx as f32 / 4.0).round())
                                        + 0.5;
                                    p.line_segment(
                                        [
                                            pos2(vx, grid_rect.min.y + 1.0),
                                            pos2(vx, grid_rect.max.y - 1.0),
                                        ],
                                        Stroke::new(1.0_f32, LINE_SOLID),
                                    );
                                }

                                // Fine-control stepper (-0.1 / Reset 1.0X / +0.1) matching [ / ] keys
                                ui.add_space(S_SM);
                                let (fine, _) =
                                    ui.allocate_exact_size(vec2(pop_w, H_BAR_BTN), Sense::hover());
                                let step_w = 56.0;
                                let mid_w = (pop_w - step_w * 2.0 - S_XS * 2.0).max(60.0);
                                let r_dec = Rect::from_min_size(fine.min, vec2(step_w, H_BAR_BTN));
                                let r_mid = Rect::from_min_size(
                                    pos2(r_dec.max.x + S_XS, fine.min.y),
                                    vec2(mid_w, H_BAR_BTN),
                                );
                                let r_inc = Rect::from_min_size(
                                    pos2(r_mid.max.x + S_XS, fine.min.y),
                                    vec2(step_w, H_BAR_BTN),
                                );
                                if artcraft_secondary_btn_at(ui, r_dec, "spd_dec", "−0.1", true)
                                    .clicked()
                                {
                                    let next = (state.snapshot.rate - 0.1).clamp(0.1, 8.0);
                                    state.send_cmd(PlaybackCommand::SetRate(next));
                                }
                                let non_default = (state.snapshot.rate - 1.0).abs() > 0.01;
                                let rate_txt = format_rate_badge(state.snapshot.rate);
                                if artcraft_secondary_icon_btn_at(
                                    ui,
                                    r_mid,
                                    "spd_reset",
                                    non_default,
                                    |p, r, fg| {
                                        if non_default {
                                            let g = p.layout_no_wrap(
                                                rate_txt.clone(),
                                                mono(T_TEXT),
                                                fg,
                                            );
                                            let total = g.size().x + 6.0 + 11.0;
                                            let x0 = r.center().x - total * 0.5;
                                            p.galley(
                                                pos2(x0, r.center().y - g.size().y * 0.5),
                                                g.clone(),
                                                fg,
                                            );
                                            icons::paint_undo_redo(
                                                p,
                                                pos2(x0 + g.size().x + 6.0 + 5.5, r.center().y),
                                                11.0,
                                                false,
                                                fg,
                                            );
                                        } else {
                                            p.text(
                                                r.center(),
                                                Align2::CENTER_CENTER,
                                                "1.0X",
                                                mono(T_TEXT),
                                                fg,
                                            );
                                        }
                                    },
                                )
                                .clicked()
                                {
                                    state.send_cmd(PlaybackCommand::SetRate(1.0));
                                }
                                if artcraft_secondary_btn_at(ui, r_inc, "spd_inc", "+0.1", true)
                                    .clicked()
                                {
                                    let next = (state.snapshot.rate + 0.1).clamp(0.1, 8.0);
                                    state.send_cmd(PlaybackCommand::SetRate(next));
                                }
                            }
                            ActivePopover::Tracks => {
                                draw_section_header(ui, 1, "AUDIO", None, pop_w);
                                ui.add_space(10.0);

                                let mut picked_audio = None;
                                let mut audio_count = 0usize;
                                for t in &state.snapshot.tracks {
                                    if t.kind != TrackKind::Audio {
                                        continue;
                                    }
                                    if audio_count > 0 {
                                        ui.add_space(S_XS);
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
                                            .size(T_TEXT)
                                            .family(FontFamily::Monospace)
                                            .color(INK_FAINT),
                                    );
                                }
                                if let Some(id) = picked_audio {
                                    state.send_cmd(PlaybackCommand::SelectAudioTrack(Some(id)));
                                }

                                if audio_count > 0 {
                                    ui.add_space(S_SM);
                                    menus::delay(ui, state, pop_w, true);
                                }
                                ui.add_space(14.0);
                                draw_section_header(ui, 2, "SUBTITLES", None, pop_w);
                                ui.add_space(10.0);

                                let any_sub = state
                                    .snapshot
                                    .tracks
                                    .iter()
                                    .any(|t| t.kind == TrackKind::Subtitle && t.selected);
                                let mut picked_sub: Option<Option<i64>> = None;
                                if artcraft_select_row(
                                    ui,
                                    ("sub_off", 0i64),
                                    "OFF",
                                    !any_sub,
                                    pop_w,
                                )
                                .clicked()
                                {
                                    picked_sub = Some(None);
                                }
                                for t in &state.snapshot.tracks {
                                    if t.kind != TrackKind::Subtitle {
                                        continue;
                                    }
                                    ui.add_space(S_XS);
                                    let lbl = if t.external {
                                        format!("{}  [EXT]", t.display_label().to_uppercase())
                                    } else {
                                        t.display_label().to_uppercase()
                                    };
                                    if artcraft_select_row(
                                        ui,
                                        ("sub", t.id),
                                        &lbl,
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

                                if any_sub {
                                    ui.add_space(S_SM);
                                    menus::delay(ui, state, pop_w, false);
                                }
                                ui.add_space(S_SM);
                                if artcraft_secondary_btn(
                                    ui,
                                    "LOAD SUBTITLE FILE",
                                    true,
                                    vec2(pop_w, H_BAR_BTN),
                                )
                                .clicked()
                                {
                                    state.open_subtitle_dialog();
                                }
                                ui.add_space(6.0);
                                ui.label(
                                    egui::RichText::new(
                                        "OR DROP .SRT / .ASS / .VTT ONTO THE VIDEO",
                                    )
                                    .font(mono(T_TEXT))
                                    .color(INK_FAINT),
                                );

                                ui.add_space(10.0);
                                if artcraft_secondary_btn(
                                    ui,
                                    "SUBTITLE STYLE & LANGUAGES",
                                    true,
                                    vec2(pop_w, H_BAR_BTN),
                                )
                                .clicked()
                                {
                                    state.open_settings(Some(SettingsCategory::Subtitles));
                                }
                            }
                            ActivePopover::None => {}
                            kind => menus::menu(ui, state, pop_w, kind),
                        }
                    });
            });
            if pointer_pos.is_some_and(|p| resp.response.rect.contains(p)) {
                hovered = true;
            }
        });
    // It hangs from its bottom edge by the size it had before. Lay it out again when that changed,
    // or it dips into the bar for a frame while a list grows.
    let resized = |before: egui::Vec2| (before - shown.response.rect.size()).abs().max_elem() > 0.1;
    if size_before.is_some_and(resized) {
        ctx.request_discard("popover resized");
    }
    hovered
}

/// The delete button's confirmation: explicit filename + Recycle Bin / Trash confirmation,
/// hanging from the bar's left edge so it never covers the video's middle.
fn draw_delete_confirm(
    ctx: &egui::Context,
    state: &mut AppState,
    screen: Rect,
    pointer_pos: Option<Pos2>,
) -> bool {
    let a = state.delete_confirm_alpha.clamp(0.0, 1.0);
    let interactive = state.delete_confirm_open;
    let slide_y = (1.0 - a) * 6.0;
    let bar = docked_bar(screen, state.trim_anim);
    let bar_left = bar.left();
    let bottom_y = bar.top() - S_SM + slide_y;
    let btn_w = ((screen.width() - 60.0) * 0.5).clamp(136.0, 166.0).floor();
    let total_w = btn_w * 2.0 + S_SM;

    let mut hovered = false;
    let mut confirm = false;
    let mut cancel = false;
    egui::Area::new(Id::new("delete_confirm"))
        .fade_in(false)
        .pivot(Align2::LEFT_BOTTOM)
        .fixed_pos(pos2(bar_left, bottom_y))
        .interactable(interactive)
        .order(Order::Tooltip)
        .constrain_to(screen.shrink(POPOVER_SCREEN_MARGIN))
        .show(ctx, |ui| {
            ui.multiply_opacity(a);
            if !interactive {
                deactivate(ui);
            }
            let frame = egui::Frame::NONE
                .fill(BG_RAISED)
                .stroke(Stroke::new(1.0_f32, LINE_STRONG))
                .corner_radius(CornerRadius::same(0))
                .inner_margin(egui::Margin {
                    left: 14,
                    right: 14,
                    top: 12,
                    bottom: 14,
                });
            let resp = frame.show(ui, |ui| {
                ui.set_width(total_w);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let prompt = if cfg!(windows) {
                    "MOVE TO RECYCLE BIN?"
                } else {
                    "MOVE TO TRASH?"
                };
                forms::caption(ui, prompt, INK_FAINT);
                ui.add_space(4.0);
                let fname = state
                    .snapshot
                    .path
                    .as_deref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().to_uppercase())
                    .unwrap_or_else(|| state.title_upper.clone());
                let (name_r, _) = ui.allocate_exact_size(vec2(total_w, 18.0), Sense::hover());
                forms::path_label(ui, name_r, &fname, T_TEXT, INK_STRONG);
                ui.add_space(S_MD);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    if artcraft_secondary_btn(ui, "CANCEL  [ESC]", true, vec2(btn_w, H_BAR_BTN))
                        .clicked()
                    {
                        cancel = true;
                    }
                    ui.add_space(S_SM);
                    let (rect, _) = ui.allocate_exact_size(vec2(btn_w, H_BAR_BTN), Sense::hover());
                    let confirm_lbl = if cfg!(windows) {
                        "MOVE TO BIN  [ENTER]"
                    } else {
                        "MOVE TO TRASH  [ENTER]"
                    };
                    if danger_btn_at(ui, rect, "delete_confirm_btn", confirm_lbl).clicked() {
                        confirm = true;
                    }
                });
            });
            if pointer_pos.is_some_and(|p| resp.response.rect.contains(p)) {
                hovered = true;
            }
        });
    if interactive {
        if confirm {
            state.confirm_delete_current();
        } else if cancel {
            state.cancel_delete();
        }
    }
    hovered
}

/// Red-outlined destructive action; fills red on hover.
fn danger_btn_at(ui: &mut egui::Ui, rect: Rect, id_salt: &str, label: &str) -> egui::Response {
    let resp = ui
        .interact(rect, Id::new(("danger_btn", id_salt)), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let ht = ease_hover(anim_bool(
        ui.ctx(),
        Id::new(("danger_btn_h", id_salt)),
        resp.hovered() || resp.has_focus(),
        HOVER_ANIM_SECS,
    ));
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, lerp_color(BG_SUNKEN, DANGER_RED, ht));
    painter.rect_stroke(
        rect,
        0.0,
        Stroke::new(1.0_f32, DANGER_RED),
        StrokeKind::Inside,
    );
    painter.with_clip_rect(rect.shrink2(vec2(4.0, 0.0))).text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        mono(T_TEXT),
        lerp_color(DANGER_RED, INK_STRONG, ht),
    );
    resp
}

/// Native / GIF export sheet. Body height is fixed so switching modes does not jump.
fn export_title(state: &AppState) -> &'static str {
    match state.cuts.included().count() {
        0 | 1 => "EXPORT CLIP",
        _ => "EXPORT SEGMENTS",
    }
}

fn export_form(ui: &mut egui::Ui, state: &mut AppState, sheet_w: f32) {
    ui.set_width(sheet_w);
    // Editorial Header
    draw_section_header(ui, 1, "EXPORT", None, sheet_w);
    ui.add_space(S_XS);
    ui.label(
        egui::RichText::new(export_title(state))
            .size(T_TITLE)
            .family(FontFamily::Monospace)
            .strong()
            .color(INK_STRONG),
    );

    ui.add_space(S_MD);

    // Standardized live metrics strip: DURATION | FRAMES | EST. SIZE (42px: 6px top / 6px bottom)
    if let Some(plan) = &state.cached_plan {
        let (stat_rect, _) = ui.allocate_exact_size(vec2(sheet_w, 42.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(stat_rect, 0.0, BG_SUNKEN);
        p.rect_stroke(
            stat_rect,
            0.0,
            Stroke::new(1.0_f32, LINE_SOLID),
            StrokeKind::Inside,
        );

        let cols = [
            ("DURATION", format_micros_hms_ms(plan.expected_duration_us)),
            ("FRAMES", format!("{}", plan.expected_frame_count)),
            match state.export_requested_mode {
                RequestedExportMode::Custom(c) if c.limit().is_some() => (
                    "MAX SIZE",
                    if c.target_kb == 0 {
                        "—".into()
                    } else {
                        format!("≤ {} MB", c.target_kb as f64 / 1000.)
                    },
                ),
                _ => ("EST. SIZE", plan.formatted_estimated_size().to_uppercase()),
            },
        ];
        let cw = stat_rect.width() / 3.0;
        for (i, (k, v)) in cols.iter().enumerate() {
            let x0 = stat_rect.min.x + (cw * i as f32).round();
            if i > 0 {
                let vx = x0 + 0.5;
                p.line_segment(
                    [
                        pos2(vx, stat_rect.min.y + 1.0),
                        pos2(vx, stat_rect.max.y - 1.0),
                    ],
                    Stroke::new(1.0_f32, LINE_SOLID),
                );
            }
            let cell_cx = x0 + cw * 0.5;
            p.text(
                pos2(cell_cx, stat_rect.min.y + 12.5),
                Align2::CENTER_CENTER,
                *k,
                mono(T_TEXT),
                INK_FAINT,
            );
            p.text(
                pos2(cell_cx, stat_rect.max.y - 12.5),
                Align2::CENTER_CENTER,
                v,
                mono(T_TEXT),
                INK_PRIMARY,
            );
        }
    }

    ui.add_space(S_MD);

    // NATIVE | CUSTOM | GIF
    let mut plan_dirty = false;
    let mut mode = state.export_requested_mode;
    if artcraft_segmented_strip(
        ui,
        "export_mode_seg",
        &[
            (RequestedExportMode::Native, "NATIVE"),
            (RequestedExportMode::Custom(state.custom), "CUSTOM"),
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

    // Native, Custom, and GIF all occupy exact 180px. Use `new_child` so the 5px tab slide
    // never expands parent layout or jitters the Destination & Footer rows below!
    const BODY_H: f32 = 180.0;
    let tab_a = state.export_tab_alpha.clamp(0.0, 1.0);
    let tab_slide = (1.0 - tab_a) * 5.0;
    let (body_rect, _) = ui.allocate_exact_size(vec2(sheet_w, BODY_H), Sense::hover());
    let animated_body = Rect::from_min_size(
        pos2(body_rect.min.x, body_rect.min.y + tab_slide),
        body_rect.size(),
    );
    {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(animated_body));
        let ui = &mut child;
        ui.set_clip_rect(ui.clip_rect().intersect(body_rect));
        ui.multiply_opacity(tab_a);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

        match state.export_requested_mode {
            RequestedExportMode::Native => {
                if let Some(plan) = &state.cached_plan {
                    let video_spec = match plan.probe.as_ref().and_then(|p| p.video.as_ref()) {
                        Some(v) => {
                            format!("{}×{} / {}", v.width, v.height, v.codec_name.to_uppercase())
                        }
                        None => "SOURCE".to_string(),
                    };
                    let audio_spec = match plan.probe.as_ref().and_then(|p| p.audio_streams.first())
                    {
                        Some(a) => match plan
                            .streams
                            .iter()
                            .find(|s| s.kind == "audio")
                            .map(|s| &s.action)
                        {
                            Some(StreamAction::Copy) => {
                                format!("{} / COPY", a.codec_name.to_uppercase())
                            }
                            Some(StreamAction::Reencode { encoder })
                                if encoder.contains("opus") =>
                            {
                                format!("OPUS {}", NATIVE_AUDIO_BITRATE.to_uppercase())
                            }
                            Some(StreamAction::Reencode { .. }) => {
                                format!("AAC {}", NATIVE_AUDIO_BITRATE.to_uppercase())
                            }
                            _ => "NONE".to_string(),
                        },
                        None => "NONE".to_string(),
                    };
                    let method_label = match plan.mode {
                        media_core::ExportMode::Copy if plan.edit_list.is_some() => {
                            "LOSSLESS COPY (HIDDEN FRAMES)"
                        }
                        media_core::ExportMode::Copy => "LOSSLESS COPY (INSTANT)",
                        media_core::ExportMode::Smart => "SMART RENDER (LOSSLESS MIDDLE)",
                        media_core::ExportMode::Full => "RE-ENCODE (EXACT FRAME CUT)",
                        media_core::ExportMode::Gif => "GIF PALETTE",
                    };
                    let rows = [
                        ("METHOD", method_label.to_owned()),
                        ("FORMAT", plan.container.to_uppercase()),
                        ("VIDEO", video_spec),
                        ("AUDIO", audio_spec),
                    ];
                    // Only the one-off Native sheet offers changes to the chosen boundaries.
                    // 4×45 = 180px without snap; 4×36 + 8 + 28 = 180px with snap!
                    let snap = state
                        .snap_suggestion()
                        .filter(|(marks, _, _)| *marks != state.marks())
                        // Moving one segment does not make a joined clip lossless.
                        .filter(|_| state.cuts.included().count() < 2);
                    let table_row_h = if snap.is_some() { 36. } else { 45. };
                    let table_top = ui.cursor().min;
                    draw_artcraft_spec_table(ui, sheet_w, table_row_h, &rows);
                    let method_r = Rect::from_min_size(table_top, vec2(sheet_w, table_row_h));
                    ui.interact(method_r, Id::new("export_method_tip"), Sense::hover())
                        .artcraft_tip(plan.ui_label.to_uppercase());
                    if let Some((marks, a, b)) = snap {
                        ui.add_space(S_SM);
                        let label = format!(
                            "SNAP TO LOSSLESS KEYFRAMES  (IN {:+.2}S / OUT {:+.2}S)",
                            a as f64 / 1e6,
                            b as f64 / 1e6
                        );
                        let snap_btn = artcraft_secondary_btn(
                            ui,
                            &label,
                            !state.export_running,
                            vec2(sheet_w, H_BAR_BTN),
                        );
                        snap_btn.clone().artcraft_tip("EXPORTS WITHOUT RE-ENCODING");
                        if snap_btn.clicked() {
                            state.set_marks(marks);
                        }
                    }
                }
            }
            RequestedExportMode::Custom(_) => {
                if state.export_running {
                    ui.disable()
                }
                let dur = state.export_us();
                if forms::quality(
                    ui,
                    sheet_w,
                    &mut state.custom,
                    state.current_probe.as_ref(),
                    dur,
                    false,
                ) {
                    state.export_requested_mode = RequestedExportMode::Custom(state.custom);
                    plan_dirty = true;
                }
            }
            RequestedExportMode::Gif => {
                if state.export_running {
                    ui.disable();
                }
                // 4×28 + 3×10 + 14 + 24 = exact 180px!
                plan_dirty |= artcraft_form_row(ui, "FPS", sheet_w, |ui| {
                    artcraft_segmented_strip(
                        ui,
                        "gif_fps_seg",
                        &[(10, "10"), (15, "15"), (20, "20"), (24, "24"), (30, "30")],
                        &mut state.export_gif.fps,
                        !state.export_running,
                        true,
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
                        true,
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
                        true,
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
                        true,
                    )
                });
                ui.add_space(14.0);
                if artcraft_mono_toggle_row(
                    ui,
                    "gif_loop",
                    "LOOP FOREVER",
                    sheet_w,
                    &mut state.export_gif.loop_forever,
                ) {
                    plan_dirty = true;
                }
            }
        }
    }

    forms::fast_notice(ui, state, "sheet", sheet_w, sheet_fast(state));

    if plan_dirty {
        state.sheet_error = None;
        state.recompute_export_plan();
        state.refresh_default_output_path();
    }

    ui.add_space(14.0);
    draw_section_header(ui, 2, "DESTINATION", None, sheet_w);
    ui.add_space(10.0);
    let (dest_row_rect, _) = ui.allocate_exact_size(vec2(sheet_w, H_CTA), Sense::hover());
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
    let destination_id = Id::new("export_destination");
    let editing = ui.memory(|m| m.has_focus(destination_id));
    let cut = !editing && forms::path_label(ui, edit_inner, &buf, T_TEXT, INK_STRONG);
    let edit_resp = ui
        .allocate_new_ui(
            egui::UiBuilder::new()
                .max_rect(edit_inner)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                let edit = egui::TextEdit::singleline(&mut buf)
                    .id(destination_id)
                    .frame(false)
                    .text_color(if editing {
                        INK_STRONG
                    } else {
                        Color32::TRANSPARENT
                    })
                    .font(mono(T_TEXT))
                    .desired_width(edit_inner.width())
                    .vertical_align(Align::Center)
                    .interactive(!state.export_running);
                ui.add(edit)
            },
        )
        .inner;
    if cut {
        edit_resp.clone().artcraft_tip(&buf);
    }
    if edit_resp.changed() {
        state.sheet_error = None;
        state.export_output_path = buf.into();
        state.export_path_custom = true;
    }
    if edit_resp.lost_focus() {
        state.enforce_export_output_extension();
    }
    let dest_focus = ease_hover(anim_bool(
        ui.ctx(),
        destination_id.with("focus_border"),
        edit_resp.has_focus(),
        HOVER_ANIM_SECS,
    ));
    ui.painter().rect_stroke(
        input_rect,
        0.0,
        Stroke::new(
            1.0_f32,
            lerp_color(
                if edit_resp.hovered() {
                    LINE_STRONG
                } else {
                    LINE_SOLID
                },
                ACCENT,
                dest_focus,
            ),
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

    let (t, err, h) = sheet_error(ui.ctx(), state);
    if t > 0.0 {
        let (slot, _) = ui.allocate_exact_size(vec2(sheet_w, h * t), Sense::hover());
        let line = Rect::from_min_size(slot.min + vec2(0.0, 6.0), vec2(sheet_w, h - 6.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(line));
        child.set_clip_rect(child.clip_rect().intersect(slot));
        child.multiply_opacity(t);
        if state.sheet_error.is_none() {
            deactivate(&mut child);
        }
        forms::caption(&mut child, &err, DANGER_RED)
    }
}

/// Whether the export sheet shows a Custom export with its Fast switch on.
fn sheet_fast(state: &AppState) -> bool {
    ffmpeg_worker::FAST_EXPORTS
        && matches!(state.export_requested_mode, RequestedExportMode::Custom(c) if c.fast)
}

/// The export sheet's error line: how far it is open, what it says and its full height.
fn sheet_error(ctx: &egui::Context, state: &AppState) -> (f32, String, f32) {
    let err = state.sheet_error.as_ref().map(|e| e.to_uppercase());
    let id = Id::new("sheet_error_here");
    let t = ease_hover(anim_bool(ctx, id, err.is_some(), 0.14));
    let line = ctx.fonts(|f| {
        f.layout_no_wrap("X".to_owned(), mono(T_TEXT), DANGER_RED)
            .size()
            .y
    });
    (t, hud::last_label(ctx, "sheet_error", err), 6.0 + line)
}

fn draw_export_sheet(ctx: &egui::Context, state: &mut AppState, screen: Rect) {
    let interactive = state.save_sheet_open;
    let enter_pressed = interactive
        && !ctx.wants_keyboard_input()
        && !state.export_running
        && ctx.input(|i| i.key_pressed(egui::Key::Enter));
    let a = state.sheet_alpha.clamp(0.0, 1.0);
    let slide_y = (1.0 - a) * 8.0;

    egui::Area::new(Id::new("export_sheet_backdrop"))
        .fade_in(false)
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
            if interactive && (resp.clicked() || resp.drag_stopped()) && !state.export_running {
                state.save_sheet_open = false;
            }
        });

    let sheet_w = 468.0f32.min(screen.width() - 64.0);
    let sheet_gutter = 12.0;
    let max_h = (screen.height() - 72.).max(140.);
    let prog_open = state.export_running && state.save_sheet_open;
    let prog_a = ease_hover(anim_bool(ctx, Id::new("export_prog_open"), prog_open, 0.14));
    let progress_h = 42.0 * prog_a;
    // Compute exact centered position before Area creation so Frame 1 never teleports
    // and expanding the progress bar stays dead-centered with zero 1-frame lag!
    let title_h = ctx.fonts(|f| {
        f.layout_no_wrap("EXPORT CLIP".to_owned(), mono(T_TITLE), INK_STRONG)
            .size()
            .y
    });
    let metrics_h = if state.cached_plan.is_some() {
        42.0 + S_MD
    } else {
        0.0
    };
    let title_h = if state.cuts.included().count() > 1 {
        H_FORM_ROW
    } else {
        title_h
    };
    let (err_t, _, err_line_h) = sheet_error(ctx, state);
    let err_h = err_line_h * err_t;
    let form_h = 12.0
        + S_XS
        + title_h
        + S_MD
        + metrics_h
        + H_FORM_ROW
        + 14.0
        + 180.0
        + 14.0
        + 12.0
        + 10.0
        + H_CTA
        + forms::fast_notice_height(ctx, state, "sheet", sheet_w, sheet_fast(state))
        + err_h;
    let scroll_max_h = (max_h - H_CTA - S_LG - progress_h).max(20.0);
    let outer_w = sheet_w + S_XL * 2.0 + 2.0;
    let outer_h = form_h.min(scroll_max_h) + progress_h + S_LG + H_CTA + (S_XL - 2.0) + S_XL + 2.0;
    let modal_y = (screen.center().y - outer_h * 0.5 - 6.0).round().clamp(
        screen.min.y + 8.0,
        (screen.max.y - outer_h - 8.0).max(screen.min.y + 8.0),
    );
    let modal_pos = pos2(
        (screen.center().x - outer_w * 0.5).round(),
        modal_y + slide_y,
    );

    let modal_resp = egui::Area::new(Id::new("export_sheet_modal"))
        .fade_in(false)
        .fixed_pos(modal_pos)
        .constrain(false)
        .movable(false)
        .interactable(interactive)
        .order(Order::Foreground)
        .show(ctx, |ui| {
            ui.multiply_opacity(a);
            if !interactive {
                deactivate(ui);
            }
            let frame = egui::Frame::NONE
                .fill(BG_RAISED)
                .stroke(Stroke::new(1.0_f32, LINE_STRONG))
                .corner_radius(CornerRadius::same(0))
                .inner_margin(egui::Margin {
                    left: S_XL as i8,
                    right: (S_XL - sheet_gutter) as i8,
                    top: (S_XL - 2.0) as i8,
                    bottom: S_XL as i8,
                });

            frame.show(ui, |ui| {
                ui.set_width(sheet_w + sheet_gutter);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                ui.set_max_height(max_h);
                menu_scroll(
                    ui,
                    "sheet_scroll",
                    std::mem::take(&mut state.player.reset_sheet_scroll),
                )
                .auto_shrink([false, true])
                .max_height(scroll_max_h)
                .show(ui, |ui| {
                    ui.set_max_width(sheet_w);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    export_form(ui, state, sheet_w);
                });
                // Keep the running job and its cancel action reachable on short displays.
                // Inline Progress Bar (smoothly expands & glides as ffmpeg reports progress)
                let prog_anim_id = Id::new("export_progress_anim");
                let prog_label_id = Id::new("export_progress_label");
                if prog_a > 0.01 {
                    let (disp_frac, text) = if state.export_running {
                        let (frac, label) = match &state.export_progress {
                            Some(p) if !p.speed.is_empty() => (
                                p.fraction,
                                format!(
                                    "{}  {:.0}%  /  {}",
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
                        ctx.data_mut(|d| d.insert_temp(prog_label_id, label.clone()));
                        let disp =
                            smooth_scrubber(ctx, prog_anim_id, frac.clamp(0.0, 1.0), 0.065, false);
                        (disp, label)
                    } else {
                        let disp = ctx.data(|d| d.get_temp::<f32>(prog_anim_id)).unwrap_or(0.0);
                        let label = ctx
                            .data(|d| d.get_temp::<String>(prog_label_id))
                            .unwrap_or_else(|| "PREPARING…".into());
                        (disp, label)
                    };
                    let total_h = 42.0;
                    let (prog_slot, _) =
                        ui.allocate_exact_size(vec2(sheet_w, total_h * prog_a), Sense::hover());
                    let prog_slide = (1.0 - prog_a) * 4.0;
                    let prog_rect = Rect::from_min_size(
                        pos2(prog_slot.min.x, prog_slot.min.y + prog_slide),
                        vec2(sheet_w, total_h),
                    );
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(prog_rect));
                    child.set_clip_rect(child.clip_rect().intersect(prog_slot));
                    child.multiply_opacity(prog_a);
                    child.add_space(14.0);
                    draw_artcraft_progress(&mut child, sheet_w, disp_frac, &text);
                } else {
                    ctx.data_mut(|d| {
                        d.remove::<f32>(prog_anim_id);
                        d.remove::<String>(prog_label_id);
                    });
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
                            let cancelling = state.export_cancelling();
                            if artcraft_secondary_btn(
                                ui,
                                if cancelling {
                                    "CANCELLING…"
                                } else {
                                    "CANCEL EXPORT"
                                },
                                !cancelling,
                                vec2(128.0, H_CTA),
                            )
                            .clicked()
                            {
                                state.cancel_export();
                            }
                        } else {
                            let valid = interactive
                                && !state.export_output_path.as_os_str().is_empty()
                                && state.cached_plan.as_ref().is_some_and(|_| {
                                    match state.export_requested_mode {
                                        RequestedExportMode::Custom(c) => forms::custom_error(
                                            c,
                                            state.export_us(),
                                            state.current_probe.as_ref(),
                                        )
                                        .is_none(),
                                        _ => true,
                                    }
                                });
                            let submit =
                                artcraft_primary_btn(ui, "EXPORT CLIP ↗", valid, vec2(132., H_CTA));
                            if valid && (submit.clicked() || enter_pressed) {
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
    // Always keep the export modal strictly above its backdrop even if the user clicks
    // the backdrop while an export is running.
    ctx.move_to_top(modal_resp.response.layer_id);
}

fn draw_toast(ctx: &egui::Context, state: &mut AppState, screen: Rect) {
    let Some(toast) = state.toast.clone() else {
        return;
    };
    let alpha = toast.alpha();
    let live = !toast.closing();
    if alpha < 0.01 {
        return;
    }
    let slide_y = (1.0 - alpha) * 6.0;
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
    let (reveal_w, tag_galley, tag_space, body_galley, msg_w, total_w) = ctx.fonts(|f| {
        let reveal_w = if has_reveal {
            let rg = f.layout_no_wrap(reveal_label.to_string(), mono(T_TEXT), INK_PRIMARY);
            (rg.size().x + 24.0).ceil()
        } else {
            0.0
        };
        let max_total_w = (screen.width() - 164.0).max(260.0);
        let max_msg_w = (max_total_w - 2.0 - 14.0 - 14.0 - reveal_w - close_w).max(110.0);
        let (tag_opt, body_raw) = if let Some(rest) = toast.message.strip_prefix("SAVED  ") {
            (Some("SAVED"), rest.to_uppercase())
        } else {
            (None, toast.message.to_uppercase())
        };
        let tag_galley = tag_opt
            .map(|t| f.layout_no_wrap(t.to_string(), mono(T_TEXT), with_alpha(INK_FAINT, alpha)));
        let tag_space = tag_galley.as_ref().map_or(0.0, |g| g.size().x + 10.0);

        let mut body_txt = body_raw;
        let body_max_w = (max_msg_w - tag_space).max(60.0);
        let mut body_galley = f.layout_no_wrap(
            body_txt.clone(),
            mono(T_TEXT),
            with_alpha(INK_STRONG, alpha),
        );
        if body_galley.size().x > body_max_w {
            while body_txt.chars().count() > 6 && body_galley.size().x > body_max_w {
                body_txt.pop();
                body_galley = f.layout_no_wrap(
                    format!("{body_txt}…"),
                    mono(T_TEXT),
                    with_alpha(INK_STRONG, alpha),
                );
            }
        }
        let msg_w = (14.0 + tag_space + body_galley.size().x + 14.0).ceil();
        let total_w = msg_w + reveal_w + close_w;
        (reveal_w, tag_galley, tag_space, body_galley, msg_w, total_w)
    });
    let toast_pos = pos2(
        (screen.center().x - total_w * 0.5).round(),
        screen.min.y + 20.0 - slide_y,
    );
    egui::Area::new(Id::new("vide_toast"))
        .fade_in(false)
        .fixed_pos(toast_pos)
        .constrain(false)
        .order(Order::Tooltip)
        .show(ctx, |ui| {
            if !live {
                deactivate(ui);
            }
            let p = ui.painter().clone();
            let (bar_rect, _) = ui.allocate_exact_size(vec2(total_w, h), Sense::hover());

            // Base fill + 1px architectural outline (no thick side bar)
            p.rect_filled(
                bar_rect,
                0.0,
                with_alpha(Color32::from_rgba_unmultiplied(16, 16, 20, 244), alpha),
            );

            // Message text (dead-centered vertically)
            let mut tx = bar_rect.min.x + 14.0;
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
                let r_ht = ease_hover(anim_bool(
                    ctx,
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
                    Stroke::new(1.0_f32, with_alpha(LINE_SOLID, alpha)),
                );
                p.text(
                    r_rect.center(),
                    Align2::CENTER_CENTER,
                    reveal_label,
                    mono(T_TEXT),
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
            let c_ht = ease_hover(anim_bool(
                ctx,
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
                Stroke::new(1.0_f32, with_alpha(LINE_SOLID, alpha)),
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
                Stroke::new(1.4_f32, x_col),
            );
            p.line_segment(
                [pos2(xc.x + xr, xc.y - xr), pos2(xc.x - xr, xc.y + xr)],
                Stroke::new(1.4_f32, x_col),
            );
            if c_resp.clicked() {
                dismiss = true;
            }

            // Crisp outer 1px border
            p.rect_stroke(
                bar_rect,
                0.0,
                Stroke::new(1.0_f32, with_alpha(border, alpha * 0.85)),
                StrokeKind::Inside,
            );
        });

    if reveal && let Some(p) = &toast.reveal_path {
        show_in_folder(p);
    }
    if dismiss {
        state.dismiss_toast();
    }
}

// ============================================================================
// Reusable Swiss-Editorial ArtCraft Controls
// ============================================================================

fn notice_height(ctx: &egui::Context, w: f32, text: &str) -> f32 {
    let wrap = (w - 24.0).max(80.0);
    let galley = ctx.fonts(|f| f.layout(text.to_owned(), mono(T_TEXT), INK_MUTED, wrap));
    galley.size().y + 14.0
}

/// A boxed note on what a switch entails, which turns red as `t` goes to 1.
fn draw_notice(ui: &mut egui::Ui, w: f32, text: &str, t: f32) {
    let fg = lerp_color(INK_MUTED, Color32::from_rgb(245, 178, 178), t);
    let border = lerp_color(LINE_SOLID, DANGER_RED, t);
    let galley = ui
        .painter()
        .layout(text.to_owned(), mono(T_TEXT), fg, (w - 24.0).max(80.0));
    let (r, _) = ui.allocate_exact_size(vec2(w, galley.size().y + 14.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 0.0, BG_SUNKEN);
    p.rect_stroke(r, 0.0, Stroke::new(1.0_f32, border), StrokeKind::Inside);
    p.galley(r.min + vec2(12.0, 7.0), galley, fg);
}

fn draw_hairline(ui: &mut egui::Ui, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    let y = rect.min.y.round() + 0.5;
    ui.painter().line_segment(
        [pos2(rect.min.x, y), pos2(rect.max.x, y)],
        Stroke::new(1.0_f32, LINE_SOLID),
    );
}

/// Numbered Swiss-editorial section divider (`01  /  LABEL  ────────`), with an optional
/// right-aligned counter/suffix (`01  /  FOLDER  ────────  12 FILES`).
pub(super) fn draw_section_header(
    ui: &mut egui::Ui,
    num: usize,
    label: &str,
    right_detail: Option<&str>,
    w: f32,
) {
    let num_str = format!("{num:02}");
    let (rect, _) = ui.allocate_exact_size(vec2(w, 12.0), Sense::hover());
    let p = ui.painter();
    let num_r = p.text(
        pos2(rect.min.x, rect.center().y),
        Align2::LEFT_CENTER,
        &num_str,
        mono(T_TEXT),
        INK_MUTED,
    );
    let slash_r = p.text(
        pos2(num_r.right() + 5.0, rect.center().y),
        Align2::LEFT_CENTER,
        "/",
        mono(T_TEXT),
        INK_FAINT,
    );
    let right_limit = if let Some(detail) = right_detail.filter(|d| !d.is_empty()) {
        let dr = p.text(
            pos2(rect.max.x, rect.center().y),
            Align2::RIGHT_CENTER,
            detail,
            mono(T_TEXT),
            INK_MUTED,
        );
        dr.left() - 10.0
    } else {
        rect.max.x
    };
    let label_clip = Rect::from_min_max(
        pos2(slash_r.right() + 5.0, rect.top()),
        pos2(right_limit.max(slash_r.right() + 5.0), rect.bottom()),
    );
    let lbl_r = p.with_clip_rect(label_clip).text(
        pos2(slash_r.right() + 5.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        mono(T_TEXT),
        INK_FAINT,
    );
    let line_x0 = lbl_r.right().min(right_limit) + 10.0;
    if line_x0 < right_limit - 4.0 {
        let y = rect.center().y.round() + 0.5;
        p.line_segment(
            [pos2(line_x0, y), pos2(right_limit, y)],
            Stroke::new(1.0_f32, LINE_SOLID),
        );
    }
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
        mono(T_TEXT),
        INK_PRIMARY,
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
    painter.rect_stroke(
        rect,
        0.0,
        Stroke::new(1.0_f32, LINE_SOLID),
        StrokeKind::Inside,
    );

    let count = options.len().max(1);
    let inner_w = rect.width() - 2.0;
    let mut changed = false;

    // Smooth sliding active pill background snapped cleanly to segment boundaries when settled!
    let sel_idx = options
        .iter()
        .position(|(v, _)| *current == *v)
        .unwrap_or(0);
    let anim_idx = anim_value(&ctx, Id::new((id_salt, "slide_idx")), sel_idx as f32, 0.135);
    let seg_edge = |i: usize| {
        if i >= count {
            rect.max.x - 1.0
        } else {
            rect.min.x + 1.0 + (inner_w * i as f32 / count as f32).round()
        }
    };
    let (slide_x0, slide_x1) = if (anim_idx - sel_idx as f32).abs() < 0.001 {
        (seg_edge(sel_idx), seg_edge(sel_idx + 1))
    } else {
        (
            rect.min.x + 1.0 + inner_w * (anim_idx / count as f32),
            rect.min.x + 1.0 + inner_w * ((anim_idx + 1.0) / count as f32),
        )
    };
    let slide_rect = Rect::from_min_max(
        pos2(slide_x0.max(rect.min.x + 1.0), rect.min.y + 1.0),
        pos2(slide_x1.min(rect.max.x - 1.0), rect.max.y - 1.0),
    );
    let active_fill = if invert_active { INVERT_BG } else { ACCENT };

    // First pass: hover fills beneath the sliding active indicator
    let mut responses = Vec::with_capacity(count);
    for (idx, (val, _)) in options.iter().enumerate() {
        let x0 = seg_edge(idx);
        let x1 = seg_edge(idx + 1);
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
        if resp.gained_focus() && !resp.is_pointer_button_down_on() {
            resp.scroll_to_me(None);
        }
        let selected = *current == *val;
        let ht = ease_hover(anim_bool(
            &ctx,
            Id::new((id_salt, "h", idx)),
            enabled && (resp.hovered() || resp.has_focus()) && !selected,
            HOVER_ANIM_SECS,
        ));
        if ht > 0.01 {
            painter.rect_filled(seg_rect, 0.0, lerp_color(BG_SUNKEN, INVERT_BG, ht));
        }
        responses.push((seg_rect, x0, resp, selected, ht));
    }

    // Paint sliding active highlight (dimmed to BG_HOVER when disabled so INK_FAINT stays legible!)
    let sel_hovered = responses
        .get(sel_idx)
        .is_some_and(|(_, _, r, _, _)| enabled && r.hovered());
    let sel_ht = ease_hover(anim_bool(
        &ctx,
        Id::new((id_salt, "sel_h")),
        sel_hovered,
        HOVER_ANIM_SECS,
    ));
    let final_active_fill = if !enabled {
        BG_HOVER
    } else if invert_active {
        lerp_color(active_fill, INVERT_BG_HOVER, sel_ht)
    } else {
        lerp_color(ACCENT, ACCENT_HOVER, sel_ht)
    };
    painter.rect_filled(slide_rect, 0.0, final_active_fill);

    // Second pass: crisp snapped hairline dividers + labels + click handling
    for (idx, ((val, label), (seg_rect, x0, resp, selected, ht))) in
        options.iter().zip(responses).enumerate()
    {
        if idx > 0 {
            let vx = x0.round() + 0.5;
            painter.line_segment(
                [pos2(vx, rect.min.y + 1.0), pos2(vx, rect.max.y - 1.0)],
                Stroke::new(1.0_f32, LINE_SOLID),
            );
        }

        let text_col = if !enabled {
            INK_FAINT
        } else {
            lerp_color(INK_PRIMARY, INVERT_FG, ht)
        };

        painter.text(
            seg_rect.center(),
            Align2::CENTER_CENTER,
            *label,
            mono(T_TEXT),
            text_col,
        );

        // The ink follows the moving edge even on a mid-slide reversal.
        if enabled && slide_rect.intersects(seg_rect) {
            painter.with_clip_rect(slide_rect).text(
                seg_rect.center(),
                Align2::CENTER_CENTER,
                *label,
                mono(T_TEXT),
                if invert_active { INVERT_FG } else { INK_STRONG },
            );
        }
        if resp.has_focus() || resp.is_pointer_button_down_on() {
            painter.rect_stroke(
                seg_rect,
                0.,
                Stroke::new(1.0_f32, ACCENT),
                StrokeKind::Inside,
            );
        }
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
    if resp.gained_focus() && !resp.is_pointer_button_down_on() {
        resp.scroll_to_me(None);
    }
    let ht = ease_hover(anim_bool(
        ui.ctx(),
        Id::new(("pri_btn_h", id_salt)),
        enabled && (resp.hovered() || resp.has_focus()),
        HOVER_ANIM_SECS,
    ));
    let painter = ui.painter();
    let bg = if resp.is_pointer_button_down_on() {
        INK_MUTED
    } else if !enabled {
        BG_HOVER
    } else {
        lerp_color(INVERT_BG, INVERT_BG_HOVER, ht)
    };
    painter.rect_filled(rect, 0.0, bg);
    if resp.has_focus() {
        painter.rect_stroke(rect, 0.0, Stroke::new(1.0_f32, ACCENT), StrokeKind::Inside);
    }
    painter.with_clip_rect(rect.shrink2(vec2(4.0, 0.0))).text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        mono(T_TEXT),
        if enabled { INVERT_FG } else { INK_FAINT },
    );
    if resp.clicked() {
        note_control_click(ui.ctx());
    }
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
    artcraft_secondary_icon_btn_at(ui, rect, id_salt, enabled, |painter, r, fg| {
        painter.with_clip_rect(r.shrink2(vec2(4.0, 0.0))).text(
            r.center(),
            Align2::CENTER_CENTER,
            label,
            mono(T_TEXT),
            fg,
        );
    })
}

fn artcraft_secondary_icon_btn_at(
    ui: &mut egui::Ui,
    rect: Rect,
    id_salt: &str,
    enabled: bool,
    paint: impl FnOnce(&egui::Painter, Rect, Color32),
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
    if resp.gained_focus() && !resp.is_pointer_button_down_on() {
        resp.scroll_to_me(None);
    }
    let ht = ease_hover(anim_bool(
        ui.ctx(),
        Id::new(("sec_btn_h", id_salt)),
        enabled && (resp.hovered() || resp.has_focus()),
        HOVER_ANIM_SECS,
    ));
    let painter = ui.painter();
    let bg = lerp_color(BG_SUNKEN, INVERT_BG, ht);
    let border = if resp.has_focus() || resp.is_pointer_button_down_on() {
        ACCENT
    } else {
        lerp_color(LINE_SOLID, INVERT_BG, ht)
    };
    let fg = if !enabled {
        INK_FAINT
    } else {
        lerp_color(INK_PRIMARY, INVERT_FG, ht)
    };
    painter.rect_filled(rect, 0.0, bg);
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0_f32, border), StrokeKind::Inside);
    paint(painter, rect, fg);
    if resp.clicked() {
        note_control_click(ui.ctx());
    }
    resp
}

/// Hairline-divided technical spec table (pure technical specs, zero prose).
fn draw_artcraft_spec_table(ui: &mut egui::Ui, width: f32, row_h: f32, rows: &[(&str, String)]) {
    let total_h = row_h * rows.len() as f32;
    let (rect, _) = ui.allocate_exact_size(vec2(width, total_h), Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(rect, 0.0, BG_SUNKEN);
    p.rect_stroke(
        rect,
        0.0,
        Stroke::new(1.0_f32, LINE_SOLID),
        StrokeKind::Inside,
    );

    for (idx, (k, v)) in rows.iter().enumerate() {
        let y0 = rect.min.y + idx as f32 * row_h;
        let cy = y0 + row_h * 0.5;
        if idx > 0 {
            let hy = y0.round() + 0.5;
            p.line_segment(
                [pos2(rect.min.x + 1.0, hy), pos2(rect.max.x - 1.0, hy)],
                Stroke::new(1.0_f32, LINE_SOLID),
            );
        }
        let key_r = p.text(
            pos2(rect.min.x + S_MD, cy),
            Align2::LEFT_CENTER,
            *k,
            mono(T_TEXT),
            INK_MUTED,
        );
        let val_clip = Rect::from_min_max(
            pos2((key_r.right() + 12.0).min(rect.max.x - S_MD), y0),
            pos2(rect.max.x - S_MD, y0 + row_h),
        );
        let val_g = p.layout_no_wrap(v.clone(), mono(T_TEXT), INK_PRIMARY);
        if val_g.size().x <= val_clip.width() {
            p.galley(
                pos2(val_clip.max.x - val_g.size().x, cy - val_g.size().y * 0.5),
                val_g,
                INK_PRIMARY,
            );
        } else {
            forms::path_label(ui, val_clip, v, T_TEXT, INK_PRIMARY);
            ui.interact(val_clip, Id::new(("spec_val", idx, *k)), Sense::hover())
                .artcraft_tip(v);
        }
    }
}

/// Paint the Option 2 sharp 0px architectural sliding switch (38x20 track, 12x12 square thumb).
fn paint_sliding_switch(
    ctx: &egui::Context,
    p: &egui::Painter,
    id_salt: &str,
    track: Rect,
    value: bool,
    ht: f32,
    focused: bool,
) {
    let on_t = ease_out_cubic(anim_bool(ctx, Id::new(("sw_state", id_salt)), value, 0.135));
    let off_fill = lerp_color(BG_SUNKEN, BG_HOVER, ht);
    let on_fill = lerp_color(INVERT_BG, INVERT_BG_HOVER, ht);
    let track_fill = lerp_color(off_fill, on_fill, on_t);

    let off_border = lerp_color(LINE_SOLID, LINE_STRONG, ht);
    let track_border = if focused {
        ACCENT
    } else {
        lerp_color(off_border, on_fill, on_t)
    };

    p.rect_filled(track, 0.0, track_fill);
    p.rect_stroke(
        track,
        0.0,
        Stroke::new(1.0_f32, track_border),
        StrokeKind::Inside,
    );

    let thumb_size = 12.0;
    let x_off = track.min.x + 4.0 + ht * 1.5;
    let x_on = track.max.x - 4.0 - thumb_size - ht * 1.5;
    let thumb_x = x_off + (x_on - x_off) * on_t;
    let thumb = Rect::from_min_size(
        pos2(thumb_x, track.center().y - thumb_size * 0.5),
        vec2(thumb_size, thumb_size),
    );
    let off_thumb = lerp_color(INK_FAINT, INK_STRONG, ht);
    let thumb_col = lerp_color(off_thumb, INVERT_FG, on_t);
    p.rect_filled(thumb, 0.0, thumb_col);
}

/// Settings toggle row: ALL CAPS JetBrains Mono title + Option 2 sharp 0px architectural
/// sliding switch, flush-aligned to the Swiss-editorial grid (`0..total_w`).
pub(super) fn artcraft_toggle_row(
    ui: &mut egui::Ui,
    id_salt: &str,
    title: &str,
    total_w: f32,
    value: &mut bool,
) -> bool {
    let switch_w = 38.0;
    let switch_h = H_TOGGLE;
    let text_w = (total_w - switch_w - 16.0).max(80.0);

    let title_galley = ui
        .painter()
        .layout(title.to_owned(), mono(T_TEXT), INK_PRIMARY, text_w);

    let text_h = title_galley.size().y;
    let row_h = (text_h + 12.0).max(H_FORM_ROW);

    let (row_rect, resp) = ui.allocate_exact_size(vec2(total_w, row_h), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.gained_focus() && !resp.is_pointer_button_down_on() {
        resp.scroll_to_me(None);
    }

    let mut changed = false;
    if resp.clicked() {
        *value = !*value;
        changed = true;
        if ui.ctx().input(|i| i.pointer.primary_released()) {
            resp.surrender_focus();
        }
    }

    let focused = ui.memory(|m| m.has_focus(resp.id));
    let ht = ease_out_quad(anim_bool(
        ui.ctx(),
        Id::new(("sw_hover", id_salt)),
        resp.hovered() || focused,
        HOVER_ANIM_SECS,
    ));

    let p = ui.painter();
    let text_top = row_rect.center().y - text_h * 0.5;
    let title_col = lerp_color(INK_PRIMARY, INK_STRONG, ht);
    p.galley(pos2(row_rect.min.x, text_top), title_galley, title_col);

    let track = Rect::from_min_size(
        pos2(
            row_rect.max.x - switch_w,
            row_rect.center().y - switch_h * 0.5,
        ),
        vec2(switch_w, switch_h),
    );
    paint_sliding_switch(ui.ctx(), p, id_salt, track, *value, ht, focused);
    changed
}

/// Compact uppercase monospace toggle row (24px tall) using the Option 2 0px sliding switch.
fn artcraft_mono_toggle_row(
    ui: &mut egui::Ui,
    id_salt: &str,
    label: &str,
    total_w: f32,
    value: &mut bool,
) -> bool {
    let (row_rect, _) = ui.allocate_exact_size(vec2(total_w, 24.0), Sense::hover());
    let switch_w = 38.0;
    let toggle_rect = Rect::from_min_size(
        pos2(
            row_rect.max.x - switch_w,
            row_rect.center().y - H_TOGGLE * 0.5,
        ),
        vec2(switch_w, H_TOGGLE),
    );
    let resp = ui
        .interact(row_rect, Id::new(("mono_toggle", id_salt)), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if resp.gained_focus() && !resp.is_pointer_button_down_on() {
        resp.scroll_to_me(None);
    }
    let mut changed = false;
    if resp.clicked() {
        *value = !*value;
        changed = true;
        if ui.ctx().input(|i| i.pointer.primary_released()) {
            resp.surrender_focus();
        }
    }
    let focused = ui.memory(|m| m.has_focus(resp.id));
    let ht = ease_out_quad(anim_bool(
        ui.ctx(),
        Id::new(("mono_toggle_h", id_salt)),
        resp.hovered() || focused,
        HOVER_ANIM_SECS,
    ));
    let p = ui.painter();
    p.text(
        pos2(row_rect.min.x, row_rect.center().y),
        Align2::LEFT_CENTER,
        label,
        mono(T_TEXT),
        lerp_color(INK_PRIMARY, INK_STRONG, ht),
    );
    paint_sliding_switch(ui.ctx(), p, id_salt, toggle_rect, *value, ht, focused);
    changed
}

fn artcraft_select_row(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    label: &str,
    selected: bool,
    width: f32,
) -> egui::Response {
    artcraft_select_row_h(ui, id_salt, label, selected, width, 26.0)
}

fn artcraft_select_row_h(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    label: &str,
    selected: bool,
    width: f32,
    height: f32,
) -> egui::Response {
    artcraft_detail_row_h(ui, id_salt, label, "", selected, width, height)
}

/// A select row with a quieter value at its right end.
fn artcraft_detail_row_h(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    label: &str,
    detail: &str,
    selected: bool,
    width: f32,
    height: f32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.gained_focus() && !resp.is_pointer_button_down_on() {
        resp.scroll_to_me(None);
    }
    let ht = ease_hover(anim_bool(
        ui.ctx(),
        Id::new(("sel_row_h", id_salt)),
        resp.hovered() || resp.has_focus(),
        HOVER_ANIM_SECS,
    ));
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 0.0, lerp_color(INVERT_BG, INVERT_BG_HOVER, ht));
        if resp.has_focus() {
            painter.rect_stroke(rect, 0.0, Stroke::new(1.0_f32, ACCENT), StrokeKind::Inside);
        }
    } else {
        painter.rect_filled(rect, 0.0, lerp_color(BG_SUNKEN, INVERT_BG, ht));
        painter.rect_stroke(
            rect,
            0.0,
            Stroke::new(
                1.0_f32,
                if resp.has_focus() {
                    ACCENT
                } else {
                    lerp_color(LINE_SOLID, INVERT_BG, ht)
                },
            ),
            StrokeKind::Inside,
        );
    }
    let fg = if selected {
        INVERT_FG
    } else {
        lerp_color(INK_PRIMARY, INVERT_FG, ht)
    };
    let mut max_text_w = (rect.width() - 20.0).max(1.0);
    if !detail.is_empty() {
        let ink = if selected {
            INVERT_FG
        } else {
            lerp_color(INK_MUTED, INVERT_FG, ht)
        };
        let shown = painter.text(
            rect.right_center() - vec2(10.0, 0.0),
            Align2::RIGHT_CENTER,
            detail,
            mono(T_TEXT),
            ink,
        );
        max_text_w = (max_text_w - shown.width() - 10.0).max(1.0);
    }
    let mut job = egui::text::LayoutJob::simple_singleline(label.to_owned(), mono(T_TEXT), fg);
    job.wrap.max_width = max_text_w;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = painter.layout_job(job);
    let elided = galley.elided;
    painter.galley(
        pos2(rect.min.x + 10.0, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    if elided {
        resp.clone().artcraft_tip(label);
    }
    resp
}

fn artcraft_numbered_row(
    ui: &mut egui::Ui,
    idx: usize,
    num: &str,
    label: &str,
    folder_hint: Option<&str>,
    width: f32,
    is_loading: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, RECENT_ROW_H), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let ht = ease_out_quad(anim_bool(
        ui.ctx(),
        Id::new(("recent_row_h", idx)),
        resp.hovered() || is_loading,
        HOVER_ANIM_SECS,
    ));
    let painter = ui.painter();
    if ht > 0.01 {
        painter.rect_filled(rect, 0.0, lerp_color(BG_CANVAS, BG_HOVER, ht));
    }
    // Paint top hairline AFTER hover fill (footer paints its own top hairline so there is never a 2px double line).
    let top_y = rect.min.y.round() + 0.5;
    painter.line_segment(
        [pos2(rect.min.x, top_y), pos2(rect.max.x, top_y)],
        Stroke::new(1.0_f32, LINE_SOLID),
    );
    painter.text(
        pos2(rect.min.x + LANDING_PAD, rect.center().y),
        Align2::LEFT_CENTER,
        num,
        mono(T_TEXT),
        lerp_color(INK_FAINT, INK_STRONG, ht),
    );
    let folder_upper = folder_hint.map(|f| f.to_uppercase());
    let folder_galley = if !is_loading && let Some(folder) = folder_upper.as_deref() {
        let max_fw = (width * 0.28).min(110.0);
        let mut job =
            egui::text::LayoutJob::simple_singleline(folder.to_owned(), mono(T_TEXT), INK_FAINT);
        job.wrap.max_width = max_fw;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        Some(painter.layout_job(job))
    } else {
        None
    };
    let folder_w = folder_galley.as_ref().map_or(0.0, |g| g.size().x + 12.0);
    let right_pad = if is_loading {
        LANDING_PAD + 64.0
    } else {
        LANDING_PAD + 18.0 + folder_w
    };
    let name_x = rect.min.x + LANDING_PAD + 24.0;
    let max_name_w = (rect.max.x - right_pad - name_x).max(1.0);
    let name_col = lerp_color(INK_PRIMARY, INK_STRONG, ht);
    let mut name_job =
        egui::text::LayoutJob::simple_singleline(label.to_owned(), mono(T_TEXT), name_col);
    name_job.wrap.max_width = max_name_w;
    name_job.wrap.max_rows = 1;
    name_job.wrap.break_anywhere = true;
    let name_galley = painter.layout_job(name_job);
    if name_galley.elided {
        resp.clone().artcraft_tip(label);
    }
    painter.galley(
        pos2(name_x, rect.center().y - name_galley.size().y * 0.5),
        name_galley,
        name_col,
    );
    if is_loading {
        painter.text(
            pos2(rect.max.x - LANDING_PAD, rect.center().y),
            Align2::RIGHT_CENTER,
            "LOADING…",
            mono(T_TEXT),
            INK_STRONG,
        );
    } else {
        if let Some(fg) = folder_galley {
            let fx = rect.max.x - LANDING_PAD - 18.0 - fg.size().x;
            painter.galley(pos2(fx, rect.center().y - fg.size().y * 0.5), fg, INK_FAINT);
        }
        painter.text(
            pos2(rect.max.x - LANDING_PAD, rect.center().y),
            Align2::RIGHT_CENTER,
            "↗",
            mono(T_TEXT),
            lerp_color(INK_FAINT, INK_STRONG, ht),
        );
    }
    resp
}

fn draw_artcraft_progress(ui: &mut egui::Ui, width: f32, fraction: f32, label: &str) {
    ui.label(
        egui::RichText::new(label)
            .size(T_TEXT)
            .family(FontFamily::Monospace)
            .color(INK_PRIMARY),
    );
    ui.add_space(6.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, BG_SUNKEN);
    let inner = rect.shrink(1.0);
    let fill_w = (inner.width() * fraction.clamp(0.0, 1.0))
        .max(2.0)
        .min(inner.width());
    painter.rect_filled(
        Rect::from_min_size(inner.min, vec2(fill_w, inner.height())),
        0.0,
        ACCENT,
    );
    painter.rect_stroke(
        rect,
        0.0,
        Stroke::new(1.0_f32, LINE_SOLID),
        StrokeKind::Inside,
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
    let ht = ease_hover(anim_bool(
        ui.ctx(),
        Id::new(("flat_ico_h", id)),
        resp.hovered() || resp.has_focus(),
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
    if resp.clicked() {
        note_control_click(ui.ctx());
    }
    resp
}

#[cfg(test)]
pub(crate) mod landing_tests {
    use super::*;

    #[test]
    fn menu_bounds_include_the_rule_and_visible_rows() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        for count in [0, 1, 5] {
            let recents: Vec<_> = (0..count)
                .map(|i| media_library::RecentItem {
                    path: format!("clip{i}.mp4").into(),
                    display_name: format!("clip{i}.mp4"),
                    opened_at: 0,
                })
                .collect();
            for size in [
                vec2(540.0, landing_min_height(count) as f32),
                vec2(1240.0, 720.0),
            ] {
                let screen = Rect::from_min_size(Pos2::ZERO, size);
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE)
                            .show(ctx, |ui| {
                                landing_content(ui, screen, &recents, None, None);
                            });
                    },
                );
                let mut bounds = Rect::NOTHING;
                let mut rows = 0;
                let mut icon = false;
                for clipped in output.shapes {
                    let rect = match clipped.shape {
                        egui::Shape::Mesh(mesh) => {
                            icon = true;
                            mesh.calc_bounds()
                        }
                        egui::Shape::LineSegment { points, .. } => {
                            Rect::from_two_pos(points[0], points[1])
                        }
                        egui::Shape::Rect(r) if r.rect != screen => r.rect,
                        egui::Shape::Text(t) => {
                            if t.galley.text().ends_with(".mp4") {
                                rows += 1;
                            }
                            Rect::from_min_size(t.pos, t.galley.size())
                        }
                        _ => continue,
                    };
                    bounds = bounds.union(rect);
                }
                assert!(icon);
                assert_eq!(rows, count);
                assert!(screen.contains_rect(bounds));
                assert!(
                    bounds.center().distance(screen.center()) < 1.0,
                    "{bounds:?} in {screen:?}"
                );
            }
        }
    }

    #[test]
    fn audio_tile_stays_centered_above_controls() {
        let ctx = egui::Context::default();
        for size in [vec2(480.0, 340.0), vec2(1240.0, 720.0)] {
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    icons::paint_app_icon(
                        &ctx.layer_painter(LayerId::background()),
                        screen.center(),
                        icon_size(screen),
                    );
                },
            );
            let egui::Shape::Mesh(mesh) = &output.shapes[0].shape else {
                panic!("missing audio icon")
            };
            let rect = mesh.calc_bounds();
            assert!(rect.center().distance(screen.center()) < 0.5);
            assert!(rect.bottom() < screen.bottom() - PLAYBACK_BAR_H - S_LG);
        }
    }

    #[test]
    fn hour_long_timestamps_fit_the_seekbar_columns() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let painter = ui.painter();
                let width = |text: &str| {
                    painter
                        .layout_no_wrap(text.to_owned(), mono(T_TEXT), INK_PRIMARY)
                        .size()
                        .x
                };
                let (one_left, one_right) = seek_time_columns(painter, 3600.0);
                assert_eq!(one_left, 56.0);
                assert_eq!(one_right, 62.0);
                for secs in [3600.0, 36_000.0, 360_000.0] {
                    let label = format_secs_compact(secs);
                    let (left_col, right_col) = seek_time_columns(painter, secs);
                    assert!(
                        left_col + 0.01 >= width(&label),
                        "{label} is {}px in a {left_col}px column",
                        width(&label)
                    );
                    assert!(
                        right_col + 0.01 >= width(&format!("-{label}")),
                        "-{label} is {}px in a {right_col}px column",
                        width(&format!("-{label}"))
                    );
                }
            });
        });
    }

    #[test]
    fn smooth_scrubber_glides_and_resets() {
        let ctx = egui::Context::default();
        let id = Id::new("test_scrubber");
        let mut t = 0.0;
        let run_step = |ctx: &egui::Context, time: f64, target: f32, reset: bool| -> f32 {
            let mut val = 0.0;
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    predicted_dt: 1.0 / 60.0,
                    ..Default::default()
                },
                |ctx| {
                    val = smooth_scrubber(ctx, id, target, SCRUBBER_TAU_CLICK, reset);
                },
            );
            val
        };

        // Initial value snaps immediately.
        assert_eq!(run_step(&ctx, t, 0.1, false), 0.1);

        // Jumping to 0.9 glides monotonically without teleporting.
        let mut prev = 0.1;
        for _ in 0..5 {
            t += 1.0 / 60.0;
            let cur = run_step(&ctx, t, 0.9, false);
            assert!(
                cur > prev && cur < 0.9,
                "expected glide between {prev} and 0.9, got {cur}"
            );
            prev = cur;
        }

        // Settling converges cleanly to exact target.
        for _ in 0..40 {
            t += 1.0 / 60.0;
            prev = run_step(&ctx, t, 0.9, false);
        }
        assert_eq!(prev, 0.9);

        // Explicit reset snaps immediately to the new value.
        t += 1.0 / 60.0;
        assert_eq!(run_step(&ctx, t, 0.0, true), 0.0);
    }

    #[test]
    fn click_on_popover_overlapping_bar_keeps_it_open() {
        // In a short window a popover is pushed down over the bar; a click on
        // the popover there belongs to the popover, not the bar.
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(480.0, 360.0));
        let mut state = AppState::for_ui_test();
        state.snapshot.path = Some("clip.mp4".into());
        state.snapshot.duration_secs = 100.0;
        state.snapshot.position_secs = 20.0;
        state.snapshot.video_width = 1920;
        state.snapshot.video_height = 1080;
        state.hud_alpha = 1.0;
        state.active_popover = ActivePopover::Quick;
        state.rendered_popover = ActivePopover::Quick;
        state.popover_alpha = 1.0;

        let run = |ctx: &egui::Context, state: &mut AppState, t: f64, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, state);
                },
            );
        };
        run(&ctx, &mut state, 0.0, vec![]);
        run(&ctx, &mut state, 1.0 / 60.0, vec![]);

        let bar = ctx
            .data(|d| d.get_temp::<Rect>(Id::new("osc_bar_rect")))
            .expect("bottom bar rect recorded");
        let pop = ctx
            .memory(|m| m.area_rect(Id::new("osc_popover")))
            .expect("popover laid out");
        // The panel scrolls instead of running off the top of a short window.
        assert!(
            screen.shrink(POPOVER_SCREEN_MARGIN).contains_rect(pop),
            "popover {pop:?} must stay inside {screen:?}"
        );
        let overlap = bar.intersect(pop);
        assert!(overlap.is_positive(), "popover should overlap the bar here");
        // A spot on the popover's padding inside the overlap: no widget, just the panel.
        let pos = pos2(pop.min.x + 4.0, overlap.center().y);
        assert_eq!(
            ctx.layer_id_at(pos).map(|l| l.id),
            Some(Id::new("osc_popover"))
        );

        for (i, pressed) in [(2, true), (3, false)] {
            run(
                &ctx,
                &mut state,
                i as f64 / 60.0,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(state.active_popover, ActivePopover::Quick);

        // The bar itself, left of the popover, still answers to the bar.
        let bar_pos = pos2(bar.min.x + 2.0, bar.min.y + 2.0);
        assert!(!pop.contains(bar_pos));
        assert!(!is_overlay_layer_at(&ctx, bar_pos));
        assert!(is_overlay_layer_at(&ctx, pos));
    }

    #[test]
    fn folder_sort_and_filter_start_at_top_without_resizing() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let current = dir.join("src/ui.rs");
        let mut files = vec![dir.join("Cargo.toml"); 40];
        files.push(current.clone());
        let mut state = AppState::for_ui_test();
        state.folder.open_explicit_list(files);
        state.folder.select(&current);
        assert_eq!(state.folder.current_index(), Some(40));
        state.snapshot.path = Some(current.clone());
        state.menu(ActivePopover::Folder);
        state.rendered_popover = ActivePopover::Folder;
        state.popover_alpha = 1.;
        for size in [vec2(960., 540.), vec2(480., 270.)] {
            let ctx = egui::Context::default();
            apply_artcraft_theme(&ctx);
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            let show = |s: &mut AppState| {
                for _ in 0..3 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ctx| {
                            draw_active_popover(ctx, s, screen, None);
                        },
                    );
                }
                ctx.memory(|m| m.area_rect(Id::new("osc_popover"))).unwrap()
            };
            let full = show(&mut state);
            assert!(screen.contains_rect(full));
            for (query, count) in [("ui.RS", 1), ("NO RESULTS", 0), ("", 41)] {
                state.player.search = query.into();
                assert_eq!(show(&mut state), full);
                assert_eq!(state.player.folder_matches.len(), count);
            }
            use navigation::FolderOrder::*;
            for order in [Date, Size, Shuffle(5), Name] {
                state.folder.sort(order);
                assert_eq!(show(&mut state), full);
                let start = std::time::Instant::now();
                while state.folder.sorting {
                    state.folder.poll_events();
                    assert!(start.elapsed().as_secs() < 5);
                    std::thread::yield_now();
                }
                assert_eq!(show(&mut state), full);
                assert_eq!(state.folder.current(), Some(&current));
                assert_eq!(
                    ctx.data(|d| d.get_temp::<f32>(Id::new("folder_scroll_y"))),
                    Some(0.)
                );
            }
        }
    }

    #[test]
    fn settings_modal_fits_and_keeps_stable_bounds_across_categories() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        for size in [vec2(960., 540.), vec2(480., 270.)] {
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            let mut state = AppState::for_ui_test();
            state.open_settings(None);
            state.settings_alpha = 1.0;
            let mut first_rect = None;
            for cat in [
                SettingsCategory::Playback,
                SettingsCategory::VideoAudio,
                SettingsCategory::Subtitles,
                SettingsCategory::WindowControls,
                SettingsCategory::FilesHistory,
                SettingsCategory::Export,
                SettingsCategory::Shortcuts,
            ] {
                state.set_settings_category(cat);
                state.settings_tab_alpha = 1.0;
                for _ in 0..3 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ctx| {
                            draw_ui(ctx, &mut state);
                        },
                    );
                }
                let modal = ctx
                    .memory(|m| m.area_rect(Id::new("settings_modal")))
                    .expect("settings modal rect");
                assert!(
                    screen.contains_rect(modal),
                    "{cat:?} {modal:?} outside {screen:?}"
                );
                if let Some(expected) = first_rect {
                    assert_eq!(
                        modal, expected,
                        "settings modal jumped between categories on {size:?}: {cat:?}"
                    );
                } else {
                    first_rect = Some(modal);
                }
            }
        }
    }

    #[test]
    fn settings_only_scroll_where_they_have_to() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let mut state = AppState::for_ui_test();
        state.open_settings(None);
        state.settings_alpha = 1.0;
        state.settings_tab_alpha = 1.0;
        for cat in [
            SettingsCategory::Playback,
            SettingsCategory::VideoAudio,
            SettingsCategory::Subtitles,
            SettingsCategory::WindowControls,
            SettingsCategory::FilesHistory,
            SettingsCategory::Export,
        ] {
            state.set_settings_category(cat);
            state.settings_tab_alpha = 1.0;
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1240., 720.))),
                        ..Default::default()
                    },
                    |ctx| {
                        draw_ui(ctx, &mut state);
                    },
                );
            }
            let hidden: f32 = ctx
                .data(|d| d.get_temp(Id::new("settings_hidden_height")))
                .unwrap();
            // Export is the one long page.
            assert!(
                cat == SettingsCategory::Export || hidden <= 0.0,
                "{cat:?} scrolls by {hidden}"
            );
        }
    }

    #[test]
    fn popovers_fit_above_the_bar() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(960., 540.));
        let mut state = AppState::for_ui_test();
        state.snapshot.path = Some("clip.mp4".into());
        state.snapshot.duration_secs = 100.;
        state.snapshot.video_width = 1920;
        state.snapshot.video_height = 1080;
        state.hud_alpha = 1.;
        state.popover_alpha = 1.;
        use ActivePopover::*;
        for kind in [Quick, Tracks, Cuts, Frame, Position, Queue, Segments] {
            state.active_popover = kind;
            state.rendered_popover = kind;
            state.player.trigger_rect = std::option::Option::None;
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        draw_ui(ctx, &mut state);
                    },
                );
            }
            let pop = ctx.memory(|m| m.area_rect(Id::new("osc_popover"))).unwrap();
            let bar = ctx
                .data(|d| d.get_temp::<Rect>(Id::new("osc_bar_rect")))
                .unwrap();
            assert!(
                pop.max.y <= bar.min.y && screen.contains_rect(pop),
                "{kind:?} {pop:?} {bar:?}"
            );
            assert!((pop.max.x - bar.max.x).abs() < 1., "{kind:?}");
        }
    }

    #[test]
    fn queue_header_and_ab_seekbar_and_trim_morph_overlaps_cleanly() {
        let mut s = trim_test_state();
        assert_eq!(menus::queue_header_title(&s), "EXPORT QUEUE");

        // Midpoint of trim morph must never flash completely empty.
        let mid_normal = ease_out_quad(((0.58_f32 - 0.5) / 0.58).clamp(0.0, 1.0));
        let mid_trim = ease_out_quad(((0.5_f32 - 0.34) / 0.66).clamp(0.0, 1.0));
        assert!(
            mid_normal + mid_trim > 0.35,
            "trim morph dipped too dark: normal={mid_normal}, trim={mid_trim}"
        );

        // A–B repeat paints a violet highlight span on the seekbar.
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        s.trim_mode = false;
        s.trim_anim = 0.0;
        s.player.repeat = [Some(2.0), Some(7.0)];
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(960., 540.));
        let mut output = None;
        for i in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(i as f64),
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, &mut s);
                },
            ));
        }
        let out = output.unwrap();
        let mut rect_fills = Vec::new();
        fn collect_fills(shape: &egui::Shape, out: &mut Vec<Color32>) {
            match shape {
                egui::Shape::Rect(r) => out.push(r.fill),
                egui::Shape::Vec(children) => {
                    for c in children {
                        collect_fills(c, out);
                    }
                }
                _ => {}
            }
        }
        for cs in &out.shapes {
            collect_fills(&cs.shape, &mut rect_fills);
        }
        let has_accent_rect = rect_fills
            .iter()
            .any(|c| c.r() == ACCENT.r() && c.b() == ACCENT.b() && c.a() > 0);
        assert!(
            has_accent_rect,
            "expected violet A–B repeat span on seekbar; fills={rect_fills:?}"
        );

        // Option 2 sliding switch: OFF-hover fill stays strictly darker than ON fill.
        let off_hover = lerp_color(BG_SUNKEN, BG_HOVER, 1.0);
        let on_idle = INVERT_BG;
        assert!(
            (off_hover.r() as u32 + off_hover.g() as u32 + off_hover.b() as u32)
                < (on_idle.r() as u32 + on_idle.g() as u32 + on_idle.b() as u32) / 2,
            "OFF hover must never visually mimic ON state"
        );

        // Right-click context menu opens clamped inside screen.
        s.open_context_menu(pos2(950.0, 530.0));
        s.rendered_popover = ActivePopover::ContextMenu;
        s.popover_alpha = 1.0;
        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, &mut s);
                },
            );
        }
        let menu_r = ctx
            .memory(|m| m.area_rect(Id::new("osc_popover")))
            .expect("context menu rect");
        assert!(
            screen.contains_rect(menu_r),
            "context menu clipped: {menu_r:?}"
        );

        // Settings search matches live controls and OSD settles back to Idle.
        s.open_settings(None);
        s.player.settings_search = "scroll".into();
        s.settings_alpha = 1.0;
        s.settings_tab_alpha = 1.0;
        let mut out = None;
        for i in 10..13 {
            out = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(i as f64),
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, &mut s);
                },
            ));
        }
        fn has_text(shape: &egui::Shape, needle: &str) -> bool {
            match shape {
                egui::Shape::Text(t) => t.galley.text().contains(needle),
                egui::Shape::Vec(children) => children.iter().any(|c| has_text(c, needle)),
                _ => false,
            }
        }
        let found_scroll = out
            .unwrap()
            .shapes
            .iter()
            .any(|cs| has_text(&cs.shape, "MOUSE WHEEL ACTION"));
        assert!(found_scroll, "expected live search result for 'scroll'");

        s.settings_open = false;
        s.last_pointer_activity = std::time::Instant::now() - crate::state::HUD_HOLD;
        for _ in 0..80 {
            s.update_fades(0.02, false, false, false);
        }
        assert_eq!(s.repaint_hint(), crate::state::RepaintHint::Idle);
    }

    #[test]
    fn closing_folder_and_popovers_keeps_stable_x_and_trim_tools_animate() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(960.0, 540.0));
        let mut s = trim_test_state();
        s.trim_mode = false;
        s.trim_anim = 0.0;
        let files = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"); 12];
        s.folder.open_explicit_list(files);

        let mut t = 0.0_f64;
        let mut step = |s: &mut AppState, dt: f32| {
            t += f64::from(dt);
            s.update_fades(dt, true, false, false);
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(t),
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, s);
                },
            );
        };
        step(&mut s, 0.02);

        // Open Folder anchored to its button, settle, then close and assert X never shifts!
        let folder_btn = ctx.read_response(Id::new("folder_count")).unwrap().rect;
        s.player.trigger_rect = Some(folder_btn);
        s.menu(ActivePopover::Folder);
        for _ in 0..12 {
            step(&mut s, 0.02);
        }
        let open_rect = ctx
            .memory(|m| m.area_rect(Id::new("osc_popover")))
            .expect("open folder popover");
        s.menu(ActivePopover::Folder);
        assert_eq!(s.active_popover, ActivePopover::None);
        for _ in 0..3 {
            step(&mut s, 0.02);
            let closing_rect = ctx
                .memory(|m| m.area_rect(Id::new("osc_popover")))
                .expect("closing folder popover");
            assert!(
                (closing_rect.min.x - open_rect.min.x).abs() < 0.5,
                "folder popover shifted horizontally while closing: open={open_rect:?}, closing={closing_rect:?}"
            );
        }
        for _ in 0..10 {
            step(&mut s, 0.02);
        }
        assert_eq!(s.rendered_popover, ActivePopover::None);

        // Trim 3-dot menu: Cuts -> Quick -> Back fades and rises like any other popover.
        s.toggle_trim_mode();
        for _ in 0..15 {
            step(&mut s, 0.02);
        }
        s.menu(ActivePopover::Cuts);
        for _ in 0..12 {
            step(&mut s, 0.02);
        }
        assert_eq!(s.rendered_popover, ActivePopover::Cuts);
        // Left and bottom edge of each page on every frame of the change.
        let mut swap = |s: &mut AppState, from: ActivePopover, to: ActivePopover| {
            let mut seen = vec![];
            for _ in 0..20 {
                step(s, 0.02);
                let r = ctx.memory(|m| m.area_rect(Id::new("osc_popover"))).unwrap();
                // Nothing is drawn between the two.
                if s.popover_alpha > 0.0 {
                    seen.push((s.rendered_popover, r.left(), r.bottom()));
                }
            }
            for page in [from, to] {
                let at: Vec<_> = seen.iter().filter(|f| f.0 == page).collect();
                assert!(at.len() > 1, "{page:?}: no frames");
                assert!(at.iter().all(|f| f.1 == at[0].1), "{page:?}: {at:?}");
                assert!(at.iter().any(|f| f.2 != at[0].2), "{page:?}: {at:?}");
            }
        };
        s.open_quick();
        swap(&mut s, ActivePopover::Cuts, ActivePopover::Quick);
        assert_eq!(s.rendered_popover, ActivePopover::Quick);
        // On 960x540 Quick Export fits without scrolling!
        let quick_scroll_id = ctx
            .data(|d| d.get_temp::<Id>(Id::new("last_menu_scroll")))
            .unwrap();
        let quick_scroll = egui::scroll_area::State::load(&ctx, quick_scroll_id).unwrap();
        assert_eq!(quick_scroll.offset.y, 0.0);

        s.menu(ActivePopover::Cuts);
        swap(&mut s, ActivePopover::Quick, ActivePopover::Cuts);
        assert_eq!(s.rendered_popover, ActivePopover::Cuts);

        // Trim zoom animates overview scrollbar smoothly instead of snapping in 1 frame.
        s.zoom_timeline(0.5, 0.4, 0.0);
        step(&mut s, 1.0 / 60.0);
        let lo = ctx
            .data(|d| d.get_temp::<f32>(Id::new("trim_view_lo_anim")))
            .unwrap();
        let hi = ctx
            .data(|d| d.get_temp::<f32>(Id::new("trim_view_hi_anim")))
            .unwrap();
        let (t_lo, t_hi) = s.cuts.viewport.unwrap();
        let max_idx = (s.current_index.as_ref().unwrap().len() - 1) as f32;
        assert!(
            lo > 0.0 && lo < t_lo / max_idx,
            "expected smooth animated zoom start: lo={lo}, target={}",
            t_lo / max_idx
        );
        assert!(
            hi < 1.0 && hi > t_hi / max_idx,
            "expected smooth animated zoom end: hi={hi}, target={}",
            t_hi / max_idx
        );
    }

    #[test]
    fn scrollbar_clears_content_and_settings_border_and_hw_encoders_never_overlap() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(960.0, 540.0));
        let mut s = trim_test_state();
        s.trim_mode = false;
        s.trim_anim = 0.0;

        // 1. Folder playlist: scrollbar handle sits strictly right of row borders,
        //    and the sort strip matches search/row right edge.
        let files = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"); 30];
        s.folder.open_explicit_list(files);
        s.menu(ActivePopover::Folder);
        s.rendered_popover = ActivePopover::Folder;
        s.popover_alpha = 1.0;
        let mut out = None;
        for i in 0..3 {
            out = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(i as f64),
                    ..Default::default()
                },
                |ctx| {
                    draw_active_popover(ctx, &mut s, screen, None);
                },
            ));
        }
        let search_r = ctx
            .read_response(Id::new(("field", "search_folder")))
            .unwrap()
            .rect;
        let sort_last_r = ctx
            .read_response(Id::new(("folder_sort", 3usize)))
            .unwrap()
            .rect;
        let row0_r = ctx
            .read_response(Id::new(("playlist", 0usize)))
            .unwrap_or_else(|| {
                // artcraft_select_row uses an auto-allocated id; check outer search width match instead.
                ctx.read_response(Id::new(("sec_btn", "folder_reveal")))
                    .unwrap()
            })
            .rect;
        assert!(
            (sort_last_r.max.x - row0_r.max.x).abs() <= 2.0,
            "sort strip ({sort_last_r:?}) must align with content edge ({row0_r:?})"
        );
        let content_right = row0_r.max.x.max(search_r.max.x);
        let mut handle_rects = Vec::new();
        fn collect_rects(shape: &egui::Shape, out: &mut Vec<egui::epaint::RectShape>) {
            match shape {
                egui::Shape::Rect(r) => out.push(r.clone()),
                egui::Shape::Vec(children) => {
                    for c in children {
                        collect_rects(c, out);
                    }
                }
                _ => {}
            }
        }
        for cs in &out.unwrap().shapes {
            collect_rects(&cs.shape, &mut handle_rects);
        }
        let narrow_rects: Vec<(Rect, Color32)> = handle_rects
            .iter()
            .filter(|r| r.rect.width() <= 10.0 && r.rect.height() >= 10.0)
            .map(|r| (r.rect, r.fill))
            .collect();
        let scroll_handles: Vec<Rect> = handle_rects
            .iter()
            .filter(|r| {
                r.rect.width() >= 1.0
                    && r.rect.width() <= 6.0
                    && r.rect.height() >= 16.0
                    && r.fill.a() > 0
            })
            .map(|r| r.rect)
            .collect();
        assert!(
            !scroll_handles.is_empty() && scroll_handles.iter().all(|h| h.min.x > content_right),
            "expected scrollbar handle strictly right of content ({content_right}); handles={scroll_handles:?}; narrow={narrow_rects:?}"
        );

        // 2. Settings modal: outer LINE_STRONG outline paints AFTER sidebar background fill,
        //    and HW ENCODERS with 6 encoders never overlaps its label.
        s.active_popover = ActivePopover::None;
        s.rendered_popover = ActivePopover::None;
        s.available_hw_encoders = vec![
            "hevc_amf".into(),
            "hevc_qsv".into(),
            "h264_amf".into(),
            "h264_qsv".into(),
            "h264_mf".into(),
            "av1_amf".into(),
        ];
        s.open_settings(Some(SettingsCategory::Export));
        s.settings_alpha = 1.0;
        s.settings_tab_alpha = 1.0;
        let mut set_out = None;
        for i in 4..7 {
            set_out = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(i as f64),
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, &mut s);
                },
            ));
        }
        let modal = ctx
            .memory(|m| m.area_rect(Id::new("settings_modal")))
            .expect("settings modal");
        let shapes = set_out.unwrap().shapes;
        let mut flat_rects = Vec::new();
        let mut text_boxes: Vec<(String, Rect)> = Vec::new();
        fn collect_all(
            shape: &egui::Shape,
            rects: &mut Vec<egui::epaint::RectShape>,
            texts: &mut Vec<(String, Rect)>,
        ) {
            match shape {
                egui::Shape::Rect(r) => rects.push(r.clone()),
                egui::Shape::Text(t) => {
                    texts.push((
                        t.galley.text().to_owned(),
                        Rect::from_min_size(t.pos, t.galley.size()),
                    ));
                }
                egui::Shape::Vec(children) => {
                    for c in children {
                        collect_all(c, rects, texts);
                    }
                }
                _ => {}
            }
        }
        for cs in &shapes {
            collect_all(&cs.shape, &mut flat_rects, &mut text_boxes);
        }
        let rail_fill_idx = flat_rects
            .iter()
            .position(|r| r.fill == Color32::from_rgb(12, 12, 15))
            .expect("sidebar rail fill");
        let outer_stroke_idx = flat_rects
            .iter()
            .rposition(|r| r.rect == modal && r.stroke.color == LINE_STRONG && r.stroke.width > 0.0)
            .expect("outer settings modal stroke");
        assert!(
            outer_stroke_idx > rail_fill_idx,
            "outer settings border ({outer_stroke_idx}) must paint AFTER sidebar rail fill ({rail_fill_idx})"
        );

        let hw_lbl = text_boxes
            .iter()
            .find(|(t, _)| t == "HW ENCODERS")
            .expect("HW ENCODERS label")
            .1;
        let hw_val = text_boxes
            .iter()
            .find(|(t, _)| t.contains("HEVC_AMF"))
            .expect("HW ENCODERS value")
            .1;
        assert!(
            !hw_lbl.intersects(hw_val),
            "HW ENCODERS label ({hw_lbl:?}) overlapped value ({hw_val:?})"
        );
    }

    #[test]
    fn export_backdrop_covers_and_blocks_bottom_bar() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 720.0));
        let mut state = AppState::for_ui_test();
        state.snapshot.path = Some("clip.mp4".into());
        state.snapshot.duration_secs = 100.0;
        state.snapshot.position_secs = 20.0;
        state.snapshot.video_width = 1920;
        state.snapshot.video_height = 1080;
        state.hud_alpha = 1.0;
        state.trim_mode = true;
        state.trim_anim = 1.0;
        state.save_sheet_open = true;
        state.export_running = true;
        state.sheet_alpha = 1.0;

        // First frame lays out bottom bar, backdrop, and export modal.
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(0.0),
                ..Default::default()
            },
            |ctx| {
                draw_ui(ctx, &mut state);
            },
        );

        let bar_rect = ctx
            .data(|d| d.get_temp::<Rect>(Id::new("osc_bar_rect")))
            .expect("bottom bar rect recorded");
        let bar_click_pos = bar_rect.center();

        // Click directly on the darkened bottom timeline bar while export is running.
        let mut last_output = None;
        for (i, pressed) in [(1, true), (2, false)] {
            last_output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(i as f64 / 60.0),
                    events: vec![
                        egui::Event::PointerMoved(bar_click_pos),
                        egui::Event::PointerButton {
                            pos: bar_click_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, &mut state);
                },
            ));
        }

        // Playhead must NOT have been changed by clicking over the darkened timeline.
        assert_eq!(state.display_position_secs(), 20.0);
        assert!(state.save_sheet_open);

        // Hit-testing confirms the backdrop intercepts the bottom bar and the modal stays on top.
        assert_eq!(
            ctx.layer_id_at(bar_click_pos).map(|l| l.id),
            Some(Id::new("export_sheet_backdrop")),
            "backdrop must intercept pointer over bottom bar"
        );
        assert_eq!(
            ctx.layer_id_at(screen.center()).map(|l| l.id),
            Some(Id::new("export_sheet_modal")),
            "export modal must remain above backdrop even after clicking backdrop"
        );

        // Paint order confirms the full-screen backdrop draws after the bottom bar
        // and before the export modal header.
        let shapes = last_output.expect("frame output").shapes;
        let bar_idx = shapes
            .iter()
            .position(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.rect == bar_rect))
            .expect("bottom bar shape");
        let backdrop_idx = shapes
            .iter()
            .position(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.rect == screen))
            .expect("full-screen backdrop shape");
        let modal_idx = shapes
            .iter()
            .position(
                |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "EXPORT CLIP"),
            )
            .expect("export modal title shape");
        assert!(
            bar_idx < backdrop_idx,
            "backdrop ({backdrop_idx}) must paint over bottom bar ({bar_idx})"
        );
        assert!(
            backdrop_idx < modal_idx,
            "export modal ({modal_idx}) must paint over backdrop ({backdrop_idx})"
        );
    }

    #[test]
    fn only_the_final_extension_is_separate_from_the_rename_target() {
        assert_eq!(split_playback_title("CLIP.V2.MP4"), ("CLIP.V2", ".MP4"));
        assert_eq!(split_playback_title("夏の映像.MOV"), ("夏の映像", ".MOV"));
        assert_eq!(split_playback_title("CLIP"), ("CLIP", ""));
        assert_eq!(split_playback_title(".HIDDEN"), (".HIDDEN", ""));
    }

    #[test]
    fn playback_title_reserves_space_for_all_three_dots() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.debug_painter();
            let short = "CLIP.MP4";
            assert_eq!(playback_title(&painter, short, 300.0).text(), short);
            for width in [160.0, 231.5, 300.0] {
                let title = playback_title(&painter, &"ÉTÉ 2026 ".repeat(20), width);
                assert!(title.text().ends_with("..."));
                assert!(title.size().x <= width);
            }
        });
    }

    #[test]
    fn long_title_can_be_edited_and_closed_at_any_window_width() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let mut state = trim_test_state();
        state.trim_mode = false;
        state.trim_anim = 0.0;
        let title = format!("{}.mp4", "abcdefghij".repeat(14));
        state.snapshot.path = Some(title.clone().into());
        state.title_upper = title.to_uppercase();
        for width in [1280.0, 540.0] {
            state.begin_title_edit();
            for alpha in [0.0, 0.5, 1.0, 0.5] {
                state.title_edit_alpha = alpha;
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 720.0))),
                        ..Default::default()
                    },
                    |ctx| {
                        draw_ui(ctx, &mut state);
                    },
                );
                if alpha == 1.0 {
                    assert_eq!(state.title_edit_buf, "abcdefghij".repeat(14));
                    state.cancel_title_edit();
                }
            }
        }
    }

    #[test]
    fn volume_controls_compensate_for_mpv_gain_and_preserve_boost() {
        let mut state = AppState::for_ui_test();
        state.snapshot.volume = 50.0;
        assert_eq!(state.volume_percent(), 12.5);
        for percent in [0.0, 1.0, 25.0, 50.0, 75.0, 100.0] {
            state.set_volume_percent(percent);
            let gain = (state.snapshot.volume / 100.0).powi(3);
            assert!((gain * 100.0 - percent).abs() < 1e-9);
            assert!((state.volume_percent() - percent).abs() < 1e-9);
        }
        state.adjust_volume(5.0);
        assert_eq!(state.snapshot.volume, 105.0);
        state.adjust_volume(-10.0);
        assert!((state.volume_percent() - 95.0).abs() < 1e-9);
        state.adjust_volume(100.0);
        assert_eq!(state.snapshot.volume, 150.0);
        state.adjust_volume(-200.0);
        assert_eq!(state.snapshot.volume, 0.0);
    }

    pub(crate) fn trim_test_state() -> AppState {
        let mut state = AppState::for_ui_test();
        let tb = media_core::Rational::new(1, 30).unwrap();
        let entries = (0..300)
            .map(|i| media_core::FrameEntry {
                pts: i,
                duration: Some(1),
                keyframe: i % 30 == 0,
                size: 1000,
            })
            .collect();
        state.current_index = Some(std::sync::Arc::new(media_core::FrameIndex {
            time_base: tb,
            start_time: Some(0),
            entries,
            has_reordering: false,
            reliable: true,
            version: 2,
        }));
        state.snapshot.path = Some("clip.mp4".into());
        state.snapshot.duration_secs = 10.0;
        state.snapshot.position_secs = 0.0;
        state.snapshot.video_width = 1920;
        state.snapshot.video_height = 1080;
        state.hud_alpha = 1.0;
        state.trim_mode = true;
        state.trim_anim = 1.0;
        state.reset_trim_bounds();
        state
    }

    #[test]
    fn trim_survives_done_but_nothing_of_it_a_file_switch_and_return() {
        let mut s = trim_test_state();
        let split_and_name = |s: &mut AppState| {
            s.seek_display_lock = None;
            s.snapshot.position_secs = 2.0;
            s.split_segment();
            s.cuts.renaming = Some((s.cuts.active, "Intro".into()));
            s.finish_segment_name();
            assert!(s.cuts.several() && s.can_undo_trim());
        };
        let idx = s.current_index.clone();
        s.set_marks((10, 51));
        s.toggle_trim_mode();
        assert!(!s.trim_mode);
        s.toggle_trim_mode();
        assert_eq!(s.marks(), (10, 51));
        s.set_marks((0, 299));
        split_and_name(&mut s);
        s.toggle_trim_mode();
        s.toggle_trim_mode();
        assert!(s.cuts.several());
        for path in ["next.mp4", "clip.mp4"] {
            s.open_single_file(path.into(), true, false);
            assert!(!s.trim_handles_placed() && !s.trim_mode);
            assert!(s.cuts.segments.is_empty() && !s.can_undo_trim());
            assert!(s.cuts.viewport.is_none());
            s.snapshot.path = Some(path.into());
            s.current_index = idx.clone();
            s.reset_trim_bounds();
            s.toggle_trim_mode();
            s.undo_trim(false);
            assert_eq!(s.marks(), (0, 299));
            assert!(!s.cuts.several() && s.cuts.segments[0].name.is_none());
            split_and_name(&mut s);
        }
    }

    #[test]
    fn reopening_scrolled_menus_starts_at_the_top() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let mut s = trim_test_state();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(480., 270.));
        let draw = |s: &mut AppState| {
            for _ in 0..3 {
                s.update_fades(0.1, true, false, false);
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        draw_ui(ctx, s);
                    },
                );
            }
            ctx.data(|d| d.get_temp::<Id>(Id::new("last_menu_scroll")))
                .unwrap()
        };
        // Populate tracks so Tracks overflows on 480x270 and exercises scroll reset.
        for i in 1..=6 {
            s.snapshot.tracks.push(media_core::TrackInfo {
                id: i,
                kind: TrackKind::Audio,
                ff_index: None,
                demux_id: None,
                title: Some(format!("Audio {i}")),
                codec: Some("aac".into()),
                lang: Some("en".into()),
                selected: i == 1,
                is_default: i == 1,
                is_forced: false,
                external: false,
            });
        }
        for kind in [
            ActivePopover::Info,
            ActivePopover::Quick,
            ActivePopover::Tracks,
            ActivePopover::Cuts,
        ] {
            s.menu(kind);
            let id = draw(&mut s);
            let mut scroll = egui::scroll_area::State::load(&ctx, id).unwrap();
            scroll.offset.y = 60.;
            scroll.store(&ctx, id);
            draw(&mut s);
            assert!(
                egui::scroll_area::State::load(&ctx, id).unwrap().offset.y > 0.,
                "{kind:?}"
            );
            s.menu(kind);
            draw(&mut s);
            s.menu(kind);
            assert_eq!(id, draw(&mut s));
            assert_eq!(
                egui::scroll_area::State::load(&ctx, id).unwrap().offset.y,
                0.,
                "{kind:?}"
            );
            s.menu(kind);
            draw(&mut s);
        }
    }

    #[test]
    fn trim_undo_groups_a_drag_and_ignores_navigation_and_view_changes() {
        let mut s = trim_test_state();
        s.set_marks((15, 150));
        s.dragging_trim_handle = true;
        for frame in [33, 55, 49, 150] {
            s.drag_trim_in(frame)
        }
        s.end_scrub(None);
        assert_eq!(s.marks(), (150, 150));
        s.fit_cut();
        let (lo, hi) = s.cuts.viewport.unwrap();
        assert!(lo < 150. && hi > 150.);
        s.zoom_timeline(0.25, 0.75, 0.);
        let (a, b) = s.cuts.viewport.unwrap();
        assert_eq!(lo + 0.25 * (hi - lo), a + 0.25 * (b - a));
        s.zoom_timeline(0.25, 1., -100.);
        assert_eq!(s.cuts.viewport.unwrap().0, 0.);
        s.jump_mark(false);
        s.jump_mark(true);
        s.undo_trim(false);
        assert_eq!(s.marks(), (15, 150));
        s.undo_trim(true);
        assert_eq!(s.marks(), (150, 150));
        s.cuts.renaming = Some((s.cuts.active, " one frame ".into()));
        s.finish_segment_name();
        assert_eq!(s.cuts.segments[0].name.as_deref(), Some("one frame"));
        s.toggle_trim_mode();
        s.set_ab();
        s.toggle_trim_mode();
        assert_eq!(s.marks(), (150, 150));
        s.reset_trim_bounds();
        s.recompute_export_plan();
        assert_eq!(s.marks(), (0, 299));
        s.undo_trim(false);
        assert_eq!(s.marks(), (150, 150));
        assert_eq!(s.cuts.segments[0].name.as_deref(), Some("one frame"));
    }

    #[test]
    fn menu_reversal_settles_and_hidden_controls_stay_idle() {
        let mut s = trim_test_state();
        s.menu(ActivePopover::Info);
        s.update_fades(0.05, false, false, false);
        let opening = s.popover_alpha;
        assert!(opening > 0. && opening < 1.);
        s.menu(ActivePopover::Info);
        s.update_fades(0.02, false, false, false);
        assert!(s.popover_alpha > 0. && s.popover_alpha < opening);
        assert_eq!(s.rendered_popover, ActivePopover::Info);
        s.menu(ActivePopover::Folder);
        for _ in 0..20 {
            s.update_fades(0.02, false, false, false);
        }
        assert_eq!(s.rendered_popover, ActivePopover::Folder);
        s.menu(ActivePopover::Folder);
        s.ui_manually_hidden = true;
        s.adjust_volume(5.);
        s.toggle_loop();
        for _ in 0..20 {
            s.update_fades(0.02, false, false, false);
        }
        assert_eq!(s.hud_alpha, 0.);
        assert!(s.toast.is_none());
        assert_eq!(s.rendered_popover, ActivePopover::None);
        assert_eq!(s.repaint_hint(), crate::state::RepaintHint::Idle);
    }

    #[test]
    fn quick_custom_click_animates_in_place_and_can_reverse() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let mut s = trim_test_state();
        s.open_quick();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(960., 540.));
        let mut t = 0.;
        let mut frame = |s: &mut AppState, event: Option<(Pos2, bool)>| {
            t += 1. / 60.;
            s.update_fades(1. / 60., true, false, false);
            let events = event.map_or_else(Vec::new, |(pos, pressed)| {
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            });
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(t),
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, s);
                },
            );
        };
        let mix = || {
            ctx.data(|d| d.get_temp::<f32>(Id::new("quick_mode_transition")))
                .unwrap()
        };
        let button = |i: usize| {
            ctx.read_response(Id::new(("quick-mode", i)))
                .unwrap()
                .rect
                .center()
        };
        let save = || {
            ctx.read_response(Id::new(("pri_btn", "quick_save")))
                .unwrap()
                .rect
        };
        for _ in 0..12 {
            frame(&mut s, None);
        }
        let footer = save();
        assert_eq!(mix(), 0.);
        for i in [1, 0, 1] {
            let pos = button(i);
            frame(&mut s, Some((pos, true)));
            frame(&mut s, Some((pos, false)));
            assert_eq!(s.quick_draft.custom, i == 1);
            for _ in 0..3 {
                frame(&mut s, None);
            }
            assert!(mix() > 0. && mix() < 1.);
            assert_eq!(save(), footer);
        }
        for _ in 0..12 {
            frame(&mut s, None);
        }
        assert_eq!(mix(), 1.);
        assert_eq!(save(), footer);
        assert!(!s.settings.quick.custom);
    }

    #[test]
    fn camera_pip_and_quick_export_buttons_dispatch_separately() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let mut s = trim_test_state();
        s.toggle_trim_mode();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(480., 270.));
        let frame = |s: &mut AppState, events| {
            s.update_fades(0.1, true, false, false);
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, s);
                },
            );
        };
        let settle = |s: &mut AppState| {
            for _ in 0..6 {
                frame(s, vec![]);
            }
        };
        let click = |s: &mut AppState, id, button| {
            let pos = ctx.read_response(id).unwrap().rect.center();
            for pressed in [true, false] {
                frame(
                    s,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
        };
        use egui::PointerButton::{Primary, Secondary};
        settle(&mut s);
        click(&mut s, Id::new("capture"), Secondary);
        assert_eq!(s.active_popover, ActivePopover::Frame);
        assert!(s.player.capture_error.is_none());
        s.active_popover = ActivePopover::None;
        settle(&mut s);
        click(&mut s, Id::new("pip"), Primary);
        assert!(s.player.compact);
        s.toggle_compact();
        s.toggle_trim_mode();
        settle(&mut s);
        click(&mut s, Id::new(("sec_btn", "cut_actions")), Primary);
        assert_eq!(s.active_popover, ActivePopover::Cuts);
        s.active_popover = ActivePopover::None;
        settle(&mut s);
        // Clicking QUICK EXPORT runs directly without opening any settings menu!
        click(&mut s, Id::new(("sec_btn", "quick_export")), Primary);
        assert_eq!(s.active_popover, ActivePopover::None);
        // Quick Export settings live inside the 3-dot Trim tools menu.
        click(&mut s, Id::new(("sec_btn", "cut_actions")), Primary);
        settle(&mut s);
        click(
            &mut s,
            Id::new(("sec_btn", "QUICK EXPORT SETTINGS")),
            Primary,
        );
        assert_eq!(s.active_popover, ActivePopover::Quick);
        s.quick_draft.custom = true;
        s.quick_draft.quality.preset = media_core::Preset::Target;
        settle(&mut s);
        let save = ctx
            .read_response(Id::new(("pri_btn", "quick_save")))
            .unwrap();
        let back = ctx
            .read_response(Id::new(("sec_btn", "menu_back")))
            .unwrap();
        assert!(
            screen
                .shrink(POPOVER_SCREEN_MARGIN)
                .contains_rect(save.rect)
        );
        assert!(
            screen
                .shrink(POPOVER_SCREEN_MARGIN)
                .contains_rect(back.rect)
        );
        click(&mut s, back.id, Primary);
        assert_eq!(s.active_popover, ActivePopover::Cuts);
    }

    #[test]
    fn position_preview_uses_indexed_frames_and_rejects_invalid_input() {
        let mut s = trim_test_state();
        for (text, expected) in [
            ("90%", Some(9.)),
            ("#31", Some(1.)),
            ("1f", Some(0.)),
            ("00:01.500", Some(1.5)),
            ("#0", None),
            ("101%", None),
            ("#301", None),
            ("NaN%", None),
        ] {
            s.player.position = text.to_string();
            assert_eq!(s.resolve_position(), expected, "{text}");
        }
        s.current_index = None;
        s.player.position = "10f".to_string();
        assert!(s.resolve_position().is_none());
    }

    #[test]
    fn custom_sheet_keyboard_edits_and_compact_footer() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let mut s = trim_test_state();
        s.set_marks((5, 50));
        let saved = s.settings.quick.clone();
        s.custom.preset = media_core::Preset::Target;
        s.export_requested_mode = RequestedExportMode::Custom(s.custom);
        s.open_save_sheet();
        let run = |s: &mut AppState, size, events| {
            s.update_fades(0.1, false, false, false);
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, s);
                },
            );
        };
        let screen = vec2(960., 540.);
        for _ in 0..5 {
            run(&mut s, screen, vec![]);
        }
        let field = Id::new(("field", "sheet-mb"));
        let save = Id::new(("pri_btn", "EXPORT CLIP ↗"));
        let first = ctx.read_response(save).unwrap().rect;
        ctx.memory_mut(|m| m.request_focus(field));
        run(&mut s, screen, vec![egui::Event::Text("bad".into())]);
        assert_eq!(s.custom.target_kb, 0);
        run(&mut s, screen, vec![]);
        assert!(!ctx.read_response(save).unwrap().sense.senses_click());
        assert_eq!(ctx.read_response(save).unwrap().rect, first);
        assert_eq!(s.marks(), (5, 50));
        assert_eq!(saved, s.settings.quick);
        let small = vec2(480., 270.);
        for _ in 0..4 {
            run(&mut s, small, vec![]);
        }
        let rect = ctx.read_response(save).unwrap().rect;
        assert!(
            Rect::from_min_size(Pos2::ZERO, small).contains_rect(rect),
            "{rect:?}"
        );
        s.save_sheet_open = false;
        s.sheet_alpha = 0.8;
        // read_response reads the completed registration from the preceding frame.
        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, small)),
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, &mut s);
                },
            );
        }
        assert!(
            !ctx.read_response(Id::new(("sec_btn", "CANCEL")))
                .unwrap()
                .enabled()
        );
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn fast_switch_opens_its_note_and_says_when_there_is_no_card() {
        fn texts(shape: &egui::Shape, out: &mut String) {
            match shape {
                egui::Shape::Text(t) => out.push_str(t.galley.text()),
                egui::Shape::Vec(all) => all.iter().for_each(|s| texts(s, out)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let mut s = trim_test_state();
        s.available_hw_encoders = vec!["h264_amf".into()];
        s.set_marks((5, 50));
        s.export_requested_mode = RequestedExportMode::Custom(s.custom);
        s.open_save_sheet();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(960., 640.));
        let mut time = 0.;
        let mut run = |s: &mut AppState, events| {
            time += 0.05;
            s.update_fades(0.1, false, false, false);
            let out = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, s);
                },
            );
            let mut all = String::new();
            out.shapes.iter().for_each(|c| texts(&c.shape, &mut all));
            all
        };
        let sheet = || {
            ctx.memory(|m| m.area_rect(Id::new("export_sheet_modal")))
                .unwrap()
        };
        let mut seen = String::new();
        for _ in 0..8 {
            seen = run(&mut s, vec![]);
        }
        assert!(seen.contains("FAST GPU ENCODING") && !seen.contains("NOTE:"));
        let closed = sheet();
        let toggle = |s: &mut AppState, run: &mut dyn FnMut(&mut AppState, _) -> String| {
            let id = Id::new(("mono_toggle", "sheet-fast"));
            let pos = ctx.read_response(id).unwrap().rect.center();
            for pressed in [true, false] {
                let click = egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                run(s, vec![egui::Event::PointerMoved(pos), click]);
            }
            (0..8).map(|_| run(s, vec![])).last().unwrap()
        };
        let seen = toggle(&mut s, &mut run);
        assert!(s.custom.fast);
        assert_eq!(
            s.export_requested_mode,
            RequestedExportMode::Custom(s.custom)
        );
        let encoder = |s: &AppState| s.cached_plan.as_ref().unwrap().video_encoder.clone();
        assert_eq!(encoder(&s).as_deref(), Some("h264_amf"));
        assert!(seen.contains("MAY BE LARGER"), "{seen}");
        assert!(sheet().height() > closed.height() + 30.);
        assert!(screen.contains_rect(sheet()));
        // The sheet's own switch outranks the general preference.
        s.settings.quality_first_encoding = true;
        s.recompute_export_plan();
        assert_eq!(encoder(&s).as_deref(), Some("h264_amf"));

        s.available_hw_encoders = vec!["h264_mf".into()];
        s.recompute_export_plan();
        assert_eq!(encoder(&s).as_deref(), Some("libx264"));
        assert!(run(&mut s, vec![]).contains("NO GRAPHICS CARD ENCODER"));

        let seen = toggle(&mut s, &mut run);
        assert!(!s.custom.fast && !seen.contains("NOTE:"));
        assert_eq!(sheet(), closed);
    }

    #[test]
    fn trim_time_fields_commit_cancel_and_reject_crossed_times() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let mut state = trim_test_state();
        let run = |state: &mut AppState, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 720.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, state);
                },
            );
        };
        run(&mut state, vec![]);
        run(&mut state, vec![]);
        let bar = ctx
            .data(|d| d.get_temp::<Rect>(Id::new("osc_bar_rect")))
            .unwrap();
        let click = |state: &mut AppState, x| {
            let pos = bar.min + vec2(x, 21.0);
            for pressed in [true, false] {
                run(
                    state,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
        };
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        click(&mut state, 62.0);
        run(&mut state, vec![egui::Event::Text("2.5".into())]);
        run(&mut state, vec![key(egui::Key::Enter)]);
        assert_eq!(state.trim_in_idx, 75);
        click(&mut state, 170.0);
        run(&mut state, vec![egui::Event::Text("1".into())]);
        click(&mut state, 400.0);
        assert_eq!((state.trim_in_idx, state.trim_out_idx), (75, 299));
        assert!(state.cuts.error.take().is_some());
        assert!(state.toast.is_none());
        click(&mut state, 170.0);
        run(&mut state, vec![egui::Event::Text("5".into())]);
        run(&mut state, vec![key(egui::Key::Escape)]);
        assert_eq!(state.trim_out_idx, 299);
        assert!(state.toast.is_none());
        click(&mut state, 145.0);
        run(&mut state, vec![egui::Event::Text("5".into())]);
        click(&mut state, 400.0);
        assert_eq!(state.trim_out_idx, 150);
    }

    #[test]
    fn quick_trim_in_drag_never_jumps_playhead() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 720.0));
        let mut state = trim_test_state();
        // Simulate stale scrub_preview_secs left behind from an earlier scrub near the end.
        state.scrub_preview_secs = 8.5;

        let track = Rect::from_min_size(pos2(100.0, 600.0), vec2(1000.0, 36.0));
        let run_frame =
            |ctx: &egui::Context, state: &mut AppState, t: f64, events: Vec<egui::Event>| {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(t),
                        predicted_dt: 1.0 / 60.0,
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::Area::new(Id::new("trim_test_area"))
                            .fixed_pos(track.min)
                            .show(ctx, |ui| {
                                let (r, _) = ui.allocate_exact_size(track.size(), Sense::hover());
                                draw_artcraft_trim_timeline(ui, state, r);
                            });
                    },
                );
            };

        // Warm up layout so egui's Area records its rect before pointer events arrive.
        run_frame(&ctx, &mut state, 0.0, vec![]);
        let in_pos = pos2(track.min.x + 5.5, track.center().y);
        run_frame(
            &ctx,
            &mut state,
            0.005,
            vec![egui::Event::PointerMoved(in_pos)],
        );

        // Frame 1: press down on the start handle without moving yet — playhead must NOT
        // jump to stale scrub_preview_secs (8.5s)!
        run_frame(
            &ctx,
            &mut state,
            1.0 / 60.0,
            vec![
                egui::Event::PointerMoved(in_pos),
                egui::Event::PointerButton {
                    pos: in_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(
            state.playhead_position_secs() < 0.05,
            "playhead jumped to stale preview on handle press: {}",
            state.playhead_position_secs()
        );

        // Frame 2: quick drag right by 250px (~2.5s) — playhead moves monotonically forward.
        let drag_pos = pos2(in_pos.x + 250.0, in_pos.y);
        run_frame(
            &ctx,
            &mut state,
            2.0 / 60.0,
            vec![egui::Event::PointerMoved(drag_pos)],
        );
        let mid_pos = state.playhead_position_secs();
        assert!(
            (2.0..=3.0).contains(&mid_pos),
            "expected playhead near ~2.5s while dragging start handle, got {mid_pos} (trim_in_idx={}, dragging={}, dragged_id={:?}, layer={:?})",
            state.trim_in_idx,
            state.dragging_trim_handle,
            ctx.dragged_id(),
            ctx.layer_id_at(in_pos),
        );

        // Frame 3: release — playhead stays locked right at the released start mark.
        run_frame(
            &ctx,
            &mut state,
            3.0 / 60.0,
            vec![egui::Event::PointerButton {
                pos: drag_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(
            (state.playhead_position_secs() - mid_pos).abs() < 0.05,
            "playhead jumped on release: before={mid_pos}, after={}",
            state.playhead_position_secs()
        );
    }

    #[test]
    fn transport_controls_never_overlap_at_minimum_window_width() {
        for win_w in (480..=1280).step_by(4).map(|w| w as f32) {
            let margin_x = (win_w * 0.035).clamp(14.0, 48.0);
            let bar_w = (win_w - margin_x * 2.0).clamp(360.0, 1440.0);
            let inner_x0 = 18.0;
            let inner_x1 = bar_w - 18.0;

            // Playback bar: volume slider < back button, fwd button < speed badge.
            let (vol_w, cx, step_dx) = playback_row3_layout(inner_x0, inner_x1, bar_w, false);
            let vol_max_x = inner_x0 - 5.0 + H_BAR_BTN + 6.0 + vol_w;
            let back_min_x = cx - step_dx - H_BAR_BTN * 0.5;
            let fwd_max_x = cx + step_dx + H_BAR_BTN * 0.5;
            let spd_min_x = playback_speed_badge_x(inner_x1, false);
            assert!(
                vol_max_x + 4.0 <= back_min_x,
                "playback left/center overlap at {win_w}px: vol={vol_max_x}, back={back_min_x}"
            );
            assert!(
                fwd_max_x + 4.0 <= spd_min_x,
                "playback center/right overlap at {win_w}px: fwd={fwd_max_x}, spd={spd_min_x}"
            );

            // Trim bar: SET OUT < SPLIT < DELETE < prev frame, next frame < speed badge.
            let trim = trim_row3_layout(inner_x0, inner_x1, 0.0);
            let marks_max_x = inner_x0 + trim.in_w + TRIM_BTN_GAP + trim.out_w;
            assert!(marks_max_x + 5.0 <= trim.split.min.x, "{win_w}px");
            assert!(trim.split.max.x + 4.0 <= trim.delete.min.x, "{win_w}px");
            if let Some(add) = trim.add {
                assert!(trim.split.max.x + 4.0 <= add.min.x, "{win_w}px");
                assert!(add.max.x + 4.0 <= trim.delete.min.x, "{win_w}px");
            }
            let out_max_x = trim.delete.max.x;
            let t_back_min = trim.transport_cx - trim.step_dx - H_BAR_BTN * 0.5;
            let t_fwd_max = trim.transport_cx + trim.step_dx + H_BAR_BTN * 0.5;
            assert!(
                out_max_x + 4.0 <= t_back_min,
                "trim left/center overlap at {win_w}px: out={out_max_x}, back={t_back_min}"
            );
            assert!(
                t_fwd_max + 4.0 <= trim.speed_x,
                "trim center/right overlap at {win_w}px: fwd={t_fwd_max}, spd={}",
                trim.speed_x
            );
        }
    }

    #[test]
    fn settings_spam_never_freezes_partial_and_tokens_fit_single_row_and_pip_animates() {
        // 1. Settings open/close spam always schedules the final settled frame before going idle.
        let mut s = AppState::for_ui_test();
        s.settings_open = true;
        s.update_fades(0.05, true, false, false);
        assert!(s.settings_alpha > 0.0 && s.settings_alpha < 1.0);
        s.settings_open = false;
        // Advance in one large step that finishes `settings_t -> 0.0`.
        s.update_fades(0.15, true, false, false);
        assert_eq!(s.settings_alpha, 0.0);
        assert!(
            matches!(s.repaint_hint(), crate::state::RepaintHint::HighRefresh),
            "must schedule one more redraw to present the final alpha=0 frame"
        );
        // On the following settled frame, no fade changed so it can idle.
        s.update_fades(0.016, true, false, false);
        assert!(
            !matches!(s.repaint_hint(), crate::state::RepaintHint::HighRefresh),
            "settled settings fade must return to idle"
        );

        // 2. Quick Export tokens stay hidden when FILE NAME is unfocused, and open onto a single row when focused.
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(960.0, 540.0));
        let mut qstate = AppState::for_ui_test();
        qstate.snapshot.path =
            Some(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"));
        qstate.trim_mode = true;
        qstate.open_quick();
        qstate.rendered_popover = ActivePopover::Quick;
        qstate.popover_alpha = 1.0;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(0.0),
                ..Default::default()
            },
            |ctx| {
                draw_active_popover(ctx, &mut qstate, screen, None);
            },
        );
        assert!(
            ctx.read_response(Id::new(("quick", "tok", "{name}")))
                .is_none(),
            "tokens must stay hidden until FILE NAME is focused"
        );
        ctx.memory_mut(|m| m.request_focus(Id::new(("field", "quick_pattern"))));
        // Verify the tokens drawer grows smoothly instead of snapping to full height on frame 1.
        let mut heights = Vec::new();
        for step in 1..=8 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(step as f64 * 0.04),
                    ..Default::default()
                },
                |ctx| {
                    draw_active_popover(ctx, &mut qstate, screen, None);
                },
            );
            if let Some(pop) = ctx.memory(|m| m.area_rect(Id::new("osc_popover"))) {
                heights.push(pop.height());
            }
        }
        assert!(
            heights.windows(2).any(|w| w[1] > w[0] + 0.5),
            "expected Quick Export popover to smoothly animate open when FILE NAME is focused, got heights={heights:?}"
        );
        let name_y = ctx
            .read_response(Id::new(("quick", "tok", "{name}")))
            .expect("name token")
            .rect
            .center()
            .y;
        let time_y = ctx
            .read_response(Id::new(("quick", "tok", "{time}")))
            .expect("time token")
            .rect
            .center()
            .y;
        assert!(
            (name_y - time_y).abs() < 1.0,
            "expected all 6 Quick Export tokens on one line, got name_y={name_y} vs time_y={time_y}"
        );

        // 3. Folder sort fade-out delays "SORTING…" until fade reaches 0.0, then fades back in.
        let mut fstate = AppState::for_ui_test();
        fstate.sort_folder(navigation::FolderOrder::Date, vec![("A.MP4".into(), true)]);
        assert!(fstate.folder_sort_fading_out);
        fstate.update_fades(0.04, true, false, false);
        assert!(
            fstate.folder_sort_fade_t > 0.001,
            "mid fade-out must not yet trigger SORTING…"
        );
        // Even if background sort finishes before fade-out completes, wait for fade-out then fade in.
        fstate.folder.sorting = false;
        fstate.update_fades(0.06, true, false, false);
        assert!(!fstate.folder_sort_fading_out);
        assert_eq!(fstate.folder_sort_fade_t, 0.0);
        fstate.update_fades(0.05, true, false, false);
        assert!(fstate.folder_sort_fade_t > 0.0);

        // 4. PiP crossfade animates smoothly on enter and exit.
        let mut pstate = AppState::for_ui_test();
        pstate.snapshot.video_width = 1920;
        pstate.snapshot.video_height = 1080;
        pstate.toggle_compact();
        assert!(pstate.player.compact);
        assert!(matches!(
            pstate.repaint_hint(),
            crate::state::RepaintHint::HighRefresh
        ));
        pstate.update_fades(0.08, true, false, false);
        assert!(pstate.pip_alpha > 0.0 && pstate.pip_alpha < 1.0);
        pstate.update_fades(0.2, true, false, false);
        assert_eq!(pstate.pip_alpha, 1.0);
        pstate.toggle_compact();
        pstate.update_fades(0.06, true, false, false);
        assert!(pstate.pip_alpha > 0.0 && pstate.pip_alpha < 1.0);
        pstate.update_fades(0.2, true, false, false);
        assert_eq!(pstate.pip_alpha, 0.0);
    }

    #[test]
    fn settings_use_dynamic_numbered_sections_without_sub_descriptions() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(960.0, 540.0));
        let mut s = AppState::for_ui_test();
        s.open_settings(Some(SettingsCategory::Playback));
        s.settings_alpha = 1.0;
        s.settings_tab_alpha = 1.0;

        let run_once = |s: &mut AppState| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, s);
                },
            )
        };
        let rendered_sections = || {
            ctx.data(|d| {
                d.get_temp::<Vec<String>>(Id::new("settings_rendered_sections"))
                    .unwrap_or_default()
            })
        };
        fn collect_text(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::Shape::Vec(children) => {
                    for c in children {
                        collect_text(c, out);
                    }
                }
                _ => {}
            }
        }

        // 1. Category view renders sequential `01 /`, `02 /`, `03 /` section headers and no sub-descriptions.
        let out = run_once(&mut s);
        assert_eq!(
            rendered_sections(),
            vec![
                "01 / BEHAVIOR".to_owned(),
                "02 / SEEKING".to_owned(),
                "03 / FOLDER PLAYBACK".to_owned(),
            ]
        );
        let mut texts = Vec::new();
        for cs in &out.shapes {
            collect_text(&cs.shape, &mut texts);
        }
        assert!(
            !texts
                .iter()
                .any(|t| t.contains("RESTART VIDEO AUTOMATICALLY")
                    || t.contains("SAVE AND RESTORE WHERE YOU LEFT OFF")),
            "removed sub-descriptions must not appear under settings"
        );
        // Sidebar categories have no 01..07 numbers beside them, and content pane has no big page title.
        let modal = ctx
            .memory(|m| m.area_rect(Id::new("settings_modal")))
            .expect("settings modal");
        let sidebar_max_x = modal.min.x + 198.0;
        let mut big_titles = Vec::new();
        let mut sidebar_nums = Vec::new();
        fn inspect_settings_text(
            shape: &egui::Shape,
            sidebar_max_x: f32,
            big_titles: &mut Vec<String>,
            sidebar_nums: &mut Vec<String>,
        ) {
            match shape {
                egui::Shape::Text(t) => {
                    let s = t.galley.text();
                    if t.pos.x < sidebar_max_x
                        && matches!(s, "01" | "02" | "03" | "04" | "05" | "06" | "07")
                    {
                        sidebar_nums.push(s.to_owned());
                    }
                    if t.pos.x >= sidebar_max_x && t.galley.size().y >= 15.0 && s == "PLAYBACK" {
                        big_titles.push(s.to_owned());
                    }
                }
                egui::Shape::Vec(children) => {
                    for c in children {
                        inspect_settings_text(c, sidebar_max_x, big_titles, sidebar_nums);
                    }
                }
                _ => {}
            }
        }
        for cs in &out.shapes {
            inspect_settings_text(&cs.shape, sidebar_max_x, &mut big_titles, &mut sidebar_nums);
        }
        assert!(
            sidebar_nums.is_empty(),
            "sidebar categories must not have numbers beside them: {sidebar_nums:?}"
        );
        assert!(
            big_titles.is_empty(),
            "settings pane must not repeat the category title header: {big_titles:?}"
        );

        // 2. Global search dynamically renumbers matching categories from 01 in order.
        s.player.settings_search = "scroll".into();
        let _ = run_once(&mut s);
        assert_eq!(
            rendered_sections(),
            vec!["01 / WINDOW & CONTROLS".to_owned()]
        );

        s.player.settings_search = "loop".into();
        let _ = run_once(&mut s);
        assert_eq!(
            rendered_sections(),
            vec!["01 / PLAYBACK".to_owned(), "02 / KEYBINDS".to_owned(),]
        );

        // 3. Shortcuts filter dynamically renumbers matching shortcut groups from 01 in order.
        s.player.settings_search.clear();
        s.set_settings_category(SettingsCategory::Shortcuts);
        s.settings_tab_alpha = 1.0;
        s.player.shortcuts_search = "window".into();
        let _ = run_once(&mut s);
        assert_eq!(
            rendered_sections(),
            vec![
                "01 / AUDIO & VIDEO".to_owned(),
                "02 / WINDOW SIZES".to_owned(),
            ]
        );

        // 4. Non-settings menus render options (like AUDIO DELAY) in white (`INK_PRIMARY`) and
        //    place the line separator beside category labels (`02 / SUBTITLES ────`).
        s.settings_open = false;
        s.settings_alpha = 0.0;
        s.snapshot.path = Some("clip.mp4".into());
        s.snapshot.duration_secs = 60.0;
        s.snapshot.tracks = vec![media_core::TrackInfo {
            ff_index: Some(1),
            demux_id: Some(1),
            external: false,
            id: 1,
            kind: TrackKind::Audio,
            title: Some("English".into()),
            lang: Some("eng".into()),
            codec: Some("aac".into()),
            selected: true,
            is_default: true,
            is_forced: false,
        }];
        s.snapshot.video_width = 1920;
        s.snapshot.video_height = 1080;
        s.hud_alpha = 1.0;
        s.active_popover = ActivePopover::Tracks;
        s.rendered_popover = ActivePopover::Tracks;
        s.popover_alpha = 1.0;
        let _ = run_once(&mut s);
        let tracks_out = run_once(&mut s);
        let mut delay_color = None;
        let mut subtitles_pos: Option<Rect> = None;
        let mut lines: Vec<[Pos2; 2]> = Vec::new();
        fn inspect_tracks(
            shape: &egui::Shape,
            delay_color: &mut Option<Color32>,
            subtitles_pos: &mut Option<Rect>,
            lines: &mut Vec<[Pos2; 2]>,
        ) {
            match shape {
                egui::Shape::Text(t) => {
                    let txt = t.galley.text();
                    if txt.starts_with("AUDIO DELAY") {
                        *delay_color = Some(t.galley.job.sections.first().map_or(
                            t.override_text_color.unwrap_or(Color32::TRANSPARENT),
                            |sec| sec.format.color,
                        ));
                    }
                    if txt == "SUBTITLES" {
                        *subtitles_pos = Some(Rect::from_min_size(t.pos, t.galley.size()));
                    }
                }
                egui::Shape::LineSegment { points, .. } => lines.push(*points),
                egui::Shape::Vec(children) => {
                    for c in children {
                        inspect_tracks(c, delay_color, subtitles_pos, lines);
                    }
                }
                _ => {}
            }
        }
        for cs in &tracks_out.shapes {
            inspect_tracks(&cs.shape, &mut delay_color, &mut subtitles_pos, &mut lines);
        }
        assert_eq!(
            delay_color,
            Some(INK_PRIMARY),
            "AUDIO DELAY option text must be white (INK_PRIMARY)"
        );
        let sub_rect = subtitles_pos.expect("SUBTITLES section label");
        let has_beside_rule = lines.iter().any(|[a, b]| {
            (a.y - b.y).abs() < 0.5
                && (a.y - sub_rect.center().y).abs() < 2.0
                && a.x >= sub_rect.right() + 4.0
        });
        assert!(
            has_beside_rule,
            "expected 1px line separator beside 02 / SUBTITLES (sub_rect={sub_rect:?})"
        );
    }

    #[test]
    fn trim_handles_lock_during_zoom_and_overview_drags_immediately_from_grab_point() {
        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(960.0, 540.0));
        let mut s = trim_test_state();
        s.set_marks((20, 80));
        let mut t = 0.0_f64;
        let mut run = |s: &mut AppState, events: Vec<egui::Event>| {
            t += 0.05;
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, s);
                },
            )
        };
        // Settle IN/OUT at full timeline first.
        for _ in 0..20 {
            let _ = run(&mut s, Vec::new());
        }
        let max_idx = (s.current_index.as_ref().unwrap().len() - 1) as f32;
        let expected_in_norm = 20.0 / max_idx;
        let in_before = ctx
            .data(|d| d.get_temp::<f32>(Id::new("trim_in_anim")))
            .unwrap();
        assert!((in_before - expected_in_norm).abs() < 0.001);

        // Zoom in: timeline-space `trim_in_anim` must stay completely locked (zero zoom lag).
        s.cuts.viewport = Some((0.0, 40.0));
        let _ = run(&mut s, Vec::new());
        let in_during_zoom = ctx
            .data(|d| d.get_temp::<f32>(Id::new("trim_in_anim")))
            .unwrap();
        assert!(
            (in_during_zoom - expected_in_norm).abs() < 0.001,
            "IN handle lagged behind zoom: {in_during_zoom} vs {expected_in_norm}"
        );

        // Settle zoom so overview scrollbar is at [0..40%], then grab near the LEFT edge (5%)
        // and drag right by only 5% (to 10%, well left of the 20% center point!).
        for _ in 0..20 {
            let _ = run(&mut s, Vec::new());
        }
        let ov_rect = ctx
            .read_response(Id::new("trim_overview"))
            .expect("trim overview rect")
            .rect;
        let start = pos2(ov_rect.left() + ov_rect.width() * 0.05, ov_rect.center().y);
        let moved = pos2(ov_rect.left() + ov_rect.width() * 0.10, ov_rect.center().y);
        let _ = run(
            &mut s,
            vec![
                egui::Event::PointerMoved(start),
                egui::Event::PointerButton {
                    pos: start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let _ = run(&mut s, vec![egui::Event::PointerMoved(moved)]);
        let (lo_after, _) = s.cuts.viewport.expect("viewport after drag");
        assert!(
            lo_after > 1.0,
            "dragging scrollbar thumb from left edge must move immediately without waiting for center point, got lo={lo_after}"
        );
    }

    #[test]
    fn full_ui_pixel_geometry_symmetry_and_glyph_integrity() {
        fn collect_texts(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
            match shape {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_owned(),
                    Rect::from_min_size(t.pos, t.galley.size()),
                )),
                egui::Shape::Vec(children) => {
                    for c in children {
                        collect_texts(c, out);
                    }
                }
                _ => {}
            }
        }
        let assert_no_missing_glyphs = |shapes: &[egui::epaint::ClippedShape], label: &str| {
            let mut texts = Vec::new();
            for cs in shapes {
                collect_texts(&cs.shape, &mut texts);
            }
            for (txt, _) in &texts {
                for bad in ['\u{21B6}', '\u{21B7}', '\u{21BA}'] {
                    assert!(
                        !txt.contains(bad),
                        "{label}: missing JetBrains Mono glyph {bad:?} in {txt:?}"
                    );
                }
            }
            texts
        };

        let ctx = egui::Context::default();
        apply_artcraft_theme(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(960.0, 540.0));
        let mut t = 0.0_f64;
        let mut run = |s: &mut AppState, sc: Rect| {
            t += 0.05;
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(sc),
                    time: Some(t),
                    ..Default::default()
                },
                |ctx| {
                    draw_ui(ctx, s);
                },
            )
        };

        // 1. Playback bar: exact 22 / 32 / 32 / 22 center symmetry + uniform 22px Row 1 chips.
        let mut s = trim_test_state();
        s.trim_mode = false;
        s.trim_anim = 0.0;
        s.settings.loop_video = true;
        s.snapshot.chapters = vec![
            media_core::ChapterInfo {
                title: "Intro".into(),
                start_secs: 0.0,
            },
            media_core::ChapterInfo {
                title: "Main".into(),
                start_secs: 5.0,
            },
        ];
        let _ = run(&mut s, screen);
        let _ = run(&mut s, screen);
        let bar = ctx
            .data(|d| d.get_temp::<Rect>(Id::new("osc_bar_rect")))
            .unwrap();
        let r_folder = ctx.read_response(Id::new("folder_count")).unwrap().rect;
        let r_seek = ctx.read_response(Id::new("osc_seekbar")).unwrap().rect;
        let r_play = ctx.read_response(Id::new("osc_play")).unwrap().rect;
        let r_ch = ctx
            .read_response(Id::new(("chip", "chapters_chip")))
            .unwrap()
            .rect;
        let r_loop = ctx
            .read_response(Id::new(("chip", "loop_chip")))
            .unwrap()
            .rect;
        assert!((r_folder.center().y - bar.min.y - 22.0).abs() < 0.5);
        assert!((r_seek.center().y - bar.center().y).abs() < 0.5);
        assert!((bar.max.y - r_play.center().y - 22.0).abs() < 0.5);
        assert!((r_ch.height() - 22.0).abs() < 0.5 && (r_ch.min.y - r_folder.min.y).abs() < 0.5);
        assert!(
            (r_loop.height() - 22.0).abs() < 0.5 && (r_loop.min.y - r_folder.min.y).abs() < 0.5
        );

        // 2. Trim bar: exact 14 / 24 / 14 / 28 / 14 / 28 / 14 rhythm + uniform 24px Row 1 + 4px Row 3 pairs.
        s.trim_mode = true;
        s.trim_anim = 1.0;
        s.set_marks((20, 120));
        s.cuts.viewport = Some((0.0, 150.0));
        let _ = run(&mut s, screen);
        let _ = run(&mut s, screen);
        let tbar = ctx
            .data(|d| d.get_temp::<Rect>(Id::new("osc_bar_rect")))
            .unwrap();
        let r_quick = ctx
            .read_response(Id::new(("sec_btn", "quick_export")))
            .unwrap()
            .rect;
        let r_dots = ctx
            .read_response(Id::new(("sec_btn", "cut_actions")))
            .unwrap()
            .rect;
        let r_zoom = ctx
            .read_response(Id::new(("chip", "trim_zoom_chip")))
            .unwrap()
            .rect;
        let r_undo = ctx.read_response(Id::new("trim_undo_btn")).unwrap().rect;
        let r_redo = ctx.read_response(Id::new("trim_redo_btn")).unwrap().rect;
        let r_track = ctx.read_response(Id::new("trim_track_scrub")).unwrap().rect;
        let r_in = ctx
            .read_response(Id::new(("sec_btn", "trim_set_in")))
            .unwrap()
            .rect;
        let r_out = ctx
            .read_response(Id::new(("sec_btn", "trim_set_out")))
            .unwrap()
            .rect;
        let r_done = ctx
            .read_response(Id::new(("sec_btn", "trim_done")))
            .unwrap()
            .rect;
        let r_exp = ctx
            .read_response(Id::new(("pri_btn", "trim_export")))
            .unwrap()
            .rect;
        assert!((r_quick.min.y - tbar.min.y - 14.0).abs() < 0.5);
        assert!((r_track.min.y - r_quick.max.y - 14.0).abs() < 0.5);
        assert!((r_in.min.y - r_track.max.y - 14.0).abs() < 0.5);
        assert!((tbar.max.y - r_in.max.y - 14.0).abs() < 0.5);
        for elem in [r_dots, r_zoom, r_undo, r_redo] {
            assert!((elem.height() - 24.0).abs() < 0.5, "elem={elem:?}");
            assert!((elem.min.y - r_quick.min.y).abs() < 0.5, "elem={elem:?}");
        }
        assert!(((r_out.min.x - r_in.max.x) - (r_exp.min.x - r_done.max.x)).abs() < 0.5);

        // 3. Speed & Cuts popovers + Settings Keybinds reset button: zero missing glyphs + exact sidebar symmetry.
        s.snapshot.rate = 1.5;
        s.active_popover = ActivePopover::Speed;
        s.rendered_popover = ActivePopover::Speed;
        s.popover_alpha = 1.0;
        let out = run(&mut s, screen);
        assert_no_missing_glyphs(&out.shapes, "Speed popover");

        s.active_popover = ActivePopover::Cuts;
        s.rendered_popover = ActivePopover::Cuts;
        let out = run(&mut s, screen);
        assert_no_missing_glyphs(&out.shapes, "Cuts popover");

        s.active_popover = ActivePopover::Segments;
        s.rendered_popover = ActivePopover::Segments;
        s.set_marks((20, 80));
        s.fill_next_gap();
        let _ = run(&mut s, screen);
        let _ = run(&mut s, screen);
        let r_chk = ctx
            .read_response(Id::new((
                "sec_btn",
                format!("segment-on-{}", s.cuts.segments[0].id).as_str(),
            )))
            .unwrap()
            .rect;
        let r_rem = ctx
            .read_response(Id::new((
                "sec_btn",
                format!("segment-delete-{}", s.cuts.segments[0].id).as_str(),
            )))
            .unwrap()
            .rect;
        assert!((r_chk.height() - 28.0).abs() < 0.5 && (r_rem.height() - 28.0).abs() < 0.5);
        assert!((r_chk.min.y - r_rem.min.y).abs() < 0.5);

        // Export Queue 3-column result actions span full width with uniform 4px gaps.
        s.active_popover = ActivePopover::Queue;
        s.rendered_popover = ActivePopover::Queue;
        s.queue.results.push_back(crate::state::ResultRow {
            path: "out.mp4".into(),
            range: "00:00.000 – 00:02.000".into(),
            status: "SAVED".into(),
            retry: None,
        });
        let _ = run(&mut s, screen);
        let _ = run(&mut s, screen);
        let q_rev = ctx
            .read_response(Id::new(("sec_btn", "job0_reveal")))
            .unwrap()
            .rect;
        let q_cpy = ctx
            .read_response(Id::new(("sec_btn", "job0_copy")))
            .unwrap()
            .rect;
        let q_dis = ctx
            .read_response(Id::new(("sec_btn", "job0_dismiss")))
            .unwrap()
            .rect;
        assert!((q_cpy.min.x - q_rev.max.x - S_XS).abs() < 0.5);
        assert!((q_dis.min.x - q_cpy.max.x - S_XS).abs() < 0.5);
        assert!((q_rev.height() - H_BAR_BTN).abs() < 0.5);

        // Settings sidebar top/bottom 12px symmetry + custom keybind reset button glyph integrity.
        s.active_popover = ActivePopover::None;
        s.rendered_popover = ActivePopover::None;
        s.settings
            .preferences
            .bindings
            .insert("Open file".into(), "Ctrl+Shift+O".into());
        s.open_settings(Some(SettingsCategory::Shortcuts));
        s.settings_alpha = 1.0;
        s.settings_tab_alpha = 1.0;
        let _ = run(&mut s, screen);
        let out = run(&mut s, screen);
        assert_no_missing_glyphs(&out.shapes, "Settings Keybinds");
        let modal = ctx
            .memory(|m| m.area_rect(Id::new("settings_modal")))
            .unwrap();
        let search_r = ctx
            .read_response(Id::new(("field", "settings_search")))
            .unwrap()
            .rect;
        let upd_r = ctx
            .read_response(Id::new(("sec_btn", "update_check_btn")))
            .unwrap()
            .rect;
        let body_top = modal.min.y + 42.0 + 1.0;
        let body_bot = modal.max.y - 1.0;
        // `search_r` is inset 2px inside the 28px search outer box (`r.min + (10, 2)`).
        let top_pad = (search_r.min.y - 2.0) - body_top;
        let bot_pad = body_bot - upd_r.max.y;
        assert!(
            (top_pad - bot_pad).abs() <= 1.0,
            "sidebar top/bottom padding mismatch: top={top_pad}, bot={bot_pad}, modal={modal:?}, search_r={search_r:?}, upd_r={upd_r:?}"
        );

        // 4. Export Clip modal: ZERO vertical jitter across Native/Custom/GIF (including mid-slide!).
        s.settings_open = false;
        s.settings_alpha = 0.0;
        s.open_save_sheet();
        s.sheet_alpha = 1.0;
        let mut footer_rects = Vec::new();
        for mode in [
            RequestedExportMode::Native,
            RequestedExportMode::Custom(s.custom),
            RequestedExportMode::Gif,
        ] {
            s.export_requested_mode = mode;
            for tab_a in [0.4_f32, 1.0] {
                s.export_tab_alpha = tab_a;
                let _ = run(&mut s, screen);
                let _ = run(&mut s, screen);
                let fr = ctx
                    .read_response(Id::new(("pri_btn", "EXPORT CLIP ↗")))
                    .unwrap()
                    .rect;
                footer_rects.push((mode, tab_a, fr));
            }
        }
        let base_footer = footer_rects[0].2;
        for (mode, tab_a, fr) in &footer_rects {
            assert!(
                (fr.min.y - base_footer.min.y).abs() < 0.5
                    && (fr.max.y - base_footer.max.y).abs() < 0.5,
                "export modal footer jittered on {mode:?} tab_a={tab_a}: {fr:?} vs {base_footer:?}"
            );
        }

        // 4b. Export Clip progress bar smoothly expands modal height instead of snapping on Frame 1.
        s.export_running = true;
        // Two segments leave the sheet close to this window's height, so count from its idle one.
        let idle = ctx.memory(|m| m.area_rect(Id::new("export_sheet_modal")));
        let mut prog_heights = vec![idle.unwrap().height()];
        for _ in 0..6 {
            let _ = run(&mut s, screen);
            if let Some(mr) = ctx.memory(|m| m.area_rect(Id::new("export_sheet_modal"))) {
                prog_heights.push(mr.height());
            }
        }
        assert!(
            prog_heights.windows(2).any(|w| w[1] > w[0] + 0.5),
            "expected Export Clip progress bar to smoothly expand modal height, got {prog_heights:?}"
        );
        s.export_running = false;

        // 5. Diagnostics modal: scroll hint never overlaps title at medium widths.
        s.save_sheet_open = false;
        s.sheet_alpha = 0.0;
        s.active_popover = ActivePopover::Info;
        s.rendered_popover = ActivePopover::Info;
        s.popover_alpha = 1.0;
        for w in [480.0_f32, 520.0, 640.0, 960.0] {
            let sc = Rect::from_min_size(Pos2::ZERO, vec2(w, 300.0));
            let _ = run(&mut s, sc);
            let out = run(&mut s, sc);
            let texts = assert_no_missing_glyphs(&out.shapes, "Diagnostics");
            if let (Some((_, title_r)), Some((_, hint_r))) = (
                texts.iter().find(|(k, _)| k.starts_with("MEDIA INFO")),
                texts.iter().find(|(k, _)| k.contains("SCROLL")),
            ) {
                assert!(
                    !title_r.intersects(*hint_r),
                    "Diagnostics title {title_r:?} overlapped scroll hint {hint_r:?} at w={w}"
                );
            }
        }

        // 6. Delete confirmation: uppercase filename and both buttons stay cleanly inside screen.
        s.active_popover = ActivePopover::None;
        s.rendered_popover = ActivePopover::None;
        s.trim_mode = false;
        s.trim_anim = 0.0;
        s.snapshot.path = Some("mixedCase_Clip.mp4".into());
        s.delete_confirm_open = true;
        s.delete_confirm_alpha = 1.0;
        let _ = run(&mut s, screen);
        let out = run(&mut s, screen);
        let texts = assert_no_missing_glyphs(&out.shapes, "Delete confirm");
        assert!(
            texts.iter().any(|(k, _)| k == "MIXEDCASE_CLIP.MP4"),
            "expected uppercase filename in delete confirmation"
        );

        // 7. Toast banner lands dead-centered horizontally on Frame 1 with zero teleport.
        s.delete_confirm_open = false;
        s.delete_confirm_alpha = 0.0;
        s.toast = Some(crate::state::ToastNotice {
            message: "SAVED  clip_001.mp4".into(),
            is_error: false,
            reveal_path: Some("clip_001.mp4".into()),
            created_at: std::time::Instant::now() - std::time::Duration::from_millis(200),
        });
        let _ = run(&mut s, screen);
        let toast_r = ctx
            .memory(|m| m.area_rect(Id::new("vide_toast")))
            .expect("toast rect on Frame 1");
        assert!(
            (toast_r.center().x - screen.center().x).abs() <= 1.0,
            "toast not centered on Frame 1: {toast_r:?} in {screen:?}"
        );
    }
}
