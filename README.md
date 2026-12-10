<div align="center">

<!-- ======================================================================= -->
<!-- LOGO PLACEHOLDER (Work in progress — replace with final logo asset)     -->
<!-- <img src="docs/assets/logo.png" alt="vide logo" width="128" />          -->
<!-- ======================================================================= -->

```text
┌─────────────────────────────────────────────┐
│                 V I D E  ▪                  │
│          [ LOGO WORK IN PROGRESS ]          │
└─────────────────────────────────────────────┘
```

# vide

**A fast, borderless native Rust desktop media viewer with frame-exact video trimming.**

[![Rust](https://img.shields.io/badge/Rust-2024%20Edition-000000?style=flat-square&logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11-2D81FF?style=flat-square)](#building-from-source)
[![License](https://img.shields.io/badge/License-GPL--2.0--or--later-F2F1EE?style=flat-square)](#license)

</div>

---

## Overview

`vide` is built for instant everyday media viewing and quick, **frame-exact** video clipping — combining the simplicity of Windows Movies & TV with fast native performance and a sharp Swiss-editorial dark interface inspired by [ArtCraft](https://getartcraft.com/) and [IINA](https://iina.io/).

Unlike basic trimmers that cut loosely at the nearest keyframe, `vide` indexes packet presentation timestamps with exact rational math and uses a lossless **Copy → Smart Render → Native Encode** ladder so your exported clip starts and ends on the exact frame shown on screen.

### Key Features

- **Borderless, Aspect-Locked Window** — Zero title bar, zero window borders, sharp 90° corners, transparent flush top-right window controls, invisible 6 px edge resize zones, and Win32 `WM_SIZING` aspect-ratio locking so resizing never introduces black bars.
- **High-Performance Native Playback** — Powered by `libmpv` rendering into a decoupled offscreen OpenGL FBO (`VideoFbo`) with event-driven frame pacing (near-zero idle CPU/GPU), instant ~10 ms click-to-seek and adaptive dual-speed scrubbing with automatic exact-frame refinement.
- **Effortless Folder Navigation** — Opening any video automatically indexes sibling media files in natural Explorer order (`clip2.mp4` before `clip10.mp4`) with live folder watching. Side navigation arrows stay hidden by default and pop in only when opening/switching files or approaching the screen edges.
- **Frame-Exact Inline Trimming** — Press `T` (or click the scissors icon) to morph into the precision Trim timeline with single-frame stepping (`,` / `.`), `SET IN` / `SET OUT` markers (`I` / `O`), live handle timestamp readouts, and session trim memory per file.
- **3-Mode Export Sheet (`NATIVE` | `CUSTOM` | `GIF`)**
  - **Native**: Exact frame cut preserving source quality (lossless stream copy at keyframes, smart-render partial-GOP re-encoding, or automatic fallback).
  - **Custom**: `NATIVE` / `HIGH` / `MEDIUM` / `LOW` quality presets, target codec selector (`AUTO`, `H.264`, `H.265`, `AV1`, `VP9`) with hardware acceleration (`NVENC`, `QSV`, `AMF`, `MediaFoundation`) + software fallbacks, resolution caps (`Original`, `1080p`, `720p`, `480p`), container selector (`Source`, `MP4`, `MKV`, `MOV`, `WEBM`), lossless remux when compatible, and live estimated file size.
  - **GIF**: Two-pass `palettegen` + `paletteuse` export with customizable FPS, width, palette color count, dithering algorithm (`Floyd`, `Sierra`, `Bayer`, `None`), and looping.
- **Inline Video Renaming & Persistence** — Click any playing video's title in the HUD to rename the file on disk safely (automatically handling Windows file locks). Resume positions, recent files, cached frame indexes, and hardware encoder probes are stored in a local SQLite database.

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
git clone <your-repo-url>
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

> **Note:** At runtime, `vide` automatically searches next to `vide.exe`, inside `./runtime/`, and finally on your system `PATH`. For a standalone portable build, copy `libmpv-2.dll`, `ffmpeg.exe`, and `ffprobe.exe` alongside `target\release\vide.exe`.

### 4. Build & Run (Release)

```powershell
cargo build --workspace --release
.\target\release\vide.exe
```

You can also pass a file or folder directly on the command line:

```powershell
.\target\release\vide.exe "D:\Clips\sample.mp4"
```

### 5. Run the Test Suite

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

## License

Licensed under the **GPL-2.0-or-later** license.
