// Inserted in the isolated copy only, after AppState::poll.
{
    use std::sync::{OnceLock,atomic::{AtomicUsize,Ordering}};
    static CLOCK: OnceLock<Instant> = OnceLock::new();
    static INDEX: AtomicUsize = AtomicUsize::new(0);
    static INIT: OnceLock<Instant> = OnceLock::new();
    let age = INIT.get_or_init(Instant::now).elapsed().as_secs_f64();
    if age > 0.45 && age < 0.55 {
        self.pending_window_zoom = Some(platform::WindowZoom::Percent(1.0));
    }
    if let Some(rt) = &self.gl_rt { rt.window.request_redraw(); }
    if age > 100.0 { self.state.req_close = true; }
    if CLOCK.get().is_some() || std::path::Path::new("go").exists() {
        let t = CLOCK.get_or_init(Instant::now).elapsed().as_secs_f64();
        let times = [0.,3.,5.5,8.,8.6,9.,9.4,9.8,10.2,10.6,11.4,12.,15.9,16.3,17.8,20.4,31.5];
        let i = INDEX.load(Ordering::Relaxed);
        if i < times.len() && t >= times[i] {
            INDEX.store(i+1,Ordering::Relaxed);
            match i {
                0 => {self.state.seek_to(0.,SeekMode::Accurate); self.state.send_cmd(PlaybackCommand::Play);},
                1|2 => self.state.navigate_next(),
                3 => {self.state.send_cmd(PlaybackCommand::Pause); self.state.toggle_trim_mode();},
                4 => self.state.seek_to_frame(115,SeekMode::Accurate),
                5..=9 => self.state.step_frame(StepDirection::Forward),
                10 => self.state.set_trim_in_to_current(),
                11 => self.state.toggle_play_pause(),
                12 => {self.state.send_cmd(PlaybackCommand::Pause); self.state.seek_to_frame(359, SeekMode::Accurate);},
                13 => self.state.set_trim_out_to_current(),
                14 => {self.state.open_save_sheet(); self.state.export_output_path="Indonesia.mp4".into(); self.state.export_path_custom=true;},
                15 => {self.state.export_output_path=std::env::current_dir().unwrap().join("Indonesia.mp4"); self.state.start_export();},
                _ => self.state.req_close=true
            }
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("log.txt") {
                let _=writeln!(f,"{t:.3} cue {i} {:?} frame {} {:?}",self.state.snapshot.state,self.state.current_frame_idx,self.state.snapshot.path);
            }
        }
    }
    self.state.poke_hud();
}

