mod cuts;
mod diagnostics;
mod exports;
mod next_file;
pub use cuts::Segment;
#[cfg(test)]
pub use exports::ResultRow;
mod player;
mod previews;
mod stills;
use crossbeam_channel::{Receiver, Sender, bounded};
use ffmpeg_worker::{
    ExportProgress, ExportResult, ToolPaths, default_clip_output_path, detect_hardware_encoders,
    discover_tools, plan_export,
};
use media_core::{
    CodecCapabilityTable, EncoderProfileTable, ExportOptions, ExportPlan, FileFingerprint,
    FrameIndex, FrameRef, GifSettings, MediaProbeInfo, PlaybackBackend, PlaybackCommand,
    PlaybackEvent, PlaybackSnapshot, PlaybackState, RequestedExportMode, SeekMode, StepDirection,
    TrackKind, TrimSelection, VideoFitMode,
};
use media_index::{build_frame_index, mp4::index_from_header, probe_media};
use media_library::{AppSettings, MediaLibrary, RecentItem, SavedPlaybackPosition};
use navigation::FolderContext;
use playback_mpv::MpvBackend;
pub use previews::FrameDestination;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
pub use stills::{Run, Still};

/// How long the controls stay after the last reason to show them.
pub const HUD_HOLD: Duration = Duration::from_millis(2100);
/// How long the last picture of one video stays for the first one of the next. Most are there by
/// then, and darkening it for a moment is only a flicker.
const SWITCH_PATIENCE: Duration = Duration::from_millis(300);
/// How long a picture stays covered while its window takes another size. Windows does that at
/// once.
const RESIZE_TAKES: Duration = Duration::from_millis(if cfg!(windows) { 0 } else { 45 });

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivePopover {
    None,
    Tracks,
    Speed,
    Folder,
    Chapters,
    Frame,
    Quick,
    Position,
    Info,
    Queue,
    Cuts,
    Segments,
    ContextMenu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsCategory {
    Playback,
    VideoAudio,
    Subtitles,
    WindowControls,
    FilesHistory,
    Export,
    Shortcuts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragHoverKind {
    Media,
    Subtitle,
}

pub fn is_subtitle_path(path: &Path) -> bool {
    path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "srt" | "vtt" | "ass" | "ssa" | "sub" | "idx" | "smi" | "sup"
        )
    })
}

/// What the OS calls the place deleted files go.
const TRASH_NAME: &str = if cfg!(windows) {
    "RECYCLE BIN"
} else {
    "TRASH"
};

#[derive(Debug, Clone)]
pub struct ToastNotice {
    pub message: String,
    pub is_error: bool,
    pub reveal_path: Option<PathBuf>,
    pub created_at: Instant,
}

impl ToastNotice {
    /// Toasts with a button stay up longer.
    pub fn ttl(&self) -> Duration {
        Duration::from_secs(if self.reveal_path.is_some() { 9 } else { 5 })
    }

    const FADE_IN: Duration = Duration::from_millis(140);
    const FADE_OUT: Duration = Duration::from_millis(220);

    /// On its way out, by itself or dismissed.
    pub fn closing(&self) -> bool {
        self.created_at.elapsed() + Self::FADE_OUT >= self.ttl()
    }

    pub fn alpha(&self) -> f32 {
        let age = self.created_at.elapsed();
        let t = if self.closing() {
            self.ttl().saturating_sub(age).as_secs_f32() / Self::FADE_OUT.as_secs_f32()
        } else {
            age.as_secs_f32() / Self::FADE_IN.as_secs_f32()
        };
        ease_out_quad(t)
    }
}

/// The settings popover's update button shows the check's state and result in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateUi {
    Idle,
    Checking,
    UpToDate,
    NoReleases,
    Available { version: String, url: String },
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepaintHint {
    /// Smooth 120 Hz animation / active scrub / fade transition.
    HighRefresh,
    /// Steady video playback or active export/indexing (woken instantly by MpvFrameReady / BgWake).
    Timed(Duration),
    /// Completely idle: sleep until next OS input or wakeup event (0% CPU/GPU).
    Idle,
}

#[derive(Debug)]
enum BgMessage {
    HwEncodersReady(Vec<String>),
    UpdateChecked(Result<crate::updater::UpdateStatus, String>),
    /// The delete button's move-to-trash finished (`Err` carries the OS error).
    DeleteDone {
        path: PathBuf,
        result: Result<(), String>,
    },
    ProbeReady {
        path: PathBuf,
        fingerprint: FileFingerprint,
        probe: Box<MediaProbeInfo>,
    },
    FfmpegVersion(String),
    IndexReady {
        path: PathBuf,
        fingerprint: FileFingerprint,
        index: Option<FrameIndex>,
        error: Option<String>,
    },
    ExportDone(Result<ExportResult, String>),
    FolderPicked(Option<PathBuf>),
    Preview(previews::Decoded),
    OpenFilesPicked(Option<Vec<PathBuf>>),
    SubtitlePicked(Option<PathBuf>),
    ExportPathPicked(Option<PathBuf>),
    /// The rename retried after stopping playback (Windows file locks) finished.
    RenameRetried {
        old_path: PathBuf,
        new_path: PathBuf,
        new_filename: String,
        saved_pos: f64,
        was_paused: bool,
        first_err: String,
        /// `Ok`, or `Err(true)` when another file took the name, `Err(false)` when still locked.
        result: Result<(), bool>,
    },
}

pub struct AppState {
    pub tools: ToolPaths,
    pub backend: Option<Arc<MpvBackend>>,
    backend_event_rx: Option<Receiver<PlaybackEvent>>,
    pub backend_error: Option<String>,
    pub snapshot: PlaybackSnapshot,
    last_snapshot_version: u64,
    /// Read-only use on the UI thread (saved positions); every write goes through `persist`.
    pub library: Option<MediaLibrary>,
    pub persist: crate::persist::Persist,
    /// While a locked-file rename retries with playback stopped: the path and title to keep
    /// showing, so the window doesn't flash back to the landing screen.
    rename_hold: Option<(PathBuf, String)>,
    pub settings: AppSettings,
    pub recent_files: Vec<RecentItem>,
    pub folder: FolderContext,

    // Zero-alloc cached HUD strings (updated only when title/folder changes)
    pub title_upper: String,
    folder_cache_gen: u64,
    folder_cache_wrap: bool,
    pub folder_pos_cached: Option<String>,
    pub prev_tooltip_upper: Option<String>,
    pub next_tooltip_upper: Option<String>,

    // Capabilities & encoders
    pub capabilities: CodecCapabilityTable,
    pub encoders: EncoderProfileTable,
    pub available_hw_encoders: Vec<String>,
    encoder_probe_needed: bool,
    pub probing_encoders: bool,
    pub update_ui: UpdateUi,

    // Current file probe & frame index
    pub current_fingerprint: Option<FileFingerprint>,
    pub current_probe: Option<MediaProbeInfo>,
    pub current_index: Option<Arc<FrameIndex>>,
    pub cuts: cuts::CutEditor,
    pub player: player::Player,
    pub previews: previews::Previews,
    stills: stills::Stills,
    next_file: next_file::NextFile,
    pub queue: exports::Queue,
    pub quick_draft: media_library::QuickExport,
    pub custom: media_core::CustomSettings,
    pub sheet_error: Option<String>,
    pub indexing_in_progress: bool,
    open_after_index: bool,
    index_cancel: Arc<AtomicBool>,
    pub current_frame_idx: usize,
    /// Position (f64 bits) `current_frame_idx` was last looked up for during playback.
    last_indexed_pos_bits: u64,
    /// Container start time in microseconds. mpv reports positions relative to it
    /// (`rebase-start-time`), while the frame index and FFmpeg exports use raw stream timestamps.
    /// Every index <-> playback conversion goes through `pb_secs` / `frame_at` with this origin.
    pub playback_origin_us: i64,

    // Aspect ratio sync
    last_fitted_dims: (u32, u32),
    pub pending_aspect_fit: Option<(u32, u32)>,
    /// Set by the settings toggle; the window layer applies (and animates) the change.
    pub aspect_lock_changed: bool,

    // Trim state belongs to the open file. It survives leaving Trim and ends with the file.
    pub trim_mode: bool,
    pub trim_time_edits: [Option<String>; 2],
    pub trim_in_idx: usize,
    pub trim_out_idx: usize,
    /// False until the frame index has placed the handles. Drawing treats this as the whole clip.
    trim_bounds_set: bool,
    pub cached_plan: Option<ExportPlan>,
    plan_dirty_while_dragging: bool,
    last_plan_recompute: Instant,

    // One-off sheet. Only a foreground job owns the modal progress view.
    pub save_sheet_open: bool,
    pub export_requested_mode: RequestedExportMode,
    pub export_gif: GifSettings,
    pub export_output_path: PathBuf,
    pub export_path_custom: bool,
    pub export_running: bool,
    pub export_progress: Option<ExportProgress>,
    export_cancel: Arc<AtomicBool>,
    export_progress_rx: Option<Receiver<ExportProgress>>,
    export_tab_t: f32,
    pub export_tab_alpha: f32,
    last_export_mode: RequestedExportMode,

    // Inline video title editing (renames file on disk cleanly)
    pub editing_title: bool,
    /// The delete button's confirmation is open (bottom-left, above the title).
    pub delete_confirm_open: bool,
    delete_confirm_t: f32,
    /// Eased open/close progress of the delete confirmation (same 115 ms as the popovers).
    pub delete_confirm_alpha: f32,
    pub title_edit_buf: String,
    pub title_edit_just_opened: bool,
    title_edit_t: f32,
    pub title_edit_alpha: f32,

    // UI overlay & smoothstep-eased transition state
    hud_t: f32,
    pub hud_alpha: f32,
    pub ui_manually_hidden: bool,
    hide_click_pos: Option<egui::Pos2>,
    pub last_pointer_pos: Option<egui::Pos2>,
    /// The cursor left the window: the HUD hides unless something there is in use.
    pointer_outside: bool,
    pub last_pointer_activity: Instant,
    /// Real pointer movement, which `poke_hud` is not. Fullscreen hides a pointer at rest.
    pub last_pointer_move: Instant,
    /// Side arrows pop in ONLY when opening/switching videos OR approaching sides.
    pub arrow_reveal_until: Instant,
    left_arrow_t: f32,
    right_arrow_t: f32,
    pub left_arrow_alpha: f32,
    pub right_arrow_alpha: f32,
    popover_t: f32,
    pub popover_alpha: f32,
    /// Last non-`None` popover kept mounted while closing animation plays out.
    pub rendered_popover: ActivePopover,
    /// Dedicated centered two-pane Settings modal.
    pub settings_open: bool,
    pub settings_category: SettingsCategory,
    settings_t: f32,
    pub settings_alpha: f32,
    pub(crate) settings_tab_t: f32,
    pub settings_tab_alpha: f32,
    /// Drag-and-drop hover veil state.
    pub drag_hover_kind: Option<DragHoverKind>,
    pub rendered_drag_hover: Option<DragHoverKind>,
    drag_hover_t: f32,
    pub drag_hover_alpha: f32,
    sheet_t: f32,
    pub sheet_alpha: f32,
    /// Smooth Playback <-> Trim bar morph progress (0.0 = Playback, 1.0 = Trim).
    trim_t: f32,
    pub trim_anim: f32,
    /// Main menu -> video load transition (stays on landing until first frame loads,
    /// then fits window cleanly behind a flat `#121316` veil and fades directly into the video!).
    pub loading_from_landing: bool,
    /// True when launched directly with a file from Explorer/CLI (suppresses main menu flash).
    pub direct_launch_loading: bool,
    pub loading_path: Option<PathBuf>,
    loading_started_at: Option<Instant>,
    /// Video-to-video switch transition (Next/Prev arrows, drag-drop, Ctrl+O, or external double-click).
    pub switching_video: bool,
    switch_target_path: Option<PathBuf>,
    switch_started_at: Option<Instant>,
    load_fade_hold_until: Option<Instant>,
    load_fade_t: f32,
    pub load_fade_alpha: f32,
    /// Fullscreen darken veil alpha (0.0 = clear, ~0.88 = peak transition darkness).
    pub fs_veil_alpha: f32,
    /// Picture-in-Picture HUD crossfade (0.0 = full bar, 1.0 = compact PiP bar).
    pip_t: f32,
    pub pip_alpha: f32,
    /// Folder playlist sort fade-out / fade-in transition (1.0 = visible, 0.0 = hidden).
    pub folder_sort_fade_t: f32,
    pub folder_sort_fading_out: bool,
    pub folder_sort_reset_scroll: bool,
    /// True whenever `update_fades` changed any animated value after the current frame was
    /// painted, guaranteeing one more redraw so a fade never freezes on its penultimate frame.
    fade_redraw_pending: bool,
    pub show_remaining_time: bool,
    pub active_popover: ActivePopover,
    pub is_fullscreen: bool,
    pub is_maximized: bool,
    pub toast: Option<ToastNotice>,

    // Adaptive dual-speed live scrubbing state
    pub scrubbing_seek: bool,
    pub dragging_trim_handle: bool,
    pub scrub_preview_secs: f64,
    last_scrub_target: f64,
    last_scrub_instant: Instant,
    pub scrub_refine_at: Option<Instant>,
    /// Holds displayed playhead steady at target while mpv completes an async seek (eliminates 1-frame jumps!).
    pub seek_display_lock: Option<(f64, Instant)>,
    /// Where the user released a scrub or clicked the timeline. While paused on the frame that
    /// covers this time, the playhead is drawn here instead of at that frame's start time, so it
    /// does not hop by up to a frame once mpv lands.
    playhead_anchor: Option<f64>,
    scrub_was_playing: bool,
    last_position_save: Instant,

    // Window action requests processed by winit event loop
    pub req_minimize: bool,
    pub req_toggle_maximize: bool,
    pub req_toggle_fullscreen: bool,
    pub req_close: bool,
    pub req_drag_window: bool,
    pub req_copy_diagnostics: Option<String>,

    // Background channel, wakeup hook & non-blocking file dialog guard
    dialog_open: bool,
    bg_tx: Sender<BgMessage>,
    bg_rx: Receiver<BgMessage>,
    wakeup: Arc<dyn Fn() + Send + Sync>,
}

impl AppState {
    pub fn new(wakeup: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self::with_services(
            wakeup,
            discover_tools(),
            MediaLibrary::open_default().ok(),
            crate::persist::Persist::start(),
        )
    }

