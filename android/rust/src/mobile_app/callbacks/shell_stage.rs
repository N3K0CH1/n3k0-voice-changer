// SPDX-License-Identifier: GPL-3.0-or-later
//! Slint callbacks for `MobileShell`, `MobileStage`, and `MobileCalib`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use slint::ComponentHandle;

use crate::config::{DENOISE_BARK, DENOISE_GTCRN, PITCH_AUTO, PITCH_OFF};
use crate::engine_ffi::ParamId;
use crate::jni_bridge;
use crate::{MobileCalib, MobileShell, MobileStage, MobileWindow};

use super::super::state::{MobileCtrl, CALIB_DEFAULT_PROMPT};

pub(crate) fn wire(win: &MobileWindow, ctrl: &Rc<RefCell<MobileCtrl>>) {
    // ── MobileShell ──────────────────────────────────────────────────────
    {
        let sh = win.global::<MobileShell>();

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        sh.on_select_tab(move |idx| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().set_active_tab(&win, idx);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        sh.on_toggle_quick_surface(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let to_light = s.cfg.surface_theme != "porcelain";
                s.cfg.surface_theme = if to_light {
                    "porcelain".into()
                } else {
                    "obsidian".into()
                };
                if !s.cfg.high_contrast {
                    s.cfg.theme_name = if to_light {
                        "daylight".into()
                    } else {
                        "midnight".into()
                    };
                }
                s.apply_theme(&win);
                s.mark_cfg_dirty();
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        sh.on_set_engine_mode(move |m| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().set_engine_mode(&win, m);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        sh.on_set_voice_mode(move |vm| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().switch_voice_mode(&win, vm);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        sh.on_toggle_live(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.live {
                    s.stop_live(&win);
                } else {
                    s.start_live(&win);
                }
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        sh.on_toggle_bypass(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.bypassed = !s.bypassed;
                s.coach_forced_bypass = false;
                s.send_param(ParamId::Bypass, if s.effective_bypass() { 1.0 } else { 0.0 });
                s.sync_shell(&win);
                s.sync_foreground_notification();
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        sh.on_toggle_mute(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.muted = !s.muted;
                s.send_param(ParamId::Mute, if s.effective_mute() { 1.0 } else { 0.0 });
                s.sync_shell(&win);
                s.sync_foreground_notification();
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        sh.on_toggle_monitor(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if !s.monitor_on && !s.headphones_connected {
                    s.show_toast(
                        &win,
                        "warn",
                        "Plug in wired or Bluetooth headphones before turning on Monitor",
                    );
                    return;
                }
                s.monitor_on = !s.monitor_on;
                super::super::state::update_recreated_state(|st| st.monitor_on = s.monitor_on);
                s.send_param(ParamId::MonEnable, if s.monitor_on { 1.0 } else { 0.0 });
                s.sync_shell(&win);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        sh.on_set_focus_mode(move |f| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().set_focus_mode(&win, f);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        sh.on_open_modal(move |m| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().set_active_modal(&win, m.as_str());
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        sh.on_close_modal(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.calib_phase != 0 || s.calib_started_relearn {
                    s.cancel_calibration(&win);
                } else {
                    s.set_active_modal(&win, "");
                }
            }
        });

        sh.on_haptic(jni_bridge::perform_haptic);
    }

    // ── MobileStage ──────────────────────────────────────────────────────
    {
        let st = win.global::<MobileStage>();

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        st.on_apply_preset(move |name| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().apply_preset(&win, name.as_str());
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        st.on_set_pitch_mode(move |pm| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.pitch_mode = pm.clamp(PITCH_OFF, PITCH_AUTO);
                s.sync_pitch_chart_target();
                s.send_param(ParamId::PitchMode, s.cfg.pitch_mode as f64);
                s.mark_cfg_dirty();
                s.sync_shell(&win);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        st.on_set_denoise_mode(move |dm| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if dm == 0 {
                    s.cfg.denoise = 0.0;
                } else {
                    s.cfg.denoise_mode = if dm == 2 { DENOISE_GTCRN } else { DENOISE_BARK };
                    if s.cfg.denoise < 0.05 {
                        s.cfg.denoise = if dm == 2 { 0.85 } else { 0.55 };
                    }
                }
                s.send_param(ParamId::Denoise, s.cfg.denoise);
                s.send_param(ParamId::DenoiseMode, s.cfg.denoise_mode as f64);
                s.mark_cfg_dirty();
                s.mark_charts_dirty();
                s.sync_shell(&win);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        st.on_set_formant(move |v| {
            let mut s = c.borrow_mut();
            s.cfg.formant = (v as f64).clamp(0.75, 1.40);
            s.send_param(ParamId::Formant, s.cfg.formant);
            s.mark_cfg_dirty();
            if let Some(win) = w.upgrade() {
                win.global::<MobileStage>().set_formant(s.cfg.formant as f32);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        st.on_set_target_hz(move |v| {
            let mut s = c.borrow_mut();
            s.cfg.target_hz = (v as f64).clamp(85.0, 260.0);
            s.sync_pitch_chart_target();
            s.send_param(ParamId::TargetHz, s.cfg.effective_engine_target_hz());
            s.mark_cfg_dirty();
            if let Some(win) = w.upgrade() {
                win.global::<MobileStage>().set_target_hz(s.cfg.target_hz as f32);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        st.on_set_pitch_st(move |v| {
            let mut s = c.borrow_mut();
            s.cfg.pitch_st = (v as f64).clamp(-12.0, 12.0);
            s.send_param(ParamId::PitchSt, s.cfg.pitch_st);
            s.mark_cfg_dirty();
            if let Some(win) = w.upgrade() {
                win.global::<MobileStage>().set_pitch_st(s.cfg.pitch_st as f32);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        st.on_set_auto_formant(move |b| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.auto_formant = b;
                s.send_param(ParamId::AutoFormant, if b { 1.0 } else { 0.0 });
                s.mark_cfg_dirty();
                s.sync_shell(&win);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        st.on_set_pitch_window(move |sec| {
            let mut s = c.borrow_mut();
            let clamped = match sec {
                5 => 5,
                30 => 30,
                _ => 10,
            };
            s.cfg.pitch_window_s = clamped;
            s.pitch_chart.span_s = clamped as f64;
            s.mark_charts_dirty();
            s.mark_cfg_dirty();
            if let Some(win) = w.upgrade() {
                win.global::<MobileStage>().set_pitch_window(clamped);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        st.on_drag_target_hz(move |norm| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.cfg.pitch_mode != PITCH_AUTO || s.cfg.rvc_enable {
                    return;
                }
                let eh = win.get_stage_pitch_h().max(120.0);
                let y = (1.0 - norm.clamp(0.0, 1.0)) * eh;
                let hz = s.pitch_chart.y_to_hz(y, eh).round().clamp(85.0, 260.0);
                s.cfg.target_hz = hz;
                s.sync_pitch_chart_target();
                s.send_param(ParamId::TargetHz, s.cfg.effective_engine_target_hz());
                win.global::<MobileStage>().set_target_hz(hz as f32);
                s.mark_cfg_dirty();
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        st.on_open_calibration(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.calib_phase = 0;
                s.calib_start = None;
                s.calib_started_relearn = false;
                s.calib_f0_res = 0.0;
                s.calib_vtl_res = 0.0;
                s.calib_h12_res = None;
                let prompt = if !s.cfg.auto_formant && s.cfg.pitch_mode != PITCH_AUTO {
                    "Note: Pitch is not on Auto and Auto-adapt timbre is off — baseline will be saved for when you enable them."
                } else if !s.cfg.auto_formant {
                    "Note: Auto-adapt timbre is off — pitch baseline will calibrate; enable Auto-adapt for resonance."
                } else {
                    CALIB_DEFAULT_PROMPT
                };
                let mc = win.global::<MobileCalib>();
                mc.set_phase(0);
                mc.set_progress(0.0);
                mc.set_pitch_prog(0.0);
                mc.set_timbre_prog(0.0);
                mc.set_prompt_text(prompt.into());
                mc.set_ready_to_apply(false);
                mc.set_result_summary("".into());
                s.set_active_modal(&win, "calibration");
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        st.on_relearn_profile(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.f0_est = 0.0;
                s.cfg.timbre_est = 0.0;
                s.cfg.h12_est = None;
                s.cfg.profile_conf = 0.0;
                if let Some(ref tr) = s.transport {
                    tr.relearn();
                }
                let st_g = win.global::<MobileStage>();
                st_g.set_profile_f0("— Hz".into());
                st_g.set_profile_f0_sub("speak to learn".into());
                st_g.set_profile_f0_prog(0.0);
                st_g.set_profile_timbre("— Hz".into());
                st_g.set_profile_timbre_sub("0/4".into());
                st_g.set_profile_timbre_prog(0.0);
                st_g.set_profile_applied("+0.0 st".into());
                s.mark_cfg_dirty();
                s.show_toast(&win, "info", "Voice baseline reset — speak naturally to relearn");
            }
        });
    }

    // ── MobileCalib ──────────────────────────────────────────────────────
    {
        let mc = win.global::<MobileCalib>();

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        mc.on_start(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if !s.live {
                    s.start_live(&win);
                }
                if !s.live {
                    return;
                }
                // Snapshot prior baseline BEFORE calling relearn so Cancel restores cleanly!
                if !s.calib_started_relearn {
                    s.calib_prev_f0 = s.cfg.f0_est;
                    s.calib_prev_vtl = s.cfg.timbre_est;
                    s.calib_prev_h12 = s.cfg.h12_est;
                    s.calib_prev_conf = s.cfg.profile_conf;
                    s.calib_started_relearn = true;
                }
                // Reset C11 voice estimator so fresh baseline learns cleanly!
                if let Some(ref tr) = s.transport {
                    tr.relearn();
                }
                s.calib_phase = 1;
                s.calib_start = Some(Instant::now());
                s.calib_f0_sum = 0.0;
                s.calib_f0_n = 0;
                s.calib_vtl_sum = 0.0;
                s.calib_vtl_n = 0;
                s.calib_f0_res = 0.0;
                s.calib_vtl_res = 0.0;
                s.calib_h12_res = None;
                let mg = win.global::<MobileCalib>();
                mg.set_phase(1);
                mg.set_progress(0.0);
                mg.set_pitch_prog(0.0);
                mg.set_timbre_prog(0.0);
                mg.set_ready_to_apply(false);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        mc.on_apply(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let valid = s.calib_f0_res > 50.0;
                let was_live = s.live;
                if valid {
                    s.cfg.f0_est = (s.calib_f0_res * 10.0).round() / 10.0;
                    if s.calib_vtl_res > 500.0 {
                        s.cfg.timbre_est = s.calib_vtl_res.round();
                    }
                    if let Some(h12) = s.calib_h12_res {
                        s.cfg.h12_est = Some(h12);
                    }
                    s.cfg.profile_conf = 1.0;
                    s.mark_cfg_dirty();
                    // Restart live transport so newly calibrated f0_est/timbre_est/h12_est take effect immediately!
                    if was_live {
                        s.restart_live_preserving_coach(&win);
                    }
                }
                let restart_failed = valid && was_live && !s.live;
                if !restart_failed {
                    s.calib_phase = 0;
                    s.calib_start = None;
                    s.calib_started_relearn = false;
                    s.set_active_modal(&win, "");
                    s.sync_shell(&win);
                    if valid {
                        s.show_toast(&win, "ok", "Voice baseline calibrated & applied!");
                    } else {
                        s.show_toast(&win, "warn", "Calibration incomplete — no baseline applied");
                    }
                } else {
                    s.calib_started_relearn = false;
                    s.set_active_modal(&win, "");
                }
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        mc.on_cancel(move || {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().cancel_calibration(&win);
            }
        });
    }
}

impl MobileCtrl {
    pub(crate) fn cancel_calibration(&mut self, win: &MobileWindow) {
        let had_relearn = self.calib_started_relearn;
        let had_prev = self.calib_prev_f0 > 50.0;
        self.calib_phase = 0;
        self.calib_start = None;
        self.calib_started_relearn = false;
        if had_relearn {
            self.cfg.f0_est = self.calib_prev_f0;
            self.cfg.timbre_est = self.calib_prev_vtl;
            self.cfg.h12_est = self.calib_prev_h12;
            self.cfg.profile_conf = self.calib_prev_conf;
            if self.live && had_prev {
                self.restart_live_preserving_coach(win);
            }
        }
        self.set_active_modal(win, "");
        self.sync_shell(win);
    }
}
