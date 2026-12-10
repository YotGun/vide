use crossbeam_channel::{Receiver, Sender, bounded};
use ffmpeg_worker::{
    ExportProgress, ExportResult, ToolPaths, default_clip_output_path, detect_hardware_encoders,
    discover_tools, execute_export, plan_export,
};
use media_core::{
    CodecCapabilityTable, EncoderProfileTable, ExportOptions, ExportPlan, FileFingerprint,
    FrameIndex, FrameRef, GifSettings, MediaProbeInfo, PlaybackBackend, PlaybackCommand,
    PlaybackEvent, PlaybackSnapshot, PlaybackState, QualityPreset, RequestedExportMode,
    ResolutionCap, SeekMode, StepDirection, TrimSelection, VideoFitMode,
};
use media_index::{build_frame_index, probe_media};
use media_library::{AppSettings, MediaLibrary, RecentItem, SavedPlaybackPosition};
use navigation::FolderContext;
use playback_mpv::MpvBackend;
use std::collections::HashMap;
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

#[derive(Debug, Clone)]
pub struct ToastNotice {
    pub message: String,
    pub is_error: bool,
    pub reveal_path: Option<PathBuf>,
    pub created_at: Instant,
}

#[derive(Debug)]
enum BgMessage {
    HwEncodersReady(Vec<String>),
    IndexReady {
        path: PathBuf,
        fingerprint: FileFingerprint,
        probe: Option<MediaProbeInfo>,
        index: Option<FrameIndex>,
        error: Option<String>,
    },
    ExportDone(Result<ExportResult, String>),
    OpenFilesPicked(Option<Vec<PathBuf>>),
    SubtitlePicked(Option<PathBuf>),
    ExportPathPicked(Option<PathBuf>),
}

pub struct AppState {
    pub tools: ToolPaths,
    pub backend: Option<Arc<MpvBackend>>,
    pub backend_error: Option<String>,
    pub snapshot: PlaybackSnapshot,
    last_snapshot_version: u64,
    pub library: Option<MediaLibrary>,
    pub settings: AppSettings,
    pub recent_files: Vec<RecentItem>,
    pub folder: FolderContext,

    // Capabilities & encoders
    pub capabilities: CodecCapabilityTable,
    pub encoders: EncoderProfileTable,
    pub available_hw_encoders: Vec<String>,

    // Current file probe & frame index
    pub current_fingerprint: Option<FileFingerprint>,
    pub current_probe: Option<MediaProbeInfo>,
    pub current_index: Option<FrameIndex>,
    pub indexing_in_progress: bool,
    index_cancel: Arc<AtomicBool>,
    pub current_frame_idx: usize,

    // Aspect ratio sync
    last_fitted_dims: (u32, u32),
    pub pending_aspect_fit: Option<(u32, u32)>,

    // Trim mode state (persisted per-file in memory for the session)
    pub trim_mode: bool,
    pub trim_in_idx: usize,
    pub trim_out_idx: usize,
    saved_trims: HashMap<PathBuf, (usize, usize)>,
    pub cached_plan: Option<ExportPlan>,
    plan_dirty_while_dragging: bool,
    last_plan_recompute: Instant,

    // Save sheet & 3-mode export job (Native / Custom / GIF)
    pub save_sheet_open: bool,
    pub export_requested_mode: RequestedExportMode,
    pub export_quality: QualityPreset,
    pub export_resolution: ResolutionCap,
    pub export_container_override: String,
    pub export_copy_audio: bool,
    pub export_gif: GifSettings,
    pub export_output_path: PathBuf,
    pub export_running: bool,
    pub export_progress: Option<ExportProgress>,
    export_cancel: Arc<AtomicBool>,
    export_progress_rx: Option<Receiver<ExportProgress>>,

    // UI overlay & consistent snappy fade state
    pub hud_alpha: f32,
    pub ui_manually_hidden: bool,
    hide_click_pos: Option<egui::Pos2>,
    pub last_pointer_pos: Option<egui::Pos2>,
    pub last_pointer_activity: Instant,
    /// Side arrows pop in ONLY when opening/switching videos OR approaching sides.
    pub arrow_reveal_until: Instant,
    pub left_arrow_alpha: f32,
    pub right_arrow_alpha: f32,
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
    scrub_refine_at: Option<Instant>,
    scrub_was_playing: bool,
    last_position_save: Instant,