    /// UI tests supply synthetic snapshots. Keep them independent of native
    /// playback, encoder probes and the user's settings and recent files.
    #[cfg(test)]
    pub fn for_ui_test() -> Self {
        Self::with_services(
            Arc::new(|| {}),
            ToolPaths {
                ffmpeg: None,
                ffprobe: None,
                libmpv: None,
            },
            None,
            crate::persist::Persist::disconnected(),
        )
    }

    fn with_services(
        wakeup: Arc<dyn Fn() + Send + Sync>,
        tools: ToolPaths,
        library: Option<MediaLibrary>,
        persist: crate::persist::Persist,
    ) -> Self {
        let capabilities = CodecCapabilityTable::default();
        let encoders = EncoderProfileTable::default();

        let mut settings = library
            .as_ref()
            .map(|l| l.load_settings())
            .unwrap_or_default();
        crate::input::rename_bindings(&mut settings.preferences.bindings);
        let recent_files = library
            .as_ref()
            .filter(|_| settings.preferences.history)
            .and_then(|l| l.recent_files(10).ok())
            .unwrap_or_default();
        let cached_hw = library.as_ref().and_then(|l| l.load_cached_encoders());
        let encoder_probe_needed = cached_hw.is_none() && tools.ffmpeg.is_some();

        let (backend, backend_error) = match &tools.libmpv {
            Some(path) => match MpvBackend::new(path) {
                Ok(b) => {
                    let wake = wakeup.clone();
                    b.set_event_wakeup(Box::new(move || wake()));
                    let _ = b.send(PlaybackCommand::SetVolume(settings.volume));
                    if settings.preferences.boost {
                        let _ = b.send(PlaybackCommand::SetBoost(true));
                    }
                    let _ = b.send(PlaybackCommand::SetMute(settings.muted));
                    let _ = b.send(PlaybackCommand::SetHardwareDecode(settings.hardware_decode));
                    let _ = b.send(PlaybackCommand::SetLoopFile(settings.loop_video));
                    (Some(b), None)
                }
                Err(e) => (None, Some(e.to_string())),
            },
            None => (
                None,
                Some(if cfg!(windows) { "libmpv-2.dll not found in app directory, runtime/, or PATH." } else if cfg!(target_os = "macos") { "libmpv.2.dylib not found in the app bundle, runtime/, or Homebrew (brew install mpv)." } else { "libmpv.so.2 not found in runtime/ or system library paths (install libmpv2)." }.into()),
            ),
        };
        let backend_event_rx = backend.as_ref().map(|b| b.subscribe());

        // Workers send one result per operation. Shutdown joins the exporter,
        // so completion must never wait for the UI to drain this channel.
        let (bg_tx, bg_rx) = crossbeam_channel::unbounded();

        let mut snapshot = backend.as_ref().map(|b| b.snapshot()).unwrap_or_default();
        snapshot.volume = settings.volume;
        snapshot.muted = settings.muted;
        snapshot.hwdec_enabled = settings.hardware_decode;
        let title_upper = snapshot.title.to_uppercase();
        let last_snapshot_version = backend.as_ref().map(|b| b.snapshot_version()).unwrap_or(0);
        let now = Instant::now();

        Self {
            tools,
            backend,
            backend_event_rx,
            backend_error,
            snapshot,
            last_snapshot_version,
            library,
            persist,
            rename_hold: None,
            cuts: Default::default(),
            player: Default::default(),
            previews: Default::default(),
            stills: Default::default(),
            next_file: Default::default(),
            queue: Default::default(),
            quick_draft: settings.quick.clone(),
            custom: Default::default(),
            sheet_error: None,
            settings,
            recent_files,
            folder: {
                let mut folder = FolderContext::new();
                folder.set_wakeup(wakeup.clone());
                folder
            },
            title_upper,
            folder_cache_gen: u64::MAX,
            folder_cache_wrap: false,
            folder_pos_cached: None,
            prev_tooltip_upper: None,
            next_tooltip_upper: None,
            capabilities,
            encoders,
            encoder_probe_needed,
            probing_encoders: false,
            available_hw_encoders: cached_hw.unwrap_or_default(),
            update_ui: UpdateUi::Idle,
            current_fingerprint: None,
            current_probe: None,
            current_index: None,
            indexing_in_progress: false,
            open_after_index: false,
            index_cancel: Arc::new(AtomicBool::new(false)),
            current_frame_idx: 0,
            last_indexed_pos_bits: u64::MAX,
            playback_origin_us: 0,
            last_fitted_dims: (0, 0),
            pending_aspect_fit: None,
            aspect_lock_changed: false,
            trim_mode: false,
            trim_time_edits: [None, None],
            trim_in_idx: 0,
            trim_out_idx: 0,
            trim_bounds_set: false,
            cached_plan: None,
            plan_dirty_while_dragging: false,
            last_plan_recompute: now,
            save_sheet_open: false,
            export_requested_mode: RequestedExportMode::Native,
            export_gif: GifSettings::default(),
            export_output_path: PathBuf::new(),
            export_path_custom: false,
            export_running: false,
            export_progress: None,
            export_cancel: Arc::new(AtomicBool::new(false)),
            export_progress_rx: None,
            export_tab_t: 1.0,
            export_tab_alpha: 1.0,
            last_export_mode: RequestedExportMode::Native,
            editing_title: false,
            delete_confirm_open: false,
            delete_confirm_t: 0.0,
            delete_confirm_alpha: 0.0,
            title_edit_buf: String::new(),
            title_edit_just_opened: false,
            title_edit_t: 0.0,
            title_edit_alpha: 0.0,
            hud_t: 1.0,
            hud_alpha: 1.0,
            ui_manually_hidden: false,
            hide_click_pos: None,
            last_pointer_pos: None,
            pointer_outside: false,
            last_pointer_activity: now,
            last_pointer_move: now,
            arrow_reveal_until: now,
            left_arrow_t: 0.0,
            right_arrow_t: 0.0,
            left_arrow_alpha: 0.0,
            right_arrow_alpha: 0.0,
            popover_t: 0.0,
            popover_alpha: 0.0,
            rendered_popover: ActivePopover::None,
            settings_open: false,
            settings_category: SettingsCategory::Playback,
            settings_t: 0.0,
            settings_alpha: 0.0,
            settings_tab_t: 1.0,
            settings_tab_alpha: 1.0,
            drag_hover_kind: None,
            rendered_drag_hover: None,
            drag_hover_t: 0.0,
            drag_hover_alpha: 0.0,
            sheet_t: 0.0,
            sheet_alpha: 0.0,
            trim_t: 0.0,
            trim_anim: 0.0,
            loading_from_landing: false,
            direct_launch_loading: false,
            loading_path: None,
            loading_started_at: None,
            switching_video: false,
            switch_target_path: None,
            switch_started_at: None,
            load_fade_hold_until: None,
            load_fade_t: 0.0,
            load_fade_alpha: 0.0,
            fs_veil_alpha: 0.0,
            pip_t: 0.0,
            pip_alpha: 0.0,
            folder_sort_fade_t: 1.0,
            folder_sort_fading_out: false,
            folder_sort_reset_scroll: false,
            fade_redraw_pending: false,
            show_remaining_time: false,
            active_popover: ActivePopover::None,
            is_fullscreen: false,
            is_maximized: false,
            toast: None,

            scrubbing_seek: false,
            dragging_trim_handle: false,
            scrub_preview_secs: 0.0,
            last_scrub_target: -1.0,
            last_scrub_instant: now,
            scrub_refine_at: None,
            seek_display_lock: None,
            playhead_anchor: None,
            scrub_was_playing: false,
            last_position_save: now,
            req_minimize: false,
            req_toggle_maximize: false,
            req_toggle_fullscreen: false,
            req_close: false,
            req_drag_window: false,
            req_copy_diagnostics: None,
            dialog_open: false,
            bg_tx,
            bg_rx,
            wakeup,
        }
    }

    fn sync_folder_cache(&mut self) {
        let folder_gen = self.folder.generation();
        let wrap = self.settings.wrap_folder_navigation;
        if folder_gen == self.folder_cache_gen && wrap == self.folder_cache_wrap {
            return;
        }
        self.folder_cache_gen = folder_gen;
        self.folder_cache_wrap = wrap;
        self.folder_pos_cached = self.folder.position_display();
        self.prev_tooltip_upper = self.folder.prev_tooltip(wrap).map(|s| s.to_uppercase());
        self.next_tooltip_upper = self.folder.next_tooltip(wrap).map(|s| s.to_uppercase());
    }

    pub fn open_paths(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        // `vide clip.mp4` from a terminal: a bare name has no parent folder to list or watch.
        let paths: Vec<PathBuf> = paths
            .into_iter()
            .map(|p| match std::path::absolute(&p) {
                Ok(abs) if !p.is_absolute() => abs,
                _ => p,
            })
            .collect();
        if paths.len() == 1 {
            let p = paths[0].clone();
            if p.is_dir() {
                let files = navigation::scan_media_folder(&p);
                if let Some(first) = files.first().cloned() {
                    self.open_single_file(first, false, true);
                } else {
                    self.show_toast(
                        "No playable media files found in folder.".into(),
                        true,
                        None,
                    );
                }
            } else {
                self.open_single_file(p, false, true);
            }
        } else {
            self.folder.open_explicit_list(paths);
            if let Some(first) = self.folder.current().cloned() {
                self.open_single_file(first, false, false);
            }
        }
    }

    pub fn on_file_hover(&mut self, path: &Path) {
        self.drag_hover_kind = Some(if self.is_video_view_active() && is_subtitle_path(path) {
            DragHoverKind::Subtitle
        } else {
            DragHoverKind::Media
        });
    }

