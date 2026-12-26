//! System settings, Modals (Setup Wizard 3-state room choice, Calibration, Diagnostics,
//! Save Custom Preset, Share/JSON with pitch_mode+auto_formant, Full HSV Accent Picker),
//! async file dialogs, update checker, and window close handling.

use std::cell::RefCell;
use std::rc::Rc;
use std::thread;

use slint::{ComponentHandle, SharedString};

use crate::charts::{hex_to_hsv, hsv_to_hex};
use crate::config::{
    decode_share_code, encode_share_code, parse_param_text, DENOISE_GTCRN, MODE_MASC, PITCH_AUTO,
    VERSION,
};
use crate::integrations::check_github_updates;
use crate::theme::{parse_hex, THEME_CHOICES};

use super::super::core::{ActiveModal, EngineState};
use super::super::flush_window_ops;
use super::super::state::{DirtyFlags, FocusOp, StudioController, ToastTone, UiEvent};
use super::super::ui_sync::slider_param_custom;
use super::super::{FocusBus, MainWindow, ModalState, SystemState};
use super::run_ctrl;

pub fn wire(win: &MainWindow, ctrl: &Rc<RefCell<StudioController>>) {
    // ---- Rust-authoritative modal & wizard selection sync
    {
        let c = ctrl.clone();
        win.on_active_modal_changed(move |modal_id| {
            if let Ok(mut s) = c.try_borrow_mut() {
                s.active_modal = ActiveModal::from_str_id(modal_id.as_str());
            }
        });
    }
    {
        let c = ctrl.clone();
        win.on_wiz_mic_selected(move |idx| {
            c.borrow_mut().wiz_mic_idx = idx;
        });
    }

    // ---- System Devices & Theme
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_refresh_devices_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                c.borrow_mut().refresh_devices_async(&win, true);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_mic_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| {
                    s.selected_mic_idx = idx;
                    if idx >= 0 && (idx as usize) < s.sources.len() {
                        let next = s.sources[idx as usize].name.clone();
                        if next != s.cfg.input_device {
                            s.cfg.input_device = next;
                            s.mark_dirty();
                            s.restart_engine_if_live(&win);
                        }
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_mon_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| {
                    s.selected_mon_idx = idx;
                    if idx >= 0 && (idx as usize) < s.sinks.len() {
                        let next = s.sinks[idx as usize].name.clone();
                        if next != s.cfg.monitor_device {
                            s.cfg.monitor_device = next;
                            s.mark_dirty();
                            s.restart_engine_if_live(&win);
                        }
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_theme_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                if let Some(&(tid, _)) = THEME_CHOICES.get(idx.max(0) as usize) {
                    let mut s = c.borrow_mut();
                    super::super::optical::sync_optical_from_legacy_theme(&mut s.cfg, tid);
                    s.apply_theme(&win);
                    s.mark_dirty();
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_pick_accent_clicked(move |mode| {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                run_ctrl(&win, &c, |s| s.open_accent_picker(&win, mode));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_hud_opacity_changed(move |v| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.hud_opacity = (v as f64).clamp(0.45, 1.0);
                win.global::<SystemState>().set_hud_opacity(slider_param_custom(
                    s.cfg.hud_opacity,
                    format!("{:.0}%", s.cfg.hud_opacity * 100.0),
                    0.45,
                    1.0,
                    0.05,
                    None,
                ));
                s.sync_hud();
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_hud_opacity_reset(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.hud_opacity = 0.92;
                win.global::<SystemState>().set_hud_opacity(slider_param_custom(
                    0.92,
                    "92%".into(),
                    0.45,
                    1.0,
                    0.05,
                    None,
                ));
                s.sync_hud();
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_hud_opacity_text_submitted(move |t| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if let Some(v) = parse_param_text("hud_opacity", t.as_str()) {
                    s.cfg.hud_opacity = v.clamp(0.45, 1.0);
                    win.global::<SystemState>().set_hud_opacity(slider_param_custom(
                        s.cfg.hud_opacity,
                        format!("{:.0}%", s.cfg.hud_opacity * 100.0),
                        0.45,
                        1.0,
                        0.05,
                        None,
                    ));
                    s.sync_hud();
                    s.mark_dirty();
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_osc_changed(move |on, port| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().toggle_osc(&win, on, port.clamp(1024, 65535) as u16);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_api_changed(move |on, port| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().toggle_api(&win, on, port.clamp(1024, 65535) as u16);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_copy_obs_url_clicked(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let url = format!("http://127.0.0.1:{}/overlay", s.cfg.ws_port);
                if !s.demo_mode {
                    if let Ok(mut cb) = arboard::Clipboard::new() {
                        let _ = cb.set_text(url.clone());
                    }
                }
                if s.cfg.ws_enable {
                    s.push_toast(&win, &format!("Copied OBS overlay URL: {url}"), ToastTone::Green, 2500);
                } else {
                    s.push_toast(
                        &win,
                        &format!("Copied OBS URL ({url}) — enable Local HTTP API above to serve it"),
                        ToastTone::Amber,
                        3500,
                    );
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_open_wizard_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                run_ctrl(&win, &c, |s| s.open_setup_wizard(&win));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_open_diagnostics_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                run_ctrl(&win, &c, |s| s.open_diagnostics(&win));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_backup_export_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let (demo, tx, wake) = {
                    let s = c.borrow();
                    (s.demo_mode, s.ui_tx.clone(), s.ui_wake.clone())
                };
                if demo {
                    return;
                }
                let _ = slint::spawn_local(async move {
                    if let Some(handle) = rfd::AsyncFileDialog::new()
                        .set_title("Export Full N3K0 Profile Backup")
                        .set_file_name("n3k0-backup.n3k0profile")
                        .add_filter("N3K0 Profile Backup", &["n3k0profile", "json"])
                        .save_file()
                        .await
                    {
                        let _ = tx.send(UiEvent::AsyncExportBackup(handle.path().to_path_buf()));
                        wake();
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_backup_import_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let (demo, tx, wake) = {
                    let s = c.borrow();
                    (s.demo_mode, s.ui_tx.clone(), s.ui_wake.clone())
                };
                if demo {
                    return;
                }
                let _ = slint::spawn_local(async move {
                    if let Some(handle) = rfd::AsyncFileDialog::new()
                        .set_title("Restore N3K0 Profile Backup")
                        .add_filter("N3K0 Profile Backup", &["n3k0profile", "json"])
                        .pick_file()
                        .await
                    {
                        let _ = tx.send(UiEvent::AsyncImportBackup(handle.path().to_path_buf()));
                        wake();
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_check_updates_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let (demo, tx, in_flight, wake) = {
                    let s = c.borrow();
                    (
                        s.demo_mode,
                        s.ui_tx.clone(),
                        s.update_check_in_flight.clone(),
                        s.ui_wake.clone(),
                    )
                };
                if demo {
                    return;
                }
                if in_flight
                    .compare_exchange(
                        false,
                        true,
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Relaxed,
                    )
                    .is_err()
                {
                    return;
                }
                win.global::<SystemState>().set_update_text("Checking GitHub releases…".into());
                thread::spawn(move || {
                    let res = check_github_updates();
                    let _ = tx.send(UiEvent::UpdateCheckDone(res));
                    wake();
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_open_update_url_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let (demo, url) = {
                    let s = c.borrow();
                    (s.demo_mode, s.update_url.clone())
                };
                if demo {
                    return;
                }
                if url.starts_with("https://github.com/N3K0CH1/n3k0-voice-changer/releases/")
                    && !url.chars().any(|c| c.is_whitespace() || c.is_control())
                {
                    let _ = webbrowser::open(&url);
                }
            }
        });
    }

    // ---- Setup Wizard (3-state room choice!)
    {
        let c = ctrl.clone();
        win.on_wiz_room_choice_changed(move |choice| {
            let mut s = c.borrow_mut();
            s.wiz_room_choice = choice;
            s.wiz_room_touched = true;
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_wiz_recheck_vmic(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if crate::config::IS_WIN && s.worker.is_some() && !s.demo_mode {
                    s.refresh_devices_async(&win, true);
                } else {
                    s.refresh_wizard_vmic(&win);
                    s.refresh_devices_async(&win, true);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_wiz_install_vbcable(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                c.borrow_mut().start_vbcable_install(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_open_vmic_setup_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                run_ctrl(&win, &c, |s| s.open_setup_wizard_at_step(&win, 1));
            }
        });
    }
    {
        let c = ctrl.clone();
        win.on_wiz_download_vbcable(move || {
            if c.borrow().demo_mode {
                return;
            }
            let _ = webbrowser::open(crate::vbcable::VBCABLE_HOME_URL);
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_wiz_finish(move |launch_calib| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| {
                    let old_mic = s.cfg.input_device.clone();
                    let mic_idx = s.wiz_mic_idx;
                    if mic_idx >= 0 && (mic_idx as usize) < s.sources.len() {
                        s.cfg.input_device = s.sources[mic_idx as usize].name.clone();
                        s.selected_mic_idx = mic_idx;
                        win.global::<SystemState>().set_mic_idx(mic_idx);
                    }
                    let mic_changed = old_mic != s.cfg.input_device;
                    if s.wiz_room_touched {
                        match s.wiz_room_choice {
                            1 => {
                                s.cfg.denoise_mode = DENOISE_GTCRN;
                                s.cfg.denoise = 0.85;
                            }
                            0 => {
                                s.cfg.denoise = 0.0;
                            }
                            _ => {}
                        }
                    }
                    if launch_calib {
                        s.cfg.auto_formant = true;
                        s.cfg.pitch_mode = PITCH_AUTO;
                    }
                    s.cfg.first_run_done = true;
                    s.set_active_modal(&win, ActiveModal::None);
                    s.pending_win.queue_focus(FocusOp::FocusShortcuts);
                    s.push_all_params_to_engine();
                    s.dirty.set(DirtyFlags::ALL);
                    s.sync_dirty(&win);
                    if !launch_calib && !s.engine_state.is_live() {
                        s.step_motion_and_gpu(&win, false);
                    }
                    s.mark_dirty();
                    let active_or_booting = s.engine.is_some()
                        || s.engine_state == EngineState::Starting
                        || s.reconnect.active;
                    if mic_changed && active_or_booting {
                        s.restart_engine_if_live(&win);
                        if launch_calib {
                            s.pending_wizard_calib = true;
                        }
                    } else if launch_calib {
                        if !s.engine_state.is_live() {
                            s.pending_wizard_calib = true;
                            s.start_engine(&win);
                        } else {
                            s.open_calibration(&win);
                        }
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_wiz_skip(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| {
                    s.cfg.first_run_done = true;
                    s.set_active_modal(&win, ActiveModal::None);
                    s.pending_win.queue_focus(FocusOp::FocusShortcuts);
                    s.mark_dirty();
                });
            }
        });
    }

    // ---- Calibration Modal
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_cal_restart(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| s.open_calibration(&win));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_cal_cancel(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| {
                    let had_prev = s.calib.prev_f0 > 50.0 || s.calib.prev_timbre > 400.0;
                    s.calib.restore_previous_profile(&mut s.cfg);
                    s.calib.active = false;
                    s.set_active_modal(&win, ActiveModal::None);
                    s.pending_win.queue_focus(FocusOp::FocusShortcuts);
                    s.dirty.set(DirtyFlags::PROFILE);
                    s.sync_dirty(&win);
                    if had_prev && s.engine.is_some() {
                        s.restart_engine_if_live(&win);
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_cal_apply(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| {
                    let measured = s.calib.f0 > 50.0 || s.calib.vtl > 400.0;
                    if measured {
                        s.calib.commit_measured_profile(&mut s.cfg);
                        s.calib.active = false;
                        s.set_active_modal(&win, ActiveModal::None);
                        s.pending_win.queue_focus(FocusOp::FocusShortcuts);
                        s.dirty.set(DirtyFlags::PROFILE);
                        s.sync_dirty(&win);
                        s.mark_dirty();
                        s.push_toast(
                            &win,
                            "Saved calibrated voice baseline!",
                            ToastTone::Green,
                            2800,
                        );
                    } else {
                        let had_prev = s.calib.prev_f0 > 50.0 || s.calib.prev_timbre > 400.0;
                        s.calib.restore_previous_profile(&mut s.cfg);
                        s.calib.active = false;
                        s.set_active_modal(&win, ActiveModal::None);
                        s.pending_win.queue_focus(FocusOp::FocusShortcuts);
                        s.dirty.set(DirtyFlags::PROFILE);
                        s.sync_dirty(&win);
                        if had_prev && s.engine.is_some() {
                            s.restart_engine_if_live(&win);
                        }
                        s.push_toast(
                            &win,
                            "No speech captured — kept previous voice profile",
                            ToastTone::Amber,
                            3200,
                        );
                    }
                });
            }
        });
    }

    // ---- Diagnostics Modal (async save dialog)
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_diag_copy(move || {
            if let Some(win) = w.upgrade() {
                let (demo, text) = {
                    let s = c.borrow();
                    (s.demo_mode, s.diag_report.clone())
                };
                if !demo {
                    if let Ok(mut cb) = arboard::Clipboard::new() {
                        let _ = cb.set_text(text);
                    }
                }
                win.global::<ModalState>().set_diag_copied(true);
            }
        });
    }
    {
        let c = ctrl.clone();
        win.on_diag_save(move || {
            let (demo, tx, wake) = {
                let s = c.borrow();
                (s.demo_mode, s.ui_tx.clone(), s.ui_wake.clone())
            };
            if demo {
                return;
            }
            let _ = slint::spawn_local(async move {
                if let Some(handle) = rfd::AsyncFileDialog::new()
                    .set_title("Save Sanitized Diagnostics Report")
                    .set_file_name(format!("n3k0-diagnostics-v{VERSION}.txt"))
                    .add_filter("Text Report", &["txt"])
                    .save_file()
                    .await
                {
                    let _ = tx.send(UiEvent::AsyncSaveDiag(handle.path().to_path_buf()));
                    wake();
                }
            });
        });
    }

    // ---- Save Custom Preset & Share/Import Preset Modals (async JSON dialogs!)
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_save_custom_confirm(move |raw_name| {
            if let Some(win) = w.upgrade() {
                let clean: String = raw_name.trim().chars().take(40).collect();
                if clean.is_empty() {
                    c.borrow_mut().push_toast(
                        &win,
                        "Enter a name for your custom preset",
                        ToastTone::Amber,
                        2400,
                    );
                    return;
                }
                run_ctrl(&win, &c, |s| {
                    let mkey = s.cfg.voice_mode.to_string();
                    let snap = s.cfg.preset_param_snapshot();
                    s.cfg.custom_presets.entry(mkey).or_default().insert(clean.clone(), snap);
                    s.set_active_modal(&win, ActiveModal::None);
                    s.pending_win.queue_focus(FocusOp::FocusShortcuts);
                    s.sync_custom_presets_ui(&win);
                    if let Some(pos) = s.custom_names_cache.iter().position(|n| n == &clean) {
                        s.set_custom_preset_sel(&win, pos as i32);
                    }
                    s.push_toast(&win, &format!("Saved custom preset '{clean}'"), ToastTone::Green, 2400);
                    s.mark_dirty();
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_share_copy_code(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let payload = s.build_preset_share_payload();
                match encode_share_code(&payload) {
                    Ok(code) => {
                        if !s.demo_mode {
                            if let Ok(mut cb) = arboard::Clipboard::new() {
                                let _ = cb.set_text(code);
                            }
                        }
                        s.push_toast(&win, "Copied n3k0://preset/… share code to clipboard!", ToastTone::Green, 2800);
                    }
                    Err(e) => { s.push_toast(&win, &format!("Share code failed: {e}"), ToastTone::Red, 3000); }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_share_paste_clipboard(move || {
            if c.borrow().demo_mode {
                return;
            }
            if let Some(win) = w.upgrade() {
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    if let Ok(txt) = cb.get_text() {
                        win.global::<ModalState>()
                            .set_share_paste_input(SharedString::from(txt.trim()));
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_share_apply_code(move |code| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| {
                    if let Some(val) = decode_share_code(code.as_str()) {
                        if s.apply_imported_preset_payload(&win, &val) {
                            s.set_active_modal(&win, ActiveModal::None);
                            s.pending_win.queue_focus(FocusOp::FocusShortcuts);
                            s.push_toast(&win, "Imported preset from share code!", ToastTone::Green, 2800);
                        } else {
                            s.push_toast(&win, "Invalid share code (missing preset parameters)", ToastTone::Amber, 3200);
                        }
                    } else {
                        s.push_toast(&win, "Invalid share code (expected n3k0://preset/…)", ToastTone::Amber, 3200);
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        win.on_share_export_json(move || {
            let (demo, tx, wake) = {
                let s = c.borrow();
                (s.demo_mode, s.ui_tx.clone(), s.ui_wake.clone())
            };
            if demo {
                return;
            }
            let _ = slint::spawn_local(async move {
                if let Some(handle) = rfd::AsyncFileDialog::new()
                    .set_title("Export Voice Preset JSON")
                    .set_file_name("n3k0-preset.json")
                    .add_filter("JSON Preset", &["json"])
                    .save_file()
                    .await
                {
                    let _ = tx.send(UiEvent::AsyncExportPresetJson(handle.path().to_path_buf()));
                    wake();
                }
            });
        });
    }
    {
        let c = ctrl.clone();
        win.on_share_import_json(move || {
            let (demo, tx, wake) = {
                let s = c.borrow();
                (s.demo_mode, s.ui_tx.clone(), s.ui_wake.clone())
            };
            if demo {
                return;
            }
            let _ = slint::spawn_local(async move {
                if let Some(handle) = rfd::AsyncFileDialog::new()
                    .set_title("Import Voice Preset JSON")
                    .add_filter("JSON Preset", &["json"])
                    .pick_file()
                    .await
                {
                    let _ = tx.send(UiEvent::AsyncImportPresetJson(handle.path().to_path_buf()));
                    wake();
                }
            });
        });
    }

    // ---- Full Interactive HSV Accent Picker
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_accent_sv_drag(move |sat, val| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let h = s.accent_hsv.0;
                s.accent_hsv = (h, sat.clamp(0.0, 1.0), val.clamp(0.0, 1.0));
                let hex = hsv_to_hex(s.accent_hsv.0, s.accent_hsv.1, s.accent_hsv.2);
                s.accent_staged_hex = hex.clone();
                let ms = win.global::<ModalState>();
                ms.set_accent_h(s.accent_hsv.0);
                ms.set_accent_s(s.accent_hsv.1);
                ms.set_accent_v(s.accent_hsv.2);
                ms.set_accent_hex_input(SharedString::from(hex.as_str()));
                if let Some(col) = parse_hex(&hex) {
                    ms.set_accent_preview_color(col.to_slint());
                }
                s.dirty.set(DirtyFlags::CHART_ACCENT);
                s.sync_dirty(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_accent_hue_drag(move |hue| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let (_, sat, val) = s.accent_hsv;
                s.accent_hsv = (hue.clamp(0.0, 360.0), sat, val);
                let hex = hsv_to_hex(s.accent_hsv.0, s.accent_hsv.1, s.accent_hsv.2);
                s.accent_staged_hex = hex.clone();
                let ms = win.global::<ModalState>();
                ms.set_accent_h(s.accent_hsv.0);
                ms.set_accent_s(s.accent_hsv.1);
                ms.set_accent_v(s.accent_hsv.2);
                ms.set_accent_hex_input(SharedString::from(hex.as_str()));
                if let Some(col) = parse_hex(&hex) {
                    ms.set_accent_preview_color(col.to_slint());
                }
                s.dirty.set(DirtyFlags::CHART_ACCENT);
                s.sync_dirty(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_accent_hex_edited(move |txt| {
            if let Some(win) = w.upgrade() {
                let s_txt = txt.trim().to_string();
                let mut s = c.borrow_mut();
                s.accent_staged_hex = s_txt.clone();
                if let Some(col) = (s_txt.len() == 7).then(|| parse_hex(&s_txt)).flatten() {
                    let ms = win.global::<ModalState>();
                    ms.set_accent_preview_color(col.to_slint());
                    s.accent_hsv = hex_to_hsv(&s_txt);
                    ms.set_accent_h(s.accent_hsv.0);
                    ms.set_accent_s(s.accent_hsv.1);
                    ms.set_accent_v(s.accent_hsv.2);
                    s.dirty.set(DirtyFlags::CHART_ACCENT);
                    s.sync_dirty(&win);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_accent_apply(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, |s| {
                    let hex = s.accent_staged_hex.trim().to_string();
                    let Some(col) = (hex.len() == 7).then(|| parse_hex(&hex)).flatten() else {
                        s.push_toast(&win, "Enter a valid #RRGGBB hex color (e.g. #ec4899)", ToastTone::Amber, 2800);
                        return;
                    };
                    let normalized = col.to_hex();
                    if s.accent_edit_mode == MODE_MASC {
                        s.cfg.custom_accent_masc = normalized;
                    } else {
                        s.cfg.custom_accent_fem = normalized;
                    }
                    s.cfg.theme_name = "custom".into();
                    s.cfg.energy_spectrum = "custom".into();
                    s.cfg.high_contrast = false;
                    s.set_active_modal(&win, ActiveModal::None);
                    s.pending_win.queue_focus(FocusOp::FocusShortcuts);
                    s.apply_theme(&win);
                    s.dirty.set(DirtyFlags::ALL);
                    s.sync_dirty(&win);
                    s.mark_dirty();
                });
            }
        });
    }

    // ---- Window Close Behaviour (Minimize to Tray vs Clean Shutdown)
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.window().on_close_requested(move || {
            if let Some(win) = w.upgrade() {
                let ops = {
                    let mut s = c.borrow_mut();
                    if !s.quitting && s.cfg.tray && s.cfg.close_to_tray && s.tray.is_some() {
                        s.capture_window_geometry(&win);
                        s.flush_save(true);
                        s.window_visible = false;
                        return slint::CloseRequestResponse::HideWindow;
                    }
                    s.shutdown(&win);
                    s.pending_win.quit_loop = true;
                    s.take_window_ops()
                };
                flush_window_ops(ops, &win, &c);
            }
            slint::CloseRequestResponse::HideWindow
        });
    }
}
