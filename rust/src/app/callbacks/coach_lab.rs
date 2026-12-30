//! Voice Coach & Test Lab workspace callbacks (monitor-targeted playback, click-to-play waveform,
//! hover timestamp pill, and async file picker for offline file audition).

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use slint::{ComponentHandle, SharedString};

use super::super::state::{DirtyFlags, StudioController, ToastTone, UiEvent, COACH_BANDS, PASSAGES};
use super::super::{CoachState, LabState, MainWindow};
use super::{run_ctrl, EditPolicy};

pub fn wire(win: &MainWindow, ctrl: &Rc<RefCell<StudioController>>) {
    let co = win.global::<CoachState>();
    let lab = win.global::<LabState>();

    // ---- Coach Callbacks
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        co.on_coach_goal_changed(move |idx| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    let gi = idx.clamp(0, 2) as usize;
                    s.coach.goal_idx = gi;
                    s.cfg.coach_goal = Some(gi as i32);
                    s.coach_pitch_graph.target_band = Some((COACH_BANDS[gi].0, COACH_BANDS[gi].1));
                    // OPTICAL_SCENE updates motion.scene.corridor_lo/hi even while engine is stopped!
                    s.dirty.set(
                        DirtyFlags::CHART_COACH_PITCH
                            | DirtyFlags::OPTICAL_SCENE
                            | DirtyFlags::CONFIG_SAVE,
                    );
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        co.on_coach_auto_bypass_toggled(move |on| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.coach.auto_bypass = on;
                    s.cfg.coach_auto_bypass = on;
                    s.dirty.set(DirtyFlags::CONFIG_SAVE);
                    if s.coach.active {
                        if on && !s.bypass {
                            s.coach.forced_bypass = true;
                            s.set_bypass(&win, true, false);
                        } else if !on && s.coach.forced_bypass {
                            s.coach.forced_bypass = false;
                            s.set_bypass(&win, false, false);
                        }
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        co.on_coach_toggle_practice(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.toggle_coach_session(&win);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        co.on_coach_passage_changed(move |idx| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    let pi = idx.clamp(0, (PASSAGES.len() - 1) as i32) as usize;
                    s.coach.passage_idx = pi;
                    win.global::<CoachState>()
                        .set_passage_text(SharedString::from(PASSAGES[pi].1));
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        co.on_coach_clear_history(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.cfg.coach_history.clear();
                    s.optical.live_in_zone_streak_s = 0.0;
                    s.optical.best_in_zone_streak_s = 0.0;
                    win.global::<super::super::OpticalState>()
                        .set_coach_record_active(false);
                    s.sync_coach_history_ui(&win);
                    s.rebuild_vocal_sky_stars(&win);
                    s.dirty.set(DirtyFlags::OPTICAL_FORCE_REDRAW | DirtyFlags::CONFIG_SAVE);
                    s.push_toast(
                        &win,
                        "Cleared Voice Coach session history",
                        ToastTone::Muted,
                        2200,
                    );
                });
            }
        });
    }

    // ---- Test Lab Callbacks
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        lab.on_lab_open_folder_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    let dir = s.paths.record_dir.clone();
                    s.host_open_folder(&dir);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        lab.on_lab_record_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| s.toggle_recording(&win));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        lab.on_lab_record_seconds_changed(move |secs| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.cfg.record_seconds = secs.clamp(3, 30);
                    if !s.lab.recording_active {
                        win.global::<LabState>().set_rec_btn_text(SharedString::from(format!(
                            "Record {} s",
                            s.cfg.record_seconds
                        )));
                    }
                    s.dirty.set(DirtyFlags::CONFIG_SAVE);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        lab.on_lab_play_changed_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    if s.demo_mode || s.lab.recording_active || s.lab.busy {
                        return;
                    }
                    if s.player.is_playing() && !s.player.playing_dry() {
                        s.player.stop();
                        s.set_lab_playing(&win, false, false);
                        return;
                    }
                    if let Some(p) = s.lab.last_wet.clone() {
                        let ph = if s.waveform.playhead >= 0.98 || s.waveform.playing_original {
                            0.0
                        } else {
                            s.waveform.playhead
                        };
                        s.play_take_clip(&win, &p, ph, false);
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        lab.on_lab_play_original_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    if s.demo_mode || s.lab.recording_active || s.lab.busy {
                        return;
                    }
                    if s.player.is_playing() && s.player.playing_dry() {
                        s.player.stop();
                        s.set_lab_playing(&win, false, false);
                        return;
                    }
                    if let Some(p) = s.lab.last_dry.clone() {
                        let ph = if s.waveform.playhead >= 0.98 || !s.waveform.playing_original {
                            0.0
                        } else {
                            s.waveform.playhead
                        };
                        s.play_take_clip(&win, &p, ph, true);
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        lab.on_lab_audition_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| s.start_audition_job(&win));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        lab.on_lab_refresh_takes_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| s.refresh_takes(&win));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        lab.on_lab_take_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    if s.demo_mode || s.lab.recording_active || s.lab.busy {
                        return;
                    }
                    if idx >= 0 && (idx as usize) < s.lab.takes.len() {
                        s.player.stop();
                        s.set_lab_playing(&win, false, false);
                        let (wet, dry) = s.lab.takes[idx as usize].clone();
                        s.set_selected_take_idx(&win, idx);
                        s.load_take_into_waveform(&win, Some(wet), dry);
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        lab.on_lab_delete_take_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::CommitAlways, |s| {
                    if s.demo_mode || s.lab.recording_active || s.lab.busy {
                        return;
                    }
                    let idx = s.lab.selected_take_idx;
                    if idx >= 0 && (idx as usize) < s.lab.takes.len() {
                        s.player.stop();
                        s.set_lab_playing(&win, false, false);
                        let (wet, dry) = s.lab.takes[idx as usize].clone();
                        let _ = fs::remove_file(&wet);
                        if let Some(ref d) = dry {
                            let expected_dry_name = wet
                                .file_stem()
                                .and_then(|st| st.to_str())
                                .map(|st| format!("{st}-original.wav"));
                            let owned = expected_dry_name.as_deref()
                                == d.file_name().and_then(|n| n.to_str());
                            let shared = s.lab.takes.iter().enumerate().any(|(i, (_, od))| {
                                i != idx as usize && od.as_ref() == Some(d)
                            });
                            if owned && !shared {
                                let _ = fs::remove_file(d);
                            }
                        }
                        if s.lab.last_wet.as_ref() == Some(&wet) {
                            s.load_take_into_waveform(&win, None, None);
                        }
                        s.set_selected_take_idx(&win, -1);
                        s.refresh_takes(&win);
                        s.push_toast(&win, "Deleted take", ToastTone::Muted, 2000);
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        lab.on_lab_choose_file_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::CommitAlways, |s| {
                    if s.lab.busy || s.lab.recording_active {
                        return;
                    }
                    s.spawn_host_dialog(async {
                        let handle = rfd::AsyncFileDialog::new()
                            .set_title("Choose Audio File to Process Offline")
                            .add_filter("Audio Files", &["wav", "mp3", "flac", "ogg", "m4a", "aac"])
                            .pick_file()
                            .await?;
                        Some(UiEvent::AsyncPickOfflineAudio(handle.path().to_path_buf()))
                    });
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        lab.on_lab_waveform_drag(move |frac| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    if s.demo_mode || s.lab.recording_active || s.lab.busy {
                        return;
                    }
                    s.waveform.dragging = true;
                    s.waveform.hover_x = None;
                    s.waveform.playhead = (frac as f64).clamp(0.0, 1.0);
                    s.dirty.set(DirtyFlags::CHART_WAVE);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        lab.on_lab_waveform_commit(move |frac| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    if !s.waveform.dragging {
                        return;
                    }
                    s.waveform.dragging = false;
                    if s.lab.recording_active || s.lab.busy {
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
                        s.lab.last_dry.clone().or_else(|| s.lab.last_wet.clone())
                    } else {
                        s.lab.last_wet.clone().or_else(|| s.lab.last_dry.clone())
                    };
                    let actual_dry = target.as_ref() == s.lab.last_dry.as_ref() && s.lab.last_dry.is_some();
                    if let Some(p) = target {
                        s.play_take_clip(&win, &p, f, actual_dry);
                    } else {
                        s.dirty.set(DirtyFlags::CHART_WAVE);
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        lab.on_lab_waveform_cancel(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    if s.waveform.dragging {
                        s.waveform.dragging = false;
                        s.dirty.set(DirtyFlags::CHART_WAVE);
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        lab.on_lab_waveform_hover(move |x, _ww| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    if s.waveform.duration_s > 0.0 {
                        s.waveform.hover_x = Some(x);
                        s.dirty.set(DirtyFlags::CHART_WAVE);
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        lab.on_lab_waveform_exit(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    if s.waveform.hover_x.take().is_some() {
                        s.dirty.set(DirtyFlags::CHART_WAVE);
                    }
                });
            }
        });
    }
}
