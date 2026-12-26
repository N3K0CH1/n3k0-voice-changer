//! Top bar, global keyboard shortcuts (including Ctrl+Q & Ctrl+Shift+Z),
//! bottom dock interactive Mic gate / clip clear, and multi-item Toast actions.

use std::cell::RefCell;
use std::rc::Rc;

use slint::winit_030::{winit, WinitWindowAccessor};
use slint::ComponentHandle;

use crate::charts::meter_x_to_gate_db;
use crate::config::{MODE_FEM, MODE_MASC};

use super::super::core::{ConfigUndoSnap, EngineState};
use super::super::state::{DirtyFlags, FocusOp, StudioController, ToastActionKind, ToastTone};
use super::super::{FocusBus, MainWindow, StudioState};
use super::run_ctrl;

pub fn wire(win: &MainWindow, ctrl: &Rc<RefCell<StudioController>>) {
    // ---- Frameless Window Controls, Resize & Optical Kinetic Chrome
    {
        let w = win.as_weak();
        win.on_start_window_drag(move || {
            if let Some(win) = w.upgrade() {
                win.window().with_winit_window(|ww| {
                    let _ = ww.drag_window();
                });
            }
        });
    }
    {
        let w = win.as_weak();
        win.on_start_window_resize(move |dir| {
            if let Some(win) = w.upgrade() {
                use winit::window::ResizeDirection;
                let rd = match dir.as_str() {
                    "n" => ResizeDirection::North,
                    "s" => ResizeDirection::South,
                    "e" => ResizeDirection::East,
                    "w" => ResizeDirection::West,
                    "nw" => ResizeDirection::NorthWest,
                    "ne" => ResizeDirection::NorthEast,
                    "sw" => ResizeDirection::SouthWest,
                    _ => ResizeDirection::SouthEast,
                };
                win.window().with_winit_window(|ww| {
                    let _ = ww.drag_resize_window(rd);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_minimize_window(move || {
            if let Some(win) = w.upgrade() {
                let mut confirmed_min = false;
                win.window().with_winit_window(|ww| {
                    ww.set_minimized(true);
                    confirmed_min = ww.is_minimized() == Some(true);
                });
                if confirmed_min {
                    if let Ok(mut s) = c.try_borrow_mut() {
                        s.window_minimized = true;
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_maximize(move || {
            if let Some(win) = w.upgrade() {
                if c.borrow().cfg.compact_mode {
                    run_ctrl(&win, &c, |s| s.toggle_compact(&win));
                    return;
                }
                win.window().with_winit_window(|ww| {
                    let next = !ww.is_maximized();
                    ww.set_maximized(next);
                    win.global::<super::super::Theme>().set_is_maximized(next);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_close_window(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| {
                    if !s.quitting && !s.demo_mode && s.cfg.tray && s.cfg.close_to_tray && s.tray.is_some() {
                        s.capture_window_geometry(&win);
                        s.flush_save(true);
                        s.window_visible = false;
                        s.pending_win.queue_hide_main();
                    } else {
                        s.shutdown(&win);
                        s.pending_win.quit_loop = true;
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_theme_surface(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| s.toggle_theme_surface(&win));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_focus_mode(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                run_ctrl(&win, &c, |s| s.toggle_focus_mode(&win));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_horizon_compact(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| s.toggle_horizon_compact(&win));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_open_command_palette(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| s.open_command_palette(&win));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_command_query_changed(move |q| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().refresh_command_palette(&win, q.as_str());
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_run_command(move |id| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| s.execute_command(&win, id.as_str()));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_set_surface_theme(move |sf| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| s.set_surface_theme(&win, sf.as_str()));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_set_energy_spectrum(move |sp| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| s.set_energy_spectrum(&win, sp.as_str()));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_set_high_contrast(move |hc| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| s.set_high_contrast(&win, hc));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_set_glow_intensity(move |g| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| s.set_glow_intensity(&win, g.as_str()));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_set_compact_density(move |d| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| s.set_compact_density(&win, d));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_set_frameless_chrome(move |fl| {
            if let Some(win) = w.upgrade() {
                win.window().with_winit_window(|ww| ww.set_decorations(!fl));
                run_ctrl(&win, &c, |s| {
                    s.cfg.frameless_chrome = fl;
                    s.sync_optical_appearance(&win, false);
                    s.mark_dirty();
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_coach_sky(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| s.toggle_coach_sky(&win));
            }
        });
    }

    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_power(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                run_ctrl(&win, &c, |s| {
                    if s.engine.is_some()
                        || s.engine_state == EngineState::Starting
                        || s.reconnect.active
                        || (s.demo_mode && s.engine_state.is_live())
                    {
                        s.stop_engine(&win, false);
                    } else {
                        s.start_engine(&win);
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_engine_mode_selected(move |mode| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                run_ctrl(&win, &c, |s| {
                    match mode {
                        0 => {
                            let before = ConfigUndoSnap::capture(&s.cfg);
                            let _ = s.set_rvc_enabled(&win, false);
                            if s.cfg.neural_polish {
                                s.cfg.neural_polish = false;
                                s.send_param("neural_polish", 0.0);
                            }
                            let after = ConfigUndoSnap::capture(&s.cfg);
                            s.push_undo_snapshot(before, after, &win);
                            s.dirty.set(DirtyFlags::PARAMS | DirtyFlags::CHART_CHAIN | DirtyFlags::HUD);
                            s.sync_dirty(&win);
                            if !s.engine_state.is_live() {
                                s.step_motion_and_gpu(&win, false);
                            }
                            s.refresh_status_snapshot();
                            s.mark_dirty();
                        }
                        1 => {
                            let before = ConfigUndoSnap::capture(&s.cfg);
                            let _ = s.set_rvc_enabled(&win, false);
                            s.cfg.neural_polish = true;
                            let after = ConfigUndoSnap::capture(&s.cfg);
                            s.push_undo_snapshot(before, after, &win);
                            s.np_warned = false;
                            win.global::<StudioState>().set_neural_polish_sub("Hybrid DSP + neural 48 kHz upper air (+40 ms latency).".into());
                            s.send_param("neural_polish", 1.0);
                            s.dirty.set(DirtyFlags::PARAMS | DirtyFlags::CHART_CHAIN | DirtyFlags::HUD);
                            s.sync_dirty(&win);
                            if !s.engine_state.is_live() {
                                s.step_motion_and_gpu(&win, false);
                            }
                            s.refresh_status_snapshot();
                            s.mark_dirty();
                        }
                        2 => {
                            let before = ConfigUndoSnap::capture(&s.cfg);
                            if s.set_rvc_enabled(&win, true) {
                                let after = ConfigUndoSnap::capture(&s.cfg);
                                s.push_undo_snapshot(before, after, &win);
                            } else {
                                s.switch_workspace(&win, 2);
                            }
                        }
                        _ => {}
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_voice_mode_selected(move |mode| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                run_ctrl(&win, &c, |s| s.switch_voice_mode(&win, mode));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_monitor(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let next = !c.borrow().cfg.mon_enable;
                c.borrow_mut().set_monitor(&win, next);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_set_monitor_explicit(move |on| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                c.borrow_mut().set_monitor(&win, on);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_bypass(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let next = !c.borrow().bypass;
                c.borrow_mut().set_bypass(&win, next, true);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_mute(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let next = !c.borrow().muted;
                c.borrow_mut().set_mute(&win, next);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_hud(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                run_ctrl(&win, &c, |s| s.toggle_hud(&win));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_compact(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                run_ctrl(&win, &c, |s| s.toggle_compact(&win));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_simple(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                run_ctrl(&win, &c, |s| s.toggle_simple(&win));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_version_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                win.global::<super::super::OpticalState>()
                    .set_sys_category("integrations".into());
                run_ctrl(&win, &c, |s| s.switch_workspace(&win, 5));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_switch_workspace(move |idx| {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                run_ctrl(&win, &c, |s| s.switch_workspace(&win, idx));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_undo_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_cancel_edits_and_refocus();
                }
                c.borrow_mut().undo(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_redo_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_cancel_edits_and_refocus();
                }
                c.borrow_mut().redo(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_shortcut_key(move |key, ctrl_mod, shift_mod| {
            if let Some(win) = w.upgrade() {
                let k = key.to_ascii_lowercase();
                if (ctrl_mod && matches!(k.as_str(), "z" | "y"))
                    || (!ctrl_mod && matches!(k.as_str(), "1" | "2" | "3"))
                {
                    win.invoke_cancel_edits_and_refocus();
                } else if (ctrl_mod && matches!(k.as_str(), "1" | "2" | "3" | "4" | "5" | "6"))
                    || (!ctrl_mod && matches!(k.as_str(), " " | "g" | "p"))
                {
                    win.invoke_commit_and_refocus();
                }
                run_ctrl(&win, &c, |s| {
                    if ctrl_mod {
                        match k.as_str() {
                            "q" => {
                                s.shutdown(&win);
                                s.pending_win.quit_loop = true;
                            }
                            "z" if shift_mod => s.redo(&win),
                            "z" => s.undo(&win),
                            "y" => s.redo(&win),
                            "1" => s.switch_workspace(&win, 0),
                            "2" if !s.cfg.simple_mode => s.switch_workspace(&win, 1),
                            "3" => s.switch_workspace(&win, 2),
                            "4" if !s.cfg.simple_mode => s.switch_workspace(&win, 3),
                            "5" => s.switch_workspace(&win, 4),
                            "6" => s.switch_workspace(&win, 5),
                            _ => {}
                        }
                    } else {
                        match k.as_str() {
                            " " => { let _ = s.handle_control_cmd(&win, "toggle"); }
                            "1" => s.apply_preset(&win, "Light"),
                            "2" => s.apply_preset(&win, "Medium"),
                            "3" => s.apply_preset(&win, "Strong"),
                            "b" => { let n = !s.bypass; s.set_bypass(&win, n, true); }
                            "m" => { let n = !s.cfg.mon_enable; s.set_monitor(&win, n); }
                            "u" => { let n = !s.muted; s.set_mute(&win, n); }
                            "g" => {
                                let nm = if s.cfg.voice_mode == MODE_FEM { MODE_MASC } else { MODE_FEM };
                                s.switch_voice_mode(&win, nm);
                            }
                            "p" => {
                                let before = ConfigUndoSnap::capture(&s.cfg);
                                let n = !s.cfg.rvc_enable;
                                if s.set_rvc_enabled(&win, n) {
                                    let after = ConfigUndoSnap::capture(&s.cfg);
                                    s.push_undo_snapshot(before, after, &win);
                                }
                            }
                            _ => {}
                        }
                    }
                });
            }
        });
    }

    // ---- Draggable Noise-Gate Threshold & Click-to-Clear Latched Clip on Dock Meters!
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_dock_mic_gate_drag(move |x, ww, is_press| {
            if let Some(win) = w.upgrade() {
                let starts_gate = if is_press {
                    let s = c.borrow();
                    let clip_hit = s.mic_meter.clipped && x >= ww - 18.0;
                    let gate_zone_x = ww * (55.0 / 80.0) + 12.0;
                    !clip_hit && x <= gate_zone_x
                } else {
                    false
                };
                if starts_gate {
                    win.invoke_cancel_edits_and_refocus();
                }
                let mut s = c.borrow_mut();
                if is_press {
                    // Clicking the latched red clip LED clears clip WITHOUT touching the noise gate!
                    if s.mic_meter.clipped && x >= ww - 18.0 {
                        s.mic_meter.clear_clip();
                        s.mic_gate_dragging = false;
                        s.dirty.set(DirtyFlags::CHART_DOCK);
                        s.sync_dirty(&win);
                        return;
                    }
                    // Only begin a gate drag inside the valid gate track region (-80..-25 dB)
                    let gate_zone_x = ww * (55.0 / 80.0) + 12.0;
                    if x > gate_zone_x {
                        s.mic_gate_dragging = false;
                        return;
                    }
                    s.mic_gate_dragging = true;
                    s.dock_gate_drag_before = Some(ConfigUndoSnap::capture(&s.cfg));
                } else if !s.mic_gate_dragging {
                    return;
                }
                let db = meter_x_to_gate_db(x, ww);
                if s.cfg.auto_gate {
                    s.cfg.auto_gate = false;
                    s.send_param("auto_gate", 0.0);
                    s.on_param_changed(&win, "gate", db, false);
                    s.push_toast(
                        &win,
                        &format!("Manual noise gate: {db:.0} dB (auto-gate turned off)"),
                        ToastTone::Muted,
                        2200,
                    );
                    s.dirty.set(DirtyFlags::PARAMS | DirtyFlags::CHART_DOCK);
                    s.mark_dirty();
                    s.sync_dirty(&win);
                } else {
                    s.on_param_changed(&win, "gate", db, false);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_dock_mic_clear_clip(move || {
            let mut s = c.borrow_mut();
            s.mic_gate_dragging = false;
            if let Some(before) = s.dock_gate_drag_before.take() {
                if let Some(win) = w.upgrade() {
                    let after = ConfigUndoSnap::capture(&s.cfg);
                    if before.auto_gate != after.auto_gate {
                        s.push_undo_snapshot(before, after, &win);
                    } else if (before.gate - after.gate).abs() > 1e-6 {
                        s.undo.push(super::super::core::UndoEntry::Param {
                            key: "gate".into(),
                            before: before.gate,
                            after: after.gate,
                            at: std::time::Instant::now(),
                        });
                        s.sync_undo_buttons(&win);
                    }
                }
            } else if s.mic_meter.clipped {
                s.mic_meter.clear_clip();
                s.dirty.set(DirtyFlags::CHART_DOCK);
                if let Some(win) = w.upgrade() {
                    s.sync_dirty(&win);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_dock_out_clear_clip(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.out_meter.clipped {
                    s.out_meter.clear_clip();
                    s.dirty.set(DirtyFlags::CHART_DOCK);
                    s.sync_dirty(&win);
                }
            }
        });
    }

    // ---- Multi-Item Toast Dismiss & Action Buttons (e.g. Cancel Reconnect!)
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toast_dismiss(move |id| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| {
                    s.dismiss_toast(&win, id);
                    s.pending_win.queue_focus(FocusOp::FocusShortcuts);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toast_action(move |id| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                run_ctrl(&win, &c, |s| {
                    let act = s
                        .toasts
                        .iter()
                        .find(|t| t.id == id)
                        .map(|t| t.action)
                        .unwrap_or(ToastActionKind::None);
                    s.dismiss_toast(&win, id);
                    match act {
                        ToastActionKind::CancelReconnect => s.cancel_reconnect(&win, true),
                        ToastActionKind::OpenVirtualMicSetup => s.open_setup_wizard_at_step(&win, 1),
                        ToastActionKind::None => {}
                    }
                    s.pending_win.queue_focus(FocusOp::FocusShortcuts);
                });
            }
        });
    }
}