    pub fn open_dropped(&mut self, paths: Vec<PathBuf>) {
        self.drag_hover_kind = None;
        let (subs, media): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| is_subtitle_path(p));
        if !media.is_empty() {
            self.open_paths(media);
            self.player.dropped_subs = subs;
        } else if self.snapshot.path.is_some() {
            for path in subs {
                self.send_cmd(PlaybackCommand::AddExternalSubtitle(path))
            }
        }
    }

    pub fn open_single_file(&mut self, path: PathBuf, _via_arrow: bool, update_folder: bool) {
        let path = ffmpeg_worker::clean_display_path(&path);
        self.rename_hold = None;
        self.save_current_state_before_switch();

        if update_folder {
            self.folder.open_file(path.clone());
        }

        self.note_recent(&path);
        self.reset_player(&path);
        self.reset_stills();
        self.leave_next_file();
        self.export_running = false;
        self.cuts = Default::default();
        self.previews.reset();
        self.stop_preparing();
        let from_landing = self.snapshot.path.is_none() || self.loading_from_landing;

        self.index_cancel.store(true, Ordering::Relaxed);
        self.current_probe = None;
        self.open_after_index = false;
        self.indexing_in_progress = false;
        self.current_index = None;
        self.current_fingerprint = FileFingerprint::from_path(&path).ok();
        self.snapshot.position_secs = 0.0;
        self.scrub_preview_secs = 0.0;
        self.last_scrub_target = 0.0;
        self.scrub_refine_at = None;
        self.seek_display_lock = None;
        self.playhead_anchor = None;
        self.scrubbing_seek = false;
        self.dragging_trim_handle = false;
        self.export_path_custom = false;
        self.current_frame_idx = 0;
        self.playback_origin_us = 0;
        self.trim_mode = false;
        self.trim_time_edits = [None, None];
        self.trim_in_idx = 0;
        self.trim_out_idx = 0;
        self.trim_bounds_set = false;
        self.cached_plan = None;
        self.save_sheet_open = false;
        self.settings_open = false;
        self.active_popover = ActivePopover::None;
        self.editing_title = false;
        self.delete_confirm_open = false;
        self.ui_manually_hidden = false;
        self.hide_click_pos = None;
        self.pending_aspect_fit = None;
        if from_landing {
            self.last_fitted_dims = (0, 0);
            self.loading_from_landing = true;
            self.loading_path = Some(path.clone());
            self.loading_started_at = Some(Instant::now());
            self.switching_video = false;
            self.switch_target_path = None;
            self.switch_started_at = None;
            self.load_fade_hold_until = None;
            self.load_fade_t = 0.0;
            self.load_fade_alpha = 0.0;
        } else {
            // Smooth video-to-video transition (Next/Prev, external double-click, drag-drop, Ctrl+O):
            // the picture stays until mpv has the first one of the new file. If that takes long,
            // fade cleanly into #121316, then reveal!
            self.switching_video = true;
            self.switch_target_path = Some(path.clone());
            self.switch_started_at = Some(Instant::now());
            self.load_fade_hold_until = None;
        }
        self.arrow_reveal_until = Instant::now() + Duration::from_millis(2200);
        self.poke_hud();

        let resume_secs = self.resume_secs(&path);
        if let Some(secs) = resume_secs {
            self.snapshot.position_secs = secs;
        }

        if let Some(b) = &self.backend
            && let Err(e) = b.send(PlaybackCommand::Open {
                path: path.clone(),
                start_paused: false,
                start_secs: resume_secs,
            })
        {
            self.loading_from_landing = false;
            self.direct_launch_loading = false;
            self.loading_path = None;
            self.loading_started_at = None;
            self.switching_video = false;
            self.switch_target_path = None;
            self.switch_started_at = None;
            self.show_toast(format!("COULD NOT OPEN FILE: {e}"), true, None);
            return;
        }

        self.start_background_indexing(path);
    }

    /// Files start at 0 unless "Resume playback" is on. Positions are saved every 5 s and on
    /// switch/quit either way; a file watched to its last 3 s is saved as 0.
    fn resume_secs(&self, path: &Path) -> Option<f64> {
        let library = self
            .library
            .as_ref()
            .filter(|_| self.settings.resume_playback)?;
        let saved = library.load_position(path).ok().flatten()?.position_secs;
        (saved.is_finite() && saved > 1.0).then_some(saved)
    }

    /// True once a file is loaded and ready to display (i.e. not waiting on the main menu for first frame).
    pub fn is_video_view_active(&self) -> bool {
        self.snapshot.path.is_some() && !self.loading_from_landing
    }

    pub fn is_audio_only(&self) -> bool {
        let has = |kind| self.snapshot.tracks.iter().any(|t| t.kind == kind);
        self.snapshot.path.is_some()
            && self.current_probe.as_ref().map_or_else(
                || has(TrackKind::Audio) && !has(TrackKind::Video),
                |probe| probe.video.is_none() && !probe.audio_streams.is_empty(),
            )
    }

    /// Called by `main.rs` once there is a picture of the file that was opened, before it is
    /// drawn, or the file turns out to be a sound file. `fit` gives the window the shape of the
    /// picture and tells whether that changed the window's size.
    pub fn show_first_picture(&mut self, fit: impl FnOnce((u32, u32)) -> bool) {
        let dims = (self.snapshot.video_width, self.snapshot.video_height);
        let only_sound = self.is_audio_only();
        let from_menu = self.loading_from_landing && !self.direct_launch_loading;
        let expected = self.loading_from_landing
            || self.switching_video && self.snapshot.path == self.switch_target_path;
        if !expected || !only_sound && (dims.0 == 0 || dims.1 == 0) {
            return;
        }
        self.loading_from_landing = false;
        self.direct_launch_loading = false;
        self.loading_path = None;
        self.loading_started_at = None;
        self.switching_video = false;
        self.switch_target_path = None;
        self.switch_started_at = None;

        // Where the picture replaces the menu, one of another shape, or the veil that covers a
        // slow file, it fades in cleanly from #121316. Otherwise it is simply there.
        let resized = !only_sound && fit(dims);
        if !only_sound {
            self.last_fitted_dims = dims;
        }
        if from_menu {
            self.load_fade_t = 1.0;
        } else if resized || self.load_fade_t > 0.0 {
            self.load_fade_t = self.load_fade_t.max(0.68);
        }
        self.load_fade_alpha = ease_out_quad(self.load_fade_t);
        self.load_fade_hold_until = resized.then(|| Instant::now() + RESIZE_TAKES);
        self.arrow_reveal_until = Instant::now() + Duration::from_millis(2200);
        self.poke_hud();
    }

    /// Enter inline title editing mode for the currently playing video (edits file stem cleanly).
    pub fn begin_title_edit(&mut self) {
        let Some(path) = &self.snapshot.path else {
            return;
        };
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if stem.is_empty() {
            return;
        }
        self.title_edit_buf = stem;
        self.editing_title = true;
        self.title_edit_just_opened = true;
        self.active_popover = ActivePopover::None;
        self.poke_hud();
    }

    pub fn cancel_title_edit(&mut self) {
        self.editing_title = false;
        self.title_edit_just_opened = false;
    }

    /// Commit inline video title edit — renames the file on disk safely (handling Windows mpv file locks!).
    pub fn commit_title_edit(&mut self) {
        if !self.editing_title {
            return;
        }
        self.editing_title = false;
        self.title_edit_just_opened = false;

        let Some(old_path) = self.snapshot.path.clone() else {
            return;
        };
        let new_stem = self.title_edit_buf.trim().to_string();
        if new_stem.is_empty() {
            return;
        }
        let old_stem = old_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if new_stem == old_stem {
            return;
        }

        let parent = old_path.parent().unwrap_or_else(|| Path::new("."));
        let new_filename = match old_path.extension().and_then(|e| e.to_str()) {
            Some(ext) if !ext.is_empty() => format!("{new_stem}.{ext}"),
            _ => new_stem.clone(),
        };
        if let Err(message) = crate::fsutil::validate_filename(&new_filename, std::env::consts::OS)
        {
            self.show_toast(message.into(), true, None);
            return;
        }
        let new_path = ffmpeg_worker::clean_display_path(&parent.join(&new_filename));

        let exists_toast = format!("FILE ALREADY EXISTS: {}", new_filename.to_uppercase());

        // Fast path: try direct OS rename first. Never replaces another file (see fsutil).
        if let Err(first_err) = crate::fsutil::rename_no_replace(&old_path, &new_path) {
            if first_err.kind() == std::io::ErrorKind::AlreadyExists {
                self.show_toast(exists_toast, true, None);
                return;
            }
            if crate::fsutil::name_too_long(&first_err) {
                self.show_toast(crate::fsutil::NAME_TOO_LONG.into(), true, None);
                return;
            }
            // Only Windows access, sharing and lock failures can benefit from
            // releasing the player's file handle. Keep playing on other errors.
            if !cfg!(windows) || !matches!(first_err.raw_os_error(), Some(5 | 32 | 33)) {
                self.show_toast(format!("RENAME FAILED: {first_err}"), true, None);
                return;
            }
            // On Windows, libmpv may hold the file open without delete sharing: stop playback,
            // retry the rename on a worker thread (the handle closes asynchronously), then
            // reopen whichever name is valid in `BgMessage::RenameRetried`.
            let Some(b) = &self.backend else {
                self.show_toast(format!("RENAME FAILED: {first_err}"), true, None);
                return;
            };
            let saved_pos = self.snapshot.position_secs;
            let was_paused = self.snapshot.state != PlaybackState::Playing;
            let _ = b.send(PlaybackCommand::Stop);
            self.previews.reset();
            self.stop_preparing();
            self.rename_hold = Some((old_path.clone(), self.snapshot.title.clone()));
            let tx = self.bg_tx.clone();
            let wake = self.wakeup.clone();
            let first_err = first_err.to_string();
            std::thread::spawn(move || {
                let mut result = Err(false);
                for _ in 0..12 {
                    std::thread::sleep(Duration::from_millis(15));
                    match crate::fsutil::rename_no_replace(&old_path, &new_path) {
                        Ok(()) => {
                            result = Ok(());
                            break;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                            result = Err(true);
                            break;
                        }
                        Err(_) => {}
                    }
                }
                let _ = tx.send(BgMessage::RenameRetried {
                    old_path,
                    new_path,
                    new_filename,
                    saved_pos,
                    was_paused,
                    first_err,
                    result,
                });
                wake();
            });
            return;
        }
        self.finish_rename(new_path, new_filename, false);
    }

    /// Point every in-memory and saved reference at the renamed file.
    fn finish_rename(
        &mut self,
        new_path: PathBuf,
        new_filename: String,
        reopened_after_unlock: bool,
    ) {
        // Update all in-memory & persisted references cleanly. The backend's snapshot is the
        // source `self.snapshot` is refreshed from, so it must learn the new name too.
        if let Some(b) = &self.backend
            && let Some(old_path) = &self.snapshot.path
        {
            b.note_renamed(old_path, &new_path, &new_filename);
        }
        self.previews.reset();
        self.stop_preparing();
        self.snapshot.path = Some(new_path.clone());
        self.snapshot.title = new_filename.clone();
        self.title_upper = new_filename.to_uppercase();
        // An index still building was started on the old path: its result would be discarded
        // (it no longer matches the current path) and its ffprobe may have lost the file, which
        // leaves trim without an index. Restart it on the new name.
        if self.indexing_in_progress {
            self.index_cancel.store(true, Ordering::Relaxed);
            self.start_background_indexing(new_path.clone());
        }
        self.folder.open_file(new_path.clone());
        let _ = self.folder.refresh_now();
        self.sync_folder_cache();
        self.note_recent(&new_path);
        if !reopened_after_unlock {
            self.refresh_default_output_path();
        }
    }

    // The probe may complete before mpv has replaced its previous snapshot.
    fn matches_index_job(&self, path: &Path, fingerprint: FileFingerprint) -> bool {
        self.switch_target_path
            .as_deref()
            .or(self.loading_path.as_deref())
            .or(self.snapshot.path.as_deref())
            == Some(path)
            && self.current_fingerprint == Some(fingerprint)
    }

    fn start_background_indexing(&mut self, path: PathBuf) {
        let Some(ffprobe) = self.tools.ffprobe.clone() else {
            return;
        };
        let Some(fp) = self.current_fingerprint else {
            return;
        };

        let cancel = Arc::new(AtomicBool::new(false));
        self.index_cancel = cancel.clone();
        self.indexing_in_progress = true;

        let tx = self.bg_tx.clone();
        let wake = self.wakeup.clone();
        let persist = self.persist.clone();
        std::thread::spawn(move || {
            // The header of an MP4 file is read faster than a stored index (a blob of megabytes
            // for long files). That happens on its own connection, never on the UI thread.
            let known_idx = index_from_header(&path).or_else(|| {
                let library = MediaLibrary::open_default().ok()?;
                library.load_frame_index(&path, fp).ok().flatten()
            });
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let probe = probe_media(&ffprobe, &path).ok();
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let audio_only = probe.as_ref().is_some_and(|p| p.video.is_none());
            if let Some(probe) = probe {
                let _ = tx.send(BgMessage::ProbeReady {
                    path: path.clone(),
                    fingerprint: fp,
                    probe: Box::new(probe),
                });
                wake();
            }
            let (index, error) = if let Some(idx) = known_idx {
                (Some(idx), None)
            } else if audio_only {
                (None, None)
            } else {
                match build_frame_index(&ffprobe, &path, &cancel) {
                    Ok(idx) => {
                        persist.cache_frame_index(path.clone(), fp, idx.clone());
                        (Some(idx), None)
                    }
                    Err(media_index::IndexError::Cancelled) => return,
                    Err(e) => (None, Some(e.to_string())),
                }
            };
            let _ = tx.send(BgMessage::IndexReady {
                path,
                fingerprint: fp,
                index,
                error,
            });
            wake();
        });
    }

    pub fn navigate_prev(&mut self) {
        if let Some(prev) = self
            .folder
            .previous(self.settings.wrap_folder_navigation)
            .cloned()
        {
            self.folder.select(&prev);
            self.open_single_file(prev, true, false);
            self.go_backwards(true);
        }
    }

    pub fn navigate_next(&mut self) {
        if let Some(next) = self
            .folder
            .next(self.settings.wrap_folder_navigation)
            .cloned()
        {
            self.folder.select(&next);
            self.open_single_file(next, true, false);
            self.go_backwards(false);
        }
    }

    /// Opens the native file picker on a background thread so Win32 COM/Shell never freezes the UI loop.
    pub fn open_file_dialog(&mut self) {
        if self.dialog_open {
            return;
        }
        self.dialog_open = true;
        let tx = self.bg_tx.clone();
        let wake = self.wakeup.clone();
        std::thread::spawn(move || {
            let files = rfd::FileDialog::new()
                .add_filter("Media Files", navigation::MEDIA_EXTENSIONS)
                .pick_files();
            let _ = tx.send(BgMessage::OpenFilesPicked(files));
            wake();
        });
    }

    pub fn open_subtitle_dialog(&mut self) {
        if self.dialog_open {
            return;
        }
        self.dialog_open = true;
        let tx = self.bg_tx.clone();
        let wake = self.wakeup.clone();
        std::thread::spawn(move || {
            let file = rfd::FileDialog::new()
                .add_filter("Subtitles", &["srt", "ass", "ssa", "vtt", "sub"])
                .pick_file();
            let _ = tx.send(BgMessage::SubtitlePicked(file));
            wake();
        });
    }

    /// Saved settings and backend events stay in mpv units so upgrading keeps
    /// the same output level. Only the controls use linear amplitude below 100%.
    pub fn volume_percent(&self) -> f64 {
        let v = self.snapshot.volume;
        if v < 100.0 {
            100.0 * (v / 100.0).powi(3)
        } else {
            v
        }
    }

    pub fn set_volume_percent(&mut self, percent: f64) {
        let percent = percent.clamp(
            0.0,
            if self.settings.preferences.boost {
                200.
            } else {
                150.
            },
        );
        let mpv = if percent < 100.0 {
            100.0 * (percent / 100.0).cbrt()
        } else {
            percent
        };
        self.send_cmd(PlaybackCommand::SetVolume(mpv));
    }

    pub fn adjust_volume(&mut self, delta: f64) {
        if self.snapshot.muted && delta > 0.0 {
            self.send_cmd(PlaybackCommand::SetMute(false));
        }
        self.set_volume_percent(self.volume_percent() + delta);
    }

    pub fn send_cmd(&mut self, mut cmd: PlaybackCommand) {
        let mut persist_audio = false;
        match &cmd {
            PlaybackCommand::Seek { target_secs, mode } => {
                let (secs, mode) = (*target_secs, *mode);
                self.leave_still();
                cmd = self.player_seek(secs, mode);
            }
            PlaybackCommand::StepFrame(_) => {
                self.leave_still();
                self.note_step();
            }
            PlaybackCommand::Play => self.play_from_still(),
            PlaybackCommand::TogglePause if self.snapshot.state != PlaybackState::Playing => {
                self.play_from_still()
            }
            PlaybackCommand::Pause | PlaybackCommand::TogglePause => self.leave_still(),
            PlaybackCommand::Stop => self.reset_stills(),
            PlaybackCommand::SelectSubtitleTrack(_)
            | PlaybackCommand::AddExternalSubtitle(_)
            | PlaybackCommand::SetRotation(_)
            | PlaybackCommand::SetVideoFitMode(_)
            | PlaybackCommand::SetHardwareDecode(_) => self.drop_stills(),
            PlaybackCommand::SetMute(m) => {
                self.snapshot.muted = *m;
                self.settings.muted = *m;
                persist_audio = true;
            }
            PlaybackCommand::SetVolume(v) => {
                self.snapshot.volume = *v;
                self.settings.volume = *v;
            }
            PlaybackCommand::SetRate(rate) => self.snapshot.rate = *rate,
            PlaybackCommand::SeekRelative { delta_secs, mode } => {
                self.player.seek_origin = Some(self.display_position_secs());
                let dur = self.snapshot.duration_secs.max(0.0);
                let target = (self.display_position_secs() + *delta_secs).clamp(0.0, dur);
                if self.stepped_to().is_some() {
                    // The player may still be where the steps began.
                    cmd = PlaybackCommand::Seek {
                        target_secs: target,
                        mode: *mode,
                    };
                }
                self.leave_still();
                self.seek_display_lock = Some((target, Instant::now()));
                self.playhead_anchor = None;
                self.scrub_preview_secs = target;
            }
            _ => {}
        }
        if let Some(b) = &self.backend
            && let Err(e) = b.send(cmd)
        {
            self.show_toast(e.to_string(), true, None);
        }
        if persist_audio {
            self.save_settings();
        }
    }

    /// True once the frame index has assigned the in and out handles.
    pub fn trim_handles_placed(&self) -> bool {
        self.trim_bounds_set
    }

    /// Returns the active trim range `(in_secs, out_secs)` when indexed.
    pub fn trim_bounds_secs(&self) -> Option<(f64, f64)> {
        let idx = self.current_index.as_ref()?;
        if idx.is_empty() {
            return None;
        }
        if !self.trim_bounds_set {
            let end = pb_end_secs(idx, idx.len() - 1, self.playback_origin_us)?;
            return Some((pb_secs(idx, 0, self.playback_origin_us)?, end));
        }
        let in_i = self.trim_in_idx.min(idx.len() - 1);
        let out_i = self.trim_out_idx.clamp(in_i, idx.len() - 1);
        let in_s = pb_secs(idx, in_i, self.playback_origin_us)?;
        let out_s = pb_secs(idx, out_i, self.playback_origin_us)?;
        Some((in_s, out_s))
    }

    pub fn toggle_play_pause(&mut self) {
        let starting_play = self.snapshot.state != PlaybackState::Playing;
        if self.trim_mode
            && starting_play
            && let kept = self.kept_secs()
            && let Some(&(first, _)) = kept.first()
        {
            // Go on inside a kept part, else from the next one, else from the start.
            let cur = self.display_position_secs();
            let start = match kept.iter().find(|(_, out_s)| cur < out_s - 0.04) {
                Some(&(in_s, _)) if cur >= in_s - 0.03 => None,
                Some(&(in_s, _)) => Some(in_s),
                None => Some(first),
            };
            if let Some(start) = start {
                self.seek_to(start, SeekMode::Accurate);
                if let Some(b) = &self.backend {
                    b.flush_pending_seek();
                }
            }
            self.send_cmd(PlaybackCommand::Play);
            return;
        }
        self.send_cmd(PlaybackCommand::TogglePause);
    }

    /// Clicking the video toggles HUD visibility (does NOT pause).
    /// Moving the mouse afterwards immediately reveals the HUD again!
    pub fn toggle_ui_visibility(&mut self) {
        if self.settings_open {
            self.settings_open = false;
            return;
        }
        if self.active_popover != ActivePopover::None || self.delete_confirm_open {
            self.active_popover = ActivePopover::None;
            self.delete_confirm_open = false;
            return;
        }
        if self.hud_alpha > 0.35 && !self.ui_manually_hidden {
            self.ui_manually_hidden = true;
            self.hide_click_pos = self.last_pointer_pos;
        } else {
            self.ui_manually_hidden = false;
            self.hide_click_pos = None;
            self.poke_hud();
        }
    }

    /// Called on OS CursorMoved — immediately restores HUD if user moved mouse after click-to-hide!
    pub fn on_pointer_moved(&mut self, logical_pos: egui::Pos2) {
        self.last_pointer_pos = Some(logical_pos);
        self.last_pointer_move = Instant::now();
        self.pointer_outside = false;
        // With "over the bar only", the pointer's place decides, not its movement.
        let by_area =
            self.settings.preferences.bar_area && !self.is_audio_only() && !self.player.compact;
        if self.ui_manually_hidden {
            let moved_enough = self
                .hide_click_pos
                .is_none_or(|origin| (logical_pos - origin).length() >= 4.0);
            if moved_enough {
                self.ui_manually_hidden = false;
                self.hide_click_pos = None;
                if !by_area {
                    self.poke_hud();
                }
            }
        } else if !by_area {
            self.poke_hud();
        }
    }

    /// Called on OS CursorLeft.
    pub fn on_pointer_left(&mut self) {
        self.pointer_outside = true;
        self.last_pointer_pos = None;
    }

    /// Smooth, jitter-free playhead position used by BOTH Playback seekbar and Trim timeline.
    /// Keeps the playhead locked to the user's click/scrub target until mpv finishes seeking,
    /// eliminating 1-frame snap-backs to stale timestamps or intermediate keyframes!
    pub fn display_position_secs(&self) -> f64 {
        if self.scrubbing_seek || self.dragging_trim_handle {
            self.scrub_preview_secs
        } else if let Some((target, _)) = self.seek_display_lock {
            target
        } else {
            self.stepped_to()
                .zip(self.current_index.as_ref())
                .and_then(|(f, idx)| pb_secs(idx, f, self.playback_origin_us))
                .unwrap_or(self.snapshot.position_secs)
        }
    }

    /// Where to draw the timeline playhead. Same as `display_position_secs`, except that after a
    /// scrub or timeline click it stays at the released spot while the frame on screen is the one
    /// covering that time. The time readout keeps using `display_position_secs` (the exact frame).
    pub fn playhead_position_secs(&self) -> f64 {
        let pos = self.display_position_secs();
        let Some(anchor) = self.playhead_anchor else {
            return pos;
        };
        if self.scrubbing_seek
            || self.dragging_trim_handle
            || self.seek_display_lock.is_some()
            || self.snapshot.state == PlaybackState::Playing
        {
            return pos;
        }
        let covers = match self.current_index.as_ref() {
            Some(idx) => frame_at(idx, pos, self.playback_origin_us).is_some_and(|f| {
                let start = pb_secs(idx, f, self.playback_origin_us).unwrap_or(pos);
                let end = pb_end_secs(idx, f, self.playback_origin_us).unwrap_or(pos);
                anchor >= start - 1e-4 && anchor < end + 1e-4
            }),
            // Not indexed yet: accept anything within a 24 fps frame.
            None => (anchor - pos).abs() < 1.0 / 24.0,
        };
        if covers { anchor } else { pos }
    }

    pub fn begin_scrub(&mut self) {
        if !self.scrubbing_seek && !self.dragging_trim_handle {
            self.scrub_was_playing = self.snapshot.state == PlaybackState::Playing;
            if self.scrub_was_playing {
                self.send_cmd(PlaybackCommand::Pause);
            }
            if let Some(b) = &self.backend {
                b.set_scrubbing_fast_mode(true);
            }
            let cur = self.display_position_secs();
            self.scrub_preview_secs = cur;
            self.last_scrub_target = cur;
            self.last_scrub_instant = Instant::now();
            self.scrub_refine_at = None;
            self.begin_drag();
        }
    }

    /// Follow the pointer of a drag, see `drag_to`. The exact frame comes when it rests.
    pub fn scrub_to_adaptive(&mut self, target_secs: f64) {
        let clamped = target_secs.clamp(0.0, self.snapshot.duration_secs.max(0.0));
        let moved = (clamped - self.last_scrub_target).abs();
        if moved == 0.0 {
            return;
        }
        let now = Instant::now();
        let dt = (now - self.last_scrub_instant)
            .as_secs_f64()
            .clamp(0.004, 0.25);
        self.last_scrub_target = clamped;
        self.last_scrub_instant = now;
        self.scrub_preview_secs = clamped;
        self.scrub_refine_at = Some(now + Duration::from_millis(90));
        if let Some(mode) = self.drag_to(clamped, moved / dt) {
            self.seek_to(clamped, mode);
            if let Some(b) = &self.backend {
                b.flush_pending_seek();
            }
        } else {
            self.expect_position(clamped);
        }
    }

    pub fn end_scrub(&mut self, final_target_secs: Option<f64>) {
        self.scrub_refine_at = None;
        if let Some(b) = &self.backend {
            b.set_scrubbing_fast_mode(false);
        }
        let was_playing = self.scrub_was_playing;
        self.scrub_was_playing = false;
        self.scrubbing_seek = false;
        self.dragging_trim_handle = false;

        if let Some(t) = final_target_secs {
            let clamped = t.clamp(0.0, self.snapshot.duration_secs.max(0.0));
            self.scrub_preview_secs = clamped;
            if self.player_will_show(clamped) {
                self.expect_position(clamped);
            } else {
                self.seek_exact(clamped);
            }
            self.playhead_anchor = Some(clamped);
            if let Some(b) = &self.backend {
                b.flush_pending_seek();
            }
        }
        self.end_drag();
        if self.plan_dirty_while_dragging {
            self.plan_dirty_while_dragging = false;
            self.recompute_export_plan();
        }
        if was_playing {
            self.send_cmd(PlaybackCommand::Play);
        }
    }

    /// Direct exact click-to-seek on Playback or Trim timeline (triggered immediately on mouse-down!):
    /// Dispatches ONE single `SeekMode::Accurate` seek — zero keyframe snap-back, zero preview double-jump!
    pub fn click_seek_timeline(&mut self, target_secs: f64) {
        self.player.seek_origin = Some(self.display_position_secs());
        let clamped = target_secs.clamp(0.0, self.snapshot.duration_secs.max(0.0));
        let now = Instant::now();
        self.scrub_preview_secs = clamped;
        self.last_scrub_target = clamped;
        self.last_scrub_instant = now;
        self.scrub_refine_at = None;
        self.seek_exact(clamped);
        self.playhead_anchor = Some(clamped);
        if let Some(b) = &self.backend {
            b.flush_pending_seek();
        }
    }

    pub fn seek_to(&mut self, target_secs: f64, mode: SeekMode) {
        let clamped = target_secs.clamp(0.0, self.snapshot.duration_secs.max(0.0));
        self.send_cmd(PlaybackCommand::Seek {
            target_secs: clamped,
            mode,
        });
        self.expect_position(clamped);
    }

    /// Seek to the frame shown at `secs`. mpv itself would take the first one that starts
    /// after that.
    fn seek_exact(&mut self, secs: f64) {
        let origin = self.playback_origin_us;
        let index = self.current_index.as_ref().filter(|idx| idx.reliable);
        let to = index.and_then(|idx| {
            let frame = frame_at(idx, secs, origin)?;
            Some((frame, stills::frame_seek_secs(idx, frame, origin)?))
        });
        if !to.is_some_and(|(frame, _)| self.await_still(frame)) {
            self.seek_to(to.map_or(secs, |(_, start)| start), SeekMode::Accurate);
        }
        self.expect_position(secs);
    }

    /// Show the playhead at `secs` until the player gets there.
    fn expect_position(&mut self, secs: f64) {
        self.seek_display_lock = Some((secs, Instant::now()));
        self.playhead_anchor = None;
        if let Some(idx) = &self.current_index
            && let Some(f) = frame_at(idx, secs, self.playback_origin_us)
        {
            self.current_frame_idx = f;
        }
    }

    pub fn seek_to_frame(&mut self, frame_idx: usize, mode: SeekMode) {
        if let Some(idx) = &self.current_index
            && let Some(secs) = pb_secs(idx, frame_idx, self.playback_origin_us)
            && let Some(exact) = stills::frame_seek_secs(idx, frame_idx, self.playback_origin_us)
        {
            self.current_frame_idx = frame_idx;
            if mode == SeekMode::Keyframe {
                self.scrub_to_adaptive(secs);
            } else {
                self.seek_to(exact, mode);
            }
        }
    }

    pub fn step_frame(&mut self, dir: StepDirection) {
        if self.is_audio_only() {
            return;
        }
        if self.plays() {
            self.send_cmd(PlaybackCommand::Pause);
        }
        if let Some(idx) = &self.current_index
            && idx.reliable
            && !idx.is_empty()
        {
            // Steps add up even while the player is still on its way to the one before.
            let at = self.display_position_secs();
            let cur = self
                .stepped_to()
                .or_else(|| frame_at(idx, at, self.playback_origin_us))
                .unwrap_or(self.current_frame_idx);
            let next = match dir {
                StepDirection::Forward => (cur + 1).min(idx.len() - 1),
                StepDirection::Backward => cur.saturating_sub(1),
            };
            // Forward: mpv's `frame-step` decodes just the next frame, where an exact seek
            // decodes again from the keyframe. Only when mpv already sits on `cur` (no seek in
            // flight); backward steps need the seek either way.
            let settled = self
                .backend
                .as_ref()
                .is_some_and(|b| !b.is_seek_in_flight())
                && self.seek_display_lock.is_none()
                && self.stepped_to().is_none();
            let decodes_one = dir == StepDirection::Forward && next == cur + 1 && settled;
            if next != cur && self.step_to_still(next, decodes_one) {
                return;
            }
            if decodes_one {
                self.current_frame_idx = next;
                self.send_cmd(PlaybackCommand::StepFrame(StepDirection::Forward));
                return;
            }
            self.seek_to_frame(next, SeekMode::Accurate);
            return;
        }
        self.send_cmd(PlaybackCommand::StepFrame(dir));
    }

    pub fn reset_trim_bounds(&mut self) {
        let last = self
            .current_index
            .as_ref()
            .filter(|idx| !idx.is_empty())
            .map(|idx| idx.len() - 1);
        self.cuts.segments.clear();
        let Some(last) = last else {
            self.trim_in_idx = 0;
            self.trim_out_idx = 0;
            self.trim_bounds_set = false;
            return;
        };
        self.place_marks(0, last);
        self.note_first_edit();
    }

    pub fn toggle_trim_mode(&mut self) {
        if self.is_audio_only() {
            return;
        }
        if self.snapshot.path.is_none() {
            return;
        }
        self.trim_mode = !self.trim_mode;
        self.active_popover = ActivePopover::None;
        self.trim_time_edits = [None, None];
        self.ui_manually_hidden = false;
        self.hide_click_pos = None;
        if self.trim_mode {
            self.ensure_valid_trim_bounds();
            self.recompute_export_plan();
        } else {
            self.save_sheet_open = false;
            self.open_after_index = false;
        }
        self.sync_repeat();
        self.poke_hud();
    }

    pub fn commit_trim_time(&mut self, is_out: bool, text: &str) {
        let Some(idx) = &self.current_index else {
            return;
        };
        let other = if is_out {
            self.trim_in_idx
        } else {
            self.trim_out_idx
        };
        let frame = match trim_time_frame(idx, self.playback_origin_us, text, is_out, other) {
            Ok(frame) => frame,
            Err(message) => {
                self.cuts.error = Some(message.into());

                return;
            }
        };
        let (lo, hi) = self.mark_limits();
        if frame < lo || frame > hi {
            self.cuts.error = Some("Time is inside another segment".into());
            return;
        }
        if is_out {
            self.place_marks(other, frame);
        } else {
            self.place_marks(frame, other);
        }
        self.recompute_export_plan();
        self.send_cmd(PlaybackCommand::Pause);
        self.seek_to_frame(frame, SeekMode::Accurate);
    }

    pub fn set_trim_in_to_current(&mut self) {
        self.mark_playhead(false);
    }

    pub fn set_trim_out_to_current(&mut self) {
        self.mark_playhead(true);
    }

    /// Put IN or OUT at the playhead. It belongs to the segment under the playhead; in removed
    /// footage, IN moves the start of the next segment here and OUT the end of the previous one.
    fn mark_playhead(&mut self, out: bool) {
        self.poke_hud();
        let Some(f) = self.playhead_frame() else {
            return;
        };
        if self.cuts.several() {
            let segments = &self.cuts.segments;
            let owner = match self.cuts.segment_at(f) {
                Some(s) => Some(s),
                None if out => segments
                    .iter()
                    .filter(|s| s.last < f)
                    .max_by_key(|s| s.last),
                None => segments.iter().find(|s| s.first > f),
            };
            let Some(id) = owner.map(|s| s.id) else {
                // Before or after every segment: the mark starts a new one in what is left.
                let frames = self.current_index.as_ref().map_or(0, |i| i.len());
                let gaps = self.cuts.gaps(frames);
                if let Some(&(a, b)) = gaps.iter().find(|g| (g.0..=g.1).contains(&f)) {
                    self.add_segment(if out { (a, f) } else { (f, b) });
                    self.seek_to_frame(f, SeekMode::Accurate);
                }
                return;
            };
            self.activate(id);
        }
        let (a, b) = self.marks();
        if out {
            self.place_marks(a.min(f), f);
        } else {
            self.place_marks(f, b.max(f));
        }
        self.recompute_export_plan();
    }

    pub fn drag_trim_in(&mut self, frame_idx: usize) {
        let Some(idx) = &self.current_index else {
            return;
        };
        if idx.is_empty() {
            return;
        }
        let clamped = frame_idx.clamp(self.mark_limits().0, self.trim_out_idx);
        if clamped == self.trim_in_idx {
            return;
        }
        let secs = pb_secs(idx, clamped, self.playback_origin_us);
        self.place_marks(clamped, self.trim_out_idx);
        self.plan_dirty_while_dragging = true;
        if let Some(secs) = secs {
            self.scrub_to_adaptive(secs);
        }
        if self.last_plan_recompute.elapsed() >= Duration::from_millis(160) {
            self.last_plan_recompute = Instant::now();
            self.recompute_export_plan();
        }
    }

    pub fn drag_trim_out(&mut self, frame_idx: usize) {
        let Some(idx) = &self.current_index else {
            return;
        };
        if idx.is_empty() {
            return;
        }
        let clamped = frame_idx.clamp(self.trim_in_idx, self.mark_limits().1);
        if clamped == self.trim_out_idx {
            return;
        }
        let secs = pb_secs(idx, clamped, self.playback_origin_us);
        self.place_marks(self.trim_in_idx, clamped);
        self.plan_dirty_while_dragging = true;
        if let Some(secs) = secs {
            self.scrub_to_adaptive(secs);
        }
        if self.last_plan_recompute.elapsed() >= Duration::from_millis(160) {
            self.last_plan_recompute = Instant::now();
            self.recompute_export_plan();
        }
    }

    pub fn open_save_sheet(&mut self) {
        if self.is_audio_only() {
            return;
        }
        if self.snapshot.path.is_none() {
            return;
        }
        if self.current_index.is_none() {
            if !self.trim_mode {
                self.toggle_trim_mode();
            }
            self.open_after_index = self.indexing_in_progress;
            return;
        }
        self.trim_mode = true;
        self.ui_manually_hidden = false;
        self.hide_click_pos = None;
        self.sheet_error = None;
        self.ensure_valid_trim_bounds();
        self.sync_repeat();
        self.export_path_custom = false;
        self.recompute_export_plan();
        self.refresh_default_output_path();
        self.player.reset_sheet_scroll = true;
        self.save_sheet_open = true;
        self.settings_open = false;
        self.active_popover = ActivePopover::None;
    }

    /// Active expected container extension for the current export options/plan (e.g. `"mp4"`, `"gif"`).
    pub fn active_export_extension(&self) -> String {
        if let Some(plan) = &self.cached_plan {
            return plan
                .container
                .trim()
                .trim_start_matches('.')
                .to_ascii_lowercase();
        }
        if self.export_requested_mode == RequestedExportMode::Gif {
            return "gif".to_string();
        }
        self.snapshot
            .path
            .as_deref()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_else(|| "mp4".to_string())
    }

    /// Silently force `export_output_path` to carry the active container extension whenever
    /// it is missing (e.g. `b` -> `b.mp4`) or mismatched (e.g. `b.mov` -> `b.mp4`).
    pub fn enforce_export_output_extension(&mut self) {
        if self.export_output_path.as_os_str().is_empty() {
            return;
        }
        let ext = self.active_export_extension();
        self.export_output_path = enforce_extension_for_container(&self.export_output_path, &ext);
    }

    pub fn refresh_default_output_path(&mut self) {
        if self.export_path_custom && !self.export_output_path.as_os_str().is_empty() {
            self.enforce_export_output_extension();
            return;
        }
        if let Some(src) = &self.snapshot.path {
            let ext = self.active_export_extension();
            self.export_output_path = default_clip_output_path(src, &ext);
        }
    }

    /// Opens the native Save File dialog on a background thread so browsing folders (e.g. Downloads)
    /// never blocks or deadlocks the winit/OpenGL event loop!
    pub fn pick_export_output_path(&mut self) {
        if self.dialog_open {
            return;
        }
        self.dialog_open = true;
        self.enforce_export_output_extension();
        let ext = self.active_export_extension();
        let filter_label = format!("{} File", ext.to_uppercase());
        let parent = self
            .export_output_path
            .parent()
            .or_else(|| self.snapshot.path.as_deref().and_then(Path::parent))
            .map(ffmpeg_worker::clean_display_path)
            .unwrap_or_else(|| PathBuf::from("."));
        let file_name = self
            .export_output_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("clip.{ext}"));
        let tx = self.bg_tx.clone();
        let wake = self.wakeup.clone();
        std::thread::spawn(move || {
            let chosen = rfd::FileDialog::new()
                .add_filter(&filter_label, &[ext.as_str()])
                .set_directory(&parent)
                .set_file_name(&file_name)
                .save_file();
            let _ = tx.send(BgMessage::ExportPathPicked(chosen));
            wake();
        });
    }

    pub fn export_cancelling(&self) -> bool {
        self.queue.active.is_some() && self.export_cancel.load(Ordering::Acquire)
    }

    pub fn cancel_export(&mut self) {
        self.export_cancel.store(true, Ordering::Release);
    }

    pub fn build_trim_selection(&self) -> Option<TrimSelection> {
        self.selection_for(self.marks())
    }

    fn selection_for(&self, (start, end): (usize, usize)) -> Option<TrimSelection> {
        let path = self.snapshot.path.clone()?;
        let index = self.current_index.as_ref()?;
        if index.is_empty() {
            return None;
        }
        let in_i = start.min(index.len() - 1);
        let out_i = end.clamp(in_i, index.len() - 1);
        let in_ts = index.timestamp(in_i)?;
        let out_ts = index.timestamp(out_i)?;
        let out_excl = index.exclusive_end(out_i)?;
        let fp = self.current_fingerprint.unwrap_or(FileFingerprint {
            size: 0,
            modified_unix_secs: 0,
        });
        Some(TrimSelection {
            source_path: path,
            fingerprint: fp,
            in_frame: FrameRef {
                index: in_i,
                ts: in_ts,
            },
            out_frame: FrameRef {
                index: out_i,
                ts: out_ts,
            },
            out_exclusive: out_excl,
        })
    }

    fn current_export_options(&self) -> ExportOptions {
        ExportOptions {
            requested_mode: self.export_requested_mode,
            gif: self.export_gif.clone(),
            output_path: self.export_output_path.clone(),
            edit_list: self.settings.edit_list_cuts,
            hardware_decode: self.settings.hardware_decode,
        }
    }

    pub fn recompute_export_plan(&mut self) {
        self.commit_marks();
        let wants_card = match self.export_requested_mode {
            RequestedExportMode::Native => !self.settings.quality_first_encoding,
            RequestedExportMode::Custom(s) => s.fast,
            RequestedExportMode::Gif => false,
        };
        if self.trim_mode && wants_card {
            self.ensure_encoders();
        }
        if self.dragging_trim_handle && !self.save_sheet_open {
            self.cached_plan = None;
            self.stop_preparing();
            return;
        }
        let picked = self.export_selections();
        let Some(index) = self.current_index.as_ref() else {
            self.cached_plan = None;
            self.stop_preparing();
            return;
        };
        let opts = self.current_export_options();
        self.cached_plan = (!picked.is_empty()).then(|| {
            ffmpeg_worker::plan_export_spans(
                &picked,
                index,
                self.current_probe.as_ref(),
                &opts,
                &self.capabilities,
                &self.encoders,
                self.export_hw_encoders(opts.requested_mode),
                false,
            )
        });
        self.plan_preparing(picked, opts);
    }

    fn ensure_valid_trim_bounds(&mut self) {
        if let Some(idx) = &self.current_index
            && !idx.is_empty()
            && (!self.trim_bounds_set
                || self.trim_out_idx >= idx.len()
                || self.trim_in_idx > self.trim_out_idx)
        {
            self.reset_trim_bounds();
        }
    }

    pub fn poll(&mut self) {
        // The pointer of a drag rests: show its exact frame, unless that is on its way.
        if let Some(at) = self.scrub_refine_at
            && Instant::now() >= at
            && (!self.catches_pointer() || at.elapsed() > Duration::from_millis(500))
        {
            self.scrub_refine_at = None;
            let target = self.scrub_preview_secs;
            if !self.player_will_show(target) {
                self.seek_exact(target);
            }
        }

        // Immediately flush any coalesced scrub seek as soon as previous frame finished decoding
        if (self.scrubbing_seek || self.dragging_trim_handle || self.seek_display_lock.is_some())
            && let Some(b) = &self.backend
        {
            b.flush_pending_seek();
        }

        let mut eos = false;
        let mut backend_err = None;
        if let Some(rx) = &self.backend_event_rx {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    PlaybackEvent::EndOfStream => eos = true,
                    PlaybackEvent::Error(msg) => backend_err = Some(msg),
                    _ => {}
                }
            }
        }
        if let Some(msg) = backend_err {
            self.show_toast(format!("PLAYBACK ERROR: {msg}"), true, None);
        }
        // One frame-index lookup per poll, only in trim mode and only when the position moved.
        if self.trim_mode
            && let Some(b) = &self.backend
            && let Some(idx) = &self.current_index
        {
            let pos = b.position_secs_fast();
            if pos.to_bits() != self.last_indexed_pos_bits {
                self.last_indexed_pos_bits = pos.to_bits();
                if self.stepped_to().is_none()
                    && !self.dragging()
                    && let Some(f) = frame_at(idx, pos, self.playback_origin_us)
                {
                    self.current_frame_idx = f;
                }
            }
        }

        if let Some(b) = &self.backend {
            // ZERO-ALLOCATION hot path: only clone PlaybackSnapshot when metadata/state actually changed!
            let ver = b.snapshot_version();
            if ver != self.last_snapshot_version {
                self.last_snapshot_version = ver;
                self.snapshot = b.snapshot();
                if self.snapshot.path.is_none()
                    && let Some((path, title)) = &self.rename_hold
                {
                    self.snapshot.path = Some(path.clone());
                    self.snapshot.title = title.clone();
                }
                self.title_upper = self.snapshot.title.to_uppercase();
            } else {
                self.snapshot.position_secs = b.position_secs_fast();
            }

            let dims = (self.snapshot.video_width, self.snapshot.video_height);
            if !self.loading_from_landing
                && !self.switching_video
                && dims.0 > 0
                && dims.1 > 0
                && dims != self.last_fitted_dims
            {
                self.last_fitted_dims = dims;
                self.pending_aspect_fit = Some(dims);
            }
        }

        // Release playhead display lock once mpv finishes seeking and catches up (or safety timeout).
        // Evaluated AFTER reading the latest backend position so a stale pre-seek timestamp
        // cannot unlock the playhead for a split second.
        if let Some((target, since)) = self.seek_display_lock {
            let elapsed = since.elapsed();
            let mpv_seeking = self.backend.as_ref().is_some_and(|b| b.is_seek_in_flight())
                || self.snapshot.state == PlaybackState::Seeking
                || self.scrub_refine_at.is_some();
            let dist = (self.snapshot.position_secs - target).abs();
            let caught_up = !mpv_seeking
                && elapsed >= Duration::from_millis(35)
                && (dist < 0.08 || (elapsed >= Duration::from_millis(250) && dist < 0.35));
            let timeout = if mpv_seeking {
                Duration::from_millis(750)
            } else {
                Duration::from_millis(450)
            };
            if caught_up || elapsed >= timeout {
                self.seek_display_lock = None;
            }
        }

        self.poll_stills();

        if self.is_audio_only() {
            // Audio has no frame bounds or aspect ratio, even after switching from video.
            self.trim_mode = false;
            self.trim_time_edits = [None, None];
            if self.last_fitted_dims != (0, 0) {
                self.last_fitted_dims = (0, 0);
                self.pending_aspect_fit = None;
                self.aspect_lock_changed = true;
            }
        }

        self.player_tick();
        if self.trim_mode {
            self.ensure_waveform();
        } else {
            self.previews.stop_wave();
        }
        // Enforce Trim-bounded playback preview: stop cleanly at OUT when playing inside Trim mode!
        if self.trim_mode
            && self.snapshot.state == PlaybackState::Playing
            && !self.scrubbing_seek
            && !self.dragging_trim_handle
            && self.seek_display_lock.is_none()
            && let kept = self.kept_secs()
            && let Some(&(_, end)) = kept.last()
        {
            // What plays is what exports: skip removed footage, stop after the last kept part.
            let now = self.snapshot.position_secs;
            match kept.iter().find(|(_, out_s)| now < *out_s) {
                None => {
                    self.send_cmd(PlaybackCommand::Pause);
                    self.seek_to(end, SeekMode::Accurate);
                }
                Some(&(in_s, _)) if now < in_s - 0.08 => self.seek_to(in_s, SeekMode::Accurate),
                Some(_) => {}
            }
        }

        // Safety fallback for audio-only files, errors, or slow loads while waiting on landing menu
        if self.loading_from_landing {
            if matches!(self.snapshot.state, PlaybackState::Failed(_)) {
                self.loading_from_landing = false;
                self.direct_launch_loading = false;
                self.loading_path = None;
                self.loading_started_at = None;
                self.snapshot.path = None;
            } else if let Some(started) = self.loading_started_at {
                let elapsed = started.elapsed();
                let audio_only_ready = matches!(
                    self.snapshot.state,
                    PlaybackState::Playing | PlaybackState::ReadyPaused
                ) && self.snapshot.video_width == 0
                    && elapsed >= Duration::from_millis(280);
                if audio_only_ready || elapsed >= Duration::from_millis(2500) {
                    self.loading_from_landing = false;
                    self.direct_launch_loading = false;
                    self.loading_path = None;
                    self.loading_started_at = None;
                    let dims = (self.snapshot.video_width, self.snapshot.video_height);
                    if dims.0 > 0 && dims.1 > 0 {
                        self.last_fitted_dims = dims;
                        self.pending_aspect_fit = Some(dims);
                    }
                    self.poke_hud();
                }
            }
        }

        // Safety fallback for video-to-video switch (audio-only files or failed loads)
        if self.switching_video {
            let timed_out = self
                .switch_started_at
                .is_some_and(|s| s.elapsed() >= Duration::from_millis(1200));
            let audio_ready = self.snapshot.path.as_ref() == self.switch_target_path.as_ref()
                && matches!(
                    self.snapshot.state,
                    PlaybackState::Playing | PlaybackState::ReadyPaused
                )
                && self.snapshot.video_width == 0
                && self
                    .switch_started_at
                    .is_some_and(|s| s.elapsed() >= Duration::from_millis(220));
            if matches!(self.snapshot.state, PlaybackState::Failed(_)) || audio_ready || timed_out {
                self.switching_video = false;
                self.switch_target_path = None;
                self.switch_started_at = None;
                let dims = (self.snapshot.video_width, self.snapshot.video_height);
                if dims.0 > 0 && dims.1 > 0 {
                    self.last_fitted_dims = dims;
                    self.pending_aspect_fit = Some(dims);
                }
            }
        }

        if eos
            && self.settings.auto_advance_folder
            && !self.trim_mode
            && self.player.repeat[1].is_none()
        {
            self.navigate_next();
        }

        let removed = self.folder.poll_events();
        // On the main menu (e.g. after deleting the last file) there's nothing to replace.
        if removed && (self.snapshot.path.is_some() || self.loading_from_landing) {
            self.show_toast("CURRENT FILE WAS REMOVED FROM FOLDER".into(), false, None);
            // With nothing else in the folder, "current" is still the missing file.
            if self.folder.current_index().is_some()
                && let Some(nearest) = self.folder.current().cloned()
            {
                self.open_single_file(nearest, true, false);
            }
        }
        self.sync_folder_cache();

        while let Ok(msg) = self.bg_rx.try_recv() {
            match msg {
                BgMessage::HwEncodersReady(encs) => {
                    self.probing_encoders = false;
                    self.available_hw_encoders = encs.clone();
                    self.persist.save_encoders(encs.clone());
                    self.recompute_export_plan();
                }
                BgMessage::DeleteDone { path, result } => {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_uppercase())
                        .unwrap_or_default();
                    match result {
                        Ok(()) => {
                            self.recent_files.retain(|r| r.path != path);
                            self.folder.forget(&path);
                            self.sync_folder_cache();
                            self.show_toast(format!("MOVED TO {TRASH_NAME}  {name}"), false, None);
                        }
                        Err(e) => {
                            tracing::warn!("delete of {} failed: {e}", path.display());
                            self.show_toast(format!("COULDN'T DELETE {name}"), true, None);
                        }
                    }
                }
                BgMessage::UpdateChecked(result) => {
                    use crate::updater::UpdateStatus;
                    self.update_ui = match result {
                        Ok(UpdateStatus::Available { version, url }) => {
                            UpdateUi::Available { version, url }
                        }
                        Ok(UpdateStatus::UpToDate) => UpdateUi::UpToDate,
                        Ok(UpdateStatus::NoReleases) => UpdateUi::NoReleases,
                        Err(e) => {
                            tracing::warn!("update check failed: {e}");
                            UpdateUi::Failed
                        }
                    };
                }
                BgMessage::FfmpegVersion(version) => self.player.ffmpeg_version = Some(version),
                BgMessage::ProbeReady {
                    path,
                    fingerprint,
                    probe,
                } => {
                    if self.matches_index_job(&path, fingerprint) {
                        self.playback_origin_us = probe.start_time_us.unwrap_or(0);
                        self.current_probe = Some(*probe);
                    }
                }
                BgMessage::IndexReady {
                    path,
                    fingerprint,
                    index,
                    error,
                } => {
                    if self.matches_index_job(&path, fingerprint) {
                        self.indexing_in_progress = false;
                        if let Some(idx) = index {
                            self.current_index = Some(Arc::new(idx));
                            if !self.trim_bounds_set {
                                self.reset_trim_bounds();
                            } else {
                                self.ensure_valid_trim_bounds();
                            }
                            if std::mem::take(&mut self.open_after_index) && self.trim_mode {
                                self.open_save_sheet();
                            } else {
                                self.recompute_export_plan();
                            }
                        } else if let Some(err) = error {
                            self.open_after_index = false;
                            self.cuts.error = Some(format!("Frame index failed. {err}"));
                            tracing::warn!("Frame indexing failed: {err}");
                        }
                    }
                }
                BgMessage::ExportDone(res) => self.finish_job(res),
                BgMessage::Preview(result) => self.receive_preview(result),
                BgMessage::FolderPicked(folder) => {
                    self.dialog_open = false;
                    if let Some(dir) = folder {
                        self.quick_draft.folder = dir;
                        self.quick_draft.beside_source = false;
                    }
                }
                BgMessage::OpenFilesPicked(files) => {
                    self.dialog_open = false;
                    if let Some(paths) = files {
                        self.open_paths(paths);
                    }
                }
                BgMessage::SubtitlePicked(file) => {
                    self.dialog_open = false;
                    if let Some(f) = file
                        && let Some(b) = &self.backend
                    {
                        let _ = b.send(PlaybackCommand::AddExternalSubtitle(f));
                    }
                }
                BgMessage::RenameRetried {
                    old_path,
                    new_path,
                    new_filename,
                    saved_pos,
                    was_paused,
                    first_err,
                    result,
                } => {
                    self.rename_hold = None;
                    // The user may have opened another file meanwhile; then only the name
                    // bookkeeping matters, not reopening.
                    let still_current = self.snapshot.path.as_ref() == Some(&old_path)
                        || self.snapshot.path.is_none();
                    let reopen = |path: PathBuf, b: &Arc<MpvBackend>| {
                        let _ = b.send(PlaybackCommand::Open {
                            path,
                            start_paused: was_paused,
                            start_secs: Some(saved_pos),
                        });
                    };
                    match result {
                        Ok(()) => {
                            if still_current && let Some(b) = &self.backend {
                                reopen(new_path.clone(), b);
                            }
                            if still_current {
                                self.finish_rename(new_path, new_filename, true);
                            }
                        }
                        Err(clash) => {
                            if still_current && let Some(b) = &self.backend {
                                reopen(old_path, b);
                            }
                            if clash {
                                self.show_toast(
                                    format!("FILE ALREADY EXISTS: {}", new_filename.to_uppercase()),
                                    true,
                                    None,
                                );
                            } else {
                                self.show_toast(format!("RENAME FAILED: {first_err}"), true, None);
                            }
                        }
                    }
                }
                BgMessage::ExportPathPicked(chosen) => {
                    self.dialog_open = false;
                    if let Some(p) = chosen {
                        self.sheet_error = None;
                        self.export_path_custom = true;
                        let ext = self.active_export_extension();
                        self.export_output_path = enforce_extension_for_container(&p, &ext);
                    }
                }
            }
        }

        self.prepare_previews();
        self.prepare_parts();
        if let Some(rx) = &self.export_progress_rx {
            let mut latest = None;
            while let Ok(p) = rx.try_recv() {
                latest = Some(p);
            }
            if let Some(p) = latest {
                self.export_progress = Some(p);
            }
        }

        if self.snapshot.state == PlaybackState::Playing
            && self.last_position_save.elapsed() >= Duration::from_secs(5)
        {
            self.last_position_save = Instant::now();
            self.save_current_position();
        }

        if let Some(t) = &self.toast
            && t.created_at.elapsed() >= t.ttl()
        {
            self.toast = None;
        }
    }

    /// Snappy smoothstep-eased transitions (130 ms in, 160 ms out — silky deceleration, zero sluggish tail!).
    pub fn update_fades(
        &mut self,
        dt_secs: f32,
        pointer_over_controls: bool,
        pointer_in_left_edge: bool,
        pointer_in_right_edge: bool,
    ) {
        let prev_fades = (
            [
                self.hud_alpha,
                self.left_arrow_alpha,
                self.right_arrow_alpha,
                self.popover_alpha,
                self.settings_alpha,
                self.settings_tab_alpha,
                self.drag_hover_alpha,
                self.delete_confirm_alpha,
                self.sheet_alpha,
                self.export_tab_alpha,
                self.trim_anim,
                self.title_edit_alpha,
                self.load_fade_alpha,
                self.pip_alpha,
                self.folder_sort_fade_t,
            ],
            self.rendered_popover,
            self.folder_sort_fading_out,
        );
        // With the cursor outside the window the HUD hides, paused or not, unless something in
        // it is in use (an open menu, the title editor, the export sheet, a drag).
        let in_use_outside = self.snapshot.path.is_none()
            || self.trim_time_edits.iter().any(Option::is_some)
            || self.editing_title
            || self.delete_confirm_open
            || self.save_sheet_open
            || self.settings_open
            || self.active_popover != ActivePopover::None
            || self.export_running
            || self.scrubbing_seek
            || self.dragging_trim_handle;
        let by_area = self.settings.preferences.bar_area && !self.player.compact;
        let keep_hud_visible = if (self.ui_manually_hidden
            && !self.save_sheet_open
            && !self.settings_open
            && !self.export_running)
            || (self.pointer_outside && !in_use_outside && !self.is_audio_only())
        {
            false
        } else {
            self.snapshot.path.is_none()
                || (self.snapshot.state != PlaybackState::Playing && !by_area)
                || self.is_audio_only()
                || (self.trim_mode && !by_area)
                || self.trim_time_edits.iter().any(Option::is_some)
                || self.editing_title
                || self.delete_confirm_open
                || self.save_sheet_open
                || self.settings_open
                || self.active_popover != ActivePopover::None
                || self.export_running
                || self.scrubbing_seek
                || self.dragging_trim_handle
                || pointer_over_controls
                || self.last_pointer_activity.elapsed() < HUD_HOLD
        };

        fade(
            &mut self.hud_t,
            &mut self.hud_alpha,
            keep_hud_visible,
            dt_secs,
            (0.125, 0.155),
        );

        let intro_reveal = Instant::now() < self.arrow_reveal_until && !self.ui_manually_hidden;
        let arrows = self.snapshot.path.is_some()
            && !self.save_sheet_open
            && !self.settings_open
            && !self.player.compact
            && self.active_popover != ActivePopover::Info;
        fade(
            &mut self.left_arrow_t,
            &mut self.left_arrow_alpha,
            arrows && self.prev_tooltip_upper.is_some() && (intro_reveal || pointer_in_left_edge),
            dt_secs,
            (0.125, 0.155),
        );
        fade(
            &mut self.right_arrow_t,
            &mut self.right_arrow_alpha,
            arrows && self.next_tooltip_upper.is_some() && (intro_reveal || pointer_in_right_edge),
            dt_secs,
            (0.125, 0.155),
        );

        // Popover 125 ms open / 95 ms close, also when one replaces another.
        // Anchor rect / context pos stays frozen on `rendered_*` while exiting so closing never jumps!
        let pop_entering = self.active_popover != ActivePopover::None
            && (self.rendered_popover == ActivePopover::None
                || self.rendered_popover == self.active_popover);
        if pop_entering {
            if self.rendered_popover != self.active_popover {
                self.rendered_popover = self.active_popover;
                self.player.rendered_trigger_rect = self.player.trigger_rect;
                self.player.rendered_context_pos = self.player.context_pos;
            }
            fade(
                &mut self.popover_t,
                &mut self.popover_alpha,
                true,
                dt_secs,
                (0.125, 0.095),
            );
        } else {
            fade(
                &mut self.popover_t,
                &mut self.popover_alpha,
                false,
                dt_secs,
                (0.125, 0.095),
            );
            if self.popover_t <= 0.001 {
                self.popover_t = 0.0;
                self.rendered_popover = self.active_popover;
                if self.active_popover == ActivePopover::None {
                    self.player.rendered_trigger_rect = None;
                    self.player.rendered_context_pos = None;
                    self.player.trigger_rect = None;
                    self.player.context_pos = None;
                } else {
                    self.player.rendered_trigger_rect = self.player.trigger_rect;
                    self.player.rendered_context_pos = self.player.context_pos;
                }
                self.popover_alpha = 0.0;
            }
        }

        // Settings modal 145 ms open / 105 ms close + 135 ms category content fade
        fade(
            &mut self.settings_t,
            &mut self.settings_alpha,
            self.settings_open,
            dt_secs,
            (0.145, 0.105),
        );
        self.settings_tab_t = move_linear(self.settings_tab_t, 1.0, dt_secs / 0.135);
        self.settings_tab_alpha = ease_out_cubic(self.settings_tab_t);

        // Drag-and-drop hover veil 110 ms in / 95 ms out
        if self.drag_hover_kind.is_some() {
            self.rendered_drag_hover = self.drag_hover_kind;
        }
        fade(
            &mut self.drag_hover_t,
            &mut self.drag_hover_alpha,
            self.drag_hover_kind.is_some(),
            dt_secs,
            (0.11, 0.095),
        );
        if self.drag_hover_t <= 0.001 && self.drag_hover_kind.is_none() {
            self.rendered_drag_hover = None;
        }

        // Delete confirmation: 125 ms in / 90 ms out; any menu, modal, or title edit replaces it.
        if self.active_popover != ActivePopover::None
            || self.editing_title
            || self.save_sheet_open
            || self.settings_open
        {
            self.delete_confirm_open = false;
        }
        fade(
            &mut self.delete_confirm_t,
            &mut self.delete_confirm_alpha,
            self.delete_confirm_open,
            dt_secs,
            (0.125, 0.09),
        );

        // Export sheet 145 ms open / 105 ms close
        fade(
            &mut self.sheet_t,
            &mut self.sheet_alpha,
            self.save_sheet_open,
            dt_secs,
            (0.145, 0.105),
        );

        // Export mode tab switch (NATIVE | CUSTOM | GIF) 105 ms ease-out settle
        if std::mem::discriminant(&self.export_requested_mode)
            != std::mem::discriminant(&self.last_export_mode)
        {
            self.last_export_mode = self.export_requested_mode;
            self.export_tab_t = 0.0;
        }
        self.export_tab_t = move_linear(self.export_tab_t, 1.0, dt_secs / 0.105);
        self.export_tab_alpha = ease_out_cubic(self.export_tab_t);

        // Playback <-> Trim timeline smooth 175 ms ease-in-out morph
        let trim_target = if self.trim_mode { 1.0 } else { 0.0 };
        self.trim_t = move_linear(self.trim_t, trim_target, dt_secs / 0.175);
        self.trim_anim = ease_in_out_cubic(self.trim_t);

        // Inline title editor 135 ms ease-out open/close
        fade(
            &mut self.title_edit_t,
            &mut self.title_edit_alpha,
            self.editing_title,
            dt_secs,
            (0.135, 0.135),
        );

        // Clean simple fade-in from #121316 after video aspect fit settles (ZERO vertical jump!)
        if self.switching_video
            && self
                .switch_started_at
                .is_some_and(|at| at.elapsed() >= SWITCH_PATIENCE)
        {
            // Ultra-snappy 45 ms dip while mpv decodes the new video in parallel
            self.load_fade_t = move_linear(self.load_fade_t, 1.0, dt_secs / 0.045);
        } else {
            if let Some(until) = self.load_fade_hold_until
                && Instant::now() >= until
            {
                self.load_fade_hold_until = None;
            }
            if self.load_fade_hold_until.is_none() && self.load_fade_t > 0.0 {
                self.load_fade_t = move_linear(self.load_fade_t, 0.0, dt_secs / 0.105);
            }
        }
        self.load_fade_alpha = ease_out_quad(self.load_fade_t);

        // Picture-in-Picture HUD crossfade (160 ms enter / 130 ms exit)
        fade(
            &mut self.pip_t,
            &mut self.pip_alpha,
            self.player.compact,
            dt_secs,
            (0.16, 0.13),
        );

        // Folder playlist sort fade-out -> swap -> fade-in (80 ms out / 105 ms in).
        // "SORTING…" only appears if the fade-out fully finishes while sorting is still active.
        if self.folder_sort_fading_out {
            self.folder_sort_fade_t = move_linear(self.folder_sort_fade_t, 0.0, dt_secs / 0.08);
            if self.folder_sort_fade_t <= 0.001 {
                self.folder_sort_fade_t = 0.0;
                if !self.folder.sorting {
                    self.folder_sort_fading_out = false;
                    self.player.folder_sort_snapshot.clear();
                    self.folder_sort_reset_scroll = true;
                }
            }
        } else if !self.folder.sorting && self.folder_sort_fade_t < 1.0 {
            self.folder_sort_fade_t = move_linear(self.folder_sort_fade_t, 1.0, dt_secs / 0.105);
        }

        let next_fades = (
            [
                self.hud_alpha,
                self.left_arrow_alpha,
                self.right_arrow_alpha,
                self.popover_alpha,
                self.settings_alpha,
                self.settings_tab_alpha,
                self.drag_hover_alpha,
                self.delete_confirm_alpha,
                self.sheet_alpha,
                self.export_tab_alpha,
                self.trim_anim,
                self.title_edit_alpha,
                self.load_fade_alpha,
                self.pip_alpha,
                self.folder_sort_fade_t,
            ],
            self.rendered_popover,
            self.folder_sort_fading_out,
        );
        self.fade_redraw_pending = next_fades != prev_fades;
    }

    /// Tells the winit event loop the minimum cadence required — eliminating idle & hidden-HUD CPU/GPU waste!
    pub fn repaint_hint(&self) -> RepaintHint {
        let animating = self.fade_redraw_pending
            || (self.active_popover != self.rendered_popover
                || (self.active_popover != ActivePopover::None && self.popover_t < 1.0))
            || (self.hud_t > 0.0 && self.hud_t < 1.0)
            || (self.left_arrow_t > 0.0 && self.left_arrow_t < 1.0)
            || (self.right_arrow_t > 0.0 && self.right_arrow_t < 1.0)
            || (self.popover_t > 0.0 && self.popover_t < 1.0)
            || (self.settings_open && self.settings_t < 1.0)
            || (!self.settings_open && self.settings_t > 0.0)
            || (self.settings_tab_t < 1.0)
            || (self.drag_hover_kind.is_some() && self.drag_hover_t < 1.0)
            || (self.drag_hover_kind.is_none() && self.drag_hover_t > 0.0)
            || (self.delete_confirm_open && self.delete_confirm_t < 1.0)
            || (!self.delete_confirm_open && self.delete_confirm_t > 0.0)
            || (self.save_sheet_open && self.sheet_t < 1.0)
            || (!self.save_sheet_open && self.sheet_t > 0.0)
            || (self.export_tab_t < 1.0)
            || (self.trim_mode && self.trim_t < 1.0)
            || (!self.trim_mode && self.trim_t > 0.0)
            || (self.editing_title && self.title_edit_t < 1.0)
            || (!self.editing_title && self.title_edit_t > 0.0)
            || (self.player.compact && self.pip_t < 1.0)
            || (!self.player.compact && self.pip_t > 0.0)
            || (self.folder_sort_fading_out && self.folder_sort_fade_t > 0.0)
            || (!self.folder_sort_fading_out
                && !self.folder.sorting
                && self.folder_sort_fade_t < 1.0)
            || self.load_fade_hold_until.is_some()
            || self.load_fade_t > 0.0
            || self.fs_veil_alpha > 0.001
            || self.loading_from_landing
            || self.switching_video
            || self.scrubbing_seek
            || self.dragging_trim_handle
            || self.scrub_refine_at.is_some()
            || self.seek_display_lock.is_some()
            || self.stills_moving();

        if animating {
            return RepaintHint::HighRefresh;
        }

        if let Some(t) = &self.toast {
            let ttl_ms = t.ttl().as_millis() as u64;
            let elapsed_ms = t.created_at.elapsed().as_millis() as u64;
            if elapsed_ms < 140 || elapsed_ms + 220 >= ttl_ms {
                return RepaintHint::HighRefresh;
            }
        }

        if self.queue.active.is_some() && (self.hud_alpha > 0. || self.save_sheet_open) {
            return RepaintHint::Timed(Duration::from_millis(80));
        }

        if let Some(start) = self.player.held_since
            && self.player.held_rate.is_none()
            && self.snapshot.state == PlaybackState::Playing
            && start.elapsed() < Duration::from_millis(300)
        {
            return RepaintHint::Timed(Duration::from_millis(300).saturating_sub(start.elapsed()));
        }
        if self.snapshot.state == PlaybackState::Playing {
            if self.trim_mode {
                // Tight 16ms polling while previewing a trim so playback stops dead-on at OUT!
                return RepaintHint::Timed(Duration::from_millis(16));
            }
            // With video, every new frame already redraws (`UserEvent::MpvFrameReady`), so the
            // timer is only a fallback. Audio-only files need it for the clock and HUD timeout.
            return RepaintHint::Timed(Duration::from_millis(if self.snapshot.video_width > 0 {
                1000
            } else {
                250
            }));
        }

        // Check nearest pending one-shot timer (arrow intro hide, toast expiration)
        let now = Instant::now();
        let mut soonest = self
            .player
            .sleep
            .map(|at| at.saturating_duration_since(now));
        if self.arrow_reveal_until > now && !self.ui_manually_hidden {
            let d = self.arrow_reveal_until.saturating_duration_since(now);
            soonest = Some(soonest.map_or(d, |s| s.min(d)));
        }
        let due = [
            self.preparing_due(),
            self.stills_due(),
            self.next_file_due(),
        ];
        for at in due.into_iter().flatten() {
            let d = at.saturating_duration_since(now);
            soonest = Some(soonest.map_or(d, |s| s.min(d)));
        }
        if let Some(t) = &self.toast {
            let rem = t.ttl().saturating_sub(t.created_at.elapsed());
            let wake_in = rem
                .saturating_sub(Duration::from_millis(210))
                .max(Duration::from_millis(16));
            soonest = Some(match soonest {
                Some(s) => s.min(wake_in),
                None => wake_in,
            });
        }
        // Paused controls shown only over the bar still have to leave, and so does a fullscreen
        // pointer.
        if self.settings.preferences.bar_area && (self.hud_alpha > 0. || self.is_fullscreen) {
            let since = self.last_pointer_activity.max(self.last_pointer_move);
            let left = HUD_HOLD.saturating_sub(since.elapsed());
            if !left.is_zero() {
                let d = left + Duration::from_millis(16);
                soonest = Some(soonest.map_or(d, |s| s.min(d)));
            }
        }
        // Keep the indexing indicator moving. Other workers wake the event loop on completion.
        if self.indexing_in_progress {
            let d = Duration::from_millis(250);
            soonest = Some(match soonest {
                Some(s) => s.min(d),
                None => d,
            });
        }

        match soonest {
            Some(d) => RepaintHint::Timed(d.max(Duration::from_millis(16))),
            None => RepaintHint::Idle,
        }
    }

    pub fn poke_hud(&mut self) {
        self.last_pointer_activity = Instant::now();
    }

    pub fn show_toast(&mut self, message: String, is_error: bool, reveal_path: Option<PathBuf>) {
        // One replacing another carries on at its opacity.
        let shown = self.toast.as_ref().map_or(0.0, ToastNotice::alpha);
        let now = Instant::now();
        let head_start = ToastNotice::FADE_IN.mul_f32(1.0 - (1.0 - shown).sqrt());
        self.toast = Some(ToastNotice {
            message,
            is_error,
            reveal_path,
            created_at: now.checked_sub(head_start).unwrap_or(now),
        });
    }

    /// Skip to the toast's fade-out.
    pub fn dismiss_toast(&mut self) {
        let Some(toast) = self.toast.as_mut().filter(|t| !t.closing()) else {
            return;
        };
        match Instant::now().checked_sub(toast.ttl() - ToastNotice::FADE_OUT) {
            Some(at) => toast.created_at = at,
            None => self.toast = None,
        }
    }

    /// File repeat resumes when A–B repeat or Trim ends.
    pub fn toggle_loop(&mut self) {
        self.settings.loop_video = !self.settings.loop_video;
        self.sync_repeat();
        self.save_settings();
    }

    /// Title bar delete button: ask first (the confirmation sits bottom-left, above the title).
    pub fn request_delete_current(&mut self) {
        if self.snapshot.path.is_none() || self.export_running {
            return;
        }
        self.active_popover = ActivePopover::None;
        self.cancel_title_edit();
        self.delete_confirm_open = true;
        self.poke_hud();
    }

    pub fn cancel_delete(&mut self) {
        self.delete_confirm_open = false;
    }

    /// Moves the current file to the Recycle Bin / Trash and moves on: to the next file in the
    /// folder (the previous one at the end), or to the main menu when it was the only one.
    /// The new file is opened first, which also makes mpv let go of the old one (Windows won't
    /// delete a file mpv has open); the trash call then retries briefly on a worker thread.
    pub fn confirm_delete_current(&mut self) {
        self.delete_confirm_open = false;
        let Some(path) = self.snapshot.path.clone() else {
            return;
        };
        if self.export_running {
            return;
        }
        match self.delete_followup() {
            Some(next) => self.open_single_file(next, true, true),
            None => self.return_to_main_menu(),
        }

        let tx = self.bg_tx.clone();
        let wake = self.wakeup.clone();
        std::thread::spawn(move || {
            let mut result = Err(String::new());
            // ~1.5 s: mpv closes the old file asynchronously after the switch.
            for attempt in 0..30 {
                if attempt > 0 {
                    std::thread::sleep(Duration::from_millis(50));
                }
                match trash::delete(&path) {
                    Ok(()) => {
                        result = Ok(());
                        break;
                    }
                    Err(e) => result = Err(e.to_string()),
                }
                if matches!(path.try_exists(), Ok(false)) {
                    result = Ok(());
                    break;
                }
            }
            let _ = tx.send(BgMessage::DeleteDone { path, result });
            wake();
        });
    }

    /// Where a delete moves on to: the next file in the folder, else the previous one, else
    /// `None` (the main menu).
    pub fn delete_followup(&self) -> Option<PathBuf> {
        let current = self.snapshot.path.as_ref()?;
        let wrap = self.settings.wrap_folder_navigation;
        self.folder
            .next(wrap)
            .or_else(|| self.folder.previous(wrap))
            .filter(|p| *p != current)
            .cloned()
    }

    /// Stop playback and show the main menu.
    fn return_to_main_menu(&mut self) {
        self.previews.reset();
        self.stop_preparing();
        self.index_cancel.store(true, Ordering::Relaxed);
        self.trim_mode = false;
        self.trim_time_edits = [None, None];
        self.save_sheet_open = false;
        self.settings_open = false;
        self.active_popover = ActivePopover::None;
        self.editing_title = false;
        self.delete_confirm_open = false;
        self.rename_hold = None;
        self.switching_video = false;
        self.switch_target_path = None;
        self.current_probe = None;
        self.current_index = None;
        self.indexing_in_progress = false;
        self.cached_plan = None;
        if let Some(b) = &self.backend {
            let _ = b.send(PlaybackCommand::Stop);
        }
        self.snapshot.path = None;
        self.snapshot.title.clear();
        self.title_upper.clear();
    }

    /// Manual "check for updates" (settings popover). The request runs on a background thread.
    pub fn check_for_updates(&mut self) {
        if self.update_ui == UpdateUi::Checking {
            return;
        }
        self.update_ui = UpdateUi::Checking;
        let tx = self.bg_tx.clone();
        let wake = self.wakeup.clone();
        std::thread::spawn(move || {
            let _ = tx.send(BgMessage::UpdateChecked(crate::updater::check()));
            wake();
        });
    }

    pub fn clear_recent_files(&mut self) {
        self.persist.clear_recent();
        self.recent_files.clear();
        self.player.clear_recents_done_at = Some(Instant::now());
    }

    pub fn save_settings(&mut self) {
        self.settings.volume = self.snapshot.volume;
        self.settings.muted = self.snapshot.muted;
        self.settings.hardware_decode = self.snapshot.hwdec_enabled;
        self.persist.save_settings(self.settings.clone());
    }

    /// Record `path` as opened: saved in the background, and moved to the front of the
    /// in-memory recent list right away.
    fn note_recent(&mut self, path: &Path) {
        if !self.settings.preferences.history {
            return;
        }
        self.persist.record_recent(path.to_path_buf());
        let canonical = std::fs::canonicalize(path)
            .map(|p| ffmpeg_worker::clean_display_path(&p))
            .unwrap_or_else(|_| path.to_path_buf());
        self.recent_files
            .retain(|r| r.path != canonical && r.path != path);
        let display_name = canonical
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let opened_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        self.recent_files.insert(
            0,
            RecentItem {
                path: canonical,
                display_name,
                opened_at,
            },
        );
        self.recent_files.truncate(10);
    }

    /// Whether a Fast Custom export has nothing to run on but the processor.
    pub fn fast_unavailable(&self) -> bool {
        !self.probing_encoders
            && ffmpeg_worker::fast_encoder(&self.encoders, &self.available_hw_encoders).is_none()
    }

    /// Probe once, off the UI thread. A fresh install that only plays media
    /// shouldn't have to start a sequence of unrelated test encodes.
    pub fn ensure_encoders(&mut self) {
        if !self.encoder_probe_needed {
            return;
        }
        let Some(ffmpeg) = self.tools.ffmpeg.clone() else {
            return;
        };
        self.encoder_probe_needed = false;
        self.probing_encoders = true;
        let tx = self.bg_tx.clone();
        let table = self.encoders.clone();
        let wake = self.wakeup.clone();
        std::thread::spawn(move || {
            let found = detect_hardware_encoders(&ffmpeg, &table);
            let _ = tx.send(BgMessage::HwEncodersReady(found));
            wake();
        });
    }

    /// Hardware encoders an export may use: none when the user chose quality first, unless its
    /// own Fast switch asks for them.
    fn export_hw_encoders(&self, mode: RequestedExportMode) -> &[String] {
        let fast = matches!(mode, RequestedExportMode::Custom(s) if s.fast);
        if self.settings.quality_first_encoding && !fast {
            &[]
        } else {
            &self.available_hw_encoders
        }
    }

    pub fn save_current_position(&self) {
        let Some(path) = &self.snapshot.path else {
            return;
        };
        let pos = if self.snapshot.duration_secs > 10.0
            && (self.snapshot.duration_secs - self.snapshot.position_secs) < 3.0
        {
            0.0
        } else {
            self.snapshot.position_secs
        };
        self.persist.save_position(
            path.clone(),
            SavedPlaybackPosition {
                position_secs: pos,
                audio_track: self
                    .snapshot
                    .tracks
                    .iter()
                    .find(|t| t.kind == TrackKind::Audio && t.selected)
                    .map(|t| t.id),
                subtitle_track: self
                    .snapshot
                    .tracks
                    .iter()
                    .find(|t| t.kind == TrackKind::Subtitle && t.selected)
                    .map(|t| t.id),
                rate: self.player.held_rate.unwrap_or(self.snapshot.rate),
            },
        );
    }

    pub fn save_current_state_before_switch(&mut self) {
        self.save_current_position();
        self.save_settings();
    }

    pub fn cycle_fit_mode(&mut self) -> &'static str {
        let (next, label) = match self.snapshot.fit_mode {
            VideoFitMode::Fit => (VideoFitMode::Fill, "FIT  FILL"),
            VideoFitMode::Fill => (VideoFitMode::Original, "FIT  1:1"),
            VideoFitMode::Original => (VideoFitMode::Fit, "FIT  WINDOW"),
        };
        self.send_cmd(PlaybackCommand::SetVideoFitMode(next));
        label
    }

    pub fn toggle_subtitles(&mut self) -> Option<bool> {
        let sub_tracks: Vec<_> = self
            .snapshot
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Subtitle)
            .collect();
        if sub_tracks.is_empty() {
            return None;
        }
        let any_selected = sub_tracks.iter().any(|t| t.selected);
        if any_selected {
            self.send_cmd(PlaybackCommand::SelectSubtitleTrack(None));
            Some(false)
        } else {
            let first = sub_tracks[0].id;
            self.send_cmd(PlaybackCommand::SelectSubtitleTrack(Some(first)));
            Some(true)
        }
    }
}

