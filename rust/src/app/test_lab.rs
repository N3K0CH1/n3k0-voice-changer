//! Voice Coach session lifecycle & Test Lab (recording, waveform takes, monitor playback,
//! offline audition & file render jobs, and drag-and-drop routing).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::audio_sys::{
    decode_audio_to_48k_mono, extract_wav_peaks, find_paired_dry, write_wav_16bit_48k_mono,
};
use crate::engine_ffi::{process_offline_f32_cancellable, OfflineProcessRequest};
use crate::integrations::valid_base_file;

use super::core::EngineState;
use super::engine_worker::WorkerJob;
use super::state::{DirtyFlags, StudioController, ToastTone, UiEvent};
use super::{CoachState, LabState, MainWindow, ShellState};

impl StudioController {
    // ========================================================================
    // Coach Session Management
    // ========================================================================

    pub fn sync_coach_notice(&self, win: &MainWindow) {
        let mut msgs = Vec::new();
        let mut show_start = false;
        match self.engine_state {
            EngineState::Live => {
                if self.cfg.any_persona_enabled() {
                    msgs.push(
                        "Persona neural mode is active — enable Auto A/B bypass to hear your natural voice."
                            .to_string(),
                    );
                }
                if !self.connected_apps.is_empty() && self.coach.active && self.coach.forced_bypass
                {
                    let first: Vec<&str> =
                        self.connected_apps.iter().take(2).map(|s| s.as_str()).collect();
                    msgs.push(format!(
                        "Auto A/B bypass is active while {} is listening to the virtual mic.",
                        first.join(", ")
                    ));
                }
            }
            EngineState::Starting => {
                msgs.push(
                    "Engine is starting — live pitch & resonance coaching will begin momentarily…"
                        .to_string(),
                );
            }
            EngineState::Reconnecting => {
                msgs.push(
                    "Reconnecting audio device — coaching will resume once audio returns…"
                        .to_string(),
                );
            }
            EngineState::Stopped | EngineState::Stopping | EngineState::Error => {
                msgs.push(
                    "Engine is stopped — start it to see live pitch & resonance coaching."
                        .to_string(),
                );
                show_start = true;
            }
        }
        let co = win.global::<CoachState>();
        co.set_notice_text(SharedString::from(msgs.join(" ")));
        co.set_show_notice_start(show_start);
    }

    pub fn sync_coach_history_ui(&self, win: &MainWindow) {
        let co = win.global::<CoachState>();
        if self.cfg.coach_history.is_empty() {
            co.set_history_text(
                "Complete a practice session to track your pitch & resonance progress.".into(),
            );
            return;
        }
        let lines: Vec<String> = self
            .cfg
            .coach_history
            .iter()
            .rev()
            .take(5)
            .map(|h| {
                format!(
                    "• {}  {}: {:.0}% in zone · {:.0} Hz",
                    h.date, h.goal, h.in_zone_pct, h.avg_f0
                )
            })
            .collect();
        co.set_history_text(SharedString::from(lines.join("\n")));
    }

    pub fn toggle_coach_session(&mut self, win: &MainWindow) {
        if self.coach.active {
            self.finish_coach_session(win);
        } else {
            if !self.engine_state.is_live() {
                self.push_toast(
                    win,
                    "Press Start first to begin a Voice Coach session",
                    ToastTone::Amber,
                    2800,
                );
                return;
            }
            self.coach.start(Instant::now());
            self.coach_pitch_graph.clear();
            self.coach_vowel_space.clear();
            self.last_vowel_f1 = 0.0;
            self.last_vowel_f2 = 0.0;
            self.coach_pitch_graph.live = true;
            let co = win.global::<CoachState>();
            co.set_score_text("In target zone: —".into());
            co.set_avg_f0_text("Avg pitch: —".into());
            co.set_avg_vtl_text("Resonance: —".into());
            co.set_duration_text("00:00".into());

            if self.coach.auto_bypass && !self.bypass {
                self.coach.forced_bypass = true;
                self.set_bypass(win, true, false);
            } else {
                self.coach.forced_bypass = false;
            }
            co.set_active(true);
            self.sync_coach_notice(win);
            self.dirty.set(DirtyFlags::CHART_COACH);
            self.sync_dirty(win);
        }
    }

