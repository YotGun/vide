# vide • Indonesia

The 35-second launch film and 15-second social cut are 1920 × 1080 at 60 fps, with stereo AAC audio. Both are landscape. The camera moves, typography, key presses and timing are editable in [film/index.html](film/index.html).

## Local files

- [Footage credits and direct links for publishing](credits.txt). Both MP4s show the creators on the closing card and include the source links in their comment metadata.
- [Original Pexels clips](sources/) for local editing. The source archive includes these unmodified files. Publish the rendered films and credits separately.

- [Launch film](out/vide-launch-1080p60.mp4)
- [Social cut](out/vide-social-1080p60.mp4)
- [Clean, unadorned window recording](film/assets/player.mp4) through the export sheet. The take ends before the local output path appears.
- [Actual export from vide](film/assets/Indonesia.mp4) with 240 frames of Nusa Penida. The decoded frame hash matches source frames 120 through 359 inclusive. This cut uses stream copy. Other cut points may require re-encoding.
- [Original score](film/assets/score.wav) and [short score](film/assets/short.wav). Regenerate with `python score.py` using NumPy and SciPy.
- [Social edit and audio mastering](finish.ps1) with an edit list in frames.

## Edit and render

The local project includes the media. The MP4 and WAV assets, output, build caches and recordings are excluded from Git. Keep a copy of the film folder with its assets if moving the edit. The archive in out contains the composition, media, original clips, credits, music and scripts. Extract it as the launch folder in the vide repository for the PowerShell scripts.

Use Node 22.19+ and PowerShell 7 on Windows with the project's FFmpeg and FFprobe binaries in the sibling runtime folder. From the launch directory, run `npm ci` if needed, then `npm run preview` for HyperFrames Studio or `npm run render` for both MP4s. The first render can download Chrome. The final mux takes the stereo master directly from the WAV. The social edit uses the same rendered picture and a separate mix.

## Recording

The capture uses a separate copy of the local development build, with its own library and scripted calls to the app's existing functions. It displays and records the actual vide window. The motion graphics and shortcut labels are added in the edit. The normal application source and settings are unchanged.

To capture another take, run `./media.ps1`, `./build-demo.ps1` and `./record.ps1 take04` from this directory with an unused take name. Close other vide instances first. The build needs the Rust dependencies in the local Cargo cache. Capture requires Windows Graphics Capture and the bundled runtime. Inspect the new take and sync the edit before replacing either media file in film/assets. The player recording was cut to 21.30 seconds without transcoding. Keep the full take private because the app can display the local output path.

## Footage and credits

All three shots were sourced from Pexels under its [license](https://www.pexels.com/license/). The original clips were trimmed, conformed to 60 fps and color adjusted for the demo.

- Bali rice terraces by [Florian Delée](https://www.pexels.com/video/aerial-view-of-lush-bali-rice-terraces-33972057/)
- Mount Bromo by [Besu Yapım](https://www.pexels.com/video/adventure-drive-across-volcanic-bromo-landscape-37304012/)
- Nusa Penida by [Camilo Rodriguez](https://www.pexels.com/video/aerial-view-of-majestic-nusa-penida-cliffs-31549240/)

The vide logo comes from this repository. The Manrope and IBM Plex Mono licenses are included alongside the fonts. The composition uses GSAP and HyperFrames.

