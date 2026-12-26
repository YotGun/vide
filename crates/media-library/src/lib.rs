use media_core::{FileFingerprint, FrameIndex};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LibraryError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedPlaybackPosition {
    pub position_secs: f64,
    pub audio_track: Option<i64>,
    pub subtitle_track: Option<i64>,
    pub rate: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentItem {
    pub path: PathBuf,
    pub display_name: String,
    pub opened_at: i64,
}

fn default_skip_interval() -> u32 {
    10
}

/// Default window size when opening a video (matches the `Alt+1`..`Alt+4` zoom presets).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DefaultVideoSize {
    Half,
    Native,
    Double,
    #[default]
    AutoFit,
    /// Leave the window at the size it already has.
    Last,
}

/// Saved window placement persisted across sessions (Windows and Linux; macOS uses AppKit's
/// native `NSWindow` frame autosave in `UserDefaults`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedWindowPlacement {
    /// Normal (un-maximized) window top-left coordinate:
    /// - Windows: `WINDOWPLACEMENT.rcNormalPosition` in workspace coordinates.
    /// - Linux X11: outer window top-left in physical pixels.
    /// - Linux Wayland: `None` (the compositor owns global window coordinates).
    pub x: Option<i32>,
    pub y: Option<i32>,
    /// Normal (un-maximized) window dimensions:
    /// - Windows: `rcNormalPosition` width and height in workspace coordinates.
    /// - Linux: inner (client) width and height in physical pixels.
    pub width: u32,
    pub height: u32,
    /// Whether the window should reopen maximized.
    pub maximized: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct QuickExport {
    pub configured: bool,
    pub beside_source: bool,
    pub folder: PathBuf,
    pub pattern: String,
    pub custom: bool,
    pub quality: media_core::CustomSettings,
}

impl Default for QuickExport {
    fn default() -> Self {
        Self {
            configured: false,
            beside_source: true,
            folder: PathBuf::new(),
            pattern: "{name}_clip_{index:03}".into(),
            custom: false,
            quality: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub history: bool,
    pub remember_tracks: bool,
    pub pause_minimized: bool,
    pub progress_line: bool,
    pub pin_playing: bool,
    pub boost: bool,
    pub click_pause: bool,
    pub scroll_seek: bool,
    /// Show the controls only with the pointer on their part of the window.
    pub bar_area: bool,
    pub subtitles: String,
    pub font_size: u32,
    pub position: u32,
    pub outline: u32,
    pub background: bool,
    pub bindings: std::collections::BTreeMap<String, String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            history: true,
            remember_tracks: false,
            pause_minimized: false,
            progress_line: false,
            pin_playing: false,
            boost: false,
            click_pause: false,
            scroll_seek: false,
            bar_area: true,
            subtitles: String::new(),
            font_size: 55,
            position: 100,
            outline: 3,
            background: false,
            bindings: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Cuts {
    /// Written for versions before 0.5.0, which know named ranges only.
    pub ranges: Vec<(String, usize, usize)>,
    pub segments: Vec<SavedSegment>,
    /// Position of the segment that was being edited.
    pub active: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SavedSegment {
    #[serde(default)]
    pub name: Option<String>,
    pub first: usize,
    pub last: usize,
    #[serde(default = "default_true")]
    pub include: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub quick: QuickExport,
    #[serde(default)]
    pub preferences: Preferences,
    pub wrap_folder_navigation: bool,
    pub auto_advance_folder: bool,
    pub resume_on_arrow_nav: bool,
    pub hardware_decode: bool,
    pub volume: f64,
    #[serde(default)]
    pub muted: bool,
    #[serde(default = "default_skip_interval")]
    pub skip_interval_secs: u32,
    /// Keep the window locked to the video's aspect ratio (no black bars). Off lets the
    /// window be resized freely and leaves its size alone when a video opens.
    #[serde(default = "default_true")]
    pub lock_aspect_ratio: bool,
    /// Reopen files at their saved position. Off (the default) starts every file at 0.
    #[serde(default)]
    pub resume_playback: bool,
    /// Full re-encodes use the software encoders (x264/x265): smaller and better per bit,
    /// but slower than the hardware encoders used by default.
    #[serde(default)]
    pub quality_first_encoding: bool,
    /// MP4/MOV exports cut exactly without re-encoding, using an edit list.
    #[serde(default)]
    pub edit_list_cuts: bool,
    /// Repeat the current file forever (mpv `loop-file=inf`). Takes precedence over
    /// auto-play next, since a looping file never ends.
    #[serde(default)]
    pub loop_video: bool,
    /// Initial window zoom preset applied whenever a video opens.
    #[serde(default)]
    pub default_video_size: DefaultVideoSize,
}

fn default_true() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            quick: Default::default(),
            preferences: Default::default(),
            wrap_folder_navigation: false,
            auto_advance_folder: false,
            resume_on_arrow_nav: true,
            hardware_decode: true,
            volume: 100.0,
            muted: false,
            skip_interval_secs: default_skip_interval(),
            lock_aspect_ratio: true,
            resume_playback: false,
            quality_first_encoding: false,
            edit_list_cuts: false,
            loop_video: false,
            default_video_size: DefaultVideoSize::AutoFit,
        }
    }
}

/// SQLite-backed local app state (Design Doc Section 11).
pub struct MediaLibrary {
    conn: Connection,
}

impl MediaLibrary {
    pub fn open_default() -> Result<Self, LibraryError> {
        let db_path = default_db_path()?;
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Self::open(&db_path)
    }

