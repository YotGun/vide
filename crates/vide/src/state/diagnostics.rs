use super::*;
use media_core::{TrackInfo, TrackKind, media::StreamDetails, time::format_micros_hms_ms};
use std::fmt::Write;

pub struct Section {
    pub title: String,
    pub rows: Vec<(&'static str, String)>,
}

impl Section {
    fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            rows: vec![],
        }
    }
    fn row(&mut self, label: &'static str, value: impl Into<String>) {
        let text = value.into();
        if !text.trim().is_empty() {
            self.rows.push((label, text.replace(['\r', '\n'], " ")));
        }
    }
}

fn size(bytes: u64) -> String {
    let mut n = bytes as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB"] {
        if n < 1024. || unit == "TiB" {
            return if unit == "B" {
                format!("{bytes} B")
            } else {
                format!("{n:.3} {unit}")
            };
        }
        n /= 1024.;
    }
    unreachable!()
}

fn rate(bps: u64) -> String {
    format!("{:.2} kb/s", bps as f64 / 1000.)
}

fn track_section(
    kind: TrackKind,
    track: Option<&TrackInfo>,
    stream: Option<&StreamDetails>,
    vfr: bool,
) -> Section {
    let title = match kind {
        TrackKind::Video if stream.is_some_and(|s| s.cover) => "Cover art",
        TrackKind::Video => "Video",
        TrackKind::Audio => "Audio",
        TrackKind::Subtitle => "Subtitles",
    };
    let mut section = Section::new(title);
    let mut ids = vec![];
    if let Some(t) = track {
        ids.push(format!("ID {}", t.id));
    }
    if let Some(id) = stream
        .and_then(|s| s.demux_id)
        .or_else(|| track.and_then(|t| t.demux_id))
    {
        ids.push(format!("Demuxer ID {id}"));
    }
    if let Some(index) = stream
        .map(|s| s.index)
        .or_else(|| track.and_then(|t| t.ff_index))
    {
        ids.push(format!("FFmpeg index {index}"));
    }
    section.row("Track", ids.join("     "));
    let mut flags = vec![];
    if track.is_some_and(|t| t.selected) {
        flags.push("Selected");
    }
    if track.is_some_and(|t| t.is_default) || stream.is_some_and(|s| s.is_default) {
        flags.push("Default");
    }
    if track.is_some_and(|t| t.is_forced) || stream.is_some_and(|s| s.is_forced) {
        flags.push("Forced");
    }
    if track.is_some_and(|t| t.external) {
        flags.push("External");
    }
    section.row("Flags", flags.join("  /  "));
    if let Some(t) = stream
        .and_then(|s| s.title.as_deref())
        .or_else(|| track.and_then(|t| t.title.as_deref()))
    {
        section.row("Title", t);
    }
    if let Some(lang) = stream
        .and_then(|s| s.language.as_deref())
        .or_else(|| track.and_then(|t| t.lang.as_deref()))
        .filter(|l| *l != "und")
    {
        section.row("Language", lang.to_uppercase());
    }
    if let Some(s) = stream {
        let mut codec = s.codec.clone();
        if let Some(profile) = &s.profile {
            let _ = write!(codec, " [{profile}]");
        }
        section.row("Codec", codec);
        if let Some(b) = s.bitrate {
            section.row("Bitrate", rate(b));
        }
        if let Some((w, h)) = s.resolution {
            section.row("Resolution", format!("{w} × {h}"));
        }
        if let Some(r) = s.fps.filter(|_| kind == TrackKind::Video && !s.cover) {
            let fps = format!("{r:.3}");
            let fps = fps.trim_end_matches('0').trim_end_matches('.');
            section.row(
                "Frame rate",
                format!("{fps} fps{}", if vfr { "  /  Variable" } else { "" }),
            );
        }
        if let Some(aspect) = s.pixel_aspect.as_deref().filter(|a| *a != "0:1") {
            section.row("Pixel aspect", aspect);
        }
        if let Some(format) = &s.pixel_format {
            section.row("Pixel format", format);
        }
        if let Some(n) = s.channels {
            section.row("Channels", n.to_string());
        }
        if let Some(layout) = &s.layout {
            section.row("Channel layout", layout);
        }
        if let Some(hz) = s.sample_rate {
            section.row("Sample rate", format!("{hz} Hz"));
        }
    } else if let Some(codec) = track.and_then(|t| t.codec.as_deref()) {
        section.row("Codec", codec);
    }
    section
}

impl AppState {
    pub(super) fn load_ffmpeg_version(&mut self) {
        if self.player.ffmpeg_version.is_some() {
            return;
        }
        let Some(ff) = self.tools.ffmpeg.clone() else {
            return;
        };
        self.player.ffmpeg_version = Some("Checking…".into());
        let tx = self.bg_tx.clone();
        let wake = self.wakeup.clone();
        std::thread::spawn(move || {
            let version = ffmpeg_worker::discovery::ffmpeg_version(&ff)
                .unwrap_or_else(|| "Unavailable".into());
            let _ = tx.send(BgMessage::FfmpegVersion(version));
            wake();
        });
    }

