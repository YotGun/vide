//! `FrameSource` draws the frames it was asked for, whatever came before.
use media_core::VideoFitMode;
use playback_mpv::{Canvas, FrameSource, Look, Progress, Target};
use std::{
    ops::RangeInclusive,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    time::{Duration, Instant},
};

const W: usize = 320;
const H: usize = 180;
const BITS: usize = 10;
const FPS: f64 = 60.0;
const FRAMES: usize = 600;

fn runtime_tools() -> Option<(PathBuf, PathBuf)> {
    let tools = ffmpeg_worker::discover_tools();
    let Some(mpv) = tools.libmpv else {
        assert!(
            std::env::var_os("VIDE_REQUIRE_LIBMPV").is_none(),
            "libmpv not found (VIDE_REQUIRE_LIBMPV is set)"
        );
        eprintln!("skipping: libmpv not found");
        return None;
    };
    Some((mpv, tools.ffmpeg.expect("ffmpeg")))
}

/// Every picture shows its frame number as black and white bars, lowest bit on the left.
fn numbered(ffmpeg: &Path, name: &str, bframes: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("vide_runs_{name}_{}.mp4", std::process::id()));
    let bars: Vec<_> = (0..BITS)
        .map(|b| {
            let w = W / BITS;
            format!(
                "drawbox=x={}:w={w}:h={H}:color=white:t=fill:enable='mod(floor(n/{}),2)'",
                b * w,
                1 << b
            )
        })
        .collect();
    let status = Command::new(ffmpeg)
        .args(["-nostdin", "-y", "-v", "error", "-f", "lavfi", "-i"])
        .arg(format!("color=c=black:s={W}x{H}:r={FPS}"))
        .args(["-vf", &bars.join(","), "-frames:v", &FRAMES.to_string()])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-crf", "20"])
        .args(["-g", "250", "-keyint_min", "250", "-sc_threshold", "0"])
        .args(["-bf", bframes, "-pix_fmt", "yuv420p"])
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());
    path
}

fn number(rows: &[u8]) -> usize {
    (0..BITS)
        .filter(|b| rows[(H / 2 * W + b * (W / BITS) + W / BITS / 2) * 4] > 128)
        .map(|b| 1 << b)
        .sum()
}

struct Player {
    source: FrameSource,
    woken: mpsc::Receiver<()>,
}

impl Player {
    fn new(mpv: &Path) -> Self {
        let (tx, woken) = mpsc::channel();
        let source = FrameSource::new(mpv, Canvas::Memory, move || {
            let _ = tx.send(());
        })
        .unwrap();
        Self { source, woken }
    }

    fn open(&mut self, file: &Path) {
        let look = Look {
            hardware_decode: false,
            rotation: 0,
            fit: VideoFitMode::Fit,
        };
        self.source.open(file, &look).unwrap();
    }

    fn ask(&mut self, frames: RangeInclusive<usize>) {
        self.ask_inside(frames, None);
    }

    fn ask_inside(&mut self, frames: RangeInclusive<usize>, inside: Option<usize>) {
        let times = frames.map(|f| f as f64 / FPS).collect();
        let inside = inside.map(|f| f as f64 / FPS);
        self.source.run(times, 1.0 / FPS, inside).unwrap();
    }

    /// The numbers on the pictures of the run, in the order asked for.
    fn finish(&mut self, count: usize) -> Vec<usize> {
        self.finish_every(count, 1, Duration::ZERO)
    }

    /// The same with a picture of every `every`th frame, waiting for up to `patience` at a time.
    fn finish_every(&mut self, count: usize, every: usize, patience: Duration) -> Vec<usize> {
        let mut pictures = vec![vec![0u8; W * 4 * H]; count.div_ceil(every)];
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < end, "timed out");
            let _ = self.woken.recv_timeout(Duration::from_millis(100));
            let mut slots: Vec<_> = pictures.iter_mut().map(Some).collect();
            let progress = self
                .source
                .pump(Instant::now() + patience, |n| {
                    if n % every > 0 {
                        return Target::Nowhere;
                    }
                    Target::Pixels {
                        rows: slots[n / every].take().unwrap(),
                        width: W,
                        height: H,
                    }
                })
                .unwrap();
            if progress == Progress::Done {
                return pictures.iter().map(|p| number(p)).collect();
            }
        }
    }

    fn get(&mut self, frames: RangeInclusive<usize>) -> Vec<usize> {
        self.ask(frames.clone());
        self.finish(frames.count())
    }
}