    pub fn open(path: &Path) -> Result<Self, LibraryError> {
        let conn = Connection::open(path)?;
        // vide writes from a background thread while the UI thread reads; wait for the other
        // connection instead of failing with SQLITE_BUSY.
        conn.busy_timeout(std::time::Duration::from_secs(3))?;
        let lib = Self { conn };
        lib.init_schema()?;
        Ok(lib)
    }

    pub fn open_in_memory() -> Result<Self, LibraryError> {
        let conn = Connection::open_in_memory()?;
        let lib = Self { conn };
        lib.init_schema()?;
        Ok(lib)
    }

    fn init_schema(&self) -> Result<(), LibraryError> {
        self.conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS media_items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                canonical_path TEXT NOT NULL UNIQUE,
                display_name TEXT NOT NULL,
                size INTEGER NOT NULL DEFAULT 0,
                modified_secs INTEGER NOT NULL DEFAULT 0,
                duration_us INTEGER,
                container TEXT
            );

            CREATE TABLE IF NOT EXISTS playback_positions (
                media_id INTEGER PRIMARY KEY REFERENCES media_items(id) ON DELETE CASCADE,
                position_secs REAL NOT NULL,
                audio_track INTEGER,
                subtitle_track INTEGER,
                rate REAL NOT NULL DEFAULT 1.0,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS recent_items (
                media_id INTEGER PRIMARY KEY REFERENCES media_items(id) ON DELETE CASCADE,
                opened_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS frame_indexes (
                media_id INTEGER PRIMARY KEY REFERENCES media_items(id) ON DELETE CASCADE,
                file_size INTEGER NOT NULL,
                modified_secs INTEGER NOT NULL,
                reliable INTEGER NOT NULL,
                index_json TEXT NOT NULL,
                built_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS clip_state (
                path TEXT PRIMARY KEY,
                size INTEGER NOT NULL,
                modified INTEGER NOT NULL,
                cuts TEXT,
                peaks BLOB
            );

            CREATE TABLE IF NOT EXISTS export_jobs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                input_path TEXT NOT NULL,
                output_path TEXT NOT NULL,
                mode TEXT NOT NULL,
                status TEXT NOT NULL,
                error_summary TEXT,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            "#,
        )?;
        Ok(())
    }

    fn upsert_media_item(&self, path: &Path) -> Result<i64, LibraryError> {
        let key = canonical_string(path);
        let display_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| key.clone());
        let fp = FileFingerprint::from_path(path).unwrap_or(FileFingerprint {
            size: 0,
            modified_unix_secs: 0,
        });

        self.conn.execute(
            r#"
            INSERT INTO media_items (canonical_path, display_name, size, modified_secs)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(canonical_path) DO UPDATE SET
                display_name = excluded.display_name,
                size = excluded.size,
                modified_secs = excluded.modified_secs
            "#,
            params![key, display_name, fp.size as i64, fp.modified_unix_secs],
        )?;

        let id: i64 = self.conn.query_row(
            "SELECT id FROM media_items WHERE canonical_path = ?1",
            params![key],
            |row| row.get(0),
        )?;
        Ok(id)
    }