    pub fn diagnostics(&self) -> Vec<Section> {
        let probe = self.current_probe.as_ref();
        let snap = &self.snapshot;
        let mut file = Section::new("File");
        if let Some(name) = snap.path.as_ref().and_then(|p| p.file_name()) {
            file.row("Name", name.to_string_lossy());
        }
        let duration = probe
            .and_then(|p| p.duration_us)
            .unwrap_or((snap.duration_secs * 1e6).round() as i64);
        if duration > 0 {
            file.row("Duration", format_micros_hms_ms(duration));
        }
        if let Some(fp) = self.current_fingerprint {
            file.row("Size", size(fp.size));
        }
        if let Some(p) = probe {
            file.row("Format", p.format_name.replace(',', ", "));
        }
        if let Some(b) = probe.and_then(|p| p.bit_rate).or_else(|| {
            self.current_fingerprint
                .filter(|_| duration > 0)
                .map(|fp| (fp.size as f64 * 8e6 / duration as f64) as u64)
        }) {
            file.row("Bitrate", rate(b));
        }
        let mut sections = vec![file];
        let streams = probe.map_or(&[][..], |p| p.streams.as_slice());
        for kind in [TrackKind::Video, TrackKind::Audio, TrackKind::Subtitle] {
            let tracks: Vec<_> = snap
                .tracks
                .iter()
                .filter(|t| t.kind == kind && !t.external)
                .collect();
            let mut matched = vec![false; tracks.len()];
            for s in streams.iter().filter(|s| s.kind == kind) {
                let track = tracks
                    .iter()
                    .position(|t| t.ff_index == Some(s.index))
                    .or_else(|| {
                        tracks
                            .iter()
                            .enumerate()
                            .position(|(i, t)| !matched[i] && t.ff_index.is_none())
                    });
                let track = track.map(|i| {
                    matched[i] = true;
                    tracks[i]
                });
                let vfr = probe.is_some_and(|p| {
                    p.is_vfr && p.video.as_ref().is_some_and(|v| v.index == s.index)
                });
                sections.push(track_section(kind, track, Some(s), vfr));
            }
            for t in tracks
                .into_iter()
                .zip(matched)
                .filter_map(|(t, used)| (!used).then_some(t))
                .chain(snap.tracks.iter().filter(|t| t.kind == kind && t.external))
            {
                sections.push(track_section(kind, Some(t), None, false));
            }
        }
        let mut sys = Section::new("Playback & system");
        sys.row("vide", env!("CARGO_PKG_VERSION"));
        sys.row(
            "System",
            format!("{}  /  {}", std::env::consts::OS, std::env::consts::ARCH),
        );
        if let Some(b) = &self.backend {
            sys.row("Playback", b.api_version());
        }
        if snap.video_width > 0 {
            let size = format!("{} × {}", snap.video_width, snap.video_height);
            sys.row(
                "Video",
                if snap.video_codec.trim().is_empty() {
                    size
                } else {
                    format!("{}  /  {size}", snap.video_codec)
                },
            );
            sys.row(
                "Decoder",
                match snap.active_hwdec.as_str() {
                    "" | "no" => "Software",
                    hw => hw,
                },
            );
        }
        sys.row("Audio", &snap.audio_codec);
        sys.row(
            "Frame index",
            if let Some(idx) = &self.current_index {
                format!(
                    "{} frames  /  {}{}",
                    idx.len(),
                    if idx.reliable {
                        "Verified"
                    } else {
                        "Unreliable"
                    },
                    if idx.has_reordering {
                        "  /  Reordered"
                    } else {
                        ""
                    }
                )
            } else if self.indexing_in_progress {
                "Indexing…".into()
            } else {
                "Unavailable".into()
            },
        );
        sys.row(
            "FFmpeg",
            self.player
                .ffmpeg_version
                .as_deref()
                .unwrap_or("Unavailable")
                .trim_start_matches("ffmpeg version ")
                .split(" Copyright")
                .next()
                .unwrap_or_default(),
        );
        let hw = self
            .available_hw_encoders
            .iter()
            .map(|s| s.split('@').next().unwrap_or(s))
            .collect::<Vec<_>>()
            .join(", ");
        sys.row(
            "HW encoders",
            if self.probing_encoders {
                "Checking…"
            } else if hw.is_empty() {
                "None detected"
            } else {
                &hw
            },
        );
        sections.push(sys);
        sections
    }

    pub fn build_diagnostics_text(&self) -> String {
        let mut text = String::new();
        for section in self.diagnostics() {
            let _ = writeln!(text, "[{}]", section.title);
            for (label, value) in section.rows {
                let _ = writeln!(text, "{label}: {value}");
            }
            text.push('\n');
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_subtitles_are_not_merged_with_internal_tracks() {
        let mut state = AppState::for_ui_test();
        state.snapshot.path = Some(PathBuf::from("private/film.mkv"));
        let sub = TrackInfo {
            id: 1,
            kind: TrackKind::Subtitle,
            ff_index: Some(0),
            demux_id: None,
            title: Some("Commentary".into()),
            codec: Some("ass".into()),
            lang: Some("fr".into()),
            selected: false,
            is_default: true,
            is_forced: false,
            external: false,
        };
        state.snapshot.tracks = vec![
            sub.clone(),
            TrackInfo {
                id: 2,
                title: Some("Alternate".into()),
                external: true,
                selected: true,
                is_default: false,
                is_forced: true,
                ..sub
            },
        ];
        let text = state.build_diagnostics_text();
        assert_eq!(text.matches("[Subtitles]").count(), 2);
        assert!(text.contains("Selected  /  Forced  /  External"));
        assert!(text.contains("Title: Commentary"));
        assert!(text.contains("Title: Alternate"));
        assert!(!text.contains("private"));
        // The codec isn't always known.
        state.snapshot.video_width = 1920;
        state.snapshot.video_height = 1080;
        state.snapshot.video_codec = String::new();
        let text = state.build_diagnostics_text();
        assert!(text.contains("Video: 1920 × 1080"), "{text}");
    }
}
