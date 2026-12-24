# Player and trimming guide

## Save a sequence of clips

1. Open a video and press `Ctrl+Shift+E`. The first use opens setup. Reopen setup through **… → Quick Export Settings** beside the Quick Export button in Trim.
2. Choose **Beside Video** to save alongside each source, or **Fixed Folder** to use the same destination for every clip. **Browse** changes that folder. Enter a pattern such as `{name}_clip_{index:03}`. Check the live filename beneath it.
3. Choose **Native** for the automatic cut planner, or **Custom** for a re-encoded MP4. To cap a clip at 10 MB, select **Target**, enter `10`, and choose the FPS and resolution limits. Click **Save Quick Export**.
4. Press `T` and use `I` and `O` to mark the first and last frames to include. Click either timestamp to type it. `Shift+I` and `Shift+O` jump to those frames.
5. Click **Quick Export** or press `Ctrl+Shift+E` for each cut. You can immediately make another selection or open a different file. To export several parts of one video, split it into segments. See [Segments](#segments).
6. Open the queue with `Ctrl+J` or click the progress badge. Cancel a pending or active job, retry a failed or cancelled one, or reveal or copy a completed file. Each retry uses the original job's source, range, destination and quality. If a folder disappeared, restore it before retrying. Use a fresh export for a different destination.

For a one-off clip use `Ctrl+E`. The sheet has its own destination and remembers its own choices during the session. Only **Save Quick Export** replaces the saved configuration. On macOS use Command for Ctrl combinations. Press `?` in the player to inspect and change bindings.

### Segments

A video starts as one segment. Everything below works with the mouse or the keyboard, and `Ctrl+Z` undoes each step.

| Action | Mouse | Key |
| --- | --- | --- |
| Cut the active segment in two at the playhead | **SPLIT** in the Trim bar | `X` |
| Shorten or extend the active segment | Drag a handle, or click **IN** or **OUT** to type a time | `I` and `O` |
| Keep a part that was removed | Hover over the empty stretch and click **+**, or **NEW SEGMENT** in the list | `N` |
| Delete the active segment | The bin in the Trim bar, or **×** in the list | `Delete` |
| Go to another segment | Click it on the timeline or in the list | `Shift+,` and `Shift+.` |
| Leave a segment out without deleting it | Its checkbox in the list | |
| Begin again with the whole video | **START OVER** in the list | |

The bin and **×** are disabled while there is only one segment. Outside Trim, `Delete` still asks about the file.

Playback in Trim shows the result: it jumps from the end of one segment to the start of the next and stops after the last. The exported join has no pause. **JOINED** writes one file and is the default. **SEPARATE FILES** writes one per segment with `_001`, `_002` and so on. Two or more segments, or a named one, are remembered for each file. A plain IN and OUT is not. Ranges saved in earlier versions open as segments.

### Names and existing files

| Pattern part | Value |
| --- | --- |
| `{name}` | Source name without its final extension |
| `{index}` or `{index:03}` | Next available sequence number. Zero padding accepts widths 1 through 9. |
| `{in}` and `{out}` | Included boundary times in `HH-MM-SS-mmm` form |
| `{date}` and `{time}` | Local date and time when queued, in `YYYY-MM-DD` and `HH-MM-SS` form |

Use literal text and tokens without an extension. Unknown tokens, unbalanced braces, path separators, control characters and invalid platform filenames are rejected. A pattern without an index gets a numeric suffix on collision. Numbering checks existing files and active and pending jobs each time. Temporary work stays on the destination volume. Publishing the verified result refuses to replace a file even if it appeared after the job started.

### What the export settings mean

- **Native** evaluates both boundaries for stream copy. When necessary it uses an edit list if enabled and compatible, smart rendering or full encoding. An edit list can retain hidden footage. **Snap for Copy** in the one-off Native sheet shows the signed changes to IN and OUT and moves them only on request. The planner checks the proposed pair with edit lists disabled. Open GOPs and verification failures can still require a fallback.
- **Custom** offers High, Medium, Low and Target. It encodes H.264 with the first audio stream encoded as stereo AAC when present. Subtitle tracks, other audio tracks and player viewing adjustments are excluded. FPS limits drop samples without duplicating them. Resolution limits apply to the shorter display edge, including portrait videos. Source keeps the original size subject to even dimensions. One output frame represents a selection too short for a second sample at the chosen rate.
- **Target** counts the finished MP4 in decimal MB. It reserves space for sound and container data, measures the encoded file and tries up to three encodes with the same range, dimensions and FPS. An infeasible limit leaves the destination free. Increase the limit, shorten the clip, or lower the resolution or frame rate. Other preset sizes are estimates.
- **Joined segments** copy the video between cuts when every segment allows it. Otherwise the whole join is encoded once, so the quality is even. Sound is encoded once, with a 5 ms fade on each side of a join. Chapters move with the footage. Subtitles are left out. Edit lists are not used, so removed footage is never hidden in the file.
- **GIF** retains the palette, FPS, width, colors, dither and loop controls.

Jobs run in order, one at a time. Segments, preferences and the waveform cache persist locally. Segments and cached waveforms use the same source path, size and modification time as the frame index. Undo history resets when you switch files. The queue lasts for the current app session. Closing vide cancels active work and discards pending jobs. Keep it open while jobs finish.

## Where the controls live

| Task | Placement and behavior |
| --- | --- |
| Inspect a moment | Hover or scrub on the existing seekbar. Time appears immediately. The frame and chapter title sit above the pointer and fade on exit. A **KEYFRAME** badge marks the temporary preview while you move. The exact frame replaces it when you pause. While the pointer rests or moves slowly, vide decodes every frame around it, up to 600, so nearby frames appear at once. Both timelines also share up to 64 preloaded keyframes and 96 recently viewed thumbnails. The buffer clears when you change files. |
| Navigate a folder | Click the counter or press `Ctrl+Tab`. Every sort or search starts at the top and keeps the playing file selected. The unfiltered file count determines the popup height. Auto-play next and wrap are in **Settings → Files & Folders**. Mouse back and forward follow the same order. Select a file or dismiss the list to return to playback. |
| Inspect media and playback | Press `Ctrl+I` or choose **Settings → Diagnostics**. Use the wheel, Up/Down, Page Up/Down or Home/End to scroll. **Copy** includes the filename, available track details and playback system information. `Esc` closes the overlay. |
| Find a chapter or position | **Settings → Playback** holds Go To, Undo Seek and chapters when available. `C` opens the chapter list. `Ctrl+G` previews a timestamp, `#120` for the 120th indexed frame, or `50%` before seeking. `Ctrl+Backspace` undoes a seek. |
| Capture and share | The video metadata row has a camera. Click it or press `Ctrl+C` to copy the source frame. Right-click to save a PNG beside the video or choose a folder. The menu remembers the frame you clicked while playback continues. `S` saves beside the video. The checkmark clears after about a second. `Ctrl+Shift+C` copies the timestamp. Hidden controls stay hidden. |
| Control speed and repeats | The existing speed badge shows the temporary 2× rate after holding Space for 300 ms. Release or switch focus to restore speed. Tap Space for playback. `B` sets A, sets B and clears the interval in succession. Trim pauses at OUT. File and A–B repeat resume on leaving Trim. |
| Watch in a small window | Click the picture-in-picture icon beside the camera or press `P` for an always-on-top compact window with play, mute and **Return**. Return, `P` or Escape restores the previous window. `Ctrl+P` pins the regular player. **Settings → Window & Input** holds pin while playing, pause on minimize and the optional progress line shown when the HUD hides. |
| Inspect the picture or file | Under **Settings → Video & Audio**, the − and + buttons rotate the picture by 90° in either direction. Rotation resets on file change and stays out of exports. Find **Reveal in Folder** and **Media Information** in **Files & Folders**. |
| Adjust audio and subtitles | The tracks popover groups track selection and both delays. Subtitle style and preferred languages live one level deeper. Drop a subtitle file onto the player to attach it. Enable track and speed recall under **Playback** and volume boost with a limiter under **Video & Audio**. |
| Change input and history | Use **Window & Input** for click and wheel behavior, **Files & Folders** for recent files and **Playback** for the sleep timer. Select a shortcut row to remap it, or use Escape to abandon the edit. Conflicts appear with the selected row. Text entry keeps its editing shortcuts. The system media session follows active playback. |
| Refine a selection | The Trim bar keeps IN and OUT editable. Dragging either handle previews the included frame. Equal marks select one frame. `Ctrl+Z` and `Ctrl+Y` treat a drag as one edit. `Ctrl+Scroll` zooms around the pointer, `Shift+Scroll` pans, `Shift+F` fits the cut and `Shift+R` restores the full timeline. The overview appears only while zoomed. |
| Revisit cuts | Click **…** beside **Quick Export** or press `Ctrl+U` for settings, the queue and timeline fit. The segments chip opens the list of segments. Trim loads and caches a waveform automatically when the source has audio. Done keeps the marks for the open file. Switching videos resets a plain selection to the entire video, even when returning to a previous file. Two or more segments come back with the file. |
| Export and review | Native, Custom and GIF share one summary, destination and footer. Target reveals its field in the preset area so FPS and resolution stay put. Short windows scroll the form above the actions. The queue badge appears when work or results exist and disappears after dismissal. |

Each menu opens at the top. The main Settings menu puts diagnostics and updates below a divider. Hover tips use the same square border and JetBrains Mono text as the Settings control. Quick Export switches between the Native summary and Custom controls in 140 ms while keeping the save button stationary.

Controls use the existing 120 ms hover and 150 ms icon transitions. Popovers travel 6 px over 115 ms on entry and exit. The sheet travels 8 px over 130 ms in and 120 ms out. A dismissing surface stops accepting input while the animation finishes. Escape returns focus to a remembered trigger. Routine shortcuts update the control or picture directly.

## Verification on Windows

The initial review used the existing Rust UI and event handlers and all four repository screenshots. A separate hidden-window build used an isolated database and single-instance endpoint. Native OpenGL framebuffer captures covered playback, Trim, settings, shortcuts, tracks, saved ranges, the queue, all export modes, Target validation, progress, long titles and a decoded hover frame. Layouts included 480×270, 960×540, 2× scaling, a 1920×1080 fullscreen layout and the compact player.

The workspace tests exercise synthetic pointer and keyboard input, field validation, stable tab sizes, disabled closing controls, drag undo, zoom, menu reversal, hidden HUD idle behavior, shortcut uniqueness, speed restoration, playlist sorting, SQLite invalidation, audio-only playback, external subtitles, delays, repeat, boost, capture and waveform generation. Real FFmpeg checks include Native stream copy, smart rendering, edit lists, rotation, reordered frames, TS, subtitle handling, GIF, all Custom presets, variable frame rates, silent portrait video, single-frame cuts, impossible targets, collisions, missing sources and folders, cancellation and retry.

The batch acceptance test queues three different ranges, switches files and changes the preset. It checks the first and last decoded frames, counts, distinct names and 10 MB ceiling for the first three clips. It checks the fourth clip's new dimensions, reopens the settings database and verifies that numbering continues at 004 for the original file.

A Windows benchmark used a two-minute 720p H.264 file with keyframes about two seconds apart. After three seconds of playback preparation, 20 jumps to new positions took a median 0.018 ms to supply a thumbnail to the UI, down from 7.637 ms. The corresponding exact frame took 18.9 ms, down from 79.6 ms. A cold request before buffering took 29 ms to supply the first image. These timings exclude GPU presentation and monitor refresh. Both two-minute and ten-minute samples supplied a thumbnail on all 180 updates of a simulated sweep after buffering. Results vary with keyframe spacing, decoder, disk speed and system load.

To repeat the measurement, set `VIDE_PREVIEW_BENCH` to a local video path and run `cargo test --locked -p vide benchmark_preview_buffer -- --ignored --nocapture`. The benchmark resets the buffer for the sweep. The overview holds up to 3.94 MiB of decoded RGBA images in memory. The player keeps recent textures separately and releases the preview decoder after 15 seconds of inactivity.

A concurrent run played the 720p sample while decoding a timeline thumbnail and encoding a 480p, 24 fps Target clip. The player advanced 3.00 seconds during 3.004 seconds of wall time and rendered 91 frames. The 279-frame MP4 measured 9,433,646 bytes against a 10,000,000-byte ceiling.

### Speed compared with v0.4.1

Measured on an i5-13600K with a Radeon RX 9070 XT, using the FFmpeg build that ships with vide. The 1080p file is H.264 at 60 fps and 35 Mb/s. The 4K file is HEVC at 60 fps. Export times are medians of two or more runs and include verification.

| Export | 1080p, v0.4.1 | 1080p, now | 4K, v0.4.1 | 4K, now |
| --- | ---: | ---: | ---: | ---: |
| Stream copy, 30 s | 5.7 s | 1.5 s | 5.4 s | 3.5 s |
| Edit list, 30 s | 17.5 s | 1.1 s | 45.1 s | 3.7 s |
| Exact cut, 10 s | 8.1 s | 2.5 s | 12.0 s | 10.2 s |
| Exact cut, 30 s | 7.3 s | 2.5 s | 21.3 s | 18.8 s |
| Custom Medium, 30 s | 17.3 s | 10.3 s | 71.4 s | 40.8 s |
| Custom 720p at 30 fps, 30 s | 6.7 s | 4.0 s | 15.5 s | 8.9 s |
| Target 10 MB, 30 s | 6.8 s | 3.9 s | 15.6 s | 8.8 s |
| GIF, 10 s | failed | 3.5 s | failed | 5.1 s |

| Timeline preview | 1080p, v0.4.1 | 1080p, now | 4K, v0.4.1 | 4K, now |
| --- | ---: | ---: | ---: | ---: |
| Exact frame after a jump | 206 ms | 82 ms | 841 ms | 383 ms |
| Exact frames in 180 updates, pointer moving 3 frames per update | 0 | 164 | 0 | 156 |

Exact cuts of 4K HEVC are limited by the graphics card's encoder, and jumps in 4K by its decoder. On macOS, saved frames, Custom and GIF exports and full re-encodes always decode on the processor, because VideoToolbox returned slightly different colors than the video holds. Playback of both files holds 60 fps without dropped frames, also while previews are decoded.

Repeat the export measurements with `VIDE_EXPORT_BENCH` set to a video: `cargo test --release -p ffmpeg-worker --test export_bench -- --ignored --nocapture`.

### Local performance sample

Three launches per version used a hidden Windows debug build and a generated 12-second 1280×720 30 fps H.264 sample. The harness paused at the first active video frame. The table reports medians. CPU time is the process time accrued from seconds four through seven with no hardware-encoder cache. The original build was still probing encoders in that window. The new build waits until Native trimming or encoder information needs the probe and caches its result. A zero reading is limited by the process timer's resolution.

| Measurement | Original | Updated |
| --- | ---: | ---: |
| Startup to first active video | 324 ms | 304 ms |
| Paused process CPU in a 3 s interval | 2,641 ms | 0 ms |
| Working set at 4 s | 186.3 MiB | 209.2 MiB |
| Hardware auto-copy seek, exact / keyframe | 101.2 / 10.4 ms | 118.0 / 10.9 ms |
| Software seek, exact / keyframe | 44.2 / 9.5 ms | 43.8 / 9.7 ms |

Seek measurements use the repository's libmpv benchmark, ten seeks per mode in each run. A follow-up alternated the original and updated builds for 80 hardware exact seeks each. Averages were 110.93 and 110.85 ms respectively. The original difference did not reproduce. The working set increased in the startup sample. These small samples include driver and process startup variability. They do not establish performance on other machines or sustained idle CPU after the original encoder probe finishes.

### Remaining manual checks

The Windows harness exercised the fullscreen layout without a physical fullscreen transition. Verify native window restoration across monitors, system media keys, clipboard paste into other apps, the folder picker, actual read-only and network volumes, and a complete keyboard-only pass on each supported desktop before distributing a release. macOS and Linux builds, very long real-world recordings and sustained high-resolution playback during a long encode remain unverified.