/// Playback position (seconds, as mpv reports it) of frame `i`.
pub fn pb_secs(idx: &FrameIndex, i: usize, origin_us: i64) -> Option<f64> {
    Some((idx.timestamp(i)?.to_micros() - origin_us) as f64 / 1_000_000.0)
}

/// Playback position of the exclusive end of frame `i`.
pub fn pb_end_secs(idx: &FrameIndex, i: usize, origin_us: i64) -> Option<f64> {
    Some((idx.exclusive_end(i)?.to_micros() - origin_us) as f64 / 1_000_000.0)
}

/// Playback micros of frame `i`, for display.
pub fn pb_micros(idx: &FrameIndex, i: usize, origin_us: i64) -> Option<i64> {
    Some(idx.timestamp(i)?.to_micros() - origin_us)
}

/// Accept seconds, M:SS or H:MM:SS, with optional millisecond precision.
fn parse_trim_millis(text: &str) -> Option<i64> {
    let number = |s: &str| {
        if s.bytes().all(|b| b.is_ascii_digit()) {
            s.parse::<i64>().ok()
        } else {
            None
        }
    };
    let (whole, ms) = match text.trim().split_once('.') {
        Some((whole, frac)) if (1..=3).contains(&frac.len()) => {
            (whole, number(frac)? * 10_i64.pow(3 - frac.len() as u32))
        }
        Some(_) => return None,
        None => (text.trim(), 0),
    };
    let mut parts = whole.split(':');
    let mut seconds = number(parts.next()?)?;
    for (i, part) in parts.enumerate() {
        let n = number(part)?;
        if i >= 2 || n >= 60 {
            return None;
        }
        seconds = seconds.checked_mul(60)?.checked_add(n)?;
    }
    seconds.checked_mul(1000)?.checked_add(ms)
}

