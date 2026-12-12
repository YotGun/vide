# vide audit report — v0.2.0

Audited revision: `dev` @ `5022c17` (2026-12-11). Scope: the playback pipeline, trim and export,
cross-platform code, packaging, and release readiness. The product goals assumed are: performance
first (competing with IINA), trims as close to lossless as possible, and Windows / macOS / Linux.

## Verdict

**Not ready for public release.** The architecture is sound and, on macOS, matches IINA's. But
four release blockers were confirmed by experiment, and the main promise ("exported clips start
and end on the exact frame shown on screen") fails for common files: `.ts`/`.m2ts`/`.mts`
recordings and rotated phone video.

What was run: the release build passes, all 22 tests pass, and clippy reports 66 warnings. The
ffmpeg, mpv and Apple AVFoundation experiments are described in the findings below.

Legend: **[verified]** reproduced by experiment / **[code]** found by reading the code, not reproduced.

---

## Fix order

The order is: things that make the published packages unusable or legally unsafe, then data loss
and wrong output, then stability, then performance, then losslessness upgrades. Within a phase,
cheaper fixes come first.

### Phase 0 — licensing (done in this change)

| # | Item | Status |
|---|---|---|
| L1 | No `LICENSE` file in the repo, although the project is GPL-2.0-or-later | **Fixed:** official GPL-2.0 text added as `LICENSE`; `license.workspace = true` added to every crate |
| L2 | Packages shipped GPL FFmpeg and mpv with only a link to `ffmpeg.org/download`. That is not the "corresponding source" of the shipped build. | **Fixed:** `release.sh` writes `dist/vide-<ver>-<platform>-third-party-sources.tar` (vide source, mpv and FFmpeg source, and on macOS the source of every Homebrew dependency that can be bundled). Notices now include a 3-year written offer. |
| L3 | The Windows build downloaded moving `latest` assets with no checksum, so it was not reproducible and the shipped source could not be named | **Fixed:** pinned URLs with SHA-256 checks (`WIN_*` in `release.sh`). FFmpeg is now pinned to the stable **n9.1** build (`n9.1-34-g0cad0744d7`), the same version as the macOS bundle, instead of `master`. A `runtime/` override now stops the build, because the notices would otherwise describe a different binary. |
| L4 | Notices had no versions, and the license texts weren't in the packages | **Fixed:** notices list exact versions and commits per platform. `LICENSE.txt` and both font OFL texts ship in the macOS app, the Windows zip, the installer and the Linux tarball; the `.deb` copyright file includes the GPL text. |

What you still need to do: upload the `*-third-party-sources.tar` files to every GitHub release,
and keep the offer email/issue channel working. On Windows, the libraries statically linked into
the shinchiro and BtbN builds are covered by the build-recipe reference plus the written offer,
not by archives; collecting those archives is the remaining gap if you want full coverage. (This
is an engineering reading of the GPL, not legal advice.)

### Status of phases 1 and 2 (implemented after the audit, not yet released)

All eight items are fixed in the working tree, and a ninth group of export bugs found while
testing those fixes is fixed too (table below). `cargo test --workspace` runs 35 tests (1 ignored benchmark), all
passing, including the new `crates/ffmpeg-worker/tests/export_regressions.rs` (5 end-to-end
exports against real FFmpeg) and unit tests in `vide` (TS origin, no-replace rename),
`media-index` (HDR10 parsing) and `ffmpeg-worker` (subtitle mapping, colour/HDR arguments).

| # | Fixed how | Verified |
|---|---|---|
| 1 | `release.sh` writes the **real** `LSMinimumSystemVersion`: the highest `minos` across every bundled binary. `MACOS_MIN=11.0 scripts/release.sh macos` fails the build and lists the offending dylibs. | On a mock bundle the scan reports 26.0 for the Homebrew libs. **Still open:** 11.0 needs mpv/FFmpeg and their dependencies rebuilt with `MACOSX_DEPLOYMENT_TARGET=11.0`; until then the next dmg will honestly say 26.0. |
| 2 | `rebase-start-time=yes` is set explicitly, and every index↔playback conversion goes through `pb_secs`/`pb_micros`/`frame_at` in `state.rs`, which subtract the container start time. Exports keep raw timestamps. | Unit tests with a 1.443 s TS origin; end-to-end TS exports. |
| 3 | Re-encoded edges take `-noautorotate`. The final mux always takes the source as input 1 (`-map_metadata 1 -map_chapters 1`) and restores rotation with `-display_rotation`, retrying with the legacy `rotate` tag on FFmpeg builds without it. | `smart_render_keeps_rotation_and_one_frame_size`: one stored size, rotation 90 kept. |
| 4 | `.deb` depends on `libmpv2` (done with the licensing change). | — |
| 5 | New `fsutil::rename_no_replace`: same-file check by dev+inode (Unix) or volume serial + file index (Windows), then `renamex_np(RENAME_EXCL)` / `renameat2(RENAME_NOREPLACE)` / `MoveFileExW` without `REPLACE_EXISTING`, with a hard-link fallback for volumes that lack them. Used in both rename attempts, including the Stop-and-retry loop. | Unit tests on macOS (APFS, case-insensitive). The Linux and Windows branches are type-checked for their targets but were **not run**. |
| 6 | `-color_range` is passed. The probe reads HDR10 mastering display / MaxCLL (stream side data, or the first frame for HEVC SEI) and flags Dolby Vision. PQ/HLG full re-encodes use software x265 with `hdr10=1:repeat-headers=1:master-display=…:max-cll=…`; Dolby Vision sources get a "DOLBY VISION NOT KEPT" label. | `reencode_keeps_full_color_range`; x265 on this FFmpeg writes the mastering display and CLL SEI from those params. |
| 7 | Subtitles are mapped with per-container codec rules (MP4: `mov_text`; MKV: anything, `mov_text`→`srt`; WebM: WebVTT; TS: DVB only; bitmap subs only where supported). Data tracks (GPMF etc.) are kept for MOV→MOV. Metadata and chapters are kept. If a muxer rejects the extra tracks, the export retries in the same mode without them and says so. | `exports_keep_subtitles` (copy and smart). |
| 8 | `verify_export_frames` decodes the first and last exported frames and the source frames at IN/OUT: bit-exact for copies, ≥ 0.97 similarity for re-encodes. Copies and smart renders must also keep the stored size and rotation, with one decoded frame size throughout. The duration check now uses the video stream's duration (MKV `DURATION` tag), not the container's. | `verification_rejects_wrong_frames`. It immediately caught the four bugs below. |

**New bugs found by the frame check (all pre-existing, all fixed):**

| Finding | Evidence | Fix |
|---|---|---|
| **Re-encodes of files with a non-zero start time began late.** `-seek_timestamp 1` takes raw timestamps for the seek, but FFmpeg 9.1 still trims decoded frames against start-relative time. On a TS file every full encode and smart-render edge started 1.44 s (44 frames) late. | **[verified]** lossless re-encode of frame 30 came out as frame 74 | All seeks are start-relative (`raw PTS − format start_time`); `-seek_timestamp` is gone. |
| **Stream copies from MKV/WebM started one GOP early.** FFmpeg's CLI pulls `-ss` back by 3/23 s for demuxers that seek by DTS when there are B-frames (`dts_heuristic` in fftools), so a keyframe-aligned copy landed on the previous keyframe. The old count/duration check passed. | **[verified]** `-ss 2.1` copied from frame 30 instead of 60 | Copy seeks into Matroska with B-frames aim 3/23 s later (and shorten `-t` by the same amount). |
| **TS mid-GOP re-encodes lost frames.** MPEG-TS seeks don't land on a keyframe, so the decoder skipped to the next GOP: a smart render's leading edge (frames 17–29) was missing. | **[verified]** | Re-encodes seek to the GOP keyframe and drop the rest with an output-side `-ss`. That is what accurate seek decodes anyway, so it costs nothing extra. |
| **Copied audio carried up to a GOP of pre-roll before IN.** MP4 hid it behind an edit list; MKV shifted the whole timeline, so the video started 0.57 s in. | **[verified]** | `-copypriorss:a 0` (MP4) / `-copypriorss 0` (other containers; a subtitle cue already on screen at IN is dropped there). |

### Status of phases 3–6 (implemented after phases 1–2, not yet released)

`cargo test --workspace --release` runs 44 tests (1 ignored benchmark), all passing. Clippy
passes with `-D warnings` for macOS, Windows (`x86_64-pc-windows-gnu`) and Linux
(`x86_64-unknown-linux-gnu`), and the workspace builds on Rust 1.88. **None of this has been
tested in the UI**: everything below is verified by tests, builds and command-line experiments
only.

| # | Status | How / what was verified |
|---|---|---|
| 9 | **Fixed** | `applicationShouldTerminate` returns `NSTerminateLater`; `shutdown()` saves state, flushes the database writer (3 s cap), then calls `replyToApplicationShouldTerminate:YES`. Not tested against a real logout. |
| 10 | **Fixed** | `FrameDisplayed` removed; the event channel is unbounded; EOS and errors also wake the event loop, and `BgWake` polls state while the window is minimized or occluded. |
| 11 | **Fixed** | Unix: `flock` on `vide.lock` elects the primary; others forward over the socket, waiting up to 3 s and taking over if the lock frees. The socket lives in a per-user runtime dir (`0700`). Windows: per-session/per-user named mutex, pipe created with `FILE_FLAG_FIRST_PIPE_INSTANCE` and `PIPE_REJECT_REMOTE_CLIENTS`. Test `simultaneous_launches_elect_one_primary` (6 threads → 1 primary, 5 paths delivered) passes on macOS; the Windows branch is clippy-checked but **not run**. |
| 12 | **Fixed** | `crashlog.rs`: log file `<data dir>/logs/vide.log` (3 rotated), panic hook with backtrace, native error dialog. GL/window failures show "vide needs an OpenGL 3.2 (or newer) graphics driver…" instead of vanishing. |
| 13 | **Fixed** | f32 suffixes, `rust-version = "1.88"` (checked with a 1.88 toolchain), version from `CARGO_PKG_VERSION`, unused dependencies removed (chrono, parking_lot, serde/serde_json and tracing where unused). |
| 14 | **Added, not yet run on GitHub** | `.github/workflows/ci.yml`: clippy `-D warnings` and release tests on macOS, Ubuntu 22.04 and Windows, plus an MSRV (1.88) check. No packaging smoke test yet. |
| 15 | **Partly fixed** | All blocking work listed is off the main thread: SQLite writes go through a writer thread (`persist.rs`); the frame-index cache is a compact varint blob (`VFI1`, old JSON still read) loaded/saved off-thread; the rename retry runs on a worker; folder scans are asynchronous; `ffmpeg -version` runs only when diagnostics are opened. **Not done:** a dedicated render thread. |
| 16 | **Fixed** | `media-index/src/mp4.rs` reads the MP4/MOV index from the `moov` tables. It declines (falls back to ffprobe) for fragmented files, several edits, several video tracks or `stz2`. Test `header_index_equals_ffprobe` compares it entry by entry with ffprobe on 9 generated files and passed on 13 real local files (iPhone MOV, downloads). |
| 17 | **Fixed** | Forward step uses mpv `frame-step` when no seek is in flight, else an exact seek. |
| 18 | **Open** | Needs Windows machines with Intel, AMD and NVIDIA GPUs to check `hwdec-current`. |
| 19 | **Open** | Compositor layers / EDR are a renderer redesign. |
| 20 | **Fixed** | `mpv_wait_event(-1)` (blocking) with `mpv_wakeup` for queued seeks; the playback redraw timer is 1 s with video, 250 ms audio-only (was 120 ms). |
| 21 | **Fixed** | mpv's demuxer cache defaults; `vd-lavc-fast` removed. |
| 22 | **Fixed (opt-in)** | Settings → "MP4/MOV: EXACT CUTS WITHOUT RE-ENCODING (EDIT LIST)". The export copies whole GOPs around the selection and narrows the edit lists in place (`mp4::trim_with_edit_list`), audio included. Test `edit_list_cut_is_exact_without_reencoding`: MP4 and MOV, mid-GOP in and out points, every shown frame equals the source, audio ends with the video. Apple AVFoundation shows exactly the same frames as ffmpeg for all 8 outputs. Off by default because some apps ignore edit lists. |
| 23 | **Open** | HEVC smart render needs re-encoded edges whose VPS/SPS/PPS match the copied stream (or are carried in-band per segment) and handling of CRA/RASL leading pictures. Not attempted rather than shipped half-verified; HEVC mid-GOP cuts are fully re-encoded, or exact via #22 for MP4/MOV. |
| 24 | **Fixed** | Before a smart render, the H.264 packets at both copy boundaries are read; a keyframe that isn't an IDR (open GOP) sends the export to a full encode with a note. The frame check now also decodes the head and the start of the copied middle and rejects decoder errors, and compares the first copied frame with the source. Without the IDR check this caught the corrupt MKV/MP4 output but **not** the TS one (packet count and end frames were fine), hence the new decode check. Test `open_gop_smart_render_keeps_every_frame` (MKV, TS, MP4) passes. |
| 25 | **Fixed** | Copy-at-any-frame entries for MJPEG, DNxHD, CineForm, FFV1, UT Video, HuffYUV, rawvideo; keyframe copy for VP8 and MPEG-4. Test `intra_codecs_copy_at_any_frame`. |
| 26 | **Fixed** | Settings → "QUALITY-FIRST RE-ENCODES (SLOWER)" makes exports ignore hardware encoders. |

**Also found and fixed:** both index paths counted frames that an MP4 edit list hides (decoded but
never shown, flagged `D` by ffprobe). Any MP4 cut by stream copy, by ffmpeg or tools such as
LosslessCut, got frame numbers offset by the hidden frames. Both paths now leave them out.

**Phase 6:** seek coalescing now has one implementation (`SeekGate` in `backend.rs`). The
`AppState`/`ui.rs` split, the timeout-driven states, the duplicate state path and the slimmer
Windows FFmpeg are **not done**.

**Behaviour change on request:** opening a file always starts at 0. Resuming from the saved
position is the new Settings toggle "RESUME WHERE YOU LEFT OFF" (off by default).

### Phase 1 — release blockers

| # | Finding | Evidence | Fix |
|---|---|---|---|
| 1 | **The macOS app won't launch below macOS 26.** `Info.plist` and the README promise 11+, but 44 of the bundled dylibs (libmpv, ffmpeg, …) have `minos 26.0` because they come from the build machine's Homebrew bottles. | **[verified]** `otool -l` on `target/pkg-stage/macos/vide.app` | Build mpv, FFmpeg and their dependencies with `MACOSX_DEPLOYMENT_TARGET=11.0` (or raise the stated minimum honestly). Make `release.sh` fail if any bundled binary's minos is above `LSMinimumSystemVersion`. |
| 2 | **Trim points are offset on files with a non-zero start time.** mpv's `time-pos` starts at 0 (`rebase-start-time=yes`), while the frame index keeps ffprobe's raw packet timestamps; nothing converts between them. On a TS test file the offset was 1.4667 s (44 frames). Every `.ts`/`.m2ts`/`.mts` file is affected, and some MP4/MKV files are off by 1–2 frames. | **[verified]** ffprobe first packet at 132000/90000; mpv showed `00:00:00` | Do every index↔playback time conversion in one function using the demuxer start time (or set `rebase-start-time=no` and subtract only for display). Add a TS regression test. |
| 3 | **Smart render breaks rotated phone video.** The re-encoded ends get auto-rotated and the copied middle doesn't: the output has 25 portrait frames, 60 sideways frames and 10 portrait frames, and the rotation tag is gone. The frame count and duration are correct, so verification passes. | **[verified]** `executor.rs` commands replayed on a 90°-tagged H.264 file | Add `-noautorotate` to the re-encode inputs, restore the display matrix in the final mux, and add `-map_metadata 1` (the concat input currently drops creation date and GPS). |
| 4 | **The Linux `.deb` installs on systems where vide can't run.** It accepted `libmpv1`, but the code only loads `libmpv.so.2` / `libmpv.so`. | **[code]** `release.sh`, `discovery.rs:35` | **Packaging part fixed in this change** (`Depends: libmpv2`). Optionally also accept `libmpv.so.1`, and load libraries by soname through the dynamic loader instead of hard-coded directories. |

### Phase 2 — data loss and wrong output

| # | Finding | Location | Fix |
|---|---|---|---|
| 5 | **The rename collision check can overwrite another file.** It compares lowercase paths, so on a case-sensitive filesystem renaming `Clip`→`clip` while `clip.mp4` exists skips the check and overwrites it. **[code]** | `state.rs:623` | Compare canonical file identity (inode / file ID), not lowercased strings. Rename with a no-replace flag (`renameat2(RENAME_NOREPLACE)`, `renamex_np(RENAME_EXCL)`, `MoveFileExW` without `REPLACE_EXISTING`). |
| 6 | **Re-encodes drop `color_range`** (it's probed but never passed on), so full-range phone or OBS footage comes out washed out. HDR10 mastering metadata, MaxCLL and Dolby Vision are also dropped. **[code]** | `executor.rs:835` | Pass `-color_range`. For HDR sources pass `master-display`/`max-cll` to x265/NVENC, or refuse with a clear message. |
| 7 | **Exports only map `0:v:0` and `0:a?`.** Subtitles, data tracks (GoPro GPMF, iPhone metadata), timecode and chapters are lost, which contradicts "lossless". **[code]** | `executor.rs` | Map all compatible streams (`-map 0 -c copy` where the container allows it) plus `-map_metadata` and `-map_chapters`. |
| 8 | **Verification can't detect wrong frames.** It only checks frame count and duration, so it misses #2, #3 and corruption. A comment claims ±2 frames of tolerance, but the code is strict. | `verify.rs` | Hash the first and last exported frames and compare them with the source frames at the in and out points (two decodes); also check dimensions and rotation. This would have caught #2 and #3. |

### Phase 3 — stability

| # | Finding | Location | Fix |
|---|---|---|---|
| 9 | **vide cancels the user's logout, restart or shutdown on macOS:** `applicationShouldTerminate` returns `NSTerminateCancel`. **[code]** | `macos.rs:177-185` | Return `NSTerminateLater` and call `replyToApplicationShouldTerminate:YES` after shutdown. |
| 10 | **Playback events get dropped while minimized.** Every `time-pos` change is `try_send`'d into a channel capped at 256 events, and the channel is only read during redraws. While minimized it fills up, so EndOfStream and Error are dropped: auto-advance breaks and position saving stops. **[code]** | `backend.rs:177, 907` | Remove `FrameDisplayed` (position is already an atomic). Deliver EOS and errors as sticky flags or through a separate channel, and process them on `BgWake`, not only on redraw. |
| 11 | **Single-instance race:** Explorer's multi-select "Open" starts N processes at once and nothing stops more than one becoming the main instance. On Unix a second main instance deletes the first one's socket. The Windows pipe name is shared by all users and sessions. **[code]** | `single_instance.rs:4, 224` | Take a named mutex (Windows) or `flock` (Unix) first; name the pipe per user and session; use `FILE_FLAG_FIRST_PIPE_INSTANCE`. |
| 12 | **No crash handling.** GL setup calls `.expect()`, and the Windows release build has no console, so on a VM or RDP session without GL 3 the app just disappears. Logs go to a stdout nobody can see. **[code]** | `main.rs:290-374` | Panic hook, a rotating log file in the data directory, and a native error dialog. |
| 13 | **Toolchain debt:** 66 `float_literal_f32_fallback` warnings are marked as future hard errors; `rust-version = "1.85"` is wrong because let-chains need 1.88; diagnostics prints "vide 0.1.0"; unused dependencies. **[verified]** | `Cargo.toml:16`, `icons.rs`, `state.rs:2034` | Add `_f32` suffixes, set `rust-version = "1.88"`, use `env!("CARGO_PKG_VERSION")`, remove unused dependencies. |
| 14 | **No CI, and no tests in the `vide` crate.** Windows and Linux platform code has never run under test. | — | GitHub Actions on all three OSes: build, clippy `-D warnings`, tests, and a packaging smoke test. |

### Phase 4 — performance (to beat IINA)

**Already at the technological limit (don't spend time here):**
- *Decoding and rendering on macOS:* vide uses the same pipeline as IINA (libmpv render API → OpenGL, zero-copy VideoToolbox hardware decoding). Neither can decode faster.
- *Exact-seek latency:* showing frame N requires decoding from the previous keyframe K, so the cost is about the seek plus (N−K) × per-frame decode time. No player beats that. Fast keyframe seeks while dragging, then an exact seek once the pointer stops, is the optimal strategy, and vide already does it. The README's "~10 ms click-to-seek" only holds near keyframes.
- *Copying at keyframes and H.264 smart render:* smart render re-encodes only the partial groups of frames at the edges, which is the theoretical minimum. **[verified]** Under Apple's decoder, 60/60 copied frames were bit-identical to the source.

**Not at the limit, ordered by impact:**

| # | Finding | Fix |
|---|---|---|
| 15 | **Video is presented on the main thread, alongside blocking work.** IINA renders on its own thread; in vide any UI stall pushes the next frame back by at least one refresh, which shows as judder. Blocking work on that thread: the frame-index JSON cache (≈25 MB for 2 h at 60 fps) is written and read there (`state.rs:1601`, `:702`); SQLite writes every 5 s and on every volume change; a rename retry loop sleeps up to 180 ms (`state.rs:644`); folder scans on open; and `ffmpeg -version` (20–60 ms measured), SQLite and mpv initialise before the window appears. | Move all of that to worker threads. Store the index as a compact binary blob (≈16 B/frame) instead of JSON. Next step: a dedicated render thread with a shared GL context. |
| 16 | **Indexing reads the whole file** (ffprobe walks every packet): 0.8 s for 2.1 GB warm-cache, and file size divided by disk speed on a cold disk or NAS. For MP4/MOV, every frame's timestamp, size and keyframe flag is in the `moov` header. | Read the MP4/MOV index from the header (libavformat index entries, or parse the stts/ctts/stss/stsz tables directly): milliseconds, whatever the file size. Keep the scan for MKV/TS, where it is genuinely needed. |
| 17 | **Forward frame-step is done as an exact seek** (`state.rs:1044`), costing up to a whole keyframe interval of decoding per press. | Use mpv `frame-step` for forward steps; keep the seek for backward (already at the limit). |
| 18 | **Windows hardware decoding may not be zero-copy.** The render API is OpenGL-only; without `WGL_NV_DX_interop`, mpv falls back to `d3d11va-copy`, sending every frame through system RAM. | Check `hwdec-current` on Intel, AMD and NVIDIA. If it reports `-copy`, consider embedding mpv with `wid` (d3d11/gpu-next) and drawing the HUD in a transparent window on top. |
| 19 | **One extra full-frame copy per frame, through an 8-bit buffer** (≈4 GB/s at 4K60). The 8-bit buffer also rules out HDR/EDR, which IINA supports. | The optimal design lets the OS compositor stack separate layers: CALayer (macOS), DirectComposition (Windows), `wl_subsurface` (Wayland). Short term: a 16-bit float buffer plus EDR on macOS. |
| 20 | **Idle wakeups:** the mpv event thread polls every 25 ms forever (`backend.rs:819`), and a 120 ms UI timer adds about 8 vsync-blocking presents per second during playback. | `mpv_set_wakeup_callback` with a blocking wait; redraw for the HUD only while it is visible or animating. |
| 21 | **Memory and quality settings:** the demuxer cache is 200 + 100 MiB per file (mpv's defaults are 150 + 50), and `vd-lavc-fast=yes` turns on non-spec-compliant software decoding shortcuts. | Use mpv's defaults. |

### Phase 5 — losslessness upgrades (the biggest gap against the product goal)

| # | Finding | Fix |
|---|---|---|
| 22 | **A frame-exact cut with zero re-encoding is possible for MP4/MOV through edit lists.** **[verified]** A cut at 0.5 s (mid-GOP): the file holds 120 packets, and both ffmpeg and Apple AVFoundation show exactly 105 frames, starting at frame 15, bit-identical to the source. QuickTime's own Trim works this way. `-avoid_negative_ts make_zero` (`executor.rs:468`) currently prevents it. | Add an "exact, no re-encode" mode for MP4/MOV, with smart render as the universally compatible option (some apps ignore edit lists). Edit lists also make the audio edges sample-exact (today audio is cut at packet boundaries, up to ~21 ms off). |
| 23 | **HEVC always gets a full re-encode when the cut isn't on a keyframe** — the iPhone default, so most real-world cuts are lossy. | HEVC smart render: same principle, but it needs matching VPS/SPS/PPS and handling of CRA/RASL leading frames. Validate with the frame-hash check (#8). |
| 24 | **Smart render isn't checked against open GOPs.** Open-GOP H.264 (keyframe flag on non-IDR I-frames, common in TS/MKV) would corrupt the leading frames of the copied middle; interlaced AVCHD is untested. | Require IDR keyframes for the copied range, or detect recovery-point I-frames and widen the re-encoded edge. |
| 25 | **Intra-only codecs get re-encoded for no reason.** MJPEG, DNxHD, VP8, MPEG-4 and other codecs missing from the capability table fall back to a full H.264 re-encode, although an all-intra codec can be copied at any frame. | Copy intra-only codecs; add table entries. |
| 26 | **Full re-encodes default to hardware encoders**: fast, but larger and lower quality per bit. | Let the user choose quality-first (x264/x265) or speed-first. |

### Phase 6 — design and maintainability (ongoing)

- `AppState` is 2.1k lines with about 130 fields, and `ui.rs` is 4k lines. Split them into playback, trim/export, window and transition modules.
- Behaviour depends on about 20 hard-coded millisecond timeouts (35, 450, 90, 22, 24, 40, 1200, 2500, …). Replace them with explicit states driven by mpv events.
- Seek coalescing is implemented three times with three different timeouts (`backend.rs:260, 546, 828`). Keep one.
- State reaches the UI twice over: through snapshot versions and through the event channel. Keep one.
- Comments should state what must stay true, not marketing ("ZERO…!").
- The Windows zip is 125 MB with two copies of FFmpeg (shinchiro's `libmpv-2.dll` already links it statically). Consider a slimmer FFmpeg CLI build.

**Strengths to keep:** clean crate boundaries; timestamps as exact rational numbers; write to a
temp file → verify → rename, with a fallback ladder; `safe_input_arg` and no shell invocation;
file dialogs off the main thread; cached encoder probing; an event loop that otherwise sleeps
when idle.

---

## README follow-up

**Done** in the working tree alongside phases 3–6: `README.md` now covers every point below
(download table, license section, build instructions, feature claims, known limitations). The
list is kept as the checklist that was applied:

- **Download table:** state the real macOS minimum (after #1); for the `.deb`, require `libmpv2` (Ubuntu 22.04 / Debian 11 are not supported unless libmpv1 support is added); mention the `*-third-party-sources.tar` downloads.
- **License section:** point to the new `LICENSE` file and `THIRD-PARTY-NOTICES.txt`, list the bundled FFmpeg/mpv versions, and explain where the corresponding source is and the written offer.
- **Building from source:** Rust **1.88+** (not 1.85); Windows packaging now uses pinned, checksum-verified runtimes (`WIN_*` in `scripts/release.sh`) instead of hand-downloaded `latest` builds; and the toolchain is actually `x86_64-pc-windows-gnu` via `cargo zigbuild`, not MSVC as currently written.
- **Feature claims:** remove or qualify "~10 ms click-to-seek" (only near keyframes) and "per-file session trim memory" (the code resets trims); describe the export modes as they then exist (edit-list exact mode, HEVC smart render, stream mapping, HDR handling); state that verification checks frames, once #8 lands.
- **Already true after phases 1–2 (add now):** exports keep subtitles (converted per container), chapters, metadata, rotation and colour range; HDR10 re-encodes keep their metadata (Dolby Vision is not kept); every export is checked frame-by-frame at both ends before it replaces anything; renaming never overwrites another file; TS/M2TS/MTS trims are frame-exact.
- **Known limitations:** HDR output, Windows zero-copy status (#18), MKV indexing time.
