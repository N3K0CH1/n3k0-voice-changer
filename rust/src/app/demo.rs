//! Synthetic `--demo` / `--screenshot` telemetry & chart seeder (never touches audio devices).

use std::time::{Duration, Instant};

use slint::{ComponentHandle, SharedString};

use crate::config::MODE_MASC;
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

        let sh = win.global::<ShellState>();
        sh.set_dock_badge_text("● voice".into());
        sh.set_dock_badge_live(true);
        sh.set_dock_level_hint("".into());
        sh.set_dock_stats_text(SharedString::from(format!(
            "noise -63 dB · lvl {:+.1} dB · GR -1.8 dB",
            self.last_tel.lvl_gain_db
        )));
        sh.set_dock_lat_text("≈ 85 ms".into());
        self.power_level = 0.62;
        self.dirty.set(DirtyFlags::ALL);
        self.sync_dirty(win);
    }

    pub fn step_demo_telemetry(&mut self, win: &MainWindow) {
        self.demo_tick = self.demo_tick.wrapping_add(1);
        let t = self.demo_tick as f64 * 0.04;
        self.power_phase = (self.power_phase + 0.015) % 1.0;
        let masc = self.cfg.voice_mode == MODE_MASC;
        let base_in = if masc { 206.0 } else { 112.0 };
        let f_in = base_in + (t * 2.5).sin() * 14.0;
        let f_out = f_in * 2.0_f64.powf(self.last_tel.cur_st / 12.0);
        self.pitch_graph.add(f_in, f_out);
        self.coach_pitch_graph.add(f_in, f_in);
        let in_db = -24.0 + (t * 3.0).sin() * 4.0;
        let out_db = -19.0 + (t * 3.0 + 0.4).sin() * 3.5;
        self.last_tel.in_db = in_db;
        self.last_tel.out_db = out_db;
        self.mic_meter.update(in_db, in_db + 8.0);
        self.out_meter.update(out_db, out_db + 7.5);
        self.dirty.set(
            DirtyFlags::CHART_POWER
                | DirtyFlags::CHART_DOCK
                | DirtyFlags::CHART_PITCH
                | DirtyFlags::CHART_COACH
                | DirtyFlags::HUD,
        );
        self.sync_dirty(win);
    }
}