fn trim_time_frame(
    idx: &FrameIndex,
    origin: i64,
    text: &str,
    is_out: bool,
    other: usize,
) -> Result<usize, &'static str> {
    let ms = parse_trim_millis(text).ok_or("Use seconds or HH:MM:SS.mmm")?;
    let outside = "Time is outside the video";
    let last = idx.len().checked_sub(1).ok_or(outside)?;
    let end = idx.exclusive_end(last).ok_or(outside)?.to_micros() - origin;
    let us = ms.checked_mul(1000).ok_or(outside)?;
    if us >= end {
        return Err(outside);
    }
    // Compare at display precision before snapping so crossed times cannot
    // silently collapse to a single frame. Equal endpoints keep one frame.
    let other_ms = (pb_micros(idx, other, origin).ok_or(outside)? + 500) / 1000;
    if (is_out && ms < other_ms) || (!is_out && ms > other_ms) {
        return Err("OUT cannot be earlier than IN");
    }
    let frame = idx
        .nearest_index_for_micros(us.checked_add(origin).ok_or(outside)?)
        .ok_or(outside)?;
    if (is_out && frame < other) || (!is_out && frame > other) {
        return Err("OUT cannot be earlier than IN");
    }
    Ok(frame)
}

/// Frame nearest to a playback position in seconds.
pub fn frame_at(idx: &FrameIndex, secs: f64, origin_us: i64) -> Option<usize> {
    idx.nearest_index_for_micros((secs * 1_000_000.0).round() as i64 + origin_us)
}

