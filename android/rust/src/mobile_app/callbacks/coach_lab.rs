// SPDX-License-Identifier: GPL-3.0-or-later
//! Slint callbacks for `MobileCoach` and `MobileLab`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use slint::ComponentHandle;

use crate::codecs::{decode_audio_to_48k_mono, extract_wav_peaks};
use crate::domain::coach::{COACH_BANDS, PASSAGES};
use crate::engine_ffi::{sample_play_f32, sample_stop, ParamId};
use crate::jni_bridge;
use crate::{MobileCoach, MobileLab, MobileWindow};

use super::super::state::MobileCtrl;

pub(crate) fn wire(win: &MobileWindow, ctrl: &Rc<RefCell<MobileCtrl>>) {
    // ── MobileCoach ──────────────────────────────────────────────────────
    {
        let co = win.global::<MobileCoach>();

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        co.on_toggle_practice(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.coach_active {
                    s.finish_coach_session(&win);
                } else {
                    if !s.live {
                        s.start_live(&win);
                    }
                    if !s.live {
                        return;
                    }
                    s.coach_active = true;
                    s.coach_forced_bypass = s.coach_auto_bypass && !s.bypassed;
                    s.coach_start = Some(Instant::now());
                    s.coach_last_tel_at = Some(Instant::now());
                    s.coach_voiced = 0;
                    s.coach_in_zone = 0;
                    s.coach_f0_sum = 0.0;
                    s.coach_streak_s = 0.0;
                    s.coach_chart.clear();
                    s.coach_chart.live = true;
                    s.mark_charts_dirty();
                    s.push_all_params_to_engine();
                    s.sync_shell(&win);
                    s.sync_foreground_notification();
                }
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        co.on_set_goal(move |idx| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.coach_goal = idx.clamp(0, (COACH_BANDS.len() as i32) - 1) as usize;
                s.cfg.coach_goal = Some(s.coach_goal as i32);
                let (lo, hi, _) = COACH_BANDS[s.coach_goal];
                s.coach_chart.target_band = Some((lo, hi));
                s.mark_charts_dirty();
                s.mark_cfg_dirty();
                s.sync_coach_ui(&win);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        co.on_set_auto_bypass(move |b| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.coach_auto_bypass = b;
                s.cfg.coach_auto_bypass = b;
                if s.coach_active {
                    s.coach_forced_bypass = b && !s.bypassed;
                    s.send_param(
                        ParamId::Bypass,
                        if s.effective_bypass() { 1.0 } else { 0.0 },
                    );
                }
                s.mark_cfg_dirty();
                s.sync_shell(&win);
                s.sync_foreground_notification();
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        co.on_next_passage(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.coach_passage = (s.coach_passage + 1) % PASSAGES.len();
                super::super::state::update_recreated_state(|st| st.coach_passage = s.coach_passage);
                s.sync_coach_ui(&win);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        co.on_clear_history(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.coach_history.clear();
                s.coach_best_streak_s = 0.0;
                s.coach_streak_s = 0.0;
                s.mark_cfg_dirty();
                s.sync_coach_ui(&win);
            }
        });
    }

    // ── MobileLab ────────────────────────────────────────────────────────
    {
        let lb = win.global::<MobileLab>();

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        lb.on_toggle_record(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.lab_recording {
                    if let Some(ref tr) = s.transport {
                        tr.record_stop();
                    }
                    s.lab_recording = false;
                    s.lab_has_take = s.lab_wet_path.is_file();
                    let (peaks, dur) = extract_wav_peaks(&s.lab_wet_path, 220);
                    if !peaks.is_empty() && dur > 0.01 {
                        let (dry_p, _) = extract_wav_peaks(&s.lab_dry_path, 220);
                        s.wave_chart.wet_peaks = peaks;
                        s.wave_chart.dry_peaks = dry_p;
                        s.wave_chart.duration_s = dur;
                        s.wave_chart.playhead = 0.0;
                        s.mark_charts_dirty();
                        win.global::<MobileLab>().set_take_info(
                            format!("Recorded {dur:.1}s · tap Play Changed or Share Note").into(),
                        );
                    }
                    let l = win.global::<MobileLab>();
                    l.set_recording(false);
                    l.set_has_take(s.lab_has_take);
                } else {
                    if s.offline_busy {
                        s.show_toast(&win, "warn", "Wait for offline transform to finish");
                        return;
                    }
                    sample_stop();
                    s.lab_playing_wet = false;
                    s.lab_playing_dry = false;
                    s.pause_live_output_for_preview(false);
                    if !s.live {
                        s.start_live(&win);
                    }
                    if !s.live {
                        return;
                    }
                    if let Some(ref tr) = s.transport {
                        let wp = s.lab_wet_path.to_string_lossy().into_owned();
                        let dp = s.lab_dry_path.to_string_lossy().into_owned();
                        tr.record_start(&wp, &dp);
                        s.lab_recording = true;
                        let l = win.global::<MobileLab>();
                        l.set_playing_wet(false);
                        l.set_playing_dry(false);
                        l.set_recording(true);
                    }
                }
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        lb.on_play_wet(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.lab_recording || s.offline_busy {
                    return;
                }
                let gain = 10.0_f64.powf(s.cfg.mon_gain / 20.0).clamp(0.05, 2.0) as f32;
                if let Ok(pcm) = decode_audio_to_48k_mono(&s.lab_wet_path) {
                    s.pause_live_output_for_preview(true);
                    if sample_play_f32(&pcm, "", gain, 0.0) {
                        s.lab_playing_wet = true;
                        s.lab_playing_dry = false;
                        s.wave_chart.playing_original = false;
                        s.wave_chart.playhead = 0.0;
                        s.mark_charts_dirty();
                        let l = win.global::<MobileLab>();
                        l.set_playing_wet(true);
                        l.set_playing_dry(false);
                    } else {
                        s.pause_live_output_for_preview(false);
                    }
                }
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        lb.on_play_dry(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.lab_recording || s.offline_busy {
                    return;
                }
                let gain = 10.0_f64.powf(s.cfg.mon_gain / 20.0).clamp(0.05, 2.0) as f32;
                if let Ok(pcm) = decode_audio_to_48k_mono(&s.lab_dry_path) {
                    s.pause_live_output_for_preview(true);
                    if sample_play_f32(&pcm, "", gain, 0.0) {
                        s.lab_playing_dry = true;
                        s.lab_playing_wet = false;
                        s.wave_chart.playing_original = true;
                        s.wave_chart.playhead = 0.0;
                        s.mark_charts_dirty();
                        let l = win.global::<MobileLab>();
                        l.set_playing_dry(true);
                        l.set_playing_wet(false);
                    } else {
                        s.pause_live_output_for_preview(false);
                    }
                }
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        lb.on_stop_playback(move || {
            sample_stop();
            let mut s = c.borrow_mut();
            s.lab_playing_wet = false;
            s.lab_playing_dry = false;
            s.wave_chart.playhead = 0.0;
            s.mark_charts_dirty();
            s.pause_live_output_for_preview(false);
            if let Some(win) = w.upgrade() {
                let l = win.global::<MobileLab>();
                l.set_playing_wet(false);
                l.set_playing_dry(false);
            }
        });

        let c = Rc::clone(ctrl);
        lb.on_share_voice_note(move || {
            let s = c.borrow();
            if s.lab_wet_path.is_file() {
                jni_bridge::share_file(&s.lab_wet_path.to_string_lossy(), "audio/wav");
            }
        });

        lb.on_process_audio_file(|| jni_bridge::pick_file("offline_audio"));
    }
}
