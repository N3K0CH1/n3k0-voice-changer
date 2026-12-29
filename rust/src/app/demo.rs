//! Synthetic `--demo` / `--screenshot` telemetry & chart seeder (never touches audio devices).

use std::time::{Duration, Instant};

use slint::{ComponentHandle, SharedString};

use crate::config::{CoachSession, MODE_MASC};
use crate::engine_ffi::FullTelemetry;

use super::state::{DirtyFlags, StudioController};
use super::{MainWindow, ShellState};

impl StudioController {
    pub fn seed_demo_data(&mut self, win: &MainWindow) {
        let masc = self.cfg.voice_mode == MODE_MASC;
        let base_in = if masc { 206.0 } else { 112.0 };
        let shift_st = if masc { -9.0 } else { 8.0 };
        let base_vtl = if masc { 1413.0 } else { 1239.0 };
        let now = Instant::now();

        self.pitch_graph.clear();
        self.coach_pitch_graph.clear();
        self.pitch_graph.live = true;
        self.coach_pitch_graph.live = true;
        self.pitch_graph.backend_badge = "HNM-PSOLA".into();

        let n = 220;
        for i in 0..n {
            let t_rel = (i as f64 / n as f64) * 10.0;
            let ts = now - Duration::from_secs_f64(10.0 - t_rel);
            let phrase = (t_rel % 2.15) < 1.65;
            if phrase {
                let f_in = base_in + (t_rel * 3.1).sin() * 14.0 + (t_rel * 6.7).cos() * 7.5;
                let f_out = f_in * 2.0_f64.powf(shift_st / 12.0);
                self.pitch_graph.points.push_back((ts, f_in, f_out));
                self.coach_pitch_graph.points.push_back((ts, f_in, f_in));
            } else {
                self.pitch_graph.points.push_back((ts, 0.0, 0.0));
                self.coach_pitch_graph.points.push_back((ts, 0.0, 0.0));
            }
        }

        self.vowel_space.clear();
        self.coach_vowel_space.clear();
        for i in 0..36 {
            let a = (i as f64 / 36.0) * std::f64::consts::TAU;
            let f1 = if masc {
                475.0 + 55.0 * a.sin()
            } else {
                575.0 + 65.0 * a.sin()
            };
            let f2 = if masc {
                1582.0 + 180.0 * a.cos()
            } else {
                2002.0 + 210.0 * a.cos()
            };
            self.vowel_space.add(f1, f2);
            self.coach_vowel_space.add(f1, f2);
        }

        for b in 0..32 {
            let x = b as f32 / 31.0;
            let env = -22.0 - 38.0 * (x - 0.30).powi(2) + 8.0 * (x * 9.0).sin();
            self.eq_canvas.pre_spec[b] = env.clamp(-78.0, -8.0);
            let tilt = if masc {
                -4.0 * x + 3.0 * (1.0 - x)
            } else {
                4.5 * x - 2.5 * (1.0 - x)
            };
            self.eq_canvas.post_spec[b] = (env + tilt).clamp(-78.0, -6.0);
        }

        self.waveform.dry_peaks = (0..120)
            .map(|i| {
                let t = i as f32 / 120.0;
                ((t * 14.0).sin().abs() * (0.35 + 0.50 * (t * 3.2).sin().abs())).clamp(0.05, 0.92)
            })
            .collect();
        self.waveform.wet_peaks = self
            .waveform
            .dry_peaks
            .iter()
            .map(|&v| (v * 0.94 + 0.03).clamp(0.05, 0.95))
            .collect();
        self.waveform.duration_s = 6.4;
        self.waveform.playhead = 0.32;

        self.last_tel = FullTelemetry {
            in_db: -23.0,
            in_pk_db: -14.0,
            out_db: -19.0,
            out_pk_db: -11.0,
            gate_gain: 1.0,
            f0_hz: base_in,
            f0_est_hz: base_in,
            cur_st: shift_st,
            pready: 1,
            pprog: 1.0,
            formant_cur: self.cfg.formant,
            timbre_est: base_vtl,
            tprog: 1.0,
            gthr_db: -55.0,
            noise_db: -63.0,
            lvl_gain_db: if masc { 3.2 } else { 4.5 },
            h1_boost_db: 1.5,
            lat_ms: 85.0,
            backend: 1,
            vbins: 4,
            h12_ema: 10.4,
            prof_conf: 0.95,
            f1_hz: if masc { 475.0 } else { 575.0 },
            f2_hz: if masc { 1582.0 } else { 2002.0 },
            comp_gr_db: -1.8,
            spec_valid: 1,
            spec_pre: self.eq_canvas.pre_spec,
            spec_post: self.eq_canvas.post_spec,
            ..Default::default()
        };

        self.mic_meter.update(-23.0, -14.0);
        self.out_meter.update(-19.0, -11.0);

        if self.cfg.coach_history.is_empty() {
            let goal_lbl = if masc { "Masculine target" } else { "Feminine target" };
            let samples: &[(&str, &str, f64, f64, f64, u32)] = &[
                ("2026-12-25 19:40", goal_lbl, 91.0, if masc { 114.0 } else { 206.0 }, base_vtl, 240),
                ("2026-12-25 14:15", goal_lbl, 84.0, if masc { 118.0 } else { 201.0 }, base_vtl, 210),
                ("2026-12-24 21:05", goal_lbl, 79.0, if masc { 121.0 } else { 197.0 }, base_vtl, 185),
                ("2026-12-24 11:30", goal_lbl, 74.0, if masc { 124.0 } else { 193.0 }, base_vtl, 195),
                ("2026-12-23 18:20", "Androgynous target", 62.0, 166.0, 1320.0, 160),
                ("2026-12-22 20:10", goal_lbl, 67.0, if masc { 126.0 } else { 189.0 }, base_vtl, 180),
                ("2026-12-21 16:45", goal_lbl, 54.0, if masc { 130.0 } else { 182.0 }, base_vtl, 150),
                ("2026-12-20 19:00", goal_lbl, 48.0, if masc { 134.0 } else { 176.0 }, base_vtl, 165),
                ("2026-12-19 22:12", goal_lbl, 36.0, if masc { 139.0 } else { 169.0 }, base_vtl, 135),
            ];
            // Oldest first so `hist.iter().rev()` draws newest on the right (highest PB star on right!)
            for &(date, goal, pct, avg_f0, avg_vtl, seconds) in samples.iter().rev() {
                self.cfg.coach_history.push(CoachSession {
                    date: date.into(),
                    goal: goal.into(),
                    in_zone_pct: pct,
                    avg_f0,
                    avg_vtl,
                    seconds,
                });
            }
        }

        self.sync_demo_dock_badge(win);
        let sh = win.global::<ShellState>();
        sh.set_dock_level_hint("".into());
        sh.set_dock_stats_text(SharedString::from(format!(
            "noise -63 dB · lvl {:+.1} dB · GR -1.8 dB",
            self.last_tel.lvl_gain_db
        )));
        sh.set_dock_lat_text("≈ 85 ms".into());
        self.dirty.set(DirtyFlags::ALL);
        self.sync_dirty(win);
    }