#[inline]
/// Fade `alpha` in on a cubic ease-out or out on a quadratic one, `secs` being (in, out).
/// The two curves disagree halfway, so a reversal picks up at the opacity already on screen.
fn fade(t: &mut f32, alpha: &mut f32, on: bool, dt: f32, secs: (f32, f32)) {
    let ease = if on { ease_out_cubic } else { ease_out_quad };
    if (ease(*t) - *alpha).abs() > 1e-3 {
        let left = 1.0 - alpha.clamp(0.0, 1.0);
        *t = 1.0 - if on { left.cbrt() } else { left.sqrt() };
    }
    *t = if on {
        move_linear(*t, 1.0, dt / secs.0)
    } else {
        move_linear(*t, 0.0, dt / secs.1)
    };
    *alpha = ease(*t);
}

fn move_linear(cur: f32, target: f32, max_delta: f32) -> f32 {
    if (target - cur).abs() <= max_delta {
        target
    } else if target > cur {
        cur + max_delta
    } else {
        cur - max_delta
    }
}

#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

#[inline]
pub fn ease_out_quad(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv
}

#[inline]
pub fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// Silently ensures `path` ends with `.expected_ext`:
/// - Missing extension (`b` -> `b.mp4`) or non-media dot (`clip v1.2` -> `clip v1.2.mp4`) appends `.expected_ext`.
/// - Mismatched media extension (`b.mov` when `mp4` is selected -> `b.mp4`) replaces it cleanly.
fn enforce_extension_for_container(path: &Path, expected_ext: &str) -> PathBuf {
    let clean = ffmpeg_worker::clean_display_path(path);
    let expected = expected_ext
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    if expected.is_empty() || clean.as_os_str().is_empty() {
        return clean;
    }

    const MEDIA_EXTS: &[&str] = &[
        "mp4", "m4v", "mov", "mkv", "webm", "gif", "ts", "m2ts", "avi", "flv", "wmv", "mpg",
        "mpeg", "ogv", "mp3", "m4a", "wav", "flac", "opus", "ogg", "aac",
    ];

    if let Some(cur) = clean.extension().and_then(|e| e.to_str()) {
        let lower = cur.to_ascii_lowercase();
        if lower == expected {
            return clean;
        }
        if MEDIA_EXTS.contains(&lower.as_str()) {
            return clean.with_extension(&expected);
        }
    }

    let mut os = clean.into_os_string();
    os.push(".");
    os.push(&expected);
    PathBuf::from(os)
}