#[test]
fn runs_hold_the_frames_asked_for() {
    let Some((mpv, ffmpeg)) = runtime_tools() else {
        return;
    };
    for bframes in ["0", "3"] {
        let file = numbered(&ffmpeg, &format!("bf{bframes}"), bframes);
        let mut player = Player::new(&mpv);
        // Asked for while the file is still opening.
        player.open(&file);
        for run in [
            120..=151,
            // Right before and across a keyframe, one frame, the first and the last one.
            200..=249,
            240..=260,
            250..=250,
            0..=7,
            FRAMES - 12..=FRAMES - 1,
            FRAMES - 1..=FRAMES - 1,
            0..=0,
        ] {
            let expected: Vec<_> = run.clone().collect();
            assert_eq!(player.get(run), expected, "{bframes} B-frames");
        }
        let _ = std::fs::remove_file(file);
    }
}

#[test]
fn a_whole_group_can_be_drawn_in_part() {
    let Some((mpv, ffmpeg)) = runtime_tools() else {
        return;
    };
    let file = numbered(&ffmpeg, "part", "2");
    let mut player = Player::new(&mpv);
    player.open(&file);
    // From the keyframe, or from a frame that is none although the player was told so.
    for (frames, inside, every, patience) in [
        (250..=499, Some(375), 4, 0),
        (0..=599, Some(125), 7, 5),
        (250..=491, None, 4, 50),
        (240..=270, Some(375), 1, 5),
        (260..=260, Some(262), 1, 0),
        (250..=250, Some(300), 1, 0),
    ] {
        let expected: Vec<_> = frames.clone().step_by(every).collect();
        player.ask_inside(frames.clone(), inside);
        let patience = Duration::from_millis(patience);
        let got = player.finish_every(frames.count(), every, patience);
        assert_eq!(got, expected);
    }
    let _ = std::fs::remove_file(file);
}

#[test]
fn a_new_run_replaces_the_one_before() {
    let Some((mpv, ffmpeg)) = runtime_tools() else {
        return;
    };
    let file = numbered(&ffmpeg, "replace", "2");
    let mut player = Player::new(&mpv);
    player.open(&file);
    // Give the replaced run a different head start each time: nothing done, still seeking,
    // some frames drawn.
    let mut scrap = vec![0u8; W * 4 * H];
    for wait in 0..40 {
        player.ask(200..=240);
        let end = Instant::now() + Duration::from_millis(wait);
        while Instant::now() < end {
            let _ = player.woken.recv_timeout(Duration::from_millis(1));
            let rows: *mut [u8] = scrap.as_mut_slice();
            let progress = player.source.pump(Instant::now(), |_| Target::Pixels {
                rows: unsafe { &mut *rows },
                width: W,
                height: H,
            });
            if progress.unwrap() == Progress::Done {
                break;
            }
        }
        if wait % 3 == 0 {
            player.source.cancel();
        }
        let first = 30 + wait as usize * 13;
        let expected: Vec<_> = (first..=first + 5).collect();
        assert_eq!(player.get(first..=first + 5), expected, "after {wait} ms");
    }
    let _ = std::fs::remove_file(file);
}

#[test]
fn another_file_takes_over() {
    let Some((mpv, ffmpeg)) = runtime_tools() else {
        return;
    };
    let file = numbered(&ffmpeg, "first", "0");
    let other = numbered(&ffmpeg, "second", "2");
    let mut player = Player::new(&mpv);
    for file in [&file, &other, &file] {
        player.open(file);
        player.ask(5..=9);
        // Opened again before the run could start.
        player.open(file);
        assert_eq!(player.get(300..=303), [300, 301, 302, 303]);
        player.source.close();
        assert!(!player.source.is_open());
        assert!(player.source.run(vec![0.0], 0.1, None).is_err());
    }
    player.open(Path::new("no such file.mp4"));
    player.ask(0..=0);
    let end = Instant::now() + Duration::from_secs(5);
    let mut rows = vec![0u8; W * 4 * H];
    let failed = loop {
        let _ = player.woken.recv_timeout(Duration::from_millis(50));
        let rows: *mut [u8] = rows.as_mut_slice();
        let progress = player.source.pump(Instant::now(), |_| Target::Pixels {
            rows: unsafe { &mut *rows },
            width: W,
            height: H,
        });
        if progress.is_err() || Instant::now() > end {
            break progress.is_err();
        }
    };
    assert!(failed);
    // An error does not stop the next file.
    player.open(&other);
    assert_eq!(player.get(42..=44), [42, 43, 44]);
    for file in [file, other] {
        let _ = std::fs::remove_file(file);
    }
}
