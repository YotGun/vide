use crate::media::{ChapterInfo, TrackInfo};
use crossbeam_channel::Receiver;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaybackState {
    Empty,
    Loading,
    ReadyPaused,
    Playing,
    Seeking,
    Buffering,
    Ended,
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SeekMode {
    Keyframe,
    Accurate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepDirection {
    Forward,
    Backward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum VideoFitMode {
    #[default]
    Fit,
    Fill,
    Original,
}

#[derive(Debug, Clone)]
pub enum PlaybackCommand {
    Open {
        path: PathBuf,
        start_paused: bool,
        start_secs: Option<f64>,
    },
    Play,
    Pause,
    TogglePause,
    Stop,
    Seek {
        target_secs: f64,
        mode: SeekMode,
    },
    SeekRelative {
        delta_secs: f64,
        mode: SeekMode,
    },
    StepFrame(StepDirection),
    SetVolume(f64), // 0.0..=200.0
    SetMute(bool),
    SetRate(f64),
    SelectAudioTrack(Option<i64>),
    SelectSubtitleTrack(Option<i64>),
    AddExternalSubtitle(PathBuf),
    SetSubtitleDelay(f64),
    SetAudioDelay(f64),
    SetRepeat(Option<(f64, f64)>),
    SetRotation(i32),
    SetSubtitles {
        languages: String,
        size: u32,
        position: u32,
        outline: u32,
        background: bool,
    },
    SetBoost(bool),
    SetVideoFitMode(VideoFitMode),
    SetLoopFile(bool),
    SetHardwareDecode(bool),
}

#[derive(Debug, Clone)]
pub enum PlaybackEvent {
    Opened {
        path: PathBuf,
        title: String,
    },
    Position(f64),
    Duration(f64),
    StateChanged(PlaybackState),
    Buffering(bool),
    TracksChanged(Vec<TrackInfo>),
    ChaptersChanged(Vec<ChapterInfo>),
    VideoDimensions {
        width: u32,
        height: u32,
    },
    ActiveDecoder {
        hwdec: String,
        video_codec: String,
        audio_codec: String,
    },
    EndOfStream,
    Warning(String),
    Error(String),
}

#[derive(Debug, Clone)]
pub struct PlaybackSnapshot {
    pub state: PlaybackState,
    pub path: Option<PathBuf>,
    pub title: String,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub volume: f64,
    pub muted: bool,
    pub rate: f64,
    pub loop_file: bool,
    pub hwdec_enabled: bool,
    pub active_hwdec: String,
    pub video_codec: String,
    pub audio_codec: String,
    pub video_width: u32,
    pub video_height: u32,
    pub tracks: Vec<TrackInfo>,
    pub chapters: Vec<ChapterInfo>,
    pub subtitle_delay: f64,
    pub audio_delay: f64,
    pub fit_mode: VideoFitMode,
}

impl Default for PlaybackSnapshot {
    fn default() -> Self {
        Self {
            state: PlaybackState::Empty,
            path: None,
            title: String::new(),
            position_secs: 0.0,
            duration_secs: 0.0,
            volume: 100.0,
            muted: false,
            rate: 1.0,
            loop_file: false,
            hwdec_enabled: true,
            active_hwdec: String::new(),
            video_codec: String::new(),
            audio_codec: String::new(),
            video_width: 0,
            video_height: 0,
            tracks: Vec::new(),
            chapters: Vec::new(),
            subtitle_delay: 0.0,
            audio_delay: 0.0,
            fit_mode: VideoFitMode::Fit,
        }
    }
}

#[derive(Debug, Error)]
pub enum PlaybackError {
    #[error("playback backend unavailable: {0}")]
    BackendUnavailable(String),
    #[error("failed to execute playback command: {0}")]
    CommandFailed(String),
    #[error("media file not found: {0}")]
    FileNotFound(String),
}

/// Backend-neutral playback trait (Design Doc Section 10.1).
pub trait PlaybackBackend: Send + Sync {
    fn send(&self, cmd: PlaybackCommand) -> Result<(), PlaybackError>;
    fn snapshot(&self) -> PlaybackSnapshot;
    fn subscribe(&self) -> Receiver<PlaybackEvent>;
}
