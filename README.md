<div align="center">

<img src="docs/assets/logo.png" alt="vide logo" width="128" />

# vide

**A fast, borderless native Rust desktop media viewer with video trimming.**

[![Rust](https://img.shields.io/badge/Rust-2024%20Edition-000000?style=flat-square&logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Platform-Windows%20%7C%20macOS%20%7C%20Linux-2D81FF?style=flat-square)](#download)
[![Releases](https://img.shields.io/github/v/release/YotGun/vide?style=flat-square&label=Release&color=2D81FF)](https://github.com/YotGun/vide/releases)
[![License](https://img.shields.io/badge/License-GPL--2.0--or--later-F2F1EE?style=flat-square)](#license)

</div>

---

## Overview

`vide` is built for instant everyday media viewing and quick, video clipping. Combining the functionality of Windows Movies & TV with fast native Rust + OpenGL performance and a sharp, high-contrast dark interface inspired by [ArtCraft](https://getartcraft.com/), [IINA](https://iina.io/), [WALLHACK](https://wallhack.com/), and [Nothing](https://nothing.tech/).

Unlike basic trimmers that cut loosely at the nearest keyframe, `vide` indexes packet presentation timestamps using exact rational math (`i128`) and executes a lossless **Copy → Smart Render → Native Encode** ladder so exported clips start and end on the exact frame shown on screen.

---

## Download

Prebuilt binaries are published on the [GitHub Releases](https://github.com/YotGun/vide/releases) page.

| Platform | File | Notes |
|---|---|---|
| **Windows 10/11 (x64)** | `vide-<ver>-windows-x64-setup.exe` | Per-user installer (no admin), Start Menu shortcut, uninstaller, "Open with" file associations |
| | `vide-<ver>-windows-x64-portable.zip` | Extract anywhere and run `vide.exe` (libmpv and FFmpeg included) |
| **macOS 11+ (Apple Silicon)** | `vide-<ver>-macos-arm64.dmg` | Drag `vide.app` to Applications. libmpv and FFmpeg are bundled. The app is not notarized: on first launch, right-click it and choose **Open** (or allow it under System Settings → Privacy & Security) |
| **Linux (x64, glibc 2.31+)** | `vide_<ver>_amd64.deb` | Debian/Ubuntu: `sudo apt install ./vide_<ver>_amd64.deb` (pulls in `libmpv2` and `ffmpeg`) |
| | `vide-<ver>-linux-x64.tar.gz` | Any distro: needs the system `libmpv` and `ffmpeg` packages |

- **Build from source**: Follow the [Building from Source](#building-from-source) instructions below.

---

## Key Features

- **Borderless** — Zero title bar, zero window borders, sharp 90° edges, zero white startup flash, transparent flush top-right window controls, invisible 6 px edge resize zones, smooth atomic maximized↔fullscreen transitions, and DPI-aware Win32 `WM_SIZING` aspect-ratio locking so resizing never introduces black bars.
- **High-Performance Native Playback** — Powered by `libmpv` rendering into a decoupled offscreen OpenGL FBO (`VideoFbo`) with event-driven frame pacing (near-zero idle CPU/GPU), ~10 ms instant click-to-seek, and velocity-aware adaptive scrubbing with automatic exact-frame refinement.
- **Frame-Exact Inline Trimming** — Press `T` (or click the scissors icon) to morph smoothly into the precision Trim timeline with single-frame stepping (`,` / `.`), `SET IN` / `SET OUT` markers (`I` / `O`), live handle timestamp readouts, and per-file session trim memory.
- **2-Mode Export Sheet (`NATIVE` | `GIF`)**
  - **Native**: Exact frame cut of the original codec. Lossless stream copy when the cut lands on keyframe boundaries. Smart render for H.264 only: the open GOP ends are re-encoded at x264 CRF 15 and the middle is copied. Every other cut is a full constant-quality re-encode of the same codec (x264 CRF 15, x265 CRF 17, VP9 CRF 19, NVENC CQ 16, AMD QVBR 46, Intel ICQ 16) with software fallback. Original audio is copied unless the container is WebM, which uses Opus. The size estimate uses the packets in the selection.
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

### Native / GIF Export Sheet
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

- **OS**: Windows 10 / 11 (x64), macOS 11+ or Linux (X11/Wayland). On macOS, install the runtime with `brew install mpv ffmpeg`; on Linux, install `libmpv-dev` (or your distro's mpv library) and `ffmpeg`. The Windows-specific steps below are only needed on Windows.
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

### 5. Package Releases

All release packages can be built from one Apple Silicon Mac. Output goes to `dist/`:

```bash
brew install rustup zig cargo-zigbuild mpv ffmpeg dylibbundler makensis sevenzip
rustup target add aarch64-apple-darwin x86_64-pc-windows-gnu x86_64-unknown-linux-gnu

scripts/release.sh                 # everything
scripts/release.sh macos windows   # or pick platforms: macos, windows, linux
```

- **macOS**: builds `vide.app` with Homebrew's libmpv, ffmpeg and ffprobe and all their dylibs copied into the bundle, ad-hoc signs it, and packs a `.dmg`.
- **Windows**: cross-compiles `vide.exe` and builds the NSIS installer (`scripts/windows/vide.nsi`) and the portable zip. `libmpv-2.dll`, `ffmpeg.exe` and `ffprobe.exe` come from `runtime/` if present, otherwise they are downloaded once (shinchiro/mpv-winbuild-cmake and the BtbN/FFmpeg-Builds shared GPL build) into `target/pkg-cache/`.
- **Linux**: cross-compiles against glibc 2.31 and builds a `.deb` and a `.tar.gz` that use the system libmpv and ffmpeg.

On Windows itself, the older route still works: `.\scripts\package-portable.ps1` for the zip, and `cargo packager -c Packager.toml` for the installer.

### 6. Run the Test Suite

```powershell
cargo test --workspace
```

The workspace test suite covers rational timestamp arithmetic, keyframe/index lookup, natural folder sorting & wrapping, `libmpv` dynamic loading (`mpv_smoke`), and an end-to-end FFmpeg frame-identity round-trip test (`frame_identity`) verifying Native copy, smart render, full re-encode, and GIF output.

---

## Project Architecture

`vide` is organized as a modular Cargo workspace:

```text
crates/
├── media-core      # Rational timestamps (i128), FrameIndex, TrimSelection, ExportPlan, PlaybackBackend trait
├── media-index     # Streaming cancellable ffprobe packet indexer & stream prober
├── navigation      # Implicit folder playlist, Explorer natural sort, debounced notify folder watcher
├── media-library   # Bundled SQLite store (resume positions, recents, cached frame indexes, settings, HW encoders)
├── ffmpeg-worker   # Tool discovery, HW encoder probing, Native/GIF export planner, atomic Copy/Smart/Full/GIF executor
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
