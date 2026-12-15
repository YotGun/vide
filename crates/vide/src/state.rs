use crossbeam_channel::{Receiver, Sender, bounded};
use ffmpeg_worker::{
    ExportProgress, ExportResult, ToolPaths, default_clip_output_path, detect_hardware_encoders,
    discover_tools, execute_export, plan_export,
};
use media_core::{
    CodecCapabilityTable, EncoderProfileTable, ExportOptions, ExportPlan, FileFingerprint,
    FrameIndex, FrameRef, GifSettings, MediaProbeInfo, PlaybackBackend, PlaybackCommand,
    PlaybackEvent, PlaybackSnapshot, PlaybackState, RequestedExportMode, SeekMode, StepDirection,
    TrimSelection, VideoFitMode,
};
use media_index::{build_frame_index, probe_media};
use media_library::{AppSettings, MediaLibrary, RecentItem, SavedPlaybackPosition};
use navigation::FolderContext;
use playback_mpv::MpvBackend;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivePopover {
    None,
    Tracks,
    Speed,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Playback,
    Interface,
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

#[derive(Debug, Clone)]
pub struct OsdFlash {
    pub text: String,
    pub created_at: Instant,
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
    IndexReady {
        path: PathBuf,
        fingerprint: FileFingerprint,
        probe: Option<Box<MediaProbeInfo>>,
        index: Option<FrameIndex>,
        error: Option<String>,
    },
    ExportDone(Result<ExportResult, String>),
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
    pub update_ui: UpdateUi,

    // Current file probe & frame index
    pub current_fingerprint: Option<FileFingerprint>,
    pub current_probe: Option<MediaProbeInfo>,
    pub current_index: Option<FrameIndex>,
    pub indexing_in_progress: bool,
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

    // Trim mode state (always resets from start to finish on new file or re-entering Trim)
    pub trim_mode: bool,
    pub trim_time_edits: [Option<String>; 2],
    pub trim_in_idx: usize,
    pub trim_out_idx: usize,
    /// False until the frame index has placed the handles. Drawing treats this as the whole clip.
    trim_bounds_set: bool,
    pub cached_plan: Option<ExportPlan>,
    plan_dirty_while_dragging: bool,
    last_plan_recompute: Instant,

    // Save sheet & 2-mode export job (Native / GIF)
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

    // Settings popover 2-tab switch (Playback / Interface)
    pub settings_tab: SettingsTab,
    settings_tab_t: f32,
    pub settings_tab_alpha: f32,
    last_settings_tab: SettingsTab,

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
    pub show_remaining_time: bool,
    pub active_popover: ActivePopover,
    pub is_fullscreen: bool,
    pub is_maximized: bool,
    pub toast: Option<ToastNotice>,
    pub osd_flash: Option<OsdFlash>,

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

        let settings = library
            .as_ref()
            .map(|l| l.load_settings())
            .unwrap_or_default();
        let recent_files = library
            .as_ref()
            .and_then(|l| l.recent_files(10).ok())
            .unwrap_or_default();
        let cached_hw = library.as_ref().and_then(|l| l.load_cached_encoders());

        let (backend, backend_error) = match &tools.libmpv {
            Some(path) => match MpvBackend::new(path) {
                Ok(b) => {
                    let wake = wakeup.clone();
                    b.set_event_wakeup(Box::new(move || wake()));
                    let _ = b.send(PlaybackCommand::SetVolume(settings.volume));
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

        let (bg_tx, bg_rx) = bounded(32);

        if cached_hw.is_none()
            && let Some(ffmpeg) = tools.ffmpeg.clone()
        {
            let tx = bg_tx.clone();
            let enc_table = encoders.clone();
            let wake = wakeup.clone();
            std::thread::spawn(move || {
                let found = detect_hardware_encoders(&ffmpeg, &enc_table);
                let _ = tx.send(BgMessage::HwEncodersReady(found));
                wake();
            });
        }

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
            available_hw_encoders: cached_hw.unwrap_or_default(),
            update_ui: UpdateUi::Idle,
            current_fingerprint: None,
            current_probe: None,
            current_index: None,
            indexing_in_progress: false,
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
            settings_tab: SettingsTab::Playback,
            settings_tab_t: 1.0,
            settings_tab_alpha: 1.0,
            last_settings_tab: SettingsTab::Playback,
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
            arrow_reveal_until: now,
            left_arrow_t: 0.0,
            right_arrow_t: 0.0,
            left_arrow_alpha: 0.0,
            right_arrow_alpha: 0.0,
            popover_t: 0.0,
            popover_alpha: 0.0,
            rendered_popover: ActivePopover::None,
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
            show_remaining_time: false,
            active_popover: ActivePopover::None,
            is_fullscreen: false,
            is_maximized: false,
            toast: None,
            osd_flash: None,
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

    pub fn open_single_file(&mut self, path: PathBuf, _via_arrow: bool, update_folder: bool) {
        let path = ffmpeg_worker::clean_display_path(&path);
        self.rename_hold = None;
        self.save_current_state_before_switch();

        if update_folder {
            self.folder.open_file(path.clone());
        }

        self.note_recent(&path);

        let from_landing = self.snapshot.path.is_none() || self.loading_from_landing;

        self.index_cancel.store(true, Ordering::Relaxed);
        self.current_probe = None;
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
            // fade cleanly into #121316 while mpv decodes the new file in parallel, then reveal!
            self.switching_video = true;
            self.switch_target_path = Some(path.clone());
            self.switch_started_at = Some(Instant::now());
            self.load_fade_hold_until = None;
        }
        self.arrow_reveal_until = Instant::now() + Duration::from_millis(2200);
        self.poke_hud();

        // Files start at 0 unless "Resume playback" is on. Positions are saved every 5 s and on
        // switch/quit either way; a file watched to its last 3 s is saved as 0.
        let resume_secs = if !self.settings.resume_playback {
            None
        } else {
            self.library
                .as_ref()
                .and_then(|l| l.load_position(&path).ok().flatten())
                .map(|p| p.position_secs)
                .filter(|s| s.is_finite() && *s > 1.0)
        };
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

    /// True once a file is loaded and ready to display (i.e. not waiting on the main menu for first frame).
    pub fn is_video_view_active(&self) -> bool {
        self.snapshot.path.is_some() && !self.loading_from_landing
    }

    pub fn is_audio_only(&self) -> bool {
        self.snapshot.path.is_some()
            && self.current_probe.as_ref().map_or_else(
                || self.snapshot.video_width == 0 && !self.snapshot.audio_codec.is_empty(),
                |probe| probe.video.is_none() && !probe.audio_streams.is_empty(),
            )
    }

    /// Called by `main.rs` once libmpv has rendered an actual video frame into `VideoFbo`.
    /// Fits the window cleanly behind a brief flat `#121316` canvas, then performs a clean simple fade!
    pub fn notify_video_frame_rendered(&mut self) {
        let dims = (self.snapshot.video_width, self.snapshot.video_height);
        if self.loading_from_landing {
            if dims.0 > 0 && dims.1 > 0 {
                self.loading_from_landing = false;
                self.direct_launch_loading = false;
                self.loading_path = None;
                self.loading_started_at = None;
                self.last_fitted_dims = dims;
                self.pending_aspect_fit = Some(dims);
                // Hold solid #121316 veil for 45 ms while Win32 finishes aspect resize, then fade cleanly!
                self.load_fade_hold_until = Some(Instant::now() + Duration::from_millis(45));
                self.load_fade_t = 1.0;
                self.load_fade_alpha = 1.0;
                self.arrow_reveal_until = Instant::now() + Duration::from_millis(2200);
                self.poke_hud();
            }
            return;
        }

        if self.switching_video
            && self.snapshot.path.as_ref() == self.switch_target_path.as_ref()
            && dims.0 > 0
            && dims.1 > 0
        {
            let prev_dims = self.last_fitted_dims;
            let same_dims = prev_dims == dims;
            self.switching_video = false;
            self.switch_target_path = None;
            self.switch_started_at = None;
            self.last_fitted_dims = dims;
            self.pending_aspect_fit = Some(dims);
            // Brief subtle dip (0 ms hold when dimensions match, 16 ms when window resizes)
            self.load_fade_t = self.load_fade_t.max(0.68);
            self.load_fade_alpha = smoothstep(self.load_fade_t);
            self.load_fade_hold_until = if same_dims {
                None
            } else {
                Some(Instant::now() + Duration::from_millis(16))
            };
            self.arrow_reveal_until = Instant::now() + Duration::from_millis(2200);
            self.poke_hud();
        }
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
        {
            self.note_recent(&new_path);
        }
        if !reopened_after_unlock {
            self.refresh_default_output_path();
        }
        self.flash_osd(format!("RENAMED  {}", new_filename.to_uppercase()));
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
            // The cache read (a blob of megabytes for long files) runs here, on its own
            // connection, never on the UI thread.
            let cached_idx = MediaLibrary::open_default()
                .ok()
                .and_then(|l| l.load_frame_index(&path, fp).ok().flatten());
            let probe = probe_media(&ffprobe, &path).ok();
            let (index, error) = if let Some(idx) = cached_idx {
                (Some(idx), None)
            } else if probe.as_ref().is_some_and(|p| p.video.is_none()) {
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
                probe: probe.map(Box::new),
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
            self.open_single_file(prev, true, true);
        }
    }

    pub fn navigate_next(&mut self) {
        if let Some(next) = self
            .folder
            .next(self.settings.wrap_folder_navigation)
            .cloned()
        {
            self.open_single_file(next, true, true);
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
        let percent = percent.clamp(0.0, 150.0);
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
        self.poke_hud();
    }

    pub fn send_cmd(&mut self, cmd: PlaybackCommand) {
        let mut persist_audio = false;
        match &cmd {
            PlaybackCommand::SetMute(m) => {
                self.snapshot.muted = *m;
                self.settings.muted = *m;
                persist_audio = true;
            }
            PlaybackCommand::SetVolume(v) => {
                self.snapshot.volume = *v;
                self.settings.volume = *v;
            }
            PlaybackCommand::SeekRelative { delta_secs, .. } => {
                let dur = self.snapshot.duration_secs.max(0.0);
                let target = (self.display_position_secs() + *delta_secs).clamp(0.0, dur);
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
            && let Some((in_s, out_s)) = self.trim_bounds_secs()
        {
            let cur = self.display_position_secs();
            if cur < in_s - 0.03 || cur >= out_s - 0.04 {
                self.seek_to(in_s, SeekMode::Accurate);
                if let Some(b) = &self.backend {
                    b.flush_pending_seek();
                }
            }
            self.send_cmd(PlaybackCommand::Play);
            self.poke_hud();
            return;
        }
        self.send_cmd(PlaybackCommand::TogglePause);
        self.poke_hud();
    }

    /// Clicking the video toggles HUD visibility (does NOT pause).
    /// Moving the mouse afterwards immediately reveals the HUD again!
    pub fn toggle_ui_visibility(&mut self) {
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
        self.pointer_outside = false;
        if self.ui_manually_hidden {
            let moved_enough = self
                .hide_click_pos
                .is_none_or(|origin| (logical_pos - origin).length() >= 4.0);
            if moved_enough {
                self.ui_manually_hidden = false;
                self.hide_click_pos = None;
                self.poke_hud();
            }
        } else {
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
            self.snapshot.position_secs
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
        }
    }

    /// Velocity-aware adaptive dual-speed scrub:
    /// - Active dragging -> fast `SeekMode::Keyframe` (~9 ms, 100+ FPS!) + 90 ms stillness exact refine
    /// - Slow precision crawl near a keyframe (<= 60 frames) -> `SeekMode::Accurate` for exact inspection
    pub fn scrub_to_adaptive(&mut self, target_secs: f64) {
        let dur = self.snapshot.duration_secs.max(0.0);
        let clamped = target_secs.clamp(0.0, dur);
        let now = Instant::now();
        let dt = (now - self.last_scrub_instant)
            .as_secs_f64()
            .clamp(0.004, 0.25);
        let delta = (clamped - self.last_scrub_target).abs();
        let vel_secs = delta / dt;
        self.scrub_preview_secs = clamped;
        self.seek_display_lock = Some((clamped, now));

        // Only run Accurate mid-drag when crawling very slowly AND close to a keyframe (avoid GOP stalls!)
        let origin = self.playback_origin_us;
        let near_keyframe = self.current_index.as_ref().is_some_and(|idx| {
            let Some(f) = frame_at(idx, clamped, origin) else {
                return false;
            };
            let prev_kf = idx.last_keyframe_at_or_before(f).unwrap_or(0);
            f.saturating_sub(prev_kf) <= 60
        });
        let slow_crawl = vel_secs <= 0.65 && delta < 0.08 && near_keyframe;

        let mode = if slow_crawl {
            self.scrub_refine_at = None;
            SeekMode::Accurate
        } else {
            self.scrub_refine_at = Some(now + Duration::from_millis(90));
            SeekMode::Keyframe
        };
        self.last_scrub_target = clamped;
        self.last_scrub_instant = now;
        self.seek_to(clamped, mode);
        if let Some(b) = &self.backend {
            b.flush_pending_seek();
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
            self.seek_display_lock = Some((clamped, Instant::now()));
            self.seek_to(clamped, SeekMode::Accurate);
            self.playhead_anchor = Some(clamped);
            if let Some(b) = &self.backend {
                b.flush_pending_seek();
            }
        }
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
        let clamped = target_secs.clamp(0.0, self.snapshot.duration_secs.max(0.0));
        let now = Instant::now();
        self.scrub_preview_secs = clamped;
        self.last_scrub_target = clamped;
        self.last_scrub_instant = now;
        self.scrub_refine_at = None;
        self.seek_display_lock = Some((clamped, now));
        self.seek_to(clamped, SeekMode::Accurate);
        self.playhead_anchor = Some(clamped);
        if let Some(b) = &self.backend {
            b.flush_pending_seek();
        }
    }

    pub fn seek_to(&mut self, target_secs: f64, mode: SeekMode) {
        let clamped = target_secs.clamp(0.0, self.snapshot.duration_secs.max(0.0));
        self.seek_display_lock = Some((clamped, Instant::now()));
        self.playhead_anchor = None;
        self.send_cmd(PlaybackCommand::Seek {
            target_secs: clamped,
            mode,
        });
        if let Some(idx) = &self.current_index
            && let Some(f) = frame_at(idx, clamped, self.playback_origin_us)
        {
            self.current_frame_idx = f;
        }
    }

    pub fn seek_to_frame(&mut self, frame_idx: usize, mode: SeekMode) {
        if let Some(idx) = &self.current_index
            && let Some(secs) = pb_secs(idx, frame_idx, self.playback_origin_us)
        {
            self.current_frame_idx = frame_idx;
            if mode == SeekMode::Keyframe {
                self.scrub_to_adaptive(secs);
            } else {
                self.send_cmd(PlaybackCommand::Seek {
                    target_secs: secs,
                    mode,
                });
            }
        }
    }

    pub fn step_frame(&mut self, dir: StepDirection) {
        if self.is_audio_only() {
            return;
        }
        if self.snapshot.state == PlaybackState::Playing {
            self.send_cmd(PlaybackCommand::Pause);
        }
        if let Some(idx) = &self.current_index
            && idx.reliable
            && !idx.is_empty()
        {
            let cur = frame_at(idx, self.snapshot.position_secs, self.playback_origin_us)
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
                && self.seek_display_lock.is_none();
            if dir == StepDirection::Forward && next == cur + 1 && settled {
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
        let Some(last) = last else {
            self.trim_in_idx = 0;
            self.trim_out_idx = 0;
            self.trim_bounds_set = false;
            return;
        };
        self.trim_in_idx = 0;
        self.trim_out_idx = last;
        self.trim_bounds_set = true;
    }

    pub fn toggle_trim_mode(&mut self) {
        if self.is_audio_only() {
            return;
        }
        if self.snapshot.path.is_none() {
            return;
        }
        self.trim_mode = !self.trim_mode;
        self.trim_time_edits = [None, None];
        self.ui_manually_hidden = false;
        self.hide_click_pos = None;
        if self.trim_mode {
            self.active_popover = ActivePopover::None;
            self.reset_trim_bounds();
            self.recompute_export_plan();
        } else {
            self.save_sheet_open = false;
            self.reset_trim_bounds();
        }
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
                self.show_toast(message.into(), true, None);
                return;
            }
        };
        if is_out {
            self.trim_out_idx = frame;
        } else {
            self.trim_in_idx = frame;
        }
        self.trim_bounds_set = true;
        self.recompute_export_plan();
        self.send_cmd(PlaybackCommand::Pause);
        self.seek_to_frame(frame, SeekMode::Accurate);
    }

    pub fn set_trim_in_to_current(&mut self) {
        let Some(idx) = &self.current_index else {
            return;
        };
        if idx.is_empty() {
            return;
        }
        let f = frame_at(idx, self.snapshot.position_secs, self.playback_origin_us)
            .unwrap_or(self.current_frame_idx);
        self.trim_in_idx = f.min(idx.len() - 1);
        if self.trim_out_idx < self.trim_in_idx {
            self.trim_out_idx = self.trim_in_idx;
        }
        self.trim_bounds_set = true;
        self.recompute_export_plan();
    }

    pub fn set_trim_out_to_current(&mut self) {
        let Some(idx) = &self.current_index else {
            return;
        };
        if idx.is_empty() {
            return;
        }
        let f = frame_at(idx, self.snapshot.position_secs, self.playback_origin_us)
            .unwrap_or(self.current_frame_idx);
        self.trim_out_idx = f.min(idx.len() - 1);
        if self.trim_in_idx > self.trim_out_idx {
            self.trim_in_idx = self.trim_out_idx;
        }
        self.trim_bounds_set = true;
        self.recompute_export_plan();
    }

    pub fn drag_trim_in(&mut self, frame_idx: usize) {
        let Some(idx) = &self.current_index else {
            return;
        };
        if idx.is_empty() {
            return;
        }
        let clamped = frame_idx.min(self.trim_out_idx).min(idx.len() - 1);
        if clamped == self.trim_in_idx {
            return;
        }
        self.trim_bounds_set = true;
        self.trim_in_idx = clamped;
        self.plan_dirty_while_dragging = true;
        if let Some(secs) = pb_secs(idx, clamped, self.playback_origin_us) {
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
        let clamped = frame_idx.max(self.trim_in_idx).min(idx.len() - 1);
        if clamped == self.trim_out_idx {
            return;
        }
        self.trim_bounds_set = true;
        self.trim_out_idx = clamped;
        self.plan_dirty_while_dragging = true;
        if let Some(secs) = pb_secs(idx, clamped, self.playback_origin_us) {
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
        if self.snapshot.path.is_none() || self.current_index.is_none() {
            self.show_toast("Preparing exact frame index…".into(), false, None);
            return;
        }
        let entering_trim = !self.trim_mode;
        self.trim_mode = true;
        self.ui_manually_hidden = false;
        self.hide_click_pos = None;
        if entering_trim {
            self.reset_trim_bounds();
        } else {
            self.ensure_valid_trim_bounds();
        }
        self.export_path_custom = false;
        self.recompute_export_plan();
        self.refresh_default_output_path();
        self.save_sheet_open = true;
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

    pub fn start_export(&mut self) {
        if self.export_running {
            return;
        }
        self.enforce_export_output_extension();
        let (Some(ffmpeg), Some(ffprobe)) = (self.tools.ffmpeg.clone(), self.tools.ffprobe.clone())
        else {
            self.show_toast("FFmpeg / ffprobe not found.".into(), true, None);
            return;
        };
        let Some(selection) = self.build_trim_selection() else {
            self.show_toast("Trim selection is not ready yet.".into(), true, None);
            return;
        };
        let Some(index) = self.current_index.clone() else {
            return;
        };

        let opts = self.current_export_options();
        let probe = self.current_probe.clone();
        let caps = self.capabilities.clone();
        let encs = self.encoders.clone();
        let hw = self.export_hw_encoders().to_vec();

        let cancel = Arc::new(AtomicBool::new(false));
        self.export_cancel = cancel.clone();
        let (ptx, prx) = bounded(16);
        self.export_progress_rx = Some(prx);
        self.export_progress = Some(ExportProgress {
            fraction: 0.0,
            speed: String::new(),
            stage: "Starting…".into(),
        });
        self.export_running = true;

        let bg_tx = self.bg_tx.clone();
        let wake = self.wakeup.clone();
        std::thread::spawn(move || {
            let res = execute_export(
                &ffmpeg,
                &ffprobe,
                &selection,
                &index,
                probe.as_ref(),
                &opts,
                &caps,
                &encs,
                &hw,
                Some(&ptx),
                &cancel,
            )
            .map_err(|e| e.to_string());
            let _ = bg_tx.send(BgMessage::ExportDone(res));
            wake();
        });
    }

    pub fn cancel_export(&mut self) {
        self.export_cancel.store(true, Ordering::Relaxed);
    }

    pub fn build_trim_selection(&self) -> Option<TrimSelection> {
        let path = self.snapshot.path.clone()?;
        let index = self.current_index.as_ref()?;
        if index.is_empty() {
            return None;
        }
        let in_i = self.trim_in_idx.min(index.len() - 1);
        let out_i = self.trim_out_idx.clamp(in_i, index.len() - 1);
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
        }
    }

    pub fn recompute_export_plan(&mut self) {
        let Some(sel) = self.build_trim_selection() else {
            self.cached_plan = None;
            return;
        };
        let Some(index) = self.current_index.as_ref() else {
            self.cached_plan = None;
            return;
        };
        let opts = self.current_export_options();
        self.cached_plan = Some(plan_export(
            &sel,
            index,
            self.current_probe.as_ref(),
            &opts,
            &self.capabilities,
            &self.encoders,
            self.export_hw_encoders(),
        ));
    }

    fn ensure_valid_trim_bounds(&mut self) {
        if let Some(idx) = &self.current_index
            && !idx.is_empty()
            && (!self.trim_bounds_set
                || self.trim_out_idx >= idx.len()
                || self.trim_in_idx > self.trim_out_idx)
        {
            self.trim_in_idx = 0;
            self.trim_out_idx = idx.len() - 1;
            self.trim_bounds_set = true;
        }
    }

    pub fn poll(&mut self) {
        // Fire deferred exact-frame scrub refine if user steadied pointer
        if let Some(at) = self.scrub_refine_at
            && Instant::now() >= at
        {
            self.scrub_refine_at = None;
            let target = self.scrub_preview_secs;
            self.seek_to(target, SeekMode::Accurate);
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
                if let Some(f) = frame_at(idx, pos, self.playback_origin_us) {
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

        // Enforce Trim-bounded playback preview: stop cleanly at OUT when playing inside Trim mode!
        if self.trim_mode
            && self.snapshot.state == PlaybackState::Playing
            && !self.scrubbing_seek
            && !self.dragging_trim_handle
            && self.seek_display_lock.is_none()
            && let Some((in_s, out_s)) = self.trim_bounds_secs()
        {
            if self.snapshot.position_secs >= out_s - 0.015 {
                self.send_cmd(PlaybackCommand::Pause);
                self.seek_to(out_s, SeekMode::Accurate);
            } else if self.snapshot.position_secs < in_s - 0.08 {
                self.seek_to(in_s, SeekMode::Accurate);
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

        if eos && self.settings.auto_advance_folder && !self.trim_mode {
            self.navigate_next();
        }

        let removed = self.folder.poll_events();
        // On the main menu (e.g. after deleting the last file) there's nothing to replace.
        if removed && (self.snapshot.path.is_some() || self.loading_from_landing) {
            self.show_toast("CURRENT FILE WAS REMOVED FROM FOLDER".into(), false, None);
            if let Some(nearest) = self.folder.current().cloned() {
                self.open_single_file(nearest, true, false);
            }
        }
        self.sync_folder_cache();

        while let Ok(msg) = self.bg_rx.try_recv() {
            match msg {
                BgMessage::HwEncodersReady(encs) => {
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
                BgMessage::IndexReady {
                    path,
                    fingerprint,
                    probe,
                    index,
                    error,
                } => {
                    if self.snapshot.path.as_ref() == Some(&path) {
                        self.indexing_in_progress = false;
                        self.current_probe = probe.map(|b| *b);
                        self.playback_origin_us = self
                            .current_probe
                            .as_ref()
                            .and_then(|p| p.start_time_us)
                            .unwrap_or(0);
                        let _ = fingerprint;
                        if let Some(idx) = index {
                            self.current_index = Some(idx);
                            if !self.trim_bounds_set {
                                self.reset_trim_bounds();
                            } else {
                                self.ensure_valid_trim_bounds();
                            }
                            self.recompute_export_plan();
                        } else if let Some(err) = error {
                            tracing::warn!("Frame indexing failed: {err}");
                        }
                    }
                }
                BgMessage::ExportDone(res) => {
                    self.export_running = false;
                    self.export_progress = None;
                    self.export_progress_rx = None;
                    match res {
                        Ok(done) => {
                            self.save_sheet_open = false;
                            if let Some(src) = &self.snapshot.path {
                                self.persist.record_export_job(
                                    src.clone(),
                                    done.output_path.clone(),
                                    format!("{:?}", done.actual_mode),
                                    "ok",
                                    done.fallback_note.clone(),
                                );
                            }
                            let name = done
                                .output_path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "clip".into());
                            self.show_toast(
                                format!("SAVED  {name}"),
                                false,
                                Some(done.output_path),
                            );
                        }
                        Err(err) => {
                            if let Some(src) = &self.snapshot.path {
                                self.persist.record_export_job(
                                    src.clone(),
                                    self.export_output_path.clone(),
                                    "failed".into(),
                                    "error",
                                    Some(err.clone()),
                                );
                            }
                            self.show_toast(format!("EXPORT FAILED: {err}"), true, None);
                        }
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
                            } else {
                                self.flash_osd(format!("RENAMED  {}", new_filename.to_uppercase()));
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
                        self.export_path_custom = true;
                        let ext = self.active_export_extension();
                        self.export_output_path = enforce_extension_for_container(&p, &ext);
                    }
                }
            }
        }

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

        if let Some(osd) = &self.osd_flash
            && osd.created_at.elapsed() >= Duration::from_millis(760)
        {
            self.osd_flash = None;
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
        // With the cursor outside the window the HUD hides, paused or not, unless something in
        // it is in use (an open menu, the title editor, the export sheet, a drag).
        let in_use_outside = self.snapshot.path.is_none()
            || self.trim_time_edits.iter().any(Option::is_some)
            || self.editing_title
            || self.delete_confirm_open
            || self.save_sheet_open
            || self.active_popover != ActivePopover::None
            || self.export_running
            || self.scrubbing_seek
            || self.dragging_trim_handle;
        let keep_hud_visible =
            if (self.ui_manually_hidden && !self.save_sheet_open && !self.export_running)
                || (self.pointer_outside && !in_use_outside && !self.is_audio_only())
            {
                false
            } else {
                self.snapshot.path.is_none()
                    || self.snapshot.state != PlaybackState::Playing
                    || self.is_audio_only()
                    || self.trim_mode
                    || self.editing_title
                    || self.delete_confirm_open
                    || self.save_sheet_open
                    || self.active_popover != ActivePopover::None
                    || self.export_running
                    || self.scrubbing_seek
                    || self.dragging_trim_handle
                    || pointer_over_controls
                    || self.last_pointer_activity.elapsed() < Duration::from_millis(2100)
            };

        let hud_target = if keep_hud_visible { 1.0 } else { 0.0 };
        let hud_rate = if hud_target > self.hud_t {
            1.0 / 0.13 // 130 ms crisp ease-in
        } else {
            1.0 / 0.16 // 160 ms crisp ease-out
        };
        self.hud_t = move_linear(self.hud_t, hud_target, dt_secs * hud_rate);
        self.hud_alpha = smoothstep(self.hud_t);

        let intro_reveal = Instant::now() < self.arrow_reveal_until && !self.ui_manually_hidden;
        let left_target = if self.snapshot.path.is_some()
            && !self.save_sheet_open
            && (intro_reveal || pointer_in_left_edge)
        {
            1.0
        } else {
            0.0
        };
        let right_target = if self.snapshot.path.is_some()
            && !self.save_sheet_open
            && (intro_reveal || pointer_in_right_edge)
        {
            1.0
        } else {
            0.0
        };

        let arrow_in = 1.0 / 0.13;
        let arrow_out = 1.0 / 0.16;
        self.left_arrow_t = move_linear(
            self.left_arrow_t,
            left_target,
            dt_secs
                * if left_target > self.left_arrow_t {
                    arrow_in
                } else {
                    arrow_out
                },
        );
        self.right_arrow_t = move_linear(
            self.right_arrow_t,
            right_target,
            dt_secs
                * if right_target > self.right_arrow_t {
                    arrow_in
                } else {
                    arrow_out
                },
        );
        self.left_arrow_alpha = smoothstep(self.left_arrow_t);
        self.right_arrow_alpha = smoothstep(self.right_arrow_t);

        // Popover smooth 115 ms open AND close animation
        if self.active_popover != ActivePopover::None {
            if self.active_popover != self.rendered_popover {
                self.rendered_popover = self.active_popover;
                self.popover_t = 0.0;
            }
            self.popover_t = move_linear(self.popover_t, 1.0, dt_secs / 0.115);
        } else {
            self.popover_t = move_linear(self.popover_t, 0.0, dt_secs / 0.115);
            if self.popover_t <= 0.001 {
                self.popover_t = 0.0;
                self.rendered_popover = ActivePopover::None;
            }
        }
        self.popover_alpha = smoothstep(self.popover_t);

        // Delete confirmation: same 115 ms fade; any menu, the title editor or the export sheet
        // opening replaces it.
        if self.active_popover != ActivePopover::None || self.editing_title || self.save_sheet_open
        {
            self.delete_confirm_open = false;
        }
        let del_target = if self.delete_confirm_open { 1.0 } else { 0.0 };
        self.delete_confirm_t = move_linear(self.delete_confirm_t, del_target, dt_secs / 0.115);
        self.delete_confirm_alpha = smoothstep(self.delete_confirm_t);

        // Export sheet smooth 130 ms open / 120 ms close animation
        let sheet_target = if self.save_sheet_open { 1.0 } else { 0.0 };
        let sheet_dur = if self.save_sheet_open { 0.13 } else { 0.12 };
        self.sheet_t = move_linear(self.sheet_t, sheet_target, dt_secs / sheet_dur);
        self.sheet_alpha = smoothstep(self.sheet_t);

        // Export mode tab switch (NATIVE | GIF) smooth 140 ms content fade/settle
        if self.export_requested_mode != self.last_export_mode {
            self.last_export_mode = self.export_requested_mode;
            self.export_tab_t = 0.0;
        }
        self.export_tab_t = move_linear(self.export_tab_t, 1.0, dt_secs / 0.14);
        self.export_tab_alpha = smoothstep(self.export_tab_t);

        // Settings tab switch (PLAYBACK | INTERFACE) smooth 140 ms content fade/settle
        if self.settings_tab != self.last_settings_tab {
            self.last_settings_tab = self.settings_tab;
            self.settings_tab_t = 0.0;
        }
        self.settings_tab_t = move_linear(self.settings_tab_t, 1.0, dt_secs / 0.14);
        self.settings_tab_alpha = smoothstep(self.settings_tab_t);

        // Playback <-> Trim timeline smooth 170 ms morph
        let trim_target = if self.trim_mode { 1.0 } else { 0.0 };
        self.trim_t = move_linear(self.trim_t, trim_target, dt_secs / 0.17);
        self.trim_anim = smoothstep(self.trim_t);

        // Inline title editor smooth 140 ms open/close animation
        let title_target = if self.editing_title { 1.0 } else { 0.0 };
        self.title_edit_t = move_linear(self.title_edit_t, title_target, dt_secs / 0.14);
        self.title_edit_alpha = smoothstep(self.title_edit_t);

        // Clean simple fade-in from #121316 after video aspect fit settles (ZERO vertical jump!)
        if self.switching_video {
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
        self.load_fade_alpha = smoothstep(self.load_fade_t);
    }

    /// Tells the winit event loop the minimum cadence required — eliminating idle & hidden-HUD CPU/GPU waste!
    pub fn repaint_hint(&self) -> RepaintHint {
        let animating = (self.hud_t > 0.0 && self.hud_t < 1.0)
            || (self.left_arrow_t > 0.0 && self.left_arrow_t < 1.0)
            || (self.right_arrow_t > 0.0 && self.right_arrow_t < 1.0)
            || (self.popover_t > 0.0 && self.popover_t < 1.0)
            || (self.delete_confirm_t > 0.0 && self.delete_confirm_t < 1.0)
            || (self.sheet_t > 0.0 && self.sheet_t < 1.0)
            || (self.export_tab_t > 0.0 && self.export_tab_t < 1.0)
            || (self.settings_tab_t > 0.0 && self.settings_tab_t < 1.0)
            || (self.trim_t > 0.0 && self.trim_t < 1.0)
            || (self.title_edit_t > 0.0 && self.title_edit_t < 1.0)
            || self.load_fade_hold_until.is_some()
            || self.load_fade_t > 0.0
            || self.fs_veil_alpha > 0.001
            || self.loading_from_landing
            || self.switching_video
            || self.scrubbing_seek
            || self.dragging_trim_handle
            || self.scrub_refine_at.is_some()
            || self.seek_display_lock.is_some()
            || self.osd_flash.is_some();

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

        if self.export_running {
            return RepaintHint::Timed(Duration::from_millis(50));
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
        let mut soonest: Option<Duration> = None;
        if self.arrow_reveal_until > now && !self.ui_manually_hidden {
            soonest = Some(self.arrow_reveal_until.saturating_duration_since(now));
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

    pub fn flash_osd(&mut self, text: impl Into<String>) {
        self.osd_flash = Some(OsdFlash {
            text: text.into(),
            created_at: Instant::now(),
        });
    }

    pub fn poke_hud(&mut self) {
        self.last_pointer_activity = Instant::now();
    }

    pub fn show_toast(&mut self, message: String, is_error: bool, reveal_path: Option<PathBuf>) {
        self.toast = Some(ToastNotice {
            message,
            is_error,
            reveal_path,
            created_at: Instant::now(),
        });
    }

    /// `L`: toggle looping the current file (also a Settings toggle), with an OSD flash.
    pub fn toggle_loop(&mut self) {
        self.settings.loop_video = !self.settings.loop_video;
        self.send_cmd(PlaybackCommand::SetLoopFile(self.settings.loop_video));
        self.flash_osd(if self.settings.loop_video {
            "LOOP ON"
        } else {
            "LOOP OFF"
        });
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
        self.index_cancel.store(true, Ordering::Relaxed);
        self.trim_mode = false;
        self.trim_time_edits = [None, None];
        self.save_sheet_open = false;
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
        {
            self.persist.clear_recent();
        }
        self.recent_files.clear();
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

    /// Hardware encoders exports may use: none when the user chose quality first.
    fn export_hw_encoders(&self) -> &[String] {
        if self.settings.quality_first_encoding {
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
                    .find(|t| t.kind == media_core::TrackKind::Audio && t.selected)
                    .map(|t| t.id),
                subtitle_track: self
                    .snapshot
                    .tracks
                    .iter()
                    .find(|t| t.kind == media_core::TrackKind::Subtitle && t.selected)
                    .map(|t| t.id),
                rate: self.snapshot.rate,
            },
        );
    }

    pub fn save_current_state_before_switch(&mut self) {
        self.save_current_position();
        self.save_settings();
    }

    pub fn build_diagnostics_text(&self) -> String {
        let mpv_ver = self
            .backend
            .as_ref()
            .map(|b| b.api_version().to_string())
            .unwrap_or_else(|| "unavailable".into());
        let ff_ver = self
            .tools
            .ffmpeg
            .as_deref()
            .and_then(ffmpeg_worker::discovery::ffmpeg_version)
            .unwrap_or_else(|| "missing".into());
        let hw = if self.available_hw_encoders.is_empty() {
            "none detected".into()
        } else {
            self.available_hw_encoders
                .iter()
                .map(|enc| enc.split('@').next().unwrap_or(enc))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let idx_info = match &self.current_index {
            Some(i) => format!(
                "{} frames (reliable={}, reordering={})",
                i.len(),
                i.reliable,
                i.has_reordering
            ),
            None => "none".into(),
        };
        format!(
            "vide {}\nOS: {} ({})\nPlayback: {}\nActive hwdec: {}\nVideo codec: {} ({}x{})\nAudio codec: {}\nFFmpeg: {}\nHW encoders: {}\nFrame index: {}\n",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            mpv_ver,
            self.snapshot.active_hwdec,
            self.snapshot.video_codec,
            self.snapshot.video_width,
            self.snapshot.video_height,
            self.snapshot.audio_codec,
            ff_ver,
            hw,
            idx_info,
        )
    }

    pub fn cycle_fit_mode(&mut self) {
        let (next, label) = match self.snapshot.fit_mode {
            VideoFitMode::Fit => (VideoFitMode::Fill, "FIT  FILL"),
            VideoFitMode::Fill => (VideoFitMode::Original, "FIT  1:1"),
            VideoFitMode::Original => (VideoFitMode::Fit, "FIT  WINDOW"),
        };
        self.send_cmd(PlaybackCommand::SetVideoFitMode(next));
        self.flash_osd(label);
    }

    pub fn toggle_subtitles(&mut self) {
        let sub_tracks: Vec<_> = self
            .snapshot
            .tracks
            .iter()
            .filter(|t| t.kind == media_core::TrackKind::Subtitle)
            .collect();
        if sub_tracks.is_empty() {
            self.flash_osd("NO SUBTITLES");
            return;
        }
        let any_selected = sub_tracks.iter().any(|t| t.selected);
        if any_selected {
            self.send_cmd(PlaybackCommand::SelectSubtitleTrack(None));
            self.flash_osd("SUBTITLES  OFF");
        } else {
            let first = sub_tracks[0].id;
            let label = sub_tracks[0].display_label().to_uppercase();
            self.send_cmd(PlaybackCommand::SelectSubtitleTrack(Some(first)));
            self.flash_osd(format!("SUBTITLES  {label}"));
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
fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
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