    pub fn finish_coach_session(&mut self, win: &MainWindow) {
        let stamp = Local::now().format("%Y-%m-%d %H:%M").to_string();
        let saved = self.coach.finish(Instant::now(), stamp);
        self.coach_pitch_graph.live = false;
        win.global::<CoachState>().set_active(false);
        if self.coach.forced_bypass {
            self.coach.forced_bypass = false;
            self.set_bypass(win, false, false);
        }
        if let Some(session) = saved {
            let prev_best = self
                .cfg
                .coach_history
                .iter()
                .map(|s| s.in_zone_pct)
                .fold(0.0_f64, f64::max);
            let is_pb =
                session.in_zone_pct > prev_best && session.in_zone_pct >= super::optical::COACH_PB_MIN_PCT;
            self.cfg.coach_history.push(session);
            let cap = crate::domain::coach::COACH_HISTORY_CAP;
            if self.cfg.coach_history.len() > cap {
                let n = self.cfg.coach_history.len() - cap;
                self.cfg.coach_history.drain(0..n);
            }
            self.sync_coach_history_ui(win);
            self.rebuild_vocal_sky_stars(win);
            let ox = win.get_orb_center_x();
            let oy = win.get_orb_center_y();
            let cx = win.get_coach_rail_x();
            let cy = win.get_coach_rail_y();
            self.motion.trigger_star_comet(
                [0.52, 0.56],
                [cx, cy],
                if is_pb {
                    crate::motion::tokens::GOLD_DARK
                } else {
                    crate::motion::tokens::FEM_B_DARK
                },
            );
            win.global::<super::OpticalState>().set_coach_record_active(is_pb);
            if is_pb {
                self.motion.trigger_gold_milestone([ox, oy]);
            }
            self.mark_dirty();
        }
        self.sync_coach_notice(win);
    }

    // ========================================================================
    // Test Lab (Recording, Monitor-Targeted Playback, Take Bank & Offline Render)
    // ========================================================================