#[cfg(test)]
mod playback_origin_tests {
    use super::*;
    use media_core::{FrameEntry, Rational};

    /// MPEG-TS clip: 30 fps, first frame at raw PTS 1.4667 s, container start 1.4433 s (audio
    /// starts first). mpv (`rebase-start-time`) shows time-pos 0 at the container start.
    fn ts_index() -> FrameIndex {
        let tb = Rational::new(1, 90_000).unwrap();
        let entries = (0..60)
            .map(|i| FrameEntry {
                pts: 132_000 + i * 3_000,
                duration: Some(3_000),
                keyframe: i % 30 == 0,
                size: 1000,
            })
            .collect();
        FrameIndex {
            time_base: tb,
            start_time: Some(132_000),
            entries,
            has_reordering: true,
            reliable: true,
            version: 2,
        }
    }

    const ORIGIN_US: i64 = 1_443_444;

    /// `vide clip.mp4` from a terminal still gets a folder to list and watch.
    #[test]
    fn relative_paths_open_with_their_folder() {
        let mut s = AppState::for_ui_test();
        s.open_paths(vec![PathBuf::from("no-such-clip.mp4")]);
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(s.folder.current(), Some(&cwd.join("no-such-clip.mp4")));
    }

    #[test]
    fn typed_trim_times_validate_before_snapping() {
        let idx = ts_index();
        let resolve = |text, out| trim_time_frame(&idx, ORIGIN_US, text, out, 30);
        assert_eq!(parse_trim_millis("1:02:03.4"), Some(3_723_400));
        assert_eq!(parse_trim_millis("2:03.04"), Some(123_040));
        for invalid in [
            "",
            "-1",
            "NaN",
            "1:60",
            "0:60:00",
            "0::2",
            "1.0001",
            "1.2.3",
            "9223372036854775807",
        ] {
            assert_eq!(parse_trim_millis(invalid), None);
        }
        assert_eq!(resolve("00:00:01.023", true), Ok(30));
        assert_eq!(resolve("1.023", false), Ok(30));
        assert_eq!(resolve("0.5", false), Ok(14));
        assert_eq!(resolve("2", true), Ok(59));
        assert!(resolve("1.022", true).is_err());
        assert!(resolve("1.024", false).is_err());
        assert!(resolve("2.024", true).is_err());
    }

