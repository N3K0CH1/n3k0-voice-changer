//! Stage & Studio workspace callbacks: presets, parameters + click-to-type text edits,
//! Pitch Graph hit-tested target drag + hover crosshair, Signal Chain hover + FlashSR toggle
//! + auto-exit Simple Mode, and Interactive 4-Band EQ hover/drag/double-click.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use slint::{ComponentHandle, SharedString};

use crate::audio_sys::{
    active_virtual_mic_target, default_device_fresh, is_own_virtual_mic, set_default_source,
};
use crate::charts::EQ_BANDS;
use crate::config::{DENOISE_BARK, DENOISE_GTCRN, IS_WIN, PITCH_AUTO};

use super::super::core::{
    apply_custom_preset_by_name, apply_rvc_param_change, ConfigUndoSnap, EngineState,
};
use super::super::state::{DirtyFlags, StudioController, ToastTone, UndoEntry};
use super::super::{FocusBus, MainWindow, ModalState, StageState, StudioState, SystemState};
use super::run_ctrl;

pub fn wire(win: &MainWindow, ctrl: &Rc<RefCell<StudioController>>) {
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_preset_clicked(move |name| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_cancel_edits_and_refocus();
                }
                run_ctrl(&win, &c, |s| s.apply_preset(&win, name.as_str()));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_custom_preset_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_cancel_edits_and_refocus();
                }
                let mut guard = c.borrow_mut();
                let s = &mut *guard;
                if idx >= 0 && (idx as usize) < s.custom_names_cache.len() {
                    let pname = s.custom_names_cache[idx as usize].clone();
                    if apply_custom_preset_by_name(&mut s.cfg, &mut s.undo, &pname).is_some() {
                        s.sync_undo_buttons(&win);
                        s.push_all_params_to_engine();
                        s.set_custom_preset_sel(&win, idx);
                        s.dirty.set(
                            DirtyFlags::PARAMS
                                | DirtyFlags::PROFILE
                                | DirtyFlags::ALL_CHARTS
                                | DirtyFlags::HUD,
                        );
                        s.sync_dirty(&win);
                        if !s.engine_state.is_live() {
                            s.step_motion_and_gpu(&win, false);
                        }
                        s.push_toast(
                            &win,
                            &format!("Loaded custom preset '{pname}'"),
                            ToastTone::Green,
                            2200,
                        );
                        s.mark_dirty();
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_delete_custom_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let mut s = c.borrow_mut();
                let idx = s.custom_preset_idx;
                if idx >= 0 && (idx as usize) < s.custom_names_cache.len() {
                    let pname = s.custom_names_cache[idx as usize].clone();
                    let mkey = s.cfg.voice_mode.to_string();
                    if let Some(map) = s.cfg.custom_presets.get_mut(&mkey) {
                        map.remove(&pname);
                    }
                    s.set_custom_preset_sel(&win, -1);
                    s.sync_custom_presets_ui(&win);
                    s.push_toast(&win, &format!("Deleted custom preset '{pname}'"), ToastTone::Muted, 2200);
                    s.mark_dirty();
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_pitch_mode_changed(move |mode| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let mut s = c.borrow_mut();
                let before = ConfigUndoSnap::capture(&s.cfg);
                s.cfg.pitch_mode = mode.clamp(0, 2);
                let after = ConfigUndoSnap::capture(&s.cfg);
                s.push_undo_snapshot(before, after, &win);
                s.send_param("pitch_mode", s.cfg.pitch_mode as f64);
                if s.calib.active {
                    win.global::<ModalState>().set_cal_warn_text(SharedString::from(s.calib_warning_text()));
                }
                s.dirty.set(DirtyFlags::PARAMS | DirtyFlags::PROFILE | DirtyFlags::CHART_PITCH | DirtyFlags::CHART_CHAIN);
                s.sync_dirty(&win);
                if !s.engine_state.is_live() {
                    s.step_motion_and_gpu(&win, false);
                }
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_param_changed(move |k, v| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().on_param_changed(&win, k.as_str(), v as f64, true);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_param_reset(move |k| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().on_param_reset(&win, k.as_str());
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_param_text_submitted(move |k, t| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().on_param_text_submitted(&win, k.as_str(), t.as_str());
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_stage_denoise_clicked(move |choice| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let mut s = c.borrow_mut();
                let before = ConfigUndoSnap::capture(&s.cfg);
                match choice {
                    0 => {
                        s.cfg.denoise = 0.0;
                        s.send_param("denoise", 0.0);
                    }
                    1 => {
                        s.cfg.denoise_mode = DENOISE_BARK;
                        if s.cfg.denoise < 0.05 { s.cfg.denoise = 0.55; }
                        s.send_param("denoise_mode", DENOISE_BARK as f64);
                        s.send_param("denoise", s.cfg.denoise);
                    }
                    2 => {
                        s.cfg.denoise_mode = DENOISE_GTCRN;
                        if s.cfg.denoise < 0.05 { s.cfg.denoise = 0.85; }
                        s.send_param("denoise_mode", DENOISE_GTCRN as f64);
                        s.send_param("denoise", s.cfg.denoise);
                    }
                    _ => {}
                }
                let after = ConfigUndoSnap::capture(&s.cfg);
                s.push_undo_snapshot(before, after, &win);
                s.dirty.set(DirtyFlags::PARAMS | DirtyFlags::CHART_CHAIN);
                s.sync_dirty(&win);
                if !s.engine_state.is_live() {
                    s.step_motion_and_gpu(&win, false);
                }
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_denoise_mode_changed(move |mode| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    let overwrites_denoise = mode == DENOISE_GTCRN && c.borrow().cfg.denoise < 0.05;
                    if overwrites_denoise {
                        win.invoke_cancel_edits_and_refocus();
                    } else {
                        win.invoke_commit_and_refocus();
                    }
                }
                let mut s = c.borrow_mut();
                let before = ConfigUndoSnap::capture(&s.cfg);
                s.cfg.denoise_mode = if mode == DENOISE_GTCRN { DENOISE_GTCRN } else { DENOISE_BARK };
                s.send_param("denoise_mode", s.cfg.denoise_mode as f64);
                if s.cfg.denoise_mode == DENOISE_GTCRN && s.cfg.denoise < 0.05 {
                    s.cfg.denoise = 0.85;
                    s.send_param("denoise", 0.85);
                }
                let after = ConfigUndoSnap::capture(&s.cfg);
                s.push_undo_snapshot(before, after, &win);
                s.dirty.set(DirtyFlags::PARAMS | DirtyFlags::CHART_CHAIN);
                s.sync_dirty(&win);
                let col = if s.cfg.denoise_mode == DENOISE_GTCRN { ToastTone::Pink } else { ToastTone::Text };
                let msg = if s.cfg.denoise_mode == DENOISE_GTCRN {
                    "GTCRN Neural Studio Denoiser (27 ms)"
                } else {
                    "Bark Pure-DSP Denoiser (5 ms)"
                };
                s.push_toast(&win, msg, col, 2200);
                if !s.engine_state.is_live() {
                    s.step_motion_and_gpu(&win, false);
                }
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_flag_toggled(move |key, on| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                run_ctrl(&win, &c, |s| {
                    let before_dsp = matches!(
                        key.as_str(),
                        "auto_formant" | "auto_cep" | "neural_polish" | "auto_gate" | "auto_level"
                    )
                    .then(|| ConfigUndoSnap::capture(&s.cfg));
                    match key.as_str() {
                        "auto_formant" => {
                            s.cfg.auto_formant = on;
                            s.send_param("auto_formant", if on { 1.0 } else { 0.0 });
                            if s.calib.active {
                                win.global::<ModalState>().set_cal_warn_text(SharedString::from(s.calib_warning_text()));
                            }
                            s.dirty.set(DirtyFlags::PROFILE | DirtyFlags::COACH);
                        }
                        "auto_cep" => {
                            s.cfg.auto_cep = on;
                            s.send_param("auto_cep", if on { 1.0 } else { 0.0 });
                        }
                        "neural_polish" => {
                            s.cfg.neural_polish = on;
                            if on {
                                s.np_warned = false;
                                win.global::<StudioState>().set_neural_polish_sub("Hybrid DSP + neural 48 kHz upper air (+40 ms latency).".into());
                            }
                            s.send_param("neural_polish", if on { 1.0 } else { 0.0 });
                            s.dirty.set(DirtyFlags::HUD | DirtyFlags::CHART_CHAIN | DirtyFlags::CHART_STUDIO_EQ);
                        }
                        "auto_gate" => {
                            s.cfg.auto_gate = on;
                            s.send_param("auto_gate", if on { 1.0 } else { 0.0 });
                            s.dirty.set(DirtyFlags::CHART_DOCK);
                        }
                        "auto_level" => {
                            s.cfg.auto_level = on;
                            s.send_param("auto_level", if on { 1.0 } else { 0.0 });
                        }
                        "low_latency" => {
                            s.cfg.low_latency = on;
                            s.restart_engine_if_live(&win);
                        }
                        "echo_cancel" => {
                            s.cfg.echo_cancel = on;
                            s.restart_engine_if_live(&win);
                        }
                        "set_default_mic" => {
                            s.cfg.set_default_mic = on;
                            if !s.demo_mode
                                && matches!(s.engine_state, EngineState::Live | EngineState::Reconnecting)
                            {
                                if on && s.engine_state.is_live() {
                                    let target = active_virtual_mic_target();
                                    if target.is_empty() {
                                        s.push_toast(
                                            &win,
                                            "Could not find virtual microphone endpoint to set as default",
                                            ToastTone::Amber,
                                            3400,
                                        );
                                    } else {
                                        let cur = default_device_fresh("sources");
                                        if !cur.is_empty() && !is_own_virtual_mic(&cur) {
                                            s.default_mic_guard.record_original(&cur);
                                            s.cfg.prev_default_source = cur;
                                            s.mark_dirty();
                                            s.flush_save(true);
                                        }
                                        if set_default_source(&target).is_ok() {
                                            s.prev_default_restored = false;
                                            let saved = s.valid_prev_default_source();
                                            s.sync_worker_saved_default(Some(saved));
                                        } else {
                                            s.push_toast(
                                                &win,
                                                "Could not switch system default microphone",
                                                ToastTone::Amber,
                                                3200,
                                            );
                                        }
                                    }
                                } else if !on {
                                    s.restore_default_source_if_needed();
                                }
                            }
                        }
                        "reduced_motion" => {
                            s.cfg.reduced_motion = on;
                            if on {
                                s.cfg.glow_intensity = "none".into();
                            } else if s.cfg.glow_intensity == "none" {
                                s.cfg.glow_intensity = "vivid".into();
                            }
                            s.apply_theme(&win);
                        }
                        "hud_clickthrough" => {
                            s.cfg.hud_clickthrough = on;
                            s.apply_hud_clickthrough();
                        }
                        "autostart" => s.cfg.autostart = on,
                        "tray" => {
                            s.cfg.tray = on;
                            if on {
                                s.start_tray();
                            } else if let Some(mut tr) = s.tray.take() {
                                tr.stop();
                            }
                        }
                        "close_to_tray" => s.cfg.close_to_tray = on,
                        "global_hotkeys" => {
                            if on {
                                s.start_hotkeys();
                                if s.hotkeys.is_some() {
                                    s.cfg.global_hotkeys = true;
                                } else {
                                    s.cfg.global_hotkeys = false;
                                    win.global::<SystemState>().set_global_hotkeys(false);
                                    if !IS_WIN {
                                        s.push_toast(
                                            &win,
                                            "On Wayland, bind compositor shortcuts to `n3k0vc-ctl`",
                                            ToastTone::Muted,
                                            3400,
                                        );
                                    } else {
                                        s.push_toast(
                                            &win,
                                            "Could not register Windows global hotkeys (shortcut conflict)",
                                            ToastTone::Amber,
                                            3400,
                                        );
                                    }
                                }
                            } else {
                                s.cfg.global_hotkeys = false;
                                if let Some(mut hk) = s.hotkeys.take() {
                                    hk.stop();
                                }
                            }
                        }
                        _ => {}
                    }
                    if let Some(before) = before_dsp {
                        let after = ConfigUndoSnap::capture(&s.cfg);
                        s.push_undo_snapshot(before, after, &win);
                    }
                    s.dirty.set(DirtyFlags::PARAMS | DirtyFlags::CHART_CHAIN);
                    s.sync_dirty(&win);
                    if !s.engine_state.is_live() {
                        s.step_motion_and_gpu(&win, false);
                    }
                    s.refresh_status_snapshot();
                    s.mark_dirty();
                });
            }
        });
    }

    // ---- Pitch Graph: Hit-Tested Target Drag (Pure DSP OR Persona Auto-Pitch!) + Hover Crosshair
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_pitch_window_changed(move |sec| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let mut s = c.borrow_mut();
                s.pitch_graph.span_s = (sec as f64).clamp(5.0, 30.0);
                win.global::<StageState>().set_pitch_window_sec(sec);
                s.dirty.set(DirtyFlags::CHART_PITCH);
                s.sync_dirty(&win);
                if !s.engine_state.is_live() {
                    s.step_motion_and_gpu(&win, false);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_pitch_graph_down(move |x, y, ww, hh| {
            if let Some(win) = w.upgrade() {
                let hit = c.borrow().pitch_graph.hit_target(x, y, ww, hh);
                if hit {
                    win.invoke_cancel_edits_and_refocus();
                } else {
                    win.invoke_commit_and_refocus();
                }
                let mut s = c.borrow_mut();
                s.pitch_graph.dragging_target = hit;
                win.global::<StageState>().set_pitch_target_hover(hit);
                if hit {
                    s.dirty.set(DirtyFlags::CHART_PITCH);
                    s.sync_dirty(&win);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_pitch_graph_move(move |x, y, ww, hh, pressed| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if pressed && s.pitch_graph.dragging_target {
                    s.pitch_graph.hover = Some((x, y));
                    if s.cfg.rvc_enable && s.cfg.rvc_auto_pitch {
                        let hz = s.pitch_graph.y_to_hz(y, hh).clamp(80.0, 320.0).round();
                        let s_ref = &mut *s;
                        if let Some((ek, ev, bits)) = apply_rvc_param_change(
                            &mut s_ref.cfg,
                            &mut s_ref.undo,
                            "rvc_target_hz",
                            hz,
                            Instant::now(),
                        ) {
                            s.sync_undo_buttons(&win);
                            s.send_param(ek, ev);
                            s.save_current_persona_profile();
                            s.dirty.set(bits);
                            s.sync_dirty(&win);
                            if !s.engine_state.is_live() {
                                s.step_motion_and_gpu(&win, false);
                            }
                            s.mark_dirty();
                        }
                    } else if !s.cfg.rvc_enable && s.cfg.pitch_mode == PITCH_AUTO {
                        let hz = s.pitch_graph.y_to_hz(y, hh).clamp(85.0, 260.0).round();
                        s.on_param_changed(&win, "target_hz", hz, true);
                    }
                } else {
                    let hit = s.pitch_graph.hit_target(x, y, ww, hh);
                    win.global::<StageState>().set_pitch_target_hover(hit);
                    s.pitch_graph.hover = Some((x, y));
                    s.dirty.set(DirtyFlags::CHART_PITCH);
                    s.sync_dirty(&win);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_pitch_graph_up(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let was_dragging = s.pitch_graph.dragging_target;
                s.pitch_graph.dragging_target = false;
                win.global::<StageState>().set_pitch_target_hover(false);
                if was_dragging {
                    s.dirty.set(DirtyFlags::CHART_PITCH);
                    s.sync_dirty(&win);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_pitch_graph_exit(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if !s.pitch_graph.dragging_target {
                    win.global::<StageState>().set_pitch_target_hover(false);
                }
                if s.pitch_graph.hover.take().is_some() {
                    s.dirty.set(DirtyFlags::CHART_PITCH);
                    s.sync_dirty(&win);
                }
            }
        });
    }

    // ---- Calibration & Relearn
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_calibrate_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                run_ctrl(&win, &c, |s| s.open_calibration(&win));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_relearn_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let mut s = c.borrow_mut();
                s.cfg.f0_est = 0.0;
                s.cfg.timbre_est = 0.0;
                s.cfg.h12_est = None;
                s.cfg.profile_conf = 0.0;
                if let Some(ref host) = s.engine {
                    host.relearn();
                }
                s.dirty.set(DirtyFlags::PROFILE);
                s.sync_dirty(&win);
                s.push_toast(&win, "Reset voice profile — talk normally to relearn", ToastTone::Accent, 2500);
                s.mark_dirty();
            }
        });
    }

    // ---- Signal Chain: Hover highlight + Direct FlashSR Toggle on "polish" + Auto-Exit Simple Mode!
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_signal_chain_hover(move |x, y, ww, hh| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let idx = s.signal_chain.hover_index(x, y, ww, hh);
                if s.signal_chain.hover != idx {
                    s.signal_chain.hover = idx;
                    s.dirty.set(DirtyFlags::CHART_CHAIN);
                    s.sync_dirty(&win);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_signal_chain_exit(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.signal_chain.hover != -1 {
                    s.signal_chain.hover = -1;
                    s.dirty.set(DirtyFlags::CHART_CHAIN);
                    s.sync_dirty(&win);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_signal_chain_click(move |x, y, ww, hh| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                run_ctrl(&win, &c, |s| {
                    if let Some(stage_id) = s.signal_chain.hit_stage(x, y, ww, hh) {
                        match stage_id {
                            "mic" | "aec" | "out" => {
                                win.global::<super::super::OpticalState>()
                                    .set_sys_category("audio".into());
                                s.switch_workspace(&win, 5);
                            }
                            "polish" => {
                                if s.cfg.rvc_enable {
                                    s.push_toast(
                                        &win,
                                        "FlashSR is bypassed while Persona Mode is active — switch to Hybrid or Pure DSP to use it",
                                        ToastTone::Amber,
                                        3000,
                                    );
                                    return;
                                }
                                let before = ConfigUndoSnap::capture(&s.cfg);
                                let want = !s.cfg.neural_polish;
                                s.cfg.neural_polish = want;
                                let after = ConfigUndoSnap::capture(&s.cfg);
                                s.push_undo_snapshot(before, after, &win);
                                if want {
                                    s.np_warned = false;
                                    win.global::<StudioState>().set_neural_polish_sub("Hybrid DSP + neural 48 kHz upper air (+40 ms latency).".into());
                                }
                                s.send_param("neural_polish", if want { 1.0 } else { 0.0 });
                                s.dirty.set(DirtyFlags::PARAMS | DirtyFlags::CHART_CHAIN | DirtyFlags::CHART_STUDIO_EQ | DirtyFlags::HUD);
                                s.sync_dirty(&win);
                                if !s.engine_state.is_live() {
                                    s.step_motion_and_gpu(&win, false);
                                }
                                s.refresh_status_snapshot();
                                s.mark_dirty();
                                s.push_toast(
                                    &win,
                                    if want { "Neural Polish (FlashSR) enabled" } else { "Neural Polish (FlashSR) disabled" },
                                    if want { ToastTone::Pink } else { ToastTone::Muted },
                                    2000,
                                );
                            }
                            "denoise" | "studio" | "gate" => {
                                s.switch_workspace(&win, 1);
                            }
                            "engine" => {
                                if s.cfg.rvc_enable {
                                    s.switch_workspace(&win, 2);
                                } else {
                                    s.switch_workspace(&win, 1);
                                }
                            }
                            _ => {}
                        }
                    }
                });
            }
        });
    }

    // ---- Studio Interactive EQ Canvas (Hover halo + dynamic cursor + drag + double-click reset)
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_eq_pointer_down(move |x, y, ww, hh| {
            if let Some(win) = w.upgrade() {
                let hit = c.borrow().eq_canvas.hit_node(x, y, ww, hh);
                if hit >= 0 {
                    win.invoke_cancel_edits_and_refocus();
                } else {
                    win.invoke_commit_and_refocus();
                }
                let mut s = c.borrow_mut();
                s.eq_canvas.drag_idx = hit;
                win.global::<StudioState>().set_eq_dragging(hit >= 0);
                if hit >= 0 && (hit as usize) < EQ_BANDS.len() {
                    let key = EQ_BANDS[hit as usize].key;
                    let start_v = s.cfg.get_param(key);
                    s.eq_drag_start_val = Some((key.to_string(), start_v));
                }
                s.dirty.set(DirtyFlags::CHART_STUDIO_EQ);
                s.sync_dirty(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_eq_pointer_move(move |_x, y, _ww, hh| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let idx = s.eq_canvas.drag_idx;
                if idx >= 0 && (idx as usize) < EQ_BANDS.len() {
                    let spec = &EQ_BANDS[idx as usize];
                    let db = (s.eq_canvas.y_to_db(y, hh).clamp(spec.lo, spec.hi) * 2.0).round() / 2.0;
                    s.on_param_changed(&win, spec.key, db, false);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_eq_pointer_hover(move |x, y, ww, hh| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let hit = s.eq_canvas.hit_node(x, y, ww, hh);
                if s.eq_canvas.hover_idx != hit {
                    s.eq_canvas.hover_idx = hit;
                    win.global::<StudioState>().set_eq_hover_idx(hit);
                    s.dirty.set(DirtyFlags::CHART_STUDIO_EQ);
                    s.sync_dirty(&win);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_eq_pointer_exit(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.eq_canvas.hover_idx != -1 {
                    s.eq_canvas.hover_idx = -1;
                    win.global::<StudioState>().set_eq_hover_idx(-1);
                    s.dirty.set(DirtyFlags::CHART_STUDIO_EQ);
                    s.sync_dirty(&win);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_eq_pointer_up(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.eq_canvas.drag_idx = -1;
                win.global::<StudioState>().set_eq_dragging(false);
                if let Some((key, before)) = s.eq_drag_start_val.take() {
                    let after = s.cfg.get_param(&key);
                    if (after - before).abs() > 1e-6 {
                        s.push_undo(
                            UndoEntry::Param {
                                key,
                                before,
                                after,
                                at: Instant::now(),
                            },
                            &win,
                        );
                    }
                }
                s.dirty.set(DirtyFlags::CHART_STUDIO_EQ);
                s.sync_dirty(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_eq_double_click(move |x, y, ww, hh| {
            if let Some(win) = w.upgrade() {
                let hit = c.borrow().eq_canvas.hit_node(x, y, ww, hh);
                if hit >= 0 && win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_cancel_edits_and_refocus();
                }
                let mut s = c.borrow_mut();
                if hit >= 0 && (hit as usize) < EQ_BANDS.len() {
                    let key = EQ_BANDS[hit as usize].key;
                    let orig_before = s
                        .eq_drag_start_val
                        .take()
                        .filter(|(k, _)| k == key)
                        .map(|(_, v)| v)
                        .unwrap_or_else(|| s.cfg.get_param(key));
                    s.eq_canvas.drag_idx = -1;
                    win.global::<StudioState>().set_eq_dragging(false);
                    s.on_param_changed(&win, key, 0.0, false);
                    let after = s.cfg.get_param(key);
                    if (after - orig_before).abs() > 1e-6 {
                        s.push_undo(
                            UndoEntry::Param {
                                key: key.to_string(),
                                before: orig_before,
                                after,
                                at: Instant::now(),
                            },
                            &win,
                        );
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_reset_to_preset(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_cancel_edits_and_refocus();
                }
                run_ctrl(&win, &c, |s| {
                    let pname = s.cfg.preset.clone();
                    s.apply_preset(&win, &pname);
                    s.push_toast(&win, &format!("Reset parameters to {pname} preset"), ToastTone::Text, 2000);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_switch_pure_dsp_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                {
                    let mut s = c.borrow_mut();
                    let before = ConfigUndoSnap::capture(&s.cfg);
                    let _ = s.set_rvc_enabled(&win, false);
                    if s.cfg.neural_polish {
                        s.cfg.neural_polish = false;
                        s.send_param("neural_polish", 0.0);
                        s.dirty.set(
                            DirtyFlags::PARAMS
                                | DirtyFlags::CHART_CHAIN
                                | DirtyFlags::CHART_STUDIO
                                | DirtyFlags::HUD,
                        );
                        s.sync_dirty(&win);
                        if !s.engine_state.is_live() {
                            s.step_motion_and_gpu(&win, false);
                        }
                        s.refresh_status_snapshot();
                        s.mark_dirty();
                    }
                    let after = ConfigUndoSnap::capture(&s.cfg);
                    s.push_undo_snapshot(before, after, &win);
                    s.push_toast(&win, "Switched to Pure DSP mode", ToastTone::Green, 2200);
                }
                win.invoke_focus_shortcuts();
            }
        });
    }
}