    pub fn sync_demo_dock_badge(&self, win: &MainWindow) {
        let sh = win.global::<ShellState>();
        if self.muted {
            sh.set_dock_badge_text("● muted".into());
            sh.set_dock_badge_live(false);
            sh.set_dock_badge_amber(false);
            sh.set_dock_badge_danger(true);
        } else if self.bypass {
            sh.set_dock_badge_text("● bypass".into());
            sh.set_dock_badge_live(false);
            sh.set_dock_badge_amber(true);
            sh.set_dock_badge_danger(false);
        } else {
            sh.set_dock_badge_text("● voice".into());
            sh.set_dock_badge_live(true);
            sh.set_dock_badge_amber(false);
            sh.set_dock_badge_danger(false);
        }
    }

    pub fn step_demo_telemetry(&mut self, win: &MainWindow) {
        self.demo_tick = self.demo_tick.wrapping_add(1);
        let t = self.demo_tick as f64 * 0.04;
        let masc = self.cfg.voice_mode == MODE_MASC;
        let base_in = if masc { 206.0 } else { 112.0 };
        let f_in = base_in + (t * 2.5).sin() * 14.0;
        self.last_tel.gate_gain = 1.0;
        self.last_tel.f0_hz = f_in;
        self.last_tel.f0_est_hz = base_in;
        self.last_tel.cur_st = if masc { -9.0 } else { 8.0 };
        self.last_tel.formant_cur = self.cfg.formant;
        self.last_tel.timbre_est = if masc { 1413.0 } else { 1239.0 };
        self.last_tel.f1_hz = if masc { 430.0 } else { 575.0 };
        self.last_tel.f2_hz = if masc { 1220.0 } else { 2082.0 };
        let f_out = self.effective_output_f0(&self.last_tel);
        self.pitch_graph.add(f_in, if self.muted { 0.0 } else { f_out });
        self.coach_pitch_graph.add(f_in, f_in);
        let in_db = -24.0 + (t * 3.0).sin() * 4.0;
        let out_db = -19.0 + (t * 3.0 + 0.4).sin() * 3.5;
        self.last_tel.in_db = in_db;
        self.mic_meter.update(in_db, in_db + 8.0);
        if self.muted {
            self.last_tel.out_db = -90.0;
            self.out_meter.reset();
        } else {
            self.last_tel.out_db = out_db;
            self.out_meter.update(out_db, out_db + 7.5);
        }
        self.sync_demo_dock_badge(win);
        self.dirty.set(
            DirtyFlags::PROFILE
                | DirtyFlags::CHART_DOCK
                | DirtyFlags::CHART_PITCH
                | DirtyFlags::CHART_COACH
                | DirtyFlags::HUD,
        );
        self.sync_dirty(win);
    }
}
