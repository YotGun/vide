# vide

A fast Windows-first (cross-platform-ready) Rust media viewer with an IINA-inspired borderless translucent UI, Movies & TV folder edge navigation, and frame-exact video trimming.

## Architecture

Workspace layout following the Technical Design Document (v2):

- `crates/media-core` — Rational timestamps (`Rational`, `MediaTimestamp`), `FrameIndex`, `TrimSelection`, `ExportPlan`, `PlaybackBackend` trait, and capability/encoder tables.
- `crates/media-index` — Streaming `ffprobe` video packet indexer and stream metadata prober.
- `crates/navigation` — `FolderContext` with Explorer-style natural sorting (`clip2` before `clip10`) and debounced live folder watching (`notify`).
- `crates/media-library` — SQLite local state (`rusqlite` bundled): resume positions, recent files, cached frame indexes, export job history, and settings.
- `crates/ffmpeg-worker` — Auto export ladder (`Copy` → `Smart Render` → `Full` HW/SW, plus opt-in `Snap`), direct argument-array `ffmpeg` spawning (no shell), `-progress pipe:1` parsing, post-export verification, and frame-identity round-trip verification.
- `crates/playback-mpv` — Dynamic `libmpv` loader (`libloading`) implementing `PlaybackBackend` with OpenGL FBO rendering and D3D11VA hardware decoding (`auto-copy`).
- `crates/vide` — Borderless frameless `winit` + OpenGL + `egui` desktop app with transparent top-right window controls, IINA-style floating bottom OSC pill, left/right folder edge arrows, and inline Trim mode.
- `resources/` — `encoders.toml` and `codec-capabilities.toml`.

## Running

Ensure `libmpv-2.dll`, `ffmpeg.exe`, and `ffprobe.exe` are placed in `runtime/` (or next to the built `vide.exe` / in `PATH`):

```powershell
cargo run --release -- "path\to\video.mp4"
```

## Testing

Runs unit tests (rational time, copy eligibility, natural sort, folder bounds) and the **frame-identity round-trip test** (Copy, Smart Render, Full Re-encode, and single-frame edge case):

```powershell
cargo test --workspace
```

## Keyboard Shortcuts

| Action | Key |
| --- | --- |
| Play / Pause | `Space` / Click video |
| Seek ±5 s | `Left` / `Right` |
| Seek ±30 s | `Shift + Left` / `Shift + Right` |
| Step 1 frame back / forward | `,` / `.` (or `Left` / `Right` while paused in Trim mode) |
| Volume ±5% | `Up` / `Down` / Mouse wheel |
| Mute | `M` |
| Fullscreen | `F` / Double-click video |
| Toggle Subtitles | `V` |
| Open File | `Ctrl + O` |
| Toggle Trim Mode | `T` |
| Set In / Out point | `I` / `O` |
| Save Trimmed Clip | `Ctrl + E` |
| Previous / Next file in folder | `Page Up` / `Page Down` / Edge arrows / Media keys |
| Close popover / Exit Trim / Exit Fullscreen | `Esc` |