    pub fn refresh_takes(&mut self, win: &MainWindow) {
        if self.demo_mode {
            return;
        }
        self.lab.takes.clear();
        if let Ok(rd) = fs::read_dir(&self.paths.record_dir) {
            let mut dated: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_file() {
                    continue;
                }
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if !name.ends_with(".wav") || name.ends_with("-original.wav") {
                    continue;
                }
                if let Ok(m) = ent.metadata().and_then(|m| m.modified()) {
                    dated.push((m, p));
                }
            }
            dated.sort_by_key(|a| std::cmp::Reverse(a.0));
            for (_, p) in dated.into_iter().take(20) {
                let dry = find_paired_dry(&p);
                self.lab.takes.push((p, dry));
            }
        }
        let labels: Vec<SharedString> = self
            .lab.takes
            .iter()
            .map(|(w, d)| {
                let nm = w.file_name().and_then(|n| n.to_str()).unwrap_or("take.wav");
                SharedString::from(if d.is_some() {
                    format!("{nm} [A/B ready]")
                } else {
                    nm.to_string()
                })
            })
            .collect();
        let lab = win.global::<LabState>();
        lab.set_take_labels(ModelRc::new(VecModel::from(labels)));
        lab.set_take_labels_rev(lab.get_take_labels_rev().wrapping_add(1));
        let sel = self.lab.selected_take_idx;
        if sel < 0 || (sel as usize) >= self.lab.takes.len() {
            self.set_selected_take_idx(win, -1);
        } else {
            self.set_selected_take_idx(win, sel);
        }
    }

    pub fn load_take_into_waveform(
        &mut self,
        win: &MainWindow,
        wet: Option<PathBuf>,
        dry: Option<PathBuf>,
    ) {
        self.lab.last_wet = wet.clone();
        self.lab.last_dry = dry.clone();
        self.lab.wav_peaks_gen = self.lab.wav_peaks_gen.wrapping_add(1);
        let gen = self.lab.wav_peaks_gen;
        self.waveform.wet_peaks.clear();
        self.waveform.dry_peaks.clear();
        self.waveform.duration_s = 0.0;
        self.waveform.playhead = 0.0;
        self.waveform.playing_original = false;
        self.waveform.dragging = false;
        self.player.invalidate_cache();
        let lab = win.global::<LabState>();
        lab.set_can_play_wet(self.lab.last_wet.as_ref().is_some_and(|p| p.exists()));
        lab.set_can_play_dry(self.lab.last_dry.as_ref().is_some_and(|p| p.exists()));
        lab.set_can_audition(self.lab.last_dry.as_ref().is_some_and(|p| p.exists()));
        if let Some(ref w) = self.worker {
            if w.send(WorkerJob::ExtractWavPeaks { gen, wet, dry }) {
                self.dirty.set(DirtyFlags::CHART_WAVE);
                self.sync_dirty(win);
                return;
            }
        }
        let (wp, wd) = self
            .lab.last_wet
            .as_deref()
            .map(|p| extract_wav_peaks(p, 120))
            .unwrap_or_default();
        let (dp, dd) = self
            .lab.last_dry
            .as_deref()
            .map(|p| extract_wav_peaks(p, 120))
            .unwrap_or_default();
        self.waveform.wet_peaks = wp;
        self.waveform.dry_peaks = dp;
        self.waveform.duration_s = wd.max(dd);
        self.dirty.set(DirtyFlags::CHART_WAVE);
        self.sync_dirty(win);
    }

    pub fn play_take_clip(&mut self, win: &MainWindow, path: &Path, start_frac: f64, dry: bool) {
        let mon_dev = self.selected_mon_name();
        let gain_lin = 10.0_f32.powf(self.cfg.mon_gain as f32 / 20.0).clamp(0.05, 2.0);
        let dur = self.waveform.duration_s;
        self.waveform.playing_original = dry;
        self.waveform.playhead = start_frac.clamp(0.0, 1.0);
        if let Err(e) = self
            .player
            .play_on_device(path, dur, start_frac, dry, &mon_dev, gain_lin)
        {
            self.push_toast(win, &format!("Playback failed: {e}"), ToastTone::Amber, 3000);
        } else {
            self.set_lab_playing(win, !dry, dry);
            self.dirty.set(DirtyFlags::CHART_WAVE);
            self.sync_dirty(win);
            self.wake_ui();
        }
    }

    pub fn toggle_recording(&mut self, win: &MainWindow) {
        if self.lab.recording_active {
            self.finish_recording(win);
            return;
        }
        if self.persona_lib.ref_rec_active {
            self.push_toast(
                win,
                "Wait for the 6 s Persona reference recording to finish first",
                ToastTone::Amber,
                3000,
            );
            return;
        }
        if self.lab.busy {
            self.push_toast(
                win,
                "Wait for offline audio processing to finish before recording",
                ToastTone::Amber,
                3000,
            );
            return;
        }
        if self.engine.is_none() || !self.engine_state.is_live() {
            self.push_toast(
                win,
                "Start the voice changer first to record a test take",
                ToastTone::Amber,
                3000,
            );
            return;
        }
        self.player.stop();
        self.waveform.hover_x = None;
        self.dirty.set(DirtyFlags::CHART_WAVE);
        let _ = fs::create_dir_all(&self.paths.record_dir);
        let stamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
        let wet = self.paths.record_dir.join(format!("test-{stamp}.wav"));
        let dry = self.paths.record_dir.join(format!("test-{stamp}-original.wav"));
        if let Some(ref host) = self.engine {
            host.record_start(&wet.to_string_lossy(), &dry.to_string_lossy());
        }
        self.lab.recording_active = true;
        self.lab.recording_wet = Some(wet);
        self.lab.recording_dry = Some(dry);
        self.lab.recording_end =
            Some(Instant::now() + Duration::from_secs(self.cfg.record_seconds as u64));
        let lab = win.global::<LabState>();
        lab.set_is_recording(true);
        lab.set_rec_btn_text(SharedString::from(format!(
            "Stop ({} s)",
            self.cfg.record_seconds
        )));
        lab.set_status_text("Recording Original + Changed simultaneously…".into());
    }

    pub fn finish_recording(&mut self, win: &MainWindow) {
        if !self.lab.recording_active {
            return;
        }
        if let Some(ref host) = self.engine {
            host.record_stop();
        }
        self.lab.recording_active = false;
        self.lab.recording_end = None;
        self.waveform.dragging = false;
        let lab = win.global::<LabState>();
        lab.set_is_recording(false);
        lab.set_rec_btn_text(SharedString::from(format!(
            "Record {} s",
            self.cfg.record_seconds
        )));
        let wet = self.lab.recording_wet.take();
        let dry = self.lab.recording_dry.take();
        self.load_take_into_waveform(win, wet.clone(), dry);
        self.refresh_takes(win);
        if self
            .lab.takes
            .first()
            .is_some_and(|(w, _)| Some(w) == self.lab.last_wet.as_ref())
        {
            self.set_selected_take_idx(win, 0);
        }
        if let Some(w) = wet {
            lab.set_status_text(SharedString::from(format!("Saved take: {}", w.display())));
            if w.exists() {
                self.play_take_clip(win, &w, 0.0, false);
            }
        }
    }

    pub fn cancel_recording(&mut self, win: &MainWindow) {
        if !self.lab.recording_active {
            return;
        }
        if let Some(ref host) = self.engine {
            host.record_stop();
        }
        self.lab.recording_active = false;
        self.lab.recording_end = None;
        self.waveform.dragging = false;
        let lab = win.global::<LabState>();
        lab.set_is_recording(false);
        lab.set_rec_btn_text(SharedString::from(format!(
            "Record {} s",
            self.cfg.record_seconds
        )));
        let wet = self.lab.recording_wet.take();
        let dry = self.lab.recording_dry.take();
        for p in [wet, dry].into_iter().flatten() {
            let _ = fs::remove_file(&p);
        }
        lab.set_status_text("".into());
    }

    pub fn build_offline_request(&self, samples: Vec<f32>) -> OfflineProcessRequest {
        let mut rvc_voice = String::new();
        let mut rvc_voice2 = String::new();
        let mut rvc_vec = String::new();
        let mut rvc_fcpe = String::new();
        let mut rvc_index = String::new();
        if self.cfg.rvc_enable && !self.cfg.rvc_voice_path.is_empty() {
            let (vec, fcpe) = self.rvc_base_paths();
            if valid_base_file(&vec) && Path::new(&self.cfg.rvc_voice_path).is_file() {
                rvc_voice = self.cfg.rvc_voice_path.clone();
                rvc_voice2 = self.cfg.rvc_voice2_path.clone();
                rvc_vec = vec.to_string_lossy().into_owned();
                if valid_base_file(&fcpe) {
                    rvc_fcpe = fcpe.to_string_lossy().into_owned();
                }
                rvc_index = self.cfg.rvc_index_path.clone();
            }
        }
        let mut meanvc_dir = String::new();
        let mut meanvc_ref = String::new();
        let mut meanvc_ref2 = String::new();
        if self.cfg.meanvc_enable && !self.cfg.meanvc_ref_path.is_empty() {
            let dir = self.meanvc_dir_path();
            if crate::integrations::valid_meanvc2_dir(&dir)
                && Path::new(&self.cfg.meanvc_ref_path).is_file()
            {
                meanvc_dir = dir.to_string_lossy().into_owned();
                meanvc_ref = self.cfg.meanvc_ref_path.clone();
                if !self.cfg.meanvc_ref2_path.is_empty()
                    && Path::new(&self.cfg.meanvc_ref2_path).is_file()
                {
                    meanvc_ref2 = self.cfg.meanvc_ref2_path.clone();
                }
            }
        }
        let mut pcnsf_model = String::new();
        if self.cfg.pcnsf_enable {
            let mp = self.pcnsf_model_path();
            if crate::integrations::valid_pcnsf_model(&mp) {
                pcnsf_model = mp.to_string_lossy().into_owned();
            }
        }
        let mut seedvc_dir = String::new();
        let mut seedvc_ref = String::new();
        if self.cfg.seedvc_enable && !self.cfg.seedvc_ref_path.is_empty() {
            let dir = self.seedvc_dir_path();
            if crate::integrations::valid_seedvc2_dir(&dir)
                && Path::new(&self.cfg.seedvc_ref_path).is_file()
            {
                seedvc_dir = dir.to_string_lossy().into_owned();
                seedvc_ref = self.cfg.seedvc_ref_path.clone();
            }
        }
        OfflineProcessRequest {
            input_f32: samples,
            low_latency: self.cfg.low_latency,
            f0_init: self.cfg.f0_est,
            timbre_init: self.cfg.timbre_est,
            h12_init: self.cfg.h12_est,
            conf_init: self.cfg.profile_conf,
            params: self.cfg.engine_param_pairs(false, false, false),
            rvc_voice,
            rvc_voice2,
            rvc_vec,
            rvc_fcpe,
            rvc_index,
            meanvc_dir,
            meanvc_ref,
            meanvc_ref2,
            pcnsf_model,
            seedvc_dir,
            seedvc_ref,
        }
    }

    pub fn start_audition_job(&mut self, win: &MainWindow) {
        if self.lab.busy || self.lab.recording_active {
            return;
        }
        let Some(dry_path) = self.lab.last_dry.clone().filter(|p| p.exists()) else {
            self.push_toast(
                win,
                "Record a test take first so there is an original clip to audition",
                ToastTone::Amber,
                3000,
            );
            return;
        };
        self.player.stop();
        self.waveform.hover_x = None;
        self.dirty.set(DirtyFlags::CHART_WAVE);
        self.lab.busy = true;
        self.lab.offline_cancel.store(0, Ordering::Release);
        let lab = win.global::<LabState>();
        lab.set_busy_processing(true);
        lab.set_status_text("Re-processing dry take with your current settings…".into());

        if let Some(prev) = self.lab.offline_handle.take() {
            let _ = prev.join();
        }
        let rec_dir = self.paths.record_dir.clone();
        let req_template = self.build_offline_request(Vec::new());
        let cancel = self.lab.offline_cancel.clone();
        let tx = self.ui_tx.clone();
        let wake = self.ui_wake.clone();
        self.wake_ui();
        self.lab.offline_handle = Some(thread::spawn(move || {
            let job = (|| -> Result<PathBuf, String> {
                let samples = decode_audio_to_48k_mono(&dry_path)?;
                if cancel.load(Ordering::Acquire) != 0 {
                    return Err("Offline DSP cancelled".into());
                }
                let mut req = req_template;
                req.input_f32 = samples;
                let (out, _) = process_offline_f32_cancellable(&req, &cancel)?;
                if cancel.load(Ordering::Acquire) != 0 {
                    return Err("Offline DSP cancelled".into());
                }
                let stem = dry_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("take")
                    .trim_end_matches("-original")
                    .trim_start_matches("test-");
                let ts = Local::now().format("%H%M%S-%3f").to_string();
                let _ = std::fs::create_dir_all(&rec_dir);
                let out_path = rec_dir.join(format!("audition-{stem}-{ts}.wav"));
                write_wav_16bit_48k_mono(&out_path, &out).map_err(|e| e.to_string())?;
                Ok(out_path)
            })();
            match job {
                Ok(wet_out) => {
                    let _ = tx.send(UiEvent::OfflineAuditionDone { wet_out, dry_path });
                }
                Err(err) => {
                    let _ = tx.send(UiEvent::OfflineFailed(err));
                }
            }
            wake();
        }));
    }

    pub fn start_offline_file_job(&mut self, win: &MainWindow, src_path: PathBuf) {
        if self.lab.busy || self.lab.recording_active {
            self.push_toast(
                win,
                if self.lab.recording_active {
                    "Stop recording before processing an offline clip"
                } else {
                    "Another offline clip is already being processed"
                },
                ToastTone::Amber,
                3000,
            );
            return;
        }
        self.player.stop();
        self.waveform.hover_x = None;
        self.dirty.set(DirtyFlags::CHART_WAVE);
        self.lab.busy = true;
        self.lab.offline_cancel.store(0, Ordering::Release);
        let lab = win.global::<LabState>();
        lab.set_busy_processing(true);
        lab.set_status_text(SharedString::from(format!(
            "Processing {} offline…",
            src_path.file_name().and_then(|n| n.to_str()).unwrap_or("clip")
        )));

        if let Some(prev) = self.lab.offline_handle.take() {
            let _ = prev.join();
        }
        let rec_dir = self.paths.record_dir.clone();
        let req_template = self.build_offline_request(Vec::new());
        let cancel = self.lab.offline_cancel.clone();
        let tx = self.ui_tx.clone();
        let wake = self.ui_wake.clone();
        self.wake_ui();
        self.lab.offline_handle = Some(thread::spawn(move || {
            let job = (|| -> Result<(PathBuf, PathBuf), String> {
                let _ = fs::create_dir_all(&rec_dir);
                let samples = decode_audio_to_48k_mono(&src_path)?;
                if cancel.load(Ordering::Acquire) != 0 {
                    return Err("Offline DSP cancelled".into());
                }
                let mut req = req_template;
                req.input_f32 = samples.clone();
                let (out, _) = process_offline_f32_cancellable(&req, &cancel)?;
                if cancel.load(Ordering::Acquire) != 0 {
                    return Err("Offline DSP cancelled".into());
                }
                let stamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
                let dry_out = rec_dir.join(format!("clip-{stamp}-original.wav"));
                let wet_out = rec_dir.join(format!("clip-{stamp}.wav"));
                write_wav_16bit_48k_mono(&dry_out, &samples).map_err(|e| e.to_string())?;
                if let Err(e) = write_wav_16bit_48k_mono(&wet_out, &out) {
                    let _ = fs::remove_file(&dry_out);
                    return Err(e.to_string());
                }
                Ok((wet_out, dry_out))
            })();
            match job {
                Ok((wet, dry)) => {
                    let _ = tx.send(UiEvent::OfflineFileDone { wet, dry });
                }
                Err(err) => {
                    let _ = tx.send(UiEvent::OfflineFailed(err));
                }
            }
            wake();
        }));
    }

    pub fn handle_dropped_file(&mut self, win: &MainWindow, path: PathBuf) {
        win.global::<ShellState>().set_drop_hover(false);
        win.global::<super::OpticalState>()
            .set_drag_portal_active(false);
        self.motion.set_dragging(false);
        if self.demo_mode || !path.is_file() {
            return;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match ext.as_str() {
            "onnx" | "index" | "npy" => {
                if self.cfg.last_workspace != 2 {
                    self.switch_workspace(win, 2);
                }
                self.enqueue_rvc_file_import(win, vec![path]);
            }
            "wav" | "mp3" | "flac" | "ogg" | "oga" | "m4a" | "aac" => {
                // Dropping a WAV onto Persona Workspace while on MeanVC2 or Seed-VC v2 assigns it as Target Reference!
                if ext == "wav" && self.cfg.last_workspace == 2 && (self.cfg.persona_engine == 1 || self.cfg.persona_engine == 2) {
                    let ps = path.to_string_lossy().into_owned();
                    if ps.chars().any(|c| c == '\0' || c == '\r' || c == '\n') {
                        self.push_toast(
                            win,
                            "Reference WAV path contains unsupported control characters",
                            ToastTone::Amber,
                            3000,
                        );
                        return;
                    }
                    let fname = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("reference.wav")
                        .to_string();
                    self.persona_lib.load_error = false;
                    if self.cfg.persona_engine == 1 {
                        self.cfg.meanvc_ref_path = ps;
                        self.refresh_rvc_models(win);
                        if self.cfg.meanvc_enable && self.engine_state.is_live() {
                            self.ensure_meanvc_loaded_or_disarm(win, true);
                        }
                        self.push_toast(
                            win,
                            &format!("Assigned {fname} as MeanVC2 target reference"),
                            ToastTone::Green,
                            3000,
                        );
                    } else {
                        self.cfg.seedvc_ref_path = ps;
                        self.refresh_rvc_models(win);
                        if self.cfg.seedvc_enable && self.engine_state.is_live() {
                            self.ensure_seedvc_loaded_or_disarm(win, true);
                        }
                        self.push_toast(
                            win,
                            &format!("Assigned {fname} as Seed-VC v2 target reference"),
                            ToastTone::Green,
                            3000,
                        );
                    }
                    self.dirty.set(DirtyFlags::PARAMS | DirtyFlags::RVC | DirtyFlags::CONFIG_SAVE);
                    self.commit(win);
                    return;
                }
                if self.cfg.last_workspace != 4 {
                    self.switch_workspace(win, 4);
                }
                self.start_offline_file_job(win, path);
            }
            "n3k0profile" => {
                self.import_backup_file(win, &path);
            }
            "json" => {
                self.import_preset_json_file(win, &path);
            }
            _ => {
                self.push_toast(
                    win,
                    "Drop .onnx/.index/.npy (Persona) or .wav/.mp3/.flac/.ogg/.m4a (Test Lab)",
                    ToastTone::Muted,
                    3200,
                );
            }
        }
    }
}
