// SPDX-License-Identifier: GPL-3.0-or-later
//! 60 Hz UI tick, wait-free seqlock telemetry processing, typed RVC error auto-disarm,
//! natural-pitch Voice Coach tracking, Guided Calibration, and Test Lab preview tracking.

use std::time::{Duration, Instant};

use slint::ComponentHandle;

use crate::domain::coach::COACH_BANDS;
use crate::domain::rvc::RvcState;
use crate::domain::telemetry::{classify_vowel_label, effective_output_f0};
use crate::engine_ffi::{sample_is_playing, sample_progress_frac, sample_stop, ParamId};
use crate::jni_bridge;
use crate::{
    MobileCalib, MobileCoach, MobileLab, MobileOptical, MobilePersona, MobileShell, MobileStage,
    MobileStudio, MobileWindow,
};

use super::state::MobileCtrl;

impl MobileCtrl {
    pub(crate) fn tick(&mut self, win: &MobileWindow) {
        let is_paused = self.paused || jni_bridge::is_app_paused();

        if let Some(until) = self.toast_until {
            if Instant::now() >= until {
                win.global::<MobileShell>().set_toast_visible(false);
                self.toast_until = None;
            }
        }
        self.flush_cfg_if_due(false);

        let mut need_sync_shell = false;
        let mut need_sync_persona = false;
        let mut rvc_failed_disarm = false;
        let mut engine_died = false;

        if let Some(ref tr) = self.transport {
            let sr = tr.capture_sample_rate();
            let sco = sr <= 16_000;
            if sco != self.bt_sco_active {
                self.bt_sco_active = sco;
                tr.set_param_id(
                    ParamId::NeuralPolish,
                    if self.cfg.neural_polish
                        && !self.cfg.rvc_enable
                        && !sco
                        && !self.thermal_stepped_down
                    {
                        1.0
                    } else {
                        0.0
                    },
                );
                need_sync_shell = true;
            }
            let silenced = tr.capture_silenced() || self.standalone_silenced;
            if !is_paused {
                win.global::<MobileShell>().set_capture_silenced(silenced);
            }

            let prev_rvc_state = RvcState::from(self.last_tel.rvc_state);
            let mut tel = self.last_tel;
            let got_tel = tr.poll_telemetry(&mut tel);
            let alive = if got_tel { true } else { tr.is_alive() };
            if got_tel {
                self.last_tel = tel;
                let cur_rvc = RvcState::from(tel.rvc_state);
                let repeated_fast_fail = cur_rvc == RvcState::Error
                    && self.cfg.rvc_enable
                    && self
                        .rvc_load_req_at
                        .is_some_and(|t| t.elapsed() >= Duration::from_millis(250));
                if cur_rvc != prev_rvc_state || repeated_fast_fail {
                    need_sync_persona = true;
                    if matches!(cur_rvc, RvcState::Active | RvcState::Loaded) {
                        self.rvc_load_req_at = None;
                    } else if cur_rvc == RvcState::Error && self.cfg.rvc_enable {
                        self.rvc_load_req_at = None;
                        rvc_failed_disarm = true;
                    }
                }

                // Persist learned voice profile once baseline locks (pready != 0) — skip mid-calibration!
                if self.calib_phase == 0 && tel.pready != 0 && tel.f0_est_hz > 50.0 {
                    let f0_moved = (tel.f0_est_hz - self.cfg.f0_est).abs() >= 1.5;
                    let vtl_moved = tel.timbre_est > 500.0
                        && (tel.timbre_est - self.cfg.timbre_est).abs() >= 25.0;
                    let conf_improved = tel.prof_conf > self.cfg.profile_conf + 0.05;
                    if f0_moved || vtl_moved || conf_improved {
                        self.cfg.f0_est = (tel.f0_est_hz * 10.0).round() / 10.0;
                        if tel.timbre_est > 500.0 {
                            self.cfg.timbre_est = tel.timbre_est.round();
                        }
                        if tel.tprog >= 0.65
                            && tel.h12_ema.is_finite()
                            && tel.h12_ema != 0.0
                            && tel.h12_ema.abs() < 40.0
                        {
                            self.cfg.h12_est = Some((tel.h12_ema * 10.0).round() / 10.0);
                        }
                        self.cfg.profile_conf = tel.prof_conf.clamp(0.0, 1.0);
                        self.mark_cfg_dirty();
                    }
                }

                let voiced = tel.f0_hz > 40.0 && tel.gate_gain > 0.1;
                let out_hz = effective_output_f0(
                    &self.cfg,
                    &tel,
                    self.effective_bypass(),
                    self.effective_mute(),
                );

                // Voice Coach numeric tracking runs even while backgrounded (wall-clock Instant)
                let now_tel = Instant::now();
                let dt_tel = self
                    .coach_last_tel_at
                    .map(|prev| {
                        now_tel
                            .saturating_duration_since(prev)
                            .as_secs_f32()
                            .clamp(0.0, 0.25)
                    })
                    .unwrap_or(1.0 / 24.0);
                self.coach_last_tel_at = Some(now_tel);

                if self.coach_active {
                    let (lo, hi, _) = COACH_BANDS[self.coach_goal];
                    if voiced {
                        self.coach_voiced += 1;
                        self.coach_f0_sum += tel.f0_hz;
                        if tel.f0_hz >= lo && tel.f0_hz <= hi {
                            self.coach_in_zone += 1;
                            self.coach_streak_s += dt_tel;
                            if self.coach_streak_s > self.coach_best_streak_s {
                                self.coach_best_streak_s = self.coach_streak_s;
                                if !is_paused {
                                    win.global::<MobileCoach>().set_longest_streak_text(
                                        format!("{:.1} s", self.coach_best_streak_s).into(),
                                    );
                                }
                            }
                        } else {
                            // Smooth decay (parity with Desktop) so a single noisy frame doesn't wipe a 9 s streak
                            self.coach_streak_s = (self.coach_streak_s - dt_tel * 2.5).max(0.0);
                        }
                    }
                }

                // Skip all Slint UI formatting & chart buffers while backgrounded/paused
                if !is_paused {
                    let muted = self.effective_mute();
                    let orb_db = if muted { -90.0 } else { tel.in_db as f32 };
                    let orb_voiced = voiced && !muted;
                    let plot_out_hz = if muted { 0.0 } else { out_hz };
                    self.motion
                        .set_voice_telemetry(true, orb_db, plot_out_hz as f32, orb_voiced);
                    self.motion.set_bypass_frost(self.effective_bypass());
                    self.motion.scene.muted = muted;
                    self.pitch_chart.live = true;
                    self.coach_chart.live = true;
                    self.pitch_chart.add(tel.f0_hz, plot_out_hz);
                    // Coach ALWAYS plots the user's NATURAL voice F0 against the target corridor!
                    self.coach_chart.add(tel.f0_hz, tel.f0_hz);
                    if voiced && tel.f1_hz > 150.0 && tel.f2_hz > 400.0 {
                        self.vowel_chart.add(tel.f1_hz, tel.f2_hz);
                    }
                    if tel.spec_valid != 0 {
                        self.eq_chart.pre_spec = tel.spec_pre;
                        self.eq_chart.post_spec = tel.spec_post;
                    }

                    let opt = win.global::<MobileOptical>();
                    opt.set_hero_hz(
                        if muted {
                            "Muted".into()
                        } else if plot_out_hz > 40.0 {
                            format!("{plot_out_hz:.0} Hz")
                        } else {
                            "— Hz".into()
                        }
                        .into(),
                    );
                    let rvc_active_now = self.cfg.rvc_enable && cur_rvc == RvcState::Active;
                    let eff_shift_st = if rvc_active_now {
                        if self.cfg.rvc_auto_pitch {
                            if tel.f0_est_hz > 40.0 {
                                (12.0 * (self.cfg.rvc_target_hz / tel.f0_est_hz).log2())
                                    .clamp(-24.0, 24.0)
                            } else {
                                0.0
                            }
                        } else {
                            self.cfg.rvc_pitch_st
                        }
                    } else {
                        tel.cur_st
                    };
                    opt.set_hero_delta(
                        if rvc_active_now {
                            format!("{eff_shift_st:+.1} st · Neural")
                        } else {
                            format!("{:+.1} st · {:.2}×", tel.cur_st, tel.formant_cur)
                        }
                        .into(),
                    );
                    if muted {
                        opt.set_hero_vowel("muted".into());
                    } else if voiced {
                        opt.set_hero_vowel(classify_vowel_label(tel.f1_hz, tel.f2_hz).into());
                    }
                    opt.set_input_level(((tel.in_db + 60.0) / 60.0).clamp(0.0, 1.0) as f32);
                    let eff_out_db = if muted { -90.0 } else { tel.out_db };
                    opt.set_output_level(((eff_out_db + 60.0) / 60.0).clamp(0.0, 1.0) as f32);
                    opt.set_input_db_text(format!("{:.0} dB", tel.in_db.max(-90.0)).into());
                    opt.set_output_db_text(format!("{:.0} dB", eff_out_db.max(-90.0)).into());
                    opt.set_voice_active(orb_voiced);
                    win.global::<MobileShell>()
                        .set_latency_text(format!("≈ {:.0} ms", tel.lat_ms).into());

                    let st = win.global::<MobileStage>();
                    if tel.f0_est_hz > 50.0 {
                        st.set_profile_f0(format!("{:.0} Hz", tel.f0_est_hz).into());
                        st.set_profile_f0_prog(tel.pprog.clamp(0.0, 1.0) as f32);
                        st.set_profile_f0_sub(
                            if tel.pready != 0 {
                                "locked baseline"
                            } else {
                                "learning…"
                            }
                            .into(),
                        );
                    }
                    if tel.timbre_est > 500.0 {
                        st.set_profile_timbre(format!("{:.0} Hz", tel.timbre_est).into());
                        st.set_profile_timbre_prog(tel.tprog.clamp(0.0, 1.0) as f32);
                        st.set_profile_timbre_sub(format!("{}/4", tel.vbins.clamp(0, 4)).into());
                    }
                    st.set_profile_applied(
                        if rvc_active_now {
                            format!("{eff_shift_st:+.1} st")
                        } else {
                            format!("{:+.1} st", tel.cur_st)
                        }
                        .into(),
                    );

                    if voiced
                        && tel.h12_ema.is_finite()
                        && tel.h12_ema != 0.0
                        && tel.h12_ema.abs() < 40.0
                    {
                        win.global::<MobileStudio>()
                            .set_weight_text(format!("{:+.1} dB", tel.h12_ema).into());
                    }
                    if tel.rvc_ms > 0.1 {
                        win.global::<MobilePersona>()
                            .set_inference_ms_text(format!("{:.0} ms", tel.rvc_ms).into());
                    }

                    if self.coach_active {
                        let gold = self.coach_streak_s >= 10.0;
                        self.motion.set_gold_streak(gold);
                        opt.set_gold_streak_active(gold);
                        if gold {
                            opt.set_gold_streak_text(
                                format!("GOLD {:.0}s steady streak!", self.coach_streak_s).into(),
                            );
                        }
                        let co = win.global::<MobileCoach>();
                        if self.coach_voiced > 0 {
                            let pct =
                                100.0 * (self.coach_in_zone as f64) / (self.coach_voiced as f64);
                            co.set_in_zone_text(format!("{pct:.0}%").into());
                            co.set_avg_pitch_text(
                                format!("{:.0} Hz", self.coach_f0_sum / self.coach_voiced as f64)
                                    .into(),
                            );
                        }
                        if let Some(t0) = self.coach_start {
                            let secs = t0.elapsed().as_secs();
                            co.set_timer_text(format!("{:02}:{:02}", secs / 60, secs % 60).into());
                        }
                    }

                    // Guided Calibration with dual radial progress (pitch + timbre) & real phase transition!
                    if self.calib_phase == 1 {
                        if voiced {
                            self.calib_f0_sum += tel.f0_hz;
                            self.calib_f0_n += 1;
                            if tel.timbre_est > 500.0 {
                                self.calib_vtl_sum += tel.timbre_est;
                                self.calib_vtl_n += 1;
                            }
                        }
                        if let Some(t0) = self.calib_start {
                            let p = (t0.elapsed().as_secs_f32() / 8.0).clamp(0.0, 1.0);
                            let mc = win.global::<MobileCalib>();
                            mc.set_progress(p);
                            mc.set_pitch_prog(
                                (tel.pprog as f32).max(self.calib_f0_n as f32 / 24.0).clamp(0.0, 1.0),
                            );
                            mc.set_timbre_prog(
                                (tel.tprog as f32).max(tel.vbins as f32 / 4.0).clamp(0.0, 1.0),
                            );
                            if p >= 1.0 {
                                if self.calib_f0_n >= 8 {
                                    self.calib_phase = 3;
                                    self.calib_f0_res = if tel.f0_est_hz > 50.0 {
                                        tel.f0_est_hz
                                    } else {
                                        self.calib_f0_sum / self.calib_f0_n as f64
                                    };
                                    self.calib_vtl_res = if tel.timbre_est > 500.0 {
                                        tel.timbre_est
                                    } else if self.calib_vtl_n > 0 {
                                        self.calib_vtl_sum / self.calib_vtl_n as f64
                                    } else {
                                        self.cfg.timbre_est
                                    };
                                    self.calib_h12_res = if tel.h12_ema.is_finite()
                                        && tel.h12_ema != 0.0
                                        && tel.h12_ema.abs() < 40.0
                                    {
                                        Some((tel.h12_ema * 10.0).round() / 10.0)
                                    } else {
                                        self.calib_prev_h12
                                    };
                                    mc.set_phase(3);
                                    mc.set_pitch_prog(1.0);
                                    mc.set_timbre_prog(1.0);
                                    mc.set_ready_to_apply(true);
                                    mc.set_result_summary(
                                        format!(
                                            "Measured baseline: {:.0} Hz pitch · {:.0} Hz timbre",
                                            self.calib_f0_res, self.calib_vtl_res
                                        )
                                        .into(),
                                    );
                                    self.motion.trigger_gold_milestone([0.5, 0.38]);
                                } else {
                                    self.calib_phase = 0;
                                    mc.set_phase(0);
                                    mc.set_pitch_prog(0.0);
                                    mc.set_timbre_prog(0.0);
                                    mc.set_prompt_text(
                                        "Not enough speech detected — speak closer to the mic and try again."
                                            .into(),
                                    );
                                }
                            }
                        }
                    }
                }
            } else if !alive {
                engine_died = true;
            }
        }

        if rvc_failed_disarm {
            self.cfg.rvc_enable = false;
            if let Some(ref tr) = self.transport {
                tr.rvc_unload();
            }
            self.sync_pitch_chart_target();
            self.send_param(ParamId::RvcEnable, 0.0);
            self.send_param(ParamId::TargetHz, self.cfg.effective_engine_target_hz());
            self.mark_cfg_dirty();
            self.sync_shell(win);
            self.sync_foreground_notification();
            self.show_toast(
                win,
                "err",
                "Persona model failed to load — automatically reverted to Pure DSP",
            );
        } else if engine_died {
            self.stop_live(win);
            self.show_toast(win, "warn", "Audio engine stopped");
        } else if need_sync_shell {
            self.sync_shell(win);
            self.sync_foreground_notification();
        } else if need_sync_persona && !is_paused {
            self.sync_persona_ui(win);
        }

        // Live sample playback playhead + completion tracking (closes AAudio stream & restores live output when done)
        if self.lab_playing_wet || self.lab_playing_dry {
            if sample_is_playing() {
                self.wave_chart.playhead = sample_progress_frac().clamp(0.0, 1.0);
            } else {
                sample_stop();
                self.lab_playing_wet = false;
                self.lab_playing_dry = false;
                self.wave_chart.playhead = 0.0;
                self.mark_charts_dirty();
                self.pause_live_output_for_preview(false);
                let lb = win.global::<MobileLab>();
                lb.set_playing_wet(false);
                lb.set_playing_dry(false);
            }
        }

        // STRICT 0 FPS BACKGROUND FREEZE: skip GPU & chart redraws while Activity is paused!
        if is_paused {
            return;
        }

        if self.live || !self.motion.is_idle_frozen() || self.charts_dirty {
            self.update_satellites();
            self.sync_pitch_ribbon_samples();
        }
        self.motion.set_bypass_frost(self.live && self.effective_bypass());
        self.motion.scene.muted = self.effective_mute();
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.last_motion_at)
            .as_secs_f32()
            .clamp(1.0 / 120.0, 1.0 / 20.0);
        self.last_motion_at = now;
        self.motion.step(dt);
        self.sync_gpu_and_charts(win);
    }
}