    pub fn record_recent(&self, path: &Path) -> Result<(), LibraryError> {
        let id = self.upsert_media_item(path)?;
        let now = unix_now();
        self.conn.execute(
            r#"
            INSERT INTO recent_items (media_id, opened_at) VALUES (?1, ?2)
            ON CONFLICT(media_id) DO UPDATE SET opened_at = excluded.opened_at
            "#,
            params![id, now],
        )?;
        Ok(())
    }

    pub fn recent_files(&self, limit: usize) -> Result<Vec<RecentItem>, LibraryError> {
        let mut stmt = self.conn.prepare(
            r#"
            SELECT m.canonical_path, m.display_name, r.opened_at
            FROM recent_items r
            JOIN media_items m ON m.id = r.media_id
            ORDER BY r.opened_at DESC
            LIMIT ?1
            "#,
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            let path: String = row.get(0)?;
            let display_name: String = row.get(1)?;
            let opened_at: i64 = row.get(2)?;
            Ok(RecentItem {
                path: PathBuf::from(strip_verbatim_prefix(&path)),
                display_name,
                opened_at,
            })
        })?;
        let mut out = Vec::new();
        for r in rows.flatten() {
            if r.path.exists() {
                out.push(r);
            }
        }
        Ok(out)
    }

    pub fn clear_recent_files(&self) -> Result<(), LibraryError> {
        self.conn.execute("DELETE FROM recent_items", [])?;
        Ok(())
    }

