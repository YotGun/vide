//! Wall-clock time of every kind of export on a real file, from the button to the published clip.
//!
//! `VIDE_EXPORT_BENCH=<video> cargo test -p ffmpeg-worker --release --test export_bench -- --ignored --nocapture`
//!
//! `VIDE_BENCH_TOOLS` picks the folder with ffmpeg and ffprobe. Measure with the shared build that
//! ships: the static build most people download takes over half a second just to start.
use ffmpeg_worker::{
    PartCache, detect_hardware_encoders, discover_tools, execute_export_spans, plan_export_spans,
    prepare_export,
};
use media_core::{
    CodecCapabilityTable, CustomSettings, EncoderProfileTable, ExportOptions, FileFingerprint,
    FrameRef, GifSettings, Preset, RequestedExportMode, TrimSelection,
};
use media_index::{build_frame_index, probe_media};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

#[test]
#[ignore = "set VIDE_EXPORT_BENCH to a video file"]
fn benchmark_exports() {
    let src = PathBuf::from(std::env::var_os("VIDE_EXPORT_BENCH").unwrap());
    let runs: usize = std::env::var("VIDE_BENCH_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    let only = std::env::var("VIDE_BENCH_ONLY").unwrap_or_default();
    let found = discover_tools();
    let exe = |name: &str, other: Option<PathBuf>| match std::env::var_os("VIDE_BENCH_TOOLS") {
        Some(dir) => PathBuf::from(dir).join(format!("{name}{}", std::env::consts::EXE_SUFFIX)),
        None => other.expect("ffmpeg and ffprobe in runtime/ or PATH"),
    };
    let ffmpeg = exe("ffmpeg", found.ffmpeg.clone());
    let ffprobe = exe("ffprobe", found.ffprobe.clone());
    let cancel = AtomicBool::new(false);
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1e3;

    let t = Instant::now();
    let probe = probe_media(&ffprobe, &src).unwrap();
    let probed = ms(t);
    let t = Instant::now();
    let index = build_frame_index(&ffprobe, &src, &cancel).unwrap();
    println!(
        "probe {probed:.0} ms, index {:.0} ms, {} frames",
        ms(t),
        index.entries.len()
    );
    let encoders = EncoderProfileTable::default();
    let t = Instant::now();
    let hw = detect_hardware_encoders(&ffmpeg, &encoders);
    println!("encoder detection {:.0} ms: {hw:?}", ms(t));

    let caps = CodecCapabilityTable::default();
    let fast = std::env::var_os("VIDE_BENCH_FAST").is_some();
    let custom = |preset, resolution, fps| {
        RequestedExportMode::Custom(CustomSettings {
            preset,
            resolution,
            fps,
            target_kb: 10_000,
            fast,
        })
    };
    let fps = index.entries.len() as f64 * 1e6 / index.total_duration_us() as f64;
    let after = |secs: f64| (secs * fps) as usize;
    let key = index.last_keyframe_at_or_before(after(20.0)).unwrap();
    let native = RequestedExportMode::Native;
    // One frame past a keyframe's successors costs the most to cut there exactly.
    let exact = key + 7;
    let three = [0, 1, 2].map(|i| (exact + after(20.0) * i, 10.0));
    // (name, first frame and seconds of every part, mode, edit list, encoded ahead of time)
    for (name, parts, mode, edit_list, prepared) in [
        ("copy 30s", &[(key, 30.0)][..], native, false, false),
        ("instant 30s", &[(exact, 30.0)], native, true, false),
        ("exact 10s", &[(exact, 10.0)], native, false, false),
        ("exact 30s", &[(exact, 30.0)], native, false, false),
        ("exact 30s prepared", &[(exact, 30.0)], native, false, true),
        ("exact 3x10s", &three, native, false, false),
        ("exact 3x10s prepared", &three, native, false, true),
        (
            "custom medium 30s",
            &[(exact, 30.0)],
            custom(Preset::Medium, 0, 0),
            false,
            false,
        ),
        (
            "custom 720p30 30s",
            &[(exact, 30.0)],
            custom(Preset::Medium, 720, 30),
            false,
            false,
        ),
        (
            "10 MB target 30s",
            &[(exact, 30.0)],
            custom(Preset::Target, 720, 30),
            false,
            false,
        ),
        (
            "gif 10s",
            &[(exact, 10.0)],
            RequestedExportMode::Gif,
            false,
            false,
        ),
    ] {
        if !name.contains(&only) {
            continue;
        }
        let frame = |i: usize| FrameRef {
            index: i,
            ts: index.timestamp(i).unwrap(),
        };
        let spans: Vec<TrimSelection> = parts
            .iter()
            .map(|&(first, secs)| {
                let last = first + after(secs) - 1;
                TrimSelection {
                    source_path: src.clone(),
                    fingerprint: FileFingerprint::from_path(&src).unwrap(),
                    in_frame: frame(first),
                    out_frame: frame(last),
                    out_exclusive: index.exclusive_end(last).unwrap(),
                }
            })
            .collect();
        let mut times = vec![];
        let mut size = 0;
        let mut kind = String::new();
        for run in 0..runs {
            let ext = if mode == RequestedExportMode::Gif {
                "gif"
            } else {
                "mp4"
            };
            let out =
                std::env::temp_dir().join(format!("vide_bench_{}_{run}.{ext}", std::process::id()));
            let _ = std::fs::remove_file(&out);
            let options = ExportOptions {
                requested_mode: mode,
                gif: GifSettings::default(),
                output_path: out.clone(),
                edit_list,
                hardware_decode: true,
            };
            let cache = PartCache::default();
            if prepared {
                let plan = plan_export_spans(
                    &spans,
                    &index,
                    Some(&probe),
                    &options,
                    &caps,
                    &encoders,
                    &hw,
                    false,
                );
                let ready = prepare_export(&ffmpeg, &ffprobe, &src, &plan, &index, &cache, &cancel);
                assert!(ready.is_ok(), "{ready:?}");
            }
            let t = Instant::now();
            let result = execute_export_spans(
                &ffmpeg,
                &ffprobe,
                &spans,
                &index,
                Some(&probe),
                &options,
                &caps,
                &encoders,
                &hw,
                &cache,
                None,
                &cancel,
            );
            times.push(ms(t));
            match result {
                Ok(r) => {
                    kind = format!(
                        "{:?} {}",
                        r.actual_mode,
                        r.fallback_note.unwrap_or_default()
                    );
                    size = std::fs::metadata(&out).unwrap().len();
                }
                Err(e) => kind = format!("FAILED {e}"),
            }
            if std::env::var_os("VIDE_BENCH_KEEP").is_none() {
                let _ = std::fs::remove_file(&out);
            }
        }
        times.sort_by(f64::total_cmp);
        println!(
            "{name:20} {:8.0} ms  (best {:.0})  {:7.2} MB  {kind}",
            times[times.len() / 2],
            times[0],
            size as f64 / 1e6
        );
    }
}
