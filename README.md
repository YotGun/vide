<div align="center">

<img src="docs/assets/logo.png" alt="vide logo" width="128" />

# vide

**A fast, borderless native Rust desktop media viewer with video trimming.**

[![Rust](https://img.shields.io/badge/Rust-2024%20Edition-000000?style=flat-square&logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11-2D81FF?style=flat-square)](#download)
[![Releases](https://img.shields.io/github/v/release/YotGun/vide?style=flat-square&label=Release&color=2D81FF)](https://github.com/YotGun/vide/releases)
[![License](https://img.shields.io/badge/License-GPL--2.0--or--later-F2F1EE?style=flat-square)](#license)

</div>

---

## Overview

`vide` is built for instant everyday media viewing and quick, video clipping. Combining the functionality of Windows Movies & TV with fast native Rust + OpenGL performance and a sharp, high-contrast dark interface inspired by [ArtCraft](https://getartcraft.com/), [IINA](https://iina.io/), [WALLHACK](https://wallhack.com/), and [Nothing](https://nothing.tech/).

Unlike basic trimmers that cut loosely at the nearest keyframe, `vide` indexes packet presentation timestamps using exact rational math (`i128`) and executes a lossless **Copy → Smart Render → Native Encode** ladder so exported clips start and end on the exact frame shown on screen.

---

## Download

Prebuilt Windows binaries are published on the [GitHub Releases](https://github.com/YotGun/vide/releases) page.

- **Windows Installer (`.exe`)**: Standard installer with Start Menu shortcut, uninstaller, and video file associations.
- **Portable (`.zip`)**: Extract anywhere and run `vide.exe` (includes `libmpv-2.dll`, `ffmpeg.exe`, and `ffprobe.exe`).
- **Build from source**: Follow the [Building from Source](#building-from-source) instructions below.

---

## Key Features

- **Borderless, Aspect-Locked Window** — Zero title bar, zero window borders, sharp 90° edges, zero white startup flash, transparent flush top-right window controls, invisible 6 px edge resize zones, smooth atomic maximized↔fullscreen transitions, and DPI-aware Win32 `WM_SIZING` aspect-ratio locking so resizing never introduces black bars.
- **High-Performance Native Playback** — Powered by `libmpv` rendering into a decoupled offscreen OpenGL FBO (`VideoFbo`) with event-driven frame pacing (near-zero idle CPU/GPU), ~10 ms instant click-to-seek, and velocity-aware adaptive scrubbing with automatic exact-frame refinement.
- **Tactile Editorial HUD** — Sharp monochrome surfaces, crisp cobalt accents, ArtCraft white-hover button inversions, subtle delayed (750 ms) monospace tooltips, smooth enter/exit animations across overlays, and click-anywhere-to-hide playback controls that fade back in on mouse movement.
- **Effortless Folder Navigation** — Opening any video automatically indexes sibling media files in natural Windows Explorer order (`clip2.mp4` before `clip10.mp4`) with live folder watching. Side navigation arrows stay hidden until opening/switching files or approaching the screen edges.
- **Frame-Exact Inline Trimming** — Press `T` (or click the scissors icon) to morph smoothly into the precision Trim timeline with single-frame stepping (`,` / `.`), `SET IN` / `SET OUT` markers (`I` / `O`), live handle timestamp readouts, and per-file session trim memory.
- **3-Mode Export Sheet (`NATIVE` | `CUSTOM` | `GIF`)**
  - **Native**: Exact frame cut. Lossless stream copy when the cut lands on keyframe boundaries, smart-render for H.264 (re-encode only the open GOP ends, copy the middle), otherwise a constant-quality re-encode (x264/x265 CRF, NVENC CQ, AMD QVBR, Intel ICQ) with software fallback. Original audio is kept when the container can hold it. The size estimate uses the packets in the selection, not the whole file's average bitrate.
  - **Custom**: Constant-quality `NATIVE`, `HIGH`, `MEDIUM`, and `LOW` presets (not a bitrate target); explicit codec selection (`AUTO`, `H.264`, `H.265`, `AV1`, `VP9`) with hardware acceleration (`NVENC`, `QSV`, `AMF`, `MediaFoundation`) + software fallbacks; resolution caps (`Original`, `1080p`, `720p`, `480p`); container formats (`Source`, `MP4`, `MKV`, `MOV`, `WEBM`); optional original audio passthrough; and a live size estimate.
  - **GIF**: Two-pass `palettegen` + `paletteuse` export with customizable FPS, width, palette color count, dithering (`Floyd`, `Sierra`, `Bayer`, `None`), and looping.
- **Inline Video Renaming & Persistence** — Click any playing video's title in the HUD to smoothly reveal an inline rename field that safely renames the file on disk (releasing and restoring the Windows `libmpv` handle automatically). Resume positions, recent files, cached frame indexes, and hardware encoder probes persist in a local SQLite database.

---

## Screenshots

### Main Menu
![vide main menu](docs/screenshots/main-menu.png)

### Borderless Playback
![vide playback HUD](docs/screenshots/playback.png)

### Frame-Exact Trim Timeline
![vide trim mode](docs/screenshots/trim-mode.png)

### 3-Mode Export Sheet (`NATIVE` | `CUSTOM` | `GIF`)
![vide export sheet](docs/screenshots/export-sheet.png)

---

## Controls & Shortcuts

| Action | Shortcut / Gesture |
| --- | --- |
| Toggle HUD visibility | Single-click video (move mouse to reveal again) |
| Drag borderless window | Click and drag video or top strip |
| Toggle Fullscreen | `F` or Double-click video |
| Play / Pause | `Space` |
| Seek ±5 s / ±30 s | `Left` / `Right` (`Shift` for ±30 s) |
| Step frame backward / forward | `,` / `.` (or `Left` / `Right` while paused in Trim mode) |
| Volume / Mute | `Up` / `Down`, Mouse Wheel / `M` |
| Previous / Next file in folder | `PageUp` / `PageDown` or Side Edge Arrows |
| Toggle Trim mode | `T` |
| Set Trim In / Out point | `I` / `O` |
| Open Export Clip sheet | `Ctrl+E` |
| Rename current video | Click filename in playback bar |
| Open file(s) | `Ctrl+O` or Drag & Drop files/folders |
| Toggle Subtitles / Cycle Fit mode | `V` / `A` |
| Close overlay / Exit Trim / Exit Fullscreen | `Esc` |

---

## Building from Source

### 1. Prerequisites

- **OS**: Windows 10 / 11 (x64) *(cross-platform support is planned once Windows is finalized)*
- **Rust Toolchain**: Rust `1.85+` (Edition 2024) via [rustup](https://rustup.rs/) with the `x86_64-pc-windows-msvc` target and Visual Studio C++ Build Tools.
- **Runtime Media Binaries** (not checked into Git):
  - `libmpv-2.dll` — Windows x86_64 build from [shinchiro/mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake/releases) (`mpv-dev-x86_64-*.7z`)
  - `ffmpeg.exe` & `ffprobe.exe` — Windows x64 essentials/full build from [gyan.dev](https://www.gyan.dev/ffmpeg/builds/) or [BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds/releases)

### 2. Clone the Repository

```powershell
git clone https://github.com/YotGun/vide.git
cd vide
```

### 3. Place Runtime Binaries

Create a `runtime/` folder in the repository root and place the three binaries inside it:

```text
vide/
└── runtime/
    ├── libmpv-2.dll
    ├── ffmpeg.exe
    └── ffprobe.exe
```

> **Note:** At runtime, `vide` automatically searches next to `vide.exe`, inside `./runtime/`, and finally on your system `PATH`.

### 4. Build & Run (Release)

```powershell
cargo build --workspace --release
.\target\release\vide.exe
```

You can also pass a file or folder directly on the command line:

```powershell
.\target\release\vide.exe "D:\Clips\sample.mp4"
```

### 5. Package Releases (Installer `.exe` & Portable `.zip`)

Both release artifacts output into `dist/`:

```powershell
# Portable ZIP
.\scripts\package-portable.ps1

# Windows NSIS Installer (.exe) via cargo-packager
cargo install cargo-packager --locked
cargo packager -c Packager.toml
```

### 6. Run the Test Suite

```powershell
cargo test --workspace
```

The workspace test suite covers rational timestamp arithmetic, keyframe/index lookup, natural folder sorting & wrapping, `libmpv` dynamic loading (`mpv_smoke`), and an end-to-end FFmpeg frame-identity round-trip test (`frame_identity`) verifying Native Copy, Smart Render, Custom Re-encode, and GIF output.

---

## Project Architecture

`vide` is organized as a modular Cargo workspace:

```text
crates/
├── media-core      # Rational timestamps (i128), FrameIndex, TrimSelection, ExportPlan, PlaybackBackend trait
├── media-index     # Streaming cancellable ffprobe packet indexer & stream prober
├── navigation      # Implicit folder playlist, Explorer natural sort, debounced notify folder watcher
├── media-library   # Bundled SQLite store (resume positions, recents, cached frame indexes, settings, HW encoders)
├── ffmpeg-worker   # Tool discovery, HW encoder probing, 3-mode export planner, atomic Copy/Smart/Full/GIF executor
├── playback-mpv    # Dynamic libmpv-2.dll loader, lock-free position reads, coalesced seeking, OpenGL FBO renderer
└── vide            # Desktop GUI shell (winit + glutin + glow + egui), Win32 DWM/aspect-lock, ArtCraft HUD
```

---

## Design Inspirations & Acknowledgements

`vide` draws heavily from the design craft and open-source foundations of the following projects:

- **[ArtCraft](https://getartcraft.com/)** — Primary inspiration for the design language.
- **[IINA](https://iina.io/)** ([GitHub](https://github.com/iina/iina)) — Borderless playback and logo.
- **[WALLHACK](https://wallhack.com/)** & **[Nothing](https://nothing.tech/)** — Additional visual and industrial design inspiration for the minimalist monochrome aesthetic.
- **[mpv](https://mpv.io/)** ([GitHub](https://github.com/mpv-player/mpv)) — Powers hardware-accelerated video decoding and OpenGL frame rendering via `libmpv`.
- **[FFmpeg](https://ffmpeg.org/)** ([GitHub](https://github.com/FFmpeg/FFmpeg)) — Powers packet indexing (`ffprobe`), lossless stream copy, smart-render re-encoding, and two-pass GIF generation.

---

## License

Licensed under the **GPL-2.0-or-later** license.
