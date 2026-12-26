<div align="center">

<img src="docs/assets/logo.png" alt="vide logo" width="128" />

# vide

[![Rust](https://img.shields.io/badge/Rust-2024%20Edition-000000?style=flat-square&logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Platform-Windows%20%7C%20macOS%20%7C%20Linux-2D81FF?style=flat-square)](#download)
[![Releases](https://img.shields.io/github/v/release/YotGun/vide?style=flat-square&label=Release&color=2D81FF)](https://github.com/YotGun/vide/releases)
[![License](https://img.shields.io/badge/License-GPL--2.0--or--later-F2F1EE?style=flat-square)](#license)

</div>

---

## Overview

This project was made because I struggled to find media players that let me trim right to the frame instead of cutting at the keyframe. I've used Microsoft's Movies & TV app for the longest time so this project will mainly have similar functionality to that.

vide uses Rust, libmpv and OpenGL for playback, with FFmpeg for indexing and export.

Audio files open with the vide logo and a full-size playback timeline. Supported formats include MP3, M4A, AAC, WAV, FLAC, Ogg, Opus, AIFF, ALAC and WMA. Frame stepping, trimming and export require video.

Frame accuracy means not all parts of the video can be a lossless copy. We try our best by creating a lossless copy of the middle section and only reencoding the edges of the trim section. See [Trimming and export](#trimming-and-export) for the trade-offs.

---

## Download

Check [GitHub Releases](https://github.com/YotGun/vide/releases) for available builds.

| Platform | File | Notes |
|---|---|---|
| **Windows 10/11 (x64)** | `vide-<ver>-windows-x64-setup.exe` | Per-user installer (no admin), Start Menu shortcut, uninstaller, "Open with" file associations |
| | `vide-<ver>-windows-x64-portable.zip` | Extract anywhere and run `vide.exe` (libmpv and FFmpeg included) |
| **macOS 26+ (Apple Silicon)** | `vide-<ver>-macos-arm64.dmg` | Drag `vide.app` to Applications. libmpv and FFmpeg are bundled. Gatekeeper may block the first launch. See [macOS limitations](#known-limitations). |
| **Linux (x64, glibc 2.31+)** | `vide_<ver>_amd64.deb` | Debian 12+ / Ubuntu 23.04+: `sudo apt install ./vide_<ver>_amd64.deb` (pulls in `libmpv2` and `ffmpeg`). Ubuntu 22.04 and Debian 11 ship only `libmpv1`: use the tarball there with an updated FFmpeg |
| | `vide-<ver>-linux-x64.tar.gz` | Requires glibc 2.31+ and system `libmpv` (`libmpv.so.2`, or `libmpv.so.1` as a fallback) and FFmpeg 5.1+ |
| **Source for the bundled GPL components** | `vide-<ver>-<platform>-third-party-sources.tar` | Source archives for vide and bundled media components (see [License](#license)) |

- **Build from source**: Follow the [Building from Source](#building-from-source) instructions below.

---

## Key Features

- **Navigation menu** to see files in current folder.
- **Next / previous video**.
- **Frame-exact trimming** that can keep several parts of one video and join them into a single file.
- **Varying export quality** either in native, custom, or target file size. GIF exports are also supported.
- **Copying / screenshotting a frame**
- **Zero internet usage** unless you manually click check for updates.

## Trimming and export

Press `T` to enter Trim mode. Step with `,` and `.`, mark the first frame with `I` and the last with `O`, then press `Ctrl+E`. Both marked frames are included.

**Keep several parts of a video.** Click **SPLIT** or press `X` to cut the segment in two at the playhead. Then drag the handles to shorten either side, or click the bin or press `Delete` to remove the active segment. To bring back footage, hover over an empty stretch of the timeline and click **+**, or press `N`. With two or more segments, a chip in the Trim bar opens the segments list. There you can rename, skip or delete segments. They export as one joined file. Playback skips the removed parts, so what you watch is what you export.

Click **IN** or **OUT** to enter seconds or a timestamp such as `01:23.500`. Press Enter to apply or Escape to cancel. vide snaps to the nearest frame and keeps the previous selection if the time is invalid.

| Native export method | When vide uses it | Video quality |
|---|---|---|
| Stream copy | The index, codec and both boundaries allow copying. With reordered frames, the frame after OUT generally needs to be a keyframe or the clip must reach the end. | Original compressed video |
| Edit list | Optional for compatible MP4/MOV files, including HEVC. Enable **Exact cut via MP4/MOV edit list** in **Settings → Export**. | Original compressed video, with extra frames hidden |
| Smart Render | H.264 cuts, and AV1 cuts in MP4 and MOV, with a middle section that can be copied safely. Videos without reordered frames, such as most screen recordings, only need the frames before the first keyframe encoded. | Re-encoded edges and original middle |
| Full encode | Other cuts, including incompatible open GOPs, or fallback after a failed copy or smart render | Re-encoded throughout |

Joined exports copy the untouched video between cuts where the format allows it, re-encode only around each cut, and re-encode the sound once with a 5 ms fade at every join. They never use edit lists and leave out subtitles.

**Edit lists do not remove hidden footage.** Players and editors that ignore them can expose frames outside the selection. Leave this setting off when the excluded footage must be removed.

**Cuts of MP4 and MOV files take about as long as copying the clip.** vide puts them together itself instead of running FFmpeg for every step. While you are still in Trim it also encodes the few frames an exact cut needs, as soon as the marks have rested for a moment. The processor does that for up to a second of 1080p, and the graphics card for any length once the video is paused. Anything else waits for the export window to open.

vide stages each clip in its own temporary folder. It verifies the clip before publishing it and refuses to overwrite an existing destination. Copied video and sound must match the source byte for byte. Encoded frames must have the times of the source, and pictures of them are compared with it. Where FFmpeg writes the clip, vide compares decoded previews of the first and last frames with the selection and checks smart-render joins. A fallback to full encoding can reduce quality. The **CPU encoding** setting selects software encoding for everything that is re-encoded. Subtitle, audio and metadata handling depends on the output format.

**Custom** re-encodes to MP4. High, Medium and Low balance detail against size. Target sets a maximum in decimal MB for the complete file, including audio and container overhead. FPS and resolution start at Source and only reduce the source. **Fast GPU Encoding** (Windows and Linux) uses the graphics card's H.264 encoder instead of x264. It is off by default, because files may be larger or look slightly worse. Macs don't have it, as x264 is faster there. Without a supported card, or if its encoder fails, vide uses x264. A failed size check leaves the destination untouched.

**Quick Export** saves your folder, naming pattern and Native or Custom settings. Click **Quick Export** or press `Ctrl+Shift+E` to immediately queue the current selection using your saved preset (or defaults beside the source file). Configure it anytime under **… → Quick Export Settings** or **Settings → Export**, and review progress and results with `Ctrl+J`. Changes in the one-off sheet stay separate. File names can use `{name}`, `{index}` or `{index:03}`, `{in}`, `{out}`, `{date}` and `{time}`.

**Trim tools** live under the **…** button beside **Quick Export**. Press `Ctrl+U` to open Quick Export settings, review the queue, or fit the selection. Segments live in the list beside it. The waveform appears automatically for videos with audio. IN and OUT stay set when you leave Trim. Opening another file clears the whole trim, including its segments, also when you return to the previous video. **Snap for Copy** lives in the one-off **Native** export sheet.

**GIF** builds a palette from the clip, with adjustable frame rate, width, colour count, dithering and looping.

---

## Screenshots

### Borderless playback
![vide showing a 1080p60 clip with the playback bar, folder counter, camera, pin window and picture-in-picture controls](docs/screenshots/playback.png)

### Frame-by-frame trimming
![Trim mode with three segments on the audio waveform, IN and OUT timestamps, split, add and delete buttons, undo/redo and Quick Export](docs/screenshots/trim-mode.png)

### Several segments in one export
![The segments list open above the Trim bar, with a checkbox, name, time range and delete button for each of three segments](docs/screenshots/segments.png)

### Native export & smart render
![Export window for three segments with a total of 463 frames, Smart Render with a lossless middle, and MP4 output details](docs/screenshots/export-sheet.png)

### Custom MP4 & target size export
![Custom export tab with High, Medium, Low, and Target MB size presets plus FPS and resolution caps](docs/screenshots/export-custom.png)

### Folder playlist & quick navigation
![Searchable and sortable folder playlist popover listing clips in the current folder with shuffle and reveal controls](docs/screenshots/folder-list.png)

### Settings & keybinds
![Centered two-pane Settings modal with live search, seven numbered categories, and sliding toggles](docs/screenshots/settings.png)

### Media info & diagnostics
![Media Info and Diagnostics modal showing container, video, and audio stream metadata](docs/screenshots/media-info.png)

### Start screen
![vide v0.5.0 start screen with Open File, Settings, and Keybinds shortcuts](docs/screenshots/main-menu.png)

---

## Controls & Shortcuts

Press `?` during playback for the complete reference, including remapping and conflict detection. On macOS use Command for Ctrl shortcuts.

The controls show while the pointer is over the bar. To bring them up on any mouse movement, set **Settings → Window & Controls → Show Controls** to **On Mouse Move**. Other settings there and under **Playback** include opening files at the last window size and a skip interval from 1 to 30 seconds.

| Action | Shortcut / Gesture |
| --- | --- |
| Toggle HUD visibility | Single-click video (move the pointer over the bar to reveal again) |
| Drag borderless window | Click and drag video or top strip |
| Toggle Fullscreen | `F` or Double-click video |
| Play / Pause / temporarily accelerate | Tap `Space` / hold it for 2× during playback |
| Folder list / Chapters / Go to | `Ctrl+Tab` / `C` / `Ctrl+G` |
| Settings / Diagnostics / Tracks | `Ctrl+,` / `Ctrl+I` / `Ctrl+T` |
| Save frame / Copy frame / Copy timestamp | `S` / `Ctrl+C` / `Ctrl+Shift+C` |
| Pin window / Picture in picture | `Ctrl+P` / `P` |
| Slower / Faster / Normal speed | `[` / `]` / `Backspace` |
| Jump to 0–90% / Undo seek | `0` through `9` / `Ctrl+Backspace` |
| Set A, set B, clear repeat | `B` during ordinary playback |
| Seek backward / forward | `Left` / `Right` (10 s by default). Hold `Shift` for twice the interval, at least 30 s |
| Step frame backward / forward | `,` / `.` (or `Left` / `Right` while paused in Trim mode) |
| Volume / Mute | `Up` / `Down`, Mouse Wheel / `M` |
| Previous / Next file in folder | `PageUp` / `PageDown` or Side Edge Arrows |
| Toggle Trim mode | `T` |
| Set Trim In / Out point | `I` / `O` |
| Jump to IN / OUT | `Shift+I` / `Shift+O` |
| Split segment / New segment / Delete segment | `X` / `N` / `Del` in Trim mode |
| Previous / Next segment | `Shift+,` / `Shift+.` |
| Undo / Redo trim change | `Ctrl+Z` / `Ctrl+Y` |
| Zoom / Pan timeline | `Ctrl+Scroll` / `Scroll` |
| Fit selection / Full timeline | `Shift+F` / `Shift+R` |
| Trim tools / Export Clip sheet | `Ctrl+U` / `Ctrl+E` |
| Quick Export / Export queue | `Ctrl+Shift+E` / `Ctrl+J` |
| Rename current video | Click filename in playback bar |
| Open file(s) | `Ctrl+O` or Drag & Drop files/folders |
| Toggle Subtitles / Cycle Fit mode | `V` / `A` |
| Window zoom (25% / 50% / 100% / 200% / Auto Fit) | `Alt+Backquote` / `Alt+1` / `Alt+2` / `Alt+3` / `Alt+4` |
| Toggle Loop video | `L` |
| Delete current file (to the Recycle Bin / Trash, after confirming) | `Del`, then `Enter` |
| Close overlay / Exit Trim / Exit Fullscreen | `Esc` |

---

## Building from Source

### 1. Prerequisites

- **OS**: Windows 10 / 11 (x64), macOS or Linux (X11/Wayland). On macOS, install the runtime with `brew install mpv ffmpeg`; on Linux, install `libmpv-dev` (or your distro's mpv library), `ffmpeg`, `pkg-config` and `libxkbcommon-dev`. The Windows-specific steps below are only needed on Windows.
- **Rust Toolchain**: Rust `1.88+` (Edition 2024) via [rustup](https://rustup.rs/). Building on Windows itself uses the `x86_64-pc-windows-msvc` target and Visual Studio C++ Build Tools with the **Desktop development with C++** workload. Windows release packages can also be cross-compiled from macOS (see [Package Releases](#5-package-releases)).

### Windows runtime

The installer and portable ZIP include the x64 Vulkan loader used by libmpv, FFmpeg, FFprobe and their shared libraries. vide links the Visual C++ runtime statically. No separate runtime installer is needed on standard Windows 10/11 x64 with a working OpenGL 3.2 or newer graphics driver. The release scripts verify the downloaded archives against pinned SHA-256 hashes.

The libmpv and FFmpeg archives are unmodified builds by [mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake) and [FFmpeg-Builds](https://github.com/FFmpeg-Builds/FFmpeg-Builds). Those projects delete older builds, so vide keeps the exact files, their source and their build recipes in a [pre-release of this repository](https://github.com/YotGun/vide/releases/tag/windows-runtime-20261210).

| Component | Build |
|---|---|
| [Vulkan loader](https://vulkan.lunarg.com/sdk/download/1.4.363.0/windows/VulkanRT-X64-1.4.363.0-Components.zip) | LunarG 1.4.363.0, x64 `vulkan-1.dll` and `VulkanRT-License.txt`. |
| [libmpv-2.dll](https://github.com/YotGun/vide/releases/download/windows-runtime-20261210/mpv-dev-x86_64-20261210-git-afd386480c.7z) | mpv `v0.42.0-269-gafd386480` from commit `afd386480c`. Its internal playback library uses FFmpeg `N-129782-ga08586ab6`. |
| [FFmpeg, FFprobe and shared DLLs](https://github.com/YotGun/vide/releases/download/windows-runtime-20261210/ffmpeg-n9.1-34-g0cad0744d7-win64-gpl-shared-9.1.zip) | Both command-line tools report `n9.1-34-g0cad0744d7-20261210`. Keep the DLLs from the same archive alongside them. |

### 2. Clone the Repository

```powershell
git clone https://github.com/YotGun/vide.git
cd vide
```

### 3. Build & Run

On Windows, one script builds vide and puts it in `target\pkg-stage\windows\vide` with libmpv, FFmpeg and everything else it needs. It works in the PowerShell that comes with Windows. On Windows 10 it also needs [7-Zip](https://www.7-zip.org/).

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build.ps1
.\target\pkg-stage\windows\vide\vide.exe
```

On macOS and Linux, vide uses the libmpv and FFmpeg you installed in step 1:

```bash
cargo build --release --locked -p vide
./target/release/vide
```

You can also pass a file or folder directly on the command line, such as `vide clip.mp4`.

### 4. Develop on Windows

To run vide straight from Cargo, put `libmpv-2.dll` and the contents of the FFmpeg archive's `bin/` directory in the repository's `runtime/` folder. Shared builds require the accompanying DLLs. If the Vulkan loader is missing on your PC, place the x64 `vulkan-1.dll` next to the built `vide.exe`. vide checks the executable directory before searching runtime folders and `PATH`.

```powershell
cargo run --release -p vide
```

### 5. Package Releases

GitHub Actions builds the packages when a commit titled `Release vX.Y.Z` reaches `main`. Match the workspace version and include `releases/vX.Y.Z.md`. After checks and packaging succeed, the workflow tags that commit and publishes the release with checksums.

On Windows x64, run `./scripts/release.ps1 windows` from PowerShell 7.4+ with the MSVC Rust toolchain, Windows SDK, NSIS and 7-Zip. This builds the installer, portable ZIP and source archive using verified downloads, independently of your development `runtime/` folder.

All release packages can be built from one Apple Silicon Mac. Output goes to `dist/`:

```bash
brew install rustup zig cargo-zigbuild mpv ffmpeg dylibbundler makensis sevenzip mingw-w64
rustup target add aarch64-apple-darwin x86_64-pc-windows-gnu x86_64-unknown-linux-gnu

scripts/release.sh                 # everything
scripts/release.sh macos windows   # or pick platforms: macos, windows, linux
```

- **macOS**: builds `vide.app` with Homebrew's libmpv, ffmpeg and ffprobe and all their dylibs copied into the bundle, ad-hoc signs it, and packs a `.dmg`.
- **Windows** uses the same pinned runtime for the native MSVC build and the GNU cross-build. The shell script requires `mingw-w64` for the icon and rejects local runtime overrides.
- **Linux** targets glibc 2.31 and uses system libmpv and FFmpeg.
- **Windows and macOS** also produce a source archive to upload with the binaries. Use the release scripts for distribution. Older local packaging configurations use development binaries.

### 6. Run the Test Suite

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
$env:VIDE_REQUIRE_LIBMPV = "1"
cargo test --workspace --release --locked
```

Use FFmpeg and FFprobe with libx264 and libx265. Setting `VIDE_REQUIRE_LIBMPV` makes a missing playback library fail the smoke test. The standard suite skips the network update check and seek benchmark. Add `-- --include-ignored` to run both.

The Windows 0.2.0 check covered playback through libmpv's null video output, single-instance forwarding, indexing and real exports. The MP4/MOV edit-list tests compare full decoded frame hashes for H.264 selections, including a single frame. Other fixtures cover TS, rotation, subtitles, colour range, open GOPs, intra-frame codecs and GIF.

---

## Project Architecture

`vide` is organized as a modular Cargo workspace:

```text
crates/
├── media-core      # Rational timestamps (i128), FrameIndex, TrimSelection, ExportPlan, PlaybackBackend trait
├── media-index     # MP4/MOV header and MKV/WebM block index, MP4/MOV cutter, streaming cancellable ffprobe packet indexer & stream prober
├── navigation      # Implicit folder playlist, Explorer natural sort, debounced notify folder watcher
├── media-library   # Bundled SQLite store (resume positions, recents, cached frame indexes, settings, HW encoders)
├── ffmpeg-worker   # Tool discovery, HW encoder probing, Native, Custom and GIF planning, encoding and verification
├── playback-mpv    # Dynamic libmpv-2.dll loader, lock-free position reads, coalesced seeking, OpenGL FBO renderer, spare players that open files ahead
└── vide            # Desktop GUI shell (winit + glow + egui, WGL on Windows and glutin elsewhere), Win32 DWM/aspect-lock, ArtCraft HUD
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

vide is licensed under the **GPL-2.0-or-later** license; the full text is in [`LICENSE`](LICENSE).

Windows and macOS packages include third-party notices. Linux uses system media libraries. The Windows `vide-<ver>-windows-third-party-sources.tar` contains vide, mpv, both FFmpeg source revisions and the two build recipes. Additional statically linked dependencies are referenced through those recipes. See the package notices for the three-year source offer.

## Known Limitations

- **Mac compatibility** — The DMG requires Apple Silicon and macOS 26.0 or later because of its bundled media libraries. Intel Macs and older macOS versions are unsupported.
- **First launch on Mac** — The app is ad-hoc signed and hasn’t been notarized by Apple. If Gatekeeper blocks it, verify the download came from this project’s GitHub release. If you trust it, open **System Settings → Privacy & Security** and choose **Open Anyway** for vide.
- **HEVC** has no Smart Render path. Cuts that cannot use stream copy or an edit list require a full encode.
- **HDR**: video is drawn through an 8-bit buffer, so HDR/EDR output isn't supported yet.
- **Windows hardware decoding** may copy frames through system memory on some GPUs (unverified across vendors).
- **TS indexing** still reads the whole file once (it's cached afterwards). So do a few MKV files, such as those with compressed or encrypted video tracks.