    pub fn save_position(
        &self,
        path: &Path,
        pos: &SavedPlaybackPosition,
    ) -> Result<(), LibraryError> {
        let id = self.upsert_media_item(path)?;
        let now = unix_now();
        self.conn.execute(
            r#"
            INSERT INTO playback_positions (media_id, position_secs, audio_track, subtitle_track, rate, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(media_id) DO UPDATE SET
                position_secs = excluded.position_secs,
                audio_track = excluded.audio_track,
                subtitle_track = excluded.subtitle_track,
                rate = excluded.rate,
                updated_at = excluded.updated_at
            "#,
            params![
                id,
                pos.position_secs,
                pos.audio_track,
                pos.subtitle_track,
                pos.rate,
                now
            ],
        )?;
        Ok(())
    }

    pub fn load_position(
        &self,
        path: &Path,
    ) -> Result<Option<SavedPlaybackPosition>, LibraryError> {
        let key = canonical_string(path);
        let res = self
            .conn
            .query_row(
                r#"
                SELECT p.position_secs, p.audio_track, p.subtitle_track, p.rate
                FROM playback_positions p
                JOIN media_items m ON m.id = p.media_id
                WHERE m.canonical_path = ?1
                "#,
                params![key],
                |row| {
                    Ok(SavedPlaybackPosition {
                        position_secs: row.get(0)?,
                        audio_track: row.get(1)?,
                        subtitle_track: row.get(2)?,
                        rate: row.get(3)?,
                    })
                },
            )
            .optional()?;
        Ok(res)
    }

    /// Indexes of MP4 files used to be stored as well. Those are read faster from the files, and
    /// were most of the database.
    pub fn drop_old_frame_indexes(&self) -> Result<(), LibraryError> {
        let version = "PRAGMA user_version";
        if self.conn.query_row(version, [], |r| r.get::<_, i64>(0))? == 0 {
            self.conn
                .execute_batch("DELETE FROM frame_indexes; VACUUM; PRAGMA user_version = 1;")?;
        }
        Ok(())
    }

    pub fn cache_frame_index(
        &self,
        path: &Path,
        fingerprint: FileFingerprint,
        index: &FrameIndex,
    ) -> Result<(), LibraryError> {
        let id = self.upsert_media_item(path)?;
        // Binary blob (the column keeps its old name; SQLite columns are untyped).
        let blob = index.to_cache_bytes();
        let now = unix_now();
        self.conn.execute(
            r#"
            INSERT INTO frame_indexes (media_id, file_size, modified_secs, reliable, index_json, built_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(media_id) DO UPDATE SET
                file_size = excluded.file_size,
                modified_secs = excluded.modified_secs,
                reliable = excluded.reliable,
                index_json = excluded.index_json,
                built_at = excluded.built_at
            "#,
            params![
                id,
                fingerprint.size as i64,
                fingerprint.modified_unix_secs,
                if index.reliable { 1 } else { 0 },
                blob,
                now
            ],
        )?;
        Ok(())
    }

    pub fn load_frame_index(
        &self,
        path: &Path,
        fingerprint: FileFingerprint,
    ) -> Result<Option<FrameIndex>, LibraryError> {
        let key = canonical_string(path);
        let row: Option<(i64, i64, rusqlite::types::Value)> = self
            .conn
            .query_row(
                r#"
                SELECT f.file_size, f.modified_secs, f.index_json
                FROM frame_indexes f
                JOIN media_items m ON m.id = f.media_id
                WHERE m.canonical_path = ?1
                "#,
                params![key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;

        let Some((size, mtime, data)) = row else {
            return Ok(None);
        };
        if size as u64 != fingerprint.size || mtime != fingerprint.modified_unix_secs {
            return Ok(None);
        }
        let parsed: FrameIndex = match data {
            rusqlite::types::Value::Blob(bytes) => match FrameIndex::from_cache_bytes(&bytes) {
                Some(idx) => idx,
                None => return Ok(None),
            },
            // Caches written before the binary format.
            rusqlite::types::Value::Text(json) => serde_json::from_str(&json)?,
            _ => return Ok(None),
        };
        // Version 4 leaves out frames an MP4 edit list hides. Version 3 corrected keyframe
        // flags. Version 2 stored the packet size in that column.
        if parsed.version < media_core::FRAME_INDEX_VERSION {
            return Ok(None);
        }
        Ok(Some(parsed))
    }

    pub fn record_export_job(
        &self,
        input: &Path,
        output: &Path,
        mode: &str,
        status: &str,
        error_summary: Option<&str>,
    ) -> Result<(), LibraryError> {
        self.conn.execute(
            r#"
            INSERT INTO export_jobs (input_path, output_path, mode, status, error_summary, created_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            "#,
            params![
                input.to_string_lossy(),
                output.to_string_lossy(),
                mode,
                status,
                error_summary,
                unix_now()
            ],
        )?;
        Ok(())
    }

    pub fn save_clip_state(
        &self,
        path: &Path,
        fp: FileFingerprint,
        cuts: Option<&Cuts>,
        peaks: Option<&[u8]>,
    ) -> Result<(), LibraryError> {
        let json = cuts.map(serde_json::to_string).transpose()?;
        self.conn.execute(
            "INSERT INTO clip_state(path,size,modified,cuts,peaks) VALUES(?1,?2,?3,?4,?5)
            ON CONFLICT(path) DO UPDATE SET
            cuts=COALESCE(excluded.cuts, CASE WHEN size=?2 AND modified=?3 THEN cuts END),
            peaks=COALESCE(excluded.peaks, CASE WHEN size=?2 AND modified=?3 THEN peaks END),
            size=?2,modified=?3",
            params![
                canonical_string(path),
                fp.size,
                fp.modified_unix_secs,
                json,
                peaks
            ],
        )?;
        Ok(())
    }

    pub fn load_cuts(&self, path: &Path, fp: FileFingerprint) -> Option<Cuts> {
        let json: String = self
            .conn
            .query_row(
                "SELECT cuts FROM clip_state WHERE path=?1 AND size=?2 AND modified=?3",
                params![canonical_string(path), fp.size, fp.modified_unix_secs],
                |row| row.get(0),
            )
            .ok()?;
        serde_json::from_str(&json).ok()
    }

    pub fn load_waveform(&self, path: &Path, fp: FileFingerprint) -> Option<Vec<u8>> {
        self.conn
            .query_row(
                "SELECT peaks FROM clip_state WHERE path=?1 AND size=?2 AND modified=?3",
                params![canonical_string(path), fp.size, fp.modified_unix_secs],
                |row| row.get(0),
            )
            .ok()
    }

    pub fn load_settings(&self) -> AppSettings {
        let row: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'app_settings_v1'",
                [],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        row.and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<(), LibraryError> {
        let json = serde_json::to_string(settings)?;
        self.conn.execute(
            r#"
            INSERT INTO settings (key, value) VALUES ('app_settings_v1', ?1)
            ON CONFLICT(key) DO UPDATE SET value = excluded.value
            "#,
            params![json],
        )?;
        Ok(())
    }

    pub fn load_cached_encoders(&self) -> Option<Vec<String>> {
        let row: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'hw_encoders_cache_v4'",
                [],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        row.and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn save_cached_encoders(&self, encoders: &[String]) -> Result<(), LibraryError> {
        let json = serde_json::to_string(encoders)?;
        self.conn.execute(
            r#"
            INSERT INTO settings (key, value) VALUES ('hw_encoders_cache_v4', ?1)
            ON CONFLICT(key) DO UPDATE SET value = excluded.value
            "#,
            params![json],
        )?;
        Ok(())
    }

    pub fn load_window_placement(&self) -> Option<SavedWindowPlacement> {
        let row: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'window_placement_v1'",
                [],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        row.and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn save_window_placement(
        &self,
        placement: SavedWindowPlacement,
    ) -> Result<(), LibraryError> {
        let json = serde_json::to_string(&placement)?;
        self.conn.execute(
            r#"
            INSERT INTO settings (key, value) VALUES ('window_placement_v1', ?1)
            ON CONFLICT(key) DO UPDATE SET value = excluded.value
            "#,
            params![json],
        )?;
        Ok(())
    }
}

/// vide's per-user data directory (database, frame-index cache, logs).
pub fn data_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("com", "vide", "vide").map(|p| p.data_local_dir().to_path_buf())
}

fn default_db_path() -> Result<PathBuf, LibraryError> {
    Ok(data_dir()
        .map(|d| d.join("vide.sqlite"))
        .unwrap_or_else(|| PathBuf::from("vide.sqlite")))
}

fn canonical_string(path: &Path) -> String {
    let raw = std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned();
    strip_verbatim_prefix(&raw)
}

fn strip_verbatim_prefix(s: &str) -> String {
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.to_string()
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use media_core::{FrameEntry, Rational};

    fn index(n: i64) -> FrameIndex {
        FrameIndex {
            time_base: Rational { num: 1, den: 90000 },
            start_time: Some(132000),
            entries: (0..n)
                .map(|i| FrameEntry {
                    pts: 132000 + i * 3000,
                    duration: Some(3000),
                    keyframe: i % 30 == 0,
                    size: 1000 + i as u32,
                })
                .collect(),
            has_reordering: true,
            reliable: true,
            version: media_core::FRAME_INDEX_VERSION,
        }
    }

    #[test]
    fn quick_export_saved_before_the_fast_switch_still_loads() {
        let old = r#"{"configured":true,"beside_source":false,"folder":"clips","pattern":"{name}",
            "custom":true,"quality":{"preset":"Target","fps":30,"resolution":720,"target_kb":8000}}"#;
        let q: QuickExport = serde_json::from_str(old).unwrap();
        assert!(q.configured && q.custom && !q.quality.fast);
        assert_eq!((q.quality.target_kb, q.quality.fps), (8000, 30));
    }

    #[test]
    fn frame_index_cache_round_trips_and_reads_legacy_json() {
        let lib = MediaLibrary::open_in_memory().unwrap();
        let path = Path::new("/nonexistent/clip.ts");
        let fp = FileFingerprint {
            size: 10,
            modified_unix_secs: 20,
        };
        let idx = index(500);
        lib.cache_frame_index(path, fp, &idx).unwrap();
        let back = lib.load_frame_index(path, fp).unwrap().unwrap();
        assert_eq!(back.entries, idx.entries);
        // A changed file misses the cache.
        let other = FileFingerprint {
            size: 11,
            modified_unix_secs: 20,
        };
        assert!(lib.load_frame_index(path, other).unwrap().is_none());
        // Rows written by older builds hold JSON text.
        lib.conn
            .execute(
                "UPDATE frame_indexes SET index_json = ?1",
                params![serde_json::to_string(&idx).unwrap()],
            )
            .unwrap();
        let legacy = lib.load_frame_index(path, fp).unwrap().unwrap();
        assert_eq!(legacy.entries, idx.entries);

        // Indexes of older versions go once. Newer ones stay.
        lib.drop_old_frame_indexes().unwrap();
        assert!(lib.load_frame_index(path, fp).unwrap().is_none());
        lib.cache_frame_index(path, fp, &idx).unwrap();
        lib.drop_old_frame_indexes().unwrap();
        assert!(lib.load_frame_index(path, fp).unwrap().is_some());
    }

    #[test]
    fn clip_cache_updates_independently_and_rejects_replaced_sources() {
        let lib = MediaLibrary::open_in_memory().unwrap();
        let path = Path::new("東京.mp4");
        let fp = FileFingerprint {
            size: 140,
            modified_unix_secs: 2,
        };
        let new = FileFingerprint {
            modified_unix_secs: 3,
            ..fp
        };
        // Older databases may include active marks. Load named ranges only.
        let cuts: Cuts =
            serde_json::from_str(r#"{"marks":[9,9],"ranges":[["opening",10,99]]}"#).unwrap();
        assert_eq!(cuts.ranges, vec![("opening".into(), 10, 99)]);
        assert!(!serde_json::to_string(&cuts).unwrap().contains("marks"));
        lib.save_clip_state(path, fp, Some(&cuts), None).unwrap();
        lib.save_clip_state(path, fp, None, Some(&[1, 245, 3]))
            .unwrap();
        let loaded = lib.load_cuts(path, fp).unwrap();
        assert_eq!(loaded.ranges, cuts.ranges);
        assert_eq!(lib.load_waveform(path, fp).unwrap(), [1, 245, 3]);
        assert!(lib.load_waveform(path, new).is_none());
        lib.save_clip_state(path, new, Some(&cuts), None).unwrap();
        assert!(lib.load_cuts(path, fp).is_none());
        assert!(lib.load_waveform(path, new).is_none());
    }

    #[test]
    fn window_placement_round_trips() {
        let lib = MediaLibrary::open_in_memory().unwrap();
        assert_eq!(lib.load_window_placement(), None);

        let p = SavedWindowPlacement {
            x: Some(2600),
            y: Some(180),
            width: 1240,
            height: 720,
            maximized: true,
        };
        lib.save_window_placement(p).unwrap();
        assert_eq!(lib.load_window_placement(), Some(p));

        // Wayland-style placement without coordinates.
        let wayland = SavedWindowPlacement {
            x: None,
            y: None,
            width: 1400,
            height: 820,
            maximized: false,
        };
        lib.save_window_placement(wayland).unwrap();
        assert_eq!(lib.load_window_placement(), Some(wayland));
    }
}
