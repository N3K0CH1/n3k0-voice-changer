//! Voice Coach & Test Lab workspace callbacks (monitor-targeted playback, click-to-play waveform,
//! hover timestamp pill, and async file picker for offline file audition).

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use slint::{ComponentHandle, SharedString};

use crate::audio_sys::open_folder_in_os;

use super::super::state::{DirtyFlags, StudioController, ToastTone, UiEvent, COACH_BANDS, PASSAGES};
use super::super::{CoachState, FocusBus, LabState, MainWindow};

pub fn wire(win: &MainWindow, ctrl: &Rc<RefCell<StudioController>>) {
    // ---- Coach Callbacks
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_coach_goal_changed(move |idx| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let gi = idx.clamp(0, 2) as usize;
                s.coach.goal_idx = gi;
                s.coach_pitch_graph.target_band = Some((COACH_BANDS[gi].0, COACH_BANDS[gi].1));
                s.dirty.set(DirtyFlags::CHART_COACH_PITCH);
                s.sync_dirty(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_coach_auto_bypass_toggled(move |on| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.coach.auto_bypass = on;
                if s.coach.active {
                    if on && !s.bypass {
                        s.coach.forced_bypass = true;
                        s.set_bypass(&win, true, false);
                    } else if !on && s.coach.forced_bypass {
                        s.coach.forced_bypass = false;
                        s.set_bypass(&win, false, false);
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_coach_toggle_practice(move || {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().toggle_coach_session(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_coach_passage_changed(move |idx| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let pi = idx.clamp(0, (PASSAGES.len() - 1) as i32) as usize;
                s.coach.passage_idx = pi;
                win.global::<CoachState>().set_passage_text(SharedString::from(PASSAGES[pi].1));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_coach_clear_history(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.coach_history.clear();
                s.live_in_zone_streak_s = 0.0;
                s.best_in_zone_streak_s = 0.0;
                win.global::<super::super::OpticalState>()
                    .set_coach_record_active(false);
                s.sync_coach_history_ui(&win);
                s.rebuild_vocal_sky_stars(&win);
                s.step_motion_and_gpu(&win, false);
                if s.gpu_shared.lock().map(|g| g.active_gpu).unwrap_or(false) {
                    win.window().request_redraw();
                }
                s.push_toast(&win, "Cleared Voice Coach session history", ToastTone::Muted, 2200);
                s.mark_dirty();
            }
        });
    }

    // ---- Test Lab Callbacks
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_open_folder_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
            }
            if c.borrow().demo_mode {
                return;
            }
            let dir = c.borrow().paths.record_dir.clone();
            let _ = fs::create_dir_all(&dir);
            let _ = open_folder_in_os(&dir);
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_record_clicked(move || {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().toggle_recording(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_record_seconds_changed(move |secs| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.record_seconds = secs.clamp(3, 30);
                if !s.recording_active {
                    win.global::<LabState>()
                        .set_rec_btn_text(SharedString::from(format!("Record {} s", s.cfg.record_seconds)));
                }
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_play_changed_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let mut s = c.borrow_mut();
                if s.demo_mode || s.recording_active || s.lab_busy {
                    return;
                }
                if s.player.is_playing() && !s.player.playing_dry() {
                    s.player.stop();
                    s.set_lab_playing(&win, false, false);
                    return;
                }
                if let Some(p) = s.last_wet.clone() {
                    let ph = if s.waveform.playhead >= 0.98 || s.waveform.playing_original {
                        0.0
                    } else {
                        s.waveform.playhead
                    };
                    s.play_take_clip(&win, &p, ph, false);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_play_original_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let mut s = c.borrow_mut();
                if s.demo_mode || s.recording_active || s.lab_busy {
                    return;
                }
                if s.player.is_playing() && s.player.playing_dry() {
                    s.player.stop();
                    s.set_lab_playing(&win, false, false);
                    return;
                }
                if let Some(p) = s.last_dry.clone() {
                    let ph = if s.waveform.playhead >= 0.98 || !s.waveform.playing_original {
                        0.0
                    } else {
                        s.waveform.playhead
                    };
                    s.play_take_clip(&win, &p, ph, true);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_audition_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                c.borrow_mut().start_audition_job(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_refresh_takes_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                c.borrow_mut().refresh_takes(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_take_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.demo_mode || s.recording_active || s.lab_busy {
                    return;
                }
                if idx >= 0 && (idx as usize) < s.takes.len() {
                    s.player.stop();
                    s.set_lab_playing(&win, false, false);
                    let (wet, dry) = s.takes[idx as usize].clone();
                    s.set_selected_take_idx(&win, idx);
                    s.load_take_into_waveform(&win, Some(wet), dry);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_delete_take_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let mut s = c.borrow_mut();
                if s.demo_mode || s.recording_active || s.lab_busy {
                    return;
                }
                let idx = s.selected_take_idx;
                if idx >= 0 && (idx as usize) < s.takes.len() {
                    s.player.stop();
                    s.set_lab_playing(&win, false, false);
                    let (wet, dry) = s.takes[idx as usize].clone();
                    let _ = fs::remove_file(&wet);
                    if let Some(ref d) = dry {
                        let expected_dry_name = wet
                            .file_stem()
                            .and_then(|st| st.to_str())
                            .map(|st| format!("{st}-original.wav"));
                        let owned = expected_dry_name.as_deref()
                            == d.file_name().and_then(|n| n.to_str());
                        let shared = s.takes.iter().enumerate().any(|(i, (_, od))| {
                            i != idx as usize && od.as_ref() == Some(d)
                        });
                        if owned && !shared {
                            let _ = fs::remove_file(d);
                        }
                    }
                    if s.last_wet.as_ref() == Some(&wet) {
                        s.load_take_into_waveform(&win, None, None);
                    }
                    s.set_selected_take_idx(&win, -1);
                    s.refresh_takes(&win);
                    s.push_toast(&win, "Deleted take", ToastTone::Muted, 2000);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_choose_file_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let (busy, tx, wake) = {
                    let s = c.borrow();
                    (
                        s.demo_mode || s.lab_busy || s.recording_active,
                        s.ui_tx.clone(),
                        s.ui_wake.clone(),
                    )
                };
                if busy {
                    return;
                }
                let _ = slint::spawn_local(async move {
                    if let Some(handle) = rfd::AsyncFileDialog::new()
                        .set_title("Choose Audio File to Process Offline")
                        .add_filter("Audio Files", &["wav", "mp3", "flac", "ogg", "m4a", "aac"])
                        .pick_file()
                        .await
                    {
                        let _ = tx.send(UiEvent::AsyncPickOfflineAudio(handle.path().to_path_buf()));
                        wake();
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_waveform_drag(move |frac| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.demo_mode || s.recording_active || s.lab_busy {
                    return;
                }
                s.waveform.dragging = true;
                s.waveform.hover_x = None;
                s.waveform.playhead = (frac as f64).clamp(0.0, 1.0);
                s.dirty.set(DirtyFlags::CHART_WAVE);
                s.sync_dirty(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_waveform_commit(move |frac| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if !s.waveform.dragging {
                    return;
                }
                s.waveform.dragging = false;
                if s.recording_active || s.lab_busy {
                    return;
                }
                let f = (frac as f64).clamp(0.0, 1.0);
                s.waveform.playhead = f;
                // v3.1 parity: clicking/scrubbing the waveform starts playback from that offset even when stopped!
                let dry = if s.player.is_playing() {
                    s.player.playing_dry()
                } else {
                    s.waveform.playing_original
                };
                let target = if dry {
                    s.last_dry.clone().or_else(|| s.last_wet.clone())
                } else {
                    s.last_wet.clone().or_else(|| s.last_dry.clone())
                };
                let actual_dry = target.as_ref() == s.last_dry.as_ref() && s.last_dry.is_some();
                if let Some(p) = target {
                    s.play_take_clip(&win, &p, f, actual_dry);
                } else {
                    s.dirty.set(DirtyFlags::CHART_WAVE);
                    s.sync_dirty(&win);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_waveform_cancel(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.waveform.dragging {
                    s.waveform.dragging = false;
                    s.dirty.set(DirtyFlags::CHART_WAVE);
                    s.sync_dirty(&win);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_waveform_hover(move |x, _ww| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.waveform.duration_s > 0.0 {
                    s.waveform.hover_x = Some(x);
                    s.dirty.set(DirtyFlags::CHART_WAVE);
                    s.sync_dirty(&win);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_waveform_exit(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.waveform.hover_x.take().is_some() {
                    s.dirty.set(DirtyFlags::CHART_WAVE);
                    s.sync_dirty(&win);
                }
            }
        });
    }
}