    // Window action requests processed by winit event loop
    pub req_minimize: bool,
    pub req_toggle_maximize: bool,
    pub req_toggle_fullscreen: bool,
    pub req_close: bool,
    pub req_drag_window: bool,
    pub req_copy_diagnostics: Option<String>,

    // Background channel & non-blocking file dialog guard
    dialog_open: bool,
    bg_tx: Sender<BgMessage>,
    bg_rx: Receiver<BgMessage>,
}

impl AppState {
    pub fn new() -> Self {
        let tools = discover_tools();
        let capabilities = CodecCapabilityTable::default();
        let encoders = EncoderProfileTable::default();

        let library = MediaLibrary::open_default().ok();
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
                    let _ = b.send(PlaybackCommand::SetVolume(settings.volume));
                    let _ = b.send(PlaybackCommand::SetHardwareDecode(settings.hardware_decode));
                    (Some(b), None)
                }
                Err(e) => (None, Some(e.to_string())),
            },
            None => (
                None,
                Some("libmpv-2.dll not found in app directory, runtime/, or PATH.".into()),
            ),
        };

        let (bg_tx, bg_rx) = bounded(32);

        if cached_hw.is_none()
            && let Some(ffmpeg) = tools.ffmpeg.clone()
        {
            let tx = bg_tx.clone();
            let enc_table = encoders.clone();
            std::thread::spawn(move || {
                let found = detect_hardware_encoders(&ffmpeg, &enc_table);
                let _ = tx.send(BgMessage::HwEncodersReady(found));
            });
        }

        let snapshot = backend.as_ref().map(|b| b.snapshot()).unwrap_or_default();
        let last_snapshot_version = backend
            .as_ref()
            .map(|b| b.snapshot_version())
            .unwrap_or(0);
        let now = Instant::now();

        Self {
            tools,
            backend,
            backend_error,
            snapshot,
            last_snapshot_version,
            library,
            settings,
            recent_files,
            folder: FolderContext::new(),
            capabilities,
            encoders,
            available_hw_encoders: cached_hw.unwrap_or_default(),
            current_fingerprint: None,
            current_probe: None,
            current_index: None,
            indexing_in_progress: false,
            index_cancel: Arc::new(AtomicBool::new(false)),
            current_frame_idx: 0,
            last_fitted_dims: (0, 0),
            pending_aspect_fit: None,
            trim_mode: false,
            trim_in_idx: 0,
            trim_out_idx: 0,
            saved_trims: HashMap::new(),
            cached_plan: None,
            plan_dirty_while_dragging: false,
            last_plan_recompute: now,
            save_sheet_open: false,
            export_requested_mode: RequestedExportMode::Native,
            export_quality: QualityPreset::High,
            export_resolution: ResolutionCap::Original,
            export_container_override: String::new(),
            export_copy_audio: false,
            export_gif: GifSettings::default(),
            export_output_path: PathBuf::new(),
            export_running: false,
            export_progress: None,
            export_cancel: Arc::new(AtomicBool::new(false)),
            export_progress_rx: None,
            hud_alpha: 1.0,
            ui_manually_hidden: false,
            hide_click_pos: None,
            last_pointer_pos: None,
            last_pointer_activity: now,
            arrow_reveal_until: now,
            left_arrow_alpha: 0.0,
            right_arrow_alpha: 0.0,
            show_remaining_time: false,
            active_popover: ActivePopover::None,
            is_fullscreen: false,
            is_maximized: false,
            toast: None,
            scrubbing_seek: false,
            dragging_trim_handle: false,
            scrub_preview_secs: 0.0,
            last_scrub_target: -1.0,
            scrub_refine_at: None,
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
        }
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
                    self.show_toast("No playable media files found in folder.".into(), true, None);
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

    pub fn open_single_file(&mut self, path: PathBuf, via_arrow: bool, update_folder: bool) {
        let path = ffmpeg_worker::clean_display_path(&path);
        self.save_current_state_before_switch();

        if update_folder {
            self.folder.open_file(path.clone());
        }

        let allow_resume = !via_arrow || self.settings.resume_on_arrow_nav;
        let saved_pos = if allow_resume {
            self.library
                .as_ref()
                .and_then(|l| l.load_position(&path).ok().flatten())
        } else {
            None
        };
        let start_secs = saved_pos.as_ref().and_then(|p| {
            if p.position_secs > 2.0 {
                Some(p.position_secs)
            } else {
                None
            }
        });

        if let Some(lib) = &self.library {
            let _ = lib.record_recent(&path);
            if let Ok(rec) = lib.recent_files(10) {
                self.recent_files = rec;
            }
        }

        self.index_cancel.store(true, Ordering::Relaxed);
        self.current_probe = None;
        self.current_index = None;
        self.current_fingerprint = FileFingerprint::from_path(&path).ok();
        self.current_frame_idx = 0;
        self.trim_in_idx = 0;
        self.trim_out_idx = 0;
        self.cached_plan = None;
        self.save_sheet_open = false;
        self.active_popover = ActivePopover::None;
        self.ui_manually_hidden = false;
        self.hide_click_pos = None;
        self.last_fitted_dims = (0, 0);
        self.arrow_reveal_until = Instant::now() + Duration::from_millis(2200);
        self.poke_hud();

        if let Some(b) = &self.backend
            && let Err(e) = b.send(PlaybackCommand::Open {
                path: path.clone(),
                start_paused: false,
                start_secs,
            })
        {
            self.show_toast(format!("Could not open file: {e}"), true, None);
            return;
        }

        self.start_background_indexing(path);
    }

    fn start_background_indexing(&mut self, path: PathBuf) {
        let Some(ffprobe) = self.tools.ffprobe.clone() else {
            return;
        };
        let Some(fp) = self.current_fingerprint else {
            return;
        };

        let cached_idx = self
            .library
            .as_ref()
            .and_then(|l| l.load_frame_index(&path, fp).ok().flatten());

        let cancel = Arc::new(AtomicBool::new(false));
        self.index_cancel = cancel.clone();
        self.indexing_in_progress = true;

        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            let probe = probe_media(&ffprobe, &path).ok();
            let (index, error) = if let Some(idx) = cached_idx {
                (Some(idx), None)
            } else if probe.as_ref().is_some_and(|p| p.video.is_none()) {
                (None, None)
            } else {
                match build_frame_index(&ffprobe, &path, &cancel) {
                    Ok(idx) => (Some(idx), None),
                    Err(media_index::IndexError::Cancelled) => return,
                    Err(e) => (None, Some(e.to_string())),
                }
            };
            let _ = tx.send(BgMessage::IndexReady {
                path,
                fingerprint: fp,
                probe,
                index,
                error,
            });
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
        std::thread::spawn(move || {
            let files = rfd::FileDialog::new()
                .add_filter(
                    "Media Files",
                    &[
                        "mp4", "m4v", "mov", "mkv", "webm", "avi", "ts", "m2ts", "mpg", "mpeg",
                        "flv", "wmv", "mp3", "m4a", "wav", "flac", "ogg", "opus",
                    ],
                )
                .pick_files();
            let _ = tx.send(BgMessage::OpenFilesPicked(files));
        });
    }

    pub fn open_subtitle_dialog(&mut self) {
        if self.dialog_open {
            return;
        }
        self.dialog_open = true;
        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            let file = rfd::FileDialog::new()
                .add_filter("Subtitles", &["srt", "ass", "ssa", "vtt", "sub"])
                .pick_file();
            let _ = tx.send(BgMessage::SubtitlePicked(file));
        });
    }

    pub fn send_cmd(&mut self, cmd: PlaybackCommand) {
        if let Some(b) = &self.backend
            && let Err(e) = b.send(cmd)
        {
            self.show_toast(e.to_string(), true, None);
        }
    }

    pub fn toggle_play_pause(&mut self) {
        self.send_cmd(PlaybackCommand::TogglePause);
        self.poke_hud();
    }

    /// Clicking the video toggles HUD visibility (does NOT pause).
    /// Moving the mouse afterwards immediately reveals the HUD again!
    pub fn toggle_ui_visibility(&mut self) {
        if self.active_popover != ActivePopover::None {
            self.active_popover = ActivePopover::None;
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

    pub fn begin_scrub(&mut self) {
        if !self.scrubbing_seek && !self.dragging_trim_handle {
            self.scrub_was_playing = self.snapshot.state == PlaybackState::Playing;
            if self.scrub_was_playing {
                self.send_cmd(PlaybackCommand::Pause);
            }
            if let Some(b) = &self.backend {
                b.set_scrubbing_fast_mode(true);
            }
            self.last_scrub_target = self.snapshot.position_secs;
            self.scrub_refine_at = None;
        }
    }

    /// Adaptive dual-speed scrub:
    /// - Rapid drag -> `SeekMode::Keyframe` (~10 ms = ~100 FPS!) + schedules 55 ms exact refine
    /// - Fine/slow drag -> `SeekMode::Accurate` for exact frame preview
    pub fn scrub_to_adaptive(&mut self, target_secs: f64) {
        let clamped = target_secs.clamp(0.0, self.snapshot.duration_secs.max(0.0));
        let delta = (clamped - self.last_scrub_target).abs();
        self.scrub_preview_secs = clamped;

        // If moving rapidly across timeline, use 10ms keyframe seek for fluid 100fps scrubbing,
        // and schedule an exact-frame refine 55ms after pointer slows/stops!
        let mode = if delta > 0.25 {
            self.scrub_refine_at = Some(Instant::now() + Duration::from_millis(55));
            SeekMode::Keyframe
        } else {
            self.scrub_refine_at = None;
            SeekMode::Accurate
        };
        self.last_scrub_target = clamped;
        self.seek_to(clamped, mode);
    }

    pub fn end_scrub(&mut self, final_target_secs: Option<f64>) {
        self.scrub_refine_at = None;
        if let Some(b) = &self.backend {
            b.set_scrubbing_fast_mode(false);
        }
        if let Some(t) = final_target_secs {
            self.seek_to(t, SeekMode::Accurate);
        }
        self.scrubbing_seek = false;
        self.dragging_trim_handle = false;
        if self.plan_dirty_while_dragging {
            self.plan_dirty_while_dragging = false;
            self.persist_session_trim();
            self.recompute_export_plan();
        }
        if self.scrub_was_playing {
            self.scrub_was_playing = false;
            self.send_cmd(PlaybackCommand::Play);
        }
    }

    pub fn seek_to(&mut self, target_secs: f64, mode: SeekMode) {
        let clamped = target_secs.clamp(0.0, self.snapshot.duration_secs.max(0.0));
        self.send_cmd(PlaybackCommand::Seek {
            target_secs: clamped,
            mode,
        });
        if let Some(idx) = &self.current_index
            && let Some(f) = idx.nearest_index_for_micros((clamped * 1_000_000.0).round() as i64)
        {
            self.current_frame_idx = f;
        }
    }

    pub fn seek_to_frame(&mut self, frame_idx: usize, mode: SeekMode) {
        if let Some(idx) = &self.current_index
            && let Some(ts) = idx.timestamp(frame_idx)
        {
            self.current_frame_idx = frame_idx;
            let secs = ts.to_secs_f64();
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
        if self.snapshot.state == PlaybackState::Playing {
            self.send_cmd(PlaybackCommand::Pause);
        }
        if let Some(idx) = &self.current_index
            && idx.reliable
            && !idx.is_empty()
        {
            let cur = idx
                .nearest_index_for_micros((self.snapshot.position_secs * 1_000_000.0).round() as i64)
                .unwrap_or(self.current_frame_idx);
            let next = match dir {
                StepDirection::Forward => (cur + 1).min(idx.len() - 1),
                StepDirection::Backward => cur.saturating_sub(1),
            };
            self.seek_to_frame(next, SeekMode::Accurate);
            return;
        }
        self.send_cmd(PlaybackCommand::StepFrame(dir));
    }

    pub fn toggle_trim_mode(&mut self) {
        if self.snapshot.path.is_none() {
            return;
        }
        self.trim_mode = !self.trim_mode;
        self.ui_manually_hidden = false;
        self.hide_click_pos = None;
        if self.trim_mode {
            self.active_popover = ActivePopover::None;
            self.ensure_valid_trim_bounds();
            self.recompute_export_plan();
        } else {
            self.save_sheet_open = false;
        }
        self.poke_hud();
    }

    pub fn set_trim_in_to_current(&mut self) {
        let Some(idx) = &self.current_index else {
            return;
        };
        if idx.is_empty() {
            return;
        }
        let f = idx
            .nearest_index_for_micros((self.snapshot.position_secs * 1_000_000.0).round() as i64)
            .unwrap_or(self.current_frame_idx);
        self.trim_in_idx = f.min(idx.len() - 1);
        if self.trim_out_idx < self.trim_in_idx {
            self.trim_out_idx = self.trim_in_idx;
        }
        self.persist_session_trim();
        self.recompute_export_plan();
    }

    pub fn set_trim_out_to_current(&mut self) {
        let Some(idx) = &self.current_index else {
            return;
        };
        if idx.is_empty() {
            return;
        }
        let f = idx
            .nearest_index_for_micros((self.snapshot.position_secs * 1_000_000.0).round() as i64)
            .unwrap_or(self.current_frame_idx);
        self.trim_out_idx = f.min(idx.len() - 1);
        if self.trim_in_idx > self.trim_out_idx {
            self.trim_in_idx = self.trim_out_idx;
        }
        self.persist_session_trim();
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
        self.trim_in_idx = clamped;
        self.plan_dirty_while_dragging = true;
        if let Some(ts) = idx.timestamp(clamped) {
            self.scrub_to_adaptive(ts.to_secs_f64());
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
        self.trim_out_idx = clamped;
        self.plan_dirty_while_dragging = true;
        if let Some(ts) = idx.timestamp(clamped) {
            self.scrub_to_adaptive(ts.to_secs_f64());
        }
        if self.last_plan_recompute.elapsed() >= Duration::from_millis(160) {
            self.last_plan_recompute = Instant::now();
            self.recompute_export_plan();
        }
    }

    pub fn open_save_sheet(&mut self) {
        if self.snapshot.path.is_none() || self.current_index.is_none() {
            self.show_toast("Preparing exact frame index…".into(), false, None);
            return;
        }
        self.trim_mode = true;
        self.ui_manually_hidden = false;
        self.hide_click_pos = None;
        self.ensure_valid_trim_bounds();
        self.recompute_export_plan();
        self.refresh_default_output_path();
        self.save_sheet_open = true;
        self.active_popover = ActivePopover::None;
    }

    pub fn refresh_default_output_path(&mut self) {
        if let Some(src) = &self.snapshot.path {
            let ext = self
                .cached_plan
                .as_ref()
                .map(|p| p.container.as_str())
                .unwrap_or("mp4");
            self.export_output_path = default_clip_output_path(src, ext);
        }
    }

    /// Opens the native Save File dialog on a background thread so browsing folders (e.g. Downloads)
    /// never blocks or deadlocks the winit/OpenGL event loop!
    pub fn pick_export_output_path(&mut self) {
        if self.dialog_open {
            return;
        }
        self.dialog_open = true;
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
            .unwrap_or_else(|| "clip.mp4".into());
        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            let chosen = rfd::FileDialog::new()
                .set_directory(&parent)
                .set_file_name(&file_name)
                .save_file();
            let _ = tx.send(BgMessage::ExportPathPicked(chosen));
        });
    }

    pub fn start_export(&mut self) {
        if self.export_running {
            return;
        }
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
        let hw = self.available_hw_encoders.clone();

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
            quality: self.export_quality,
            resolution: self.export_resolution,
            container_override: if self.export_container_override.is_empty() {
                None
            } else {
                Some(self.export_container_override.clone())
            },
            copy_audio: self.export_copy_audio,
            gif: self.export_gif.clone(),
            output_path: self.export_output_path.clone(),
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
            &self.available_hw_encoders,
        ));
    }

    fn ensure_valid_trim_bounds(&mut self) {
        if let Some(idx) = &self.current_index
            && !idx.is_empty()
        {
            if let Some(p) = &self.snapshot.path
                && let Some(&(si, so)) = self.saved_trims.get(p)
            {
                self.trim_in_idx = si.min(idx.len() - 1);
                self.trim_out_idx = so.clamp(self.trim_in_idx, idx.len() - 1);
                return;
            }
            if self.trim_out_idx == 0 || self.trim_out_idx >= idx.len() {
                self.trim_in_idx = 0;
                self.trim_out_idx = idx.len() - 1;
            }
        }
    }

    fn persist_session_trim(&mut self) {
        if let Some(p) = self.snapshot.path.clone() {
            self.saved_trims
                .insert(p, (self.trim_in_idx, self.trim_out_idx));
        }
    }

    pub fn poll(&mut self) {
        // Fire deferred exact-frame scrub refine if user paused pointer for 55ms while dragging
        if let Some(at) = self.scrub_refine_at
            && Instant::now() >= at
        {
            self.scrub_refine_at = None;
            let target = self.scrub_preview_secs;
            self.seek_to(target, SeekMode::Accurate);
        }

        if let Some(b) = self.backend.clone() {
            let rx = b.subscribe();
            let mut eos = false;
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    PlaybackEvent::EndOfStream => eos = true,
                    PlaybackEvent::Error(msg) => {
                        self.show_toast(format!("Playback error: {msg}"), true, None);
                    }
                    PlaybackEvent::FrameDisplayed { pts_secs } => {
                        if let Some(idx) = &self.current_index
                            && let Some(f) =
                                idx.nearest_index_for_micros((pts_secs * 1_000_000.0).round() as i64)
                        {
                            self.current_frame_idx = f;
                        }
                    }
                    _ => {}
                }
            }

            // ZERO-ALLOCATION hot path: only clone PlaybackSnapshot when metadata/state actually changed!
            let ver = b.snapshot_version();
            if ver != self.last_snapshot_version {
                self.last_snapshot_version = ver;
                self.snapshot = b.snapshot();
            } else {
                self.snapshot.position_secs = b.position_secs_fast();
            }

            let dims = (self.snapshot.video_width, self.snapshot.video_height);
            if dims.0 > 0 && dims.1 > 0 && dims != self.last_fitted_dims {
                self.last_fitted_dims = dims;
                self.pending_aspect_fit = Some(dims);
            }

            if eos && self.settings.auto_advance_folder && !self.trim_mode {
                self.navigate_next();
            }
        }

        let removed = self.folder.poll_events();
        if removed {
            self.show_toast("Current file was removed from folder.".into(), false, None);
            if let Some(nearest) = self.folder.current().cloned() {
                self.open_single_file(nearest, true, false);
            }
        }

        while let Ok(msg) = self.bg_rx.try_recv() {
            match msg {
                BgMessage::HwEncodersReady(encs) => {
                    self.available_hw_encoders = encs.clone();
                    if let Some(lib) = &self.library {
                        let _ = lib.save_cached_encoders(&encs);
                    }
                    self.recompute_export_plan();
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
                        self.current_probe = probe;
                        if let Some(idx) = index {
                            if let Some(lib) = &self.library {
                                let _ = lib.cache_frame_index(&path, fingerprint, &idx);
                            }
                            self.current_index = Some(idx);
                            self.ensure_valid_trim_bounds();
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
                            if let Some(lib) = &self.library
                                && let Some(src) = &self.snapshot.path
                            {
                                let _ = lib.record_export_job(
                                    src,
                                    &done.output_path,
                                    &format!("{:?}", done.actual_mode),
                                    "ok",
                                    done.fallback_note.as_deref(),
                                );
                            }
                            let name = done
                                .output_path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "clip".into());
                            self.show_toast(format!("SAVED  {name}"), false, Some(done.output_path));
                        }
                        Err(err) => {
                            if let Some(lib) = &self.library
                                && let Some(src) = &self.snapshot.path
                            {
                                let _ = lib.record_export_job(
                                    src,
                                    &self.export_output_path,
                                    "failed",
                                    "error",
                                    Some(&err),
                                );
                            }
                            self.show_toast(format!("Export failed: {err}"), true, None);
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
                BgMessage::ExportPathPicked(chosen) => {
                    self.dialog_open = false;
                    if let Some(p) = chosen {
                        self.export_output_path = ffmpeg_worker::clean_display_path(&p);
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

        if let Some(t) = &self.toast {
            let ttl = if t.reveal_path.is_some() { 9 } else { 5 };
            if t.created_at.elapsed() >= Duration::from_secs(ttl) {
                self.toast = None;
            }
        }
    }

    /// Snappy, consistent linear-paced transitions (~140ms in, ~170ms out — zero sluggish tail!).
    pub fn update_fades(
        &mut self,
        dt_secs: f32,
        pointer_over_controls: bool,
        pointer_in_left_edge: bool,
        pointer_in_right_edge: bool,
    ) {
        let keep_hud_visible =
            if self.ui_manually_hidden && !self.save_sheet_open && !self.export_running {
                false
            } else {
                self.snapshot.path.is_none()
                    || self.snapshot.state != PlaybackState::Playing
                    || self.trim_mode
                    || self.save_sheet_open
                    || self.active_popover != ActivePopover::None
                    || self.export_running
                    || self.scrubbing_seek
                    || self.dragging_trim_handle
                    || pointer_over_controls
                    || self.last_pointer_activity.elapsed() < Duration::from_millis(2100)
            };

        let hud_target = if keep_hud_visible { 1.0 } else { 0.0 };
        let hud_rate = if hud_target > self.hud_alpha {
            1.0 / 0.13 // 130ms crisp fade-in
        } else {
            1.0 / 0.16 // 160ms crisp fade-out
        };
        self.hud_alpha = move_linear(self.hud_alpha, hud_target, dt_secs * hud_rate);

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
        self.left_arrow_alpha = move_linear(
            self.left_arrow_alpha,
            left_target,
            dt_secs * if left_target > self.left_arrow_alpha { arrow_in } else { arrow_out },
        );
        self.right_arrow_alpha = move_linear(
            self.right_arrow_alpha,
            right_target,
            dt_secs * if right_target > self.right_arrow_alpha { arrow_in } else { arrow_out },
        );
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

    pub fn save_settings(&mut self) {
        self.settings.volume = self.snapshot.volume;
        self.settings.hardware_decode = self.snapshot.hwdec_enabled;
        if let Some(lib) = &self.library {
            let _ = lib.save_settings(&self.settings);
        }
    }

    pub fn save_current_position(&self) {
        let Some(path) = &self.snapshot.path else {
            return;
        };
        let Some(lib) = &self.library else {
            return;
        };
        let pos = if self.snapshot.duration_secs > 10.0
            && (self.snapshot.duration_secs - self.snapshot.position_secs) < 3.0
        {
            0.0
        } else {
            self.snapshot.position_secs
        };
        let _ = lib.save_position(
            path,
            &SavedPlaybackPosition {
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
        if self.trim_mode {
            self.persist_session_trim();
        }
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
            .ffmpeg_version
            .clone()
            .unwrap_or_else(|| "missing".into());
        let hw = if self.available_hw_encoders.is_empty() {
            "none detected".into()
        } else {
            self.available_hw_encoders.join(", ")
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
            "vide 0.1.0\nOS: {} ({})\nPlayback: {}\nActive hwdec: {}\nVideo codec: {} ({}x{})\nAudio codec: {}\nFFmpeg: {}\nHW encoders: {}\nFrame index: {}\n",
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
        let next = match self.snapshot.fit_mode {
            VideoFitMode::Fit => VideoFitMode::Fill,
            VideoFitMode::Fill => VideoFitMode::Original,
            VideoFitMode::Original => VideoFitMode::Fit,
        };
        self.send_cmd(PlaybackCommand::SetVideoFitMode(next));
    }

    pub fn toggle_subtitles(&mut self) {
        let sub_tracks: Vec<_> = self
            .snapshot
            .tracks
            .iter()
            .filter(|t| t.kind == media_core::TrackKind::Subtitle)
            .collect();
        if sub_tracks.is_empty() {
            self.show_toast("No subtitle tracks in this file.".into(), false, None);
            return;
        }
        let any_selected = sub_tracks.iter().any(|t| t.selected);
        if any_selected {
            self.send_cmd(PlaybackCommand::SelectSubtitleTrack(None));
            self.show_toast("SUBTITLES  OFF".into(), false, None);
        } else {
            let first = sub_tracks[0].id;
            let label = sub_tracks[0].display_label();
            self.send_cmd(PlaybackCommand::SelectSubtitleTrack(Some(first)));
            self.show_toast(format!("SUBTITLES  {label}"), false, None);
        }
    }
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