    #[test]
    fn frame_times_are_relative_to_the_container_start() {
        let idx = ts_index();
        // Frame 0 is 23.2 ms after the container start, not 1.47 s in.
        let t0 = pb_secs(&idx, 0, ORIGIN_US).unwrap();
        assert!((t0 - 0.023_223).abs() < 1e-6, "{t0}");
        let t30 = pb_secs(&idx, 30, ORIGIN_US).unwrap();
        assert!((t30 - 1.023_223).abs() < 1e-6, "{t30}");
        assert_eq!(pb_micros(&idx, 30, ORIGIN_US), Some(1_023_223));
        let end = pb_end_secs(&idx, 59, ORIGIN_US).unwrap();
        assert!((end - 2.023_223).abs() < 1e-6, "{end}");
    }

    #[test]
    fn playback_position_maps_back_to_the_same_frame() {
        let idx = ts_index();
        for i in [0, 1, 29, 30, 59] {
            let secs = pb_secs(&idx, i, ORIGIN_US).unwrap();
            assert_eq!(frame_at(&idx, secs, ORIGIN_US), Some(i));
        }
        // Without the origin, an mpv position of 1.0233 s (frame 30) would resolve to frame 0.
        assert_eq!(frame_at(&idx, 1.023_223, 0), Some(0));
    }
}

#[cfg(test)]
mod first_picture_tests {
    use super::*;
    use media_core::TrackInfo;

    /// The player has just opened a file with these tracks, after another one.
    fn opened(tracks: &[TrackKind]) -> AppState {
        let mut s = AppState::for_ui_test();
        s.snapshot.path = Some("next.mp4".into());
        s.switching_video = true;
        s.switch_target_path = s.snapshot.path.clone();
        s.last_fitted_dims = (1280, 720);
        s.snapshot
            .tracks
            .extend(tracks.iter().map(|&kind| TrackInfo {
                ff_index: None,
                demux_id: None,
                external: false,
                id: 1,
                kind,
                title: None,
                lang: None,
                codec: None,
                selected: true,
                is_default: true,
                is_forced: false,
            }));
        s
    }

    #[test]
    fn a_picture_is_covered_only_if_something_jumps() {
        let video = |resized| {
            let mut s = opened(&[TrackKind::Audio, TrackKind::Video]);
            (s.snapshot.video_width, s.snapshot.video_height) = (1920, 1080);
            s.show_first_picture(|dims| {
                assert_eq!(dims, (1920, 1080));
                resized
            });
            assert!(!s.switching_video);
            assert_eq!(s.last_fitted_dims, (1920, 1080));
            s
        };
        assert_eq!(video(false).load_fade_alpha, 0.0);
        assert!(video(true).load_fade_alpha > 0.8);

        let from_menu = |launched| {
            let mut s = opened(&[TrackKind::Video]);
            (s.snapshot.video_width, s.snapshot.video_height) = (1920, 1080);
            s.switching_video = false;
            s.loading_from_landing = true;
            s.direct_launch_loading = launched;
            s.show_first_picture(|_| false);
            assert!(s.is_video_view_active());
            s.load_fade_alpha
        };
        assert_eq!(from_menu(false), 1.0);
        assert_eq!(from_menu(true), 0.0);
    }

    #[test]
    fn a_picture_waits_for_its_size_and_sound_for_nothing() {
        let mut s = opened(&[TrackKind::Audio, TrackKind::Video]);
        s.show_first_picture(|_| panic!("fitted to a picture of unknown size"));
        assert!(s.switching_video && !s.is_audio_only());

        let mut s = opened(&[TrackKind::Audio]);
        s.show_first_picture(|_| panic!("fitted to a sound file"));
        assert!(!s.switching_video && s.is_audio_only());
        assert_eq!(s.load_fade_alpha, 0.0);

        // Nothing is known about the file yet.
        let mut s = opened(&[]);
        s.show_first_picture(|_| panic!("fitted to nothing"));
        assert!(s.switching_video && !s.is_audio_only());
    }
}
