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

use super::super::core::ActiveModal;
use super::super::flush_window_ops;
use super::super::state::{DirtyFlags, FocusOp, StudioController, ToastTone, UiEvent};
use super::super::ui_sync::hud_opacity_slider;
use super::super::{MainWindow, ModalState, ShellState, SystemState};
use super::{run_ctrl, EditPolicy};

pub fn wire(win: &MainWindow, ctrl: &Rc<RefCell<StudioController>>) {
    let sh = win.global::<ShellState>();
    let sys = win.global::<SystemState>();
    let ms = win.global::<ModalState>();

    // ---- Rust-authoritative modal & wizard selection sync
    {
        let c = ctrl.clone();
        sh.on_active_modal_changed(move |modal_id| {
            // May fire re-entrantly when Rust mutates `ShellState.active_modal` inside a borrow.
            if let Ok(mut s) = c.try_borrow_mut() {
                s.active_modal = ActiveModal::from_str_id(modal_id.as_str());
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_wiz_mic_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.devices.wiz_mic_idx = idx;
                });
            }
        });
    }

    // ---- System Devices & Theme
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        sys.on_refresh_devices_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    s.refresh_devices_async(&win, true);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        sys.on_mic_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.devices.selected_mic_idx = idx;
                    if idx >= 0 && (idx as usize) < s.devices.sources.len() {
                        let next = s.devices.sources[idx as usize].name.clone();
                        if next != s.cfg.input_device {
                            s.cfg.input_device = next;
                            s.dirty.set(DirtyFlags::CONFIG_SAVE);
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
        sys.on_mon_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.devices.selected_mon_idx = idx;
                    if idx >= 0 && (idx as usize) < s.devices.sinks.len() {
                        let next = s.devices.sinks[idx as usize].name.clone();
                        if next != s.cfg.monitor_device {
                            s.cfg.monitor_device = next;
                            s.dirty.set(DirtyFlags::CONFIG_SAVE);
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
        sys.on_theme_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                if let Some(&(tid, _)) = THEME_CHOICES.get(idx.max(0) as usize) {
                    run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                        super::super::optical::sync_optical_from_legacy_theme(&mut s.cfg, tid);
                        s.apply_theme(&win);
                        s.dirty.set(DirtyFlags::CONFIG_SAVE);
                    });
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        sys.on_pick_accent_clicked(move |mode| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::CommitAlways, |s| {
                    s.open_accent_picker(&win, mode);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        sys.on_hud_opacity_changed(move |v| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.cfg.hud_opacity = (v as f64).clamp(0.45, 1.0);
                    win.global::<SystemState>().set_hud_opacity(hud_opacity_slider(s.cfg.hud_opacity));
                    s.dirty.set(DirtyFlags::HUD | DirtyFlags::CONFIG_SAVE);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        sys.on_hud_opacity_reset(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.cfg.hud_opacity = 0.92;
                    win.global::<SystemState>().set_hud_opacity(hud_opacity_slider(0.92));
                    s.dirty.set(DirtyFlags::HUD | DirtyFlags::CONFIG_SAVE);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        sys.on_hud_opacity_text_submitted(move |t| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    if let Some(v) = parse_param_text("hud_opacity", t.as_str()) {
                        s.cfg.hud_opacity = v.clamp(0.45, 1.0);
                        win.global::<SystemState>().set_hud_opacity(hud_opacity_slider(s.cfg.hud_opacity));
                        s.dirty.set(DirtyFlags::HUD | DirtyFlags::CONFIG_SAVE);
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        sys.on_osc_changed(move |on, port| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.toggle_osc(&win, on, port.clamp(1024, 65535) as u16);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        sys.on_api_changed(move |on, port| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.toggle_api(&win, on, port.clamp(1024, 65535) as u16);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        sys.on_copy_obs_url_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    let url = format!("http://127.0.0.1:{}/overlay", s.cfg.ws_port);
                    s.host_clipboard_set(&url);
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
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        sys.on_open_wizard_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::CommitAlways, |s| {
                    s.open_setup_wizard(&win);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        sys.on_open_diagnostics_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::CommitAlways, |s| {
                    s.open_diagnostics(&win);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        sys.on_backup_export_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::CommitAlways, |s| {
                    s.spawn_host_dialog(async {
                        let handle = rfd::AsyncFileDialog::new()
                            .set_title("Export Full N3K0 Profile Backup")
                            .set_file_name("n3k0-backup.n3k0profile")
                            .add_filter("N3K0 Profile Backup", &["n3k0profile", "json"])
                            .save_file()
                            .await?;
                        Some(UiEvent::AsyncExportBackup(handle.path().to_path_buf()))
                    });
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        sys.on_backup_import_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::CommitAlways, |s| {
                    s.spawn_host_dialog(async {
                        let handle = rfd::AsyncFileDialog::new()
                            .set_title("Restore N3K0 Profile Backup")
                            .add_filter("N3K0 Profile Backup", &["n3k0profile", "json"])
                            .pick_file()
                            .await?;
                        Some(UiEvent::AsyncImportBackup(handle.path().to_path_buf()))
                    });
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        sys.on_check_updates_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    if !s.host_env().allow_host_io() {
                        return;
                    }
                    if s.hub.update_check_in_flight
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
                    let tx = s.ui_tx.clone();
                    let wake = s.ui_wake.clone();
                    win.global::<SystemState>().set_update_text("Checking GitHub releases…".into());
                    thread::spawn(move || {
                        let res = check_github_updates();
                        let _ = tx.send(UiEvent::UpdateCheckDone(res));
                        wake();
                    });
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        sys.on_open_update_url_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    let url = s.hub.update_url.clone();
                    if url.starts_with("https://github.com/N3K0CH1/n3k0-voice-changer/releases/")
                        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
                    {
                        s.host_open_url(&url);
                    }
                });
            }
        });
    }

    // ---- Setup Wizard (3-state room choice!)
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_wiz_room_choice_changed(move |choice| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.devices.wiz_room_choice = choice;
                    s.devices.wiz_room_touched = true;
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_wiz_recheck_vmic(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    if crate::config::IS_WIN && s.worker.is_some() && !s.demo_mode {
                        s.refresh_devices_async(&win, true);
                    } else {
                        s.refresh_wizard_vmic(&win);
                        s.refresh_devices_async(&win, true);
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_wiz_install_vbcable(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    s.start_vbcable_install(&win);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_open_vmic_setup_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::CommitAlways, |s| {
                    s.open_setup_wizard_at_step(&win, 1);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        ms.on_wiz_download_vbcable(move || {
            c.borrow().host_open_url(crate::vbcable::VBCABLE_HOME_URL);
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_wiz_finish(move |launch_calib| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    if s.active_modal != ActiveModal::Wizard {
                        return;
                    }
                    let old_mic = s.cfg.input_device.clone();
                    let mic_idx = s.devices.wiz_mic_idx;
                    if mic_idx >= 0 && (mic_idx as usize) < s.devices.sources.len() {
                        s.cfg.input_device = s.devices.sources[mic_idx as usize].name.clone();
                        s.devices.selected_mic_idx = mic_idx;
                        win.global::<SystemState>().set_mic_idx(mic_idx);
                    }
                    let mic_changed = old_mic != s.cfg.input_device;
                    if s.devices.wiz_room_touched {
                        match s.devices.wiz_room_choice {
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
                    s.dirty.set(DirtyFlags::ALL | DirtyFlags::CONFIG_SAVE);
                    if !launch_calib {
                        s.dirty.set(DirtyFlags::OPTICAL_SCENE);
                    }
                    if s.demo_mode && launch_calib {
                        s.pending_wizard_calib = false;
                        if !s.engine_state.is_live() {
                            s.start_engine(&win);
                        }
                        s.open_calibration(&win);
                    } else if mic_changed && s.is_engine_active_or_reconnecting() {
                        if launch_calib {
                            s.pending_wizard_calib = true;
                        }
                        s.restart_engine_if_live(&win);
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
        ms.on_wiz_skip(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    if s.active_modal != ActiveModal::Wizard {
                        return;
                    }
                    s.cfg.first_run_done = true;
                    s.set_active_modal(&win, ActiveModal::None);
                    s.pending_win.queue_focus(FocusOp::FocusShortcuts);
                    s.dirty.set(DirtyFlags::CONFIG_SAVE);
                });
            }
        });
    }

    // ---- Calibration Modal
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_cal_restart(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| s.open_calibration(&win));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_cal_cancel(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    if !s.calib.active {
                        return;
                    }
                    let had_prev = s.calib.prev_f0 > 50.0 || s.calib.prev_timbre > 400.0;
                    s.calib.restore_previous_profile(&mut s.cfg);
                    s.calib.active = false;
                    s.set_active_modal(&win, ActiveModal::None);
                    s.pending_win.queue_focus(FocusOp::FocusShortcuts);
                    s.dirty.set(DirtyFlags::PROFILE);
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
        ms.on_cal_apply(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    if !s.calib.active {
                        return;
                    }
                    let measured = s.calib.f0 > 50.0 || s.calib.vtl > 400.0;
                    if measured {
                        s.calib.commit_measured_profile(&mut s.cfg);
                        s.calib.active = false;
                        s.set_active_modal(&win, ActiveModal::None);
                        s.pending_win.queue_focus(FocusOp::FocusShortcuts);
                        s.dirty.set(DirtyFlags::PROFILE | DirtyFlags::CONFIG_SAVE);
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
        ms.on_diag_copy(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    let report = s.diag_report.clone();
                    s.host_clipboard_set(&report);
                    win.global::<ModalState>().set_diag_copied(true);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_diag_save(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.spawn_host_dialog(async {
                        let handle = rfd::AsyncFileDialog::new()
                            .set_title("Save Sanitized Diagnostics Report")
                            .set_file_name(format!("n3k0-diagnostics-v{VERSION}.txt"))
                            .add_filter("Text Report", &["txt"])
                            .save_file()
                            .await?;
                        Some(UiEvent::AsyncSaveDiag(handle.path().to_path_buf()))
                    });
                });
            }
        });
    }

    // ---- Save Custom Preset & Share/Import Preset Modals (async JSON dialogs!)
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_save_custom_confirm(move |raw_name| {
            if let Some(win) = w.upgrade() {
                let clean: String = raw_name.trim().chars().take(40).collect();
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    if clean.is_empty() {
                        s.push_toast(
                            &win,
                            "Enter a name for your custom preset",
                            ToastTone::Amber,
                            2400,
                        );
                        return;
                    }
                    let mkey = s.cfg.voice_mode.to_string();
                    let snap = s.cfg.preset_param_snapshot();
                    s.cfg
                        .custom_presets
                        .entry(mkey)
                        .or_default()
                        .insert(clean.clone(), snap);
                    s.set_active_modal(&win, ActiveModal::None);
                    s.pending_win.queue_focus(FocusOp::FocusShortcuts);
                    s.sync_custom_presets_ui(&win);
                    if let Some(pos) = s.custom_names_cache.iter().position(|n| n == &clean) {
                        s.set_custom_preset_sel(&win, pos as i32);
                    }
                    s.push_toast(
                        &win,
                        &format!("Saved custom preset '{clean}'"),
                        ToastTone::Green,
                        2400,
                    );
                    s.dirty.set(
                        DirtyFlags::HUD
                            | DirtyFlags::TRAY
                            | DirtyFlags::STATUS_SNAP
                            | DirtyFlags::CONFIG_SAVE,
                    );
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_share_copy_code(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    let payload = s.build_preset_share_payload();
                    match encode_share_code(&payload) {
                        Ok(code) => {
                            s.host_clipboard_set(&code);
                            s.push_toast(
                                &win,
                                "Copied n3k0://preset/… share code to clipboard!",
                                ToastTone::Green,
                                2800,
                            );
                        }
                        Err(e) => {
                            s.push_toast(&win, &format!("Share code failed: {e}"), ToastTone::Red, 3000);
                        }
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_share_paste_clipboard(move || {
            if let Some(win) = w.upgrade() {
                if let Some(txt) = c.borrow().host_clipboard_get() {
                    win.global::<ModalState>()
                        .set_share_paste_input(SharedString::from(txt.trim()));
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_share_apply_code(move |code| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    if let Some(val) = decode_share_code(code.as_str()) {
                        if s.apply_imported_preset_payload(&win, &val) {
                            s.set_active_modal(&win, ActiveModal::None);
                            s.pending_win.queue_focus(FocusOp::FocusShortcuts);
                            s.push_toast(&win, "Imported preset from share code!", ToastTone::Green, 2800);
                        } else {
                            s.push_toast(
                                &win,
                                "Invalid share code (missing preset parameters)",
                                ToastTone::Amber,
                                3200,
                            );
                        }
                    } else {
                        s.push_toast(
                            &win,
                            "Invalid share code (expected n3k0://preset/…)",
                            ToastTone::Amber,
                            3200,
                        );
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_share_export_json(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.spawn_host_dialog(async {
                        let handle = rfd::AsyncFileDialog::new()
                            .set_title("Export Voice Preset JSON")
                            .set_file_name("n3k0-preset.json")
                            .add_filter("JSON Preset", &["json"])
                            .save_file()
                            .await?;
                        Some(UiEvent::AsyncExportPresetJson(handle.path().to_path_buf()))
                    });
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_share_import_json(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.spawn_host_dialog(async {
                        let handle = rfd::AsyncFileDialog::new()
                            .set_title("Import Voice Preset JSON")
                            .add_filter("JSON Preset", &["json"])
                            .pick_file()
                            .await?;
                        Some(UiEvent::AsyncImportPresetJson(handle.path().to_path_buf()))
                    });
                });
            }
        });
    }

    // ---- Full Interactive HSV Accent Picker
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_accent_sv_drag(move |sat, val| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    let h = s.accent_picker.hsv.0;
                    s.accent_picker.hsv = (h, sat.clamp(0.0, 1.0), val.clamp(0.0, 1.0));
                    let hex = hsv_to_hex(s.accent_picker.hsv.0, s.accent_picker.hsv.1, s.accent_picker.hsv.2);
                    s.accent_picker.staged_hex = hex.clone();
                    let ms = win.global::<ModalState>();
                    ms.set_accent_h(s.accent_picker.hsv.0);
                    ms.set_accent_s(s.accent_picker.hsv.1);
                    ms.set_accent_v(s.accent_picker.hsv.2);
                    ms.set_accent_hex_input(SharedString::from(hex.as_str()));
                    if let Some(col) = parse_hex(&hex) {
                        ms.set_accent_preview_color(col.to_slint());
                    }
                    s.dirty.set(DirtyFlags::CHART_ACCENT);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_accent_hue_drag(move |hue| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    let (_, sat, val) = s.accent_picker.hsv;
                    s.accent_picker.hsv = (hue.clamp(0.0, 360.0), sat, val);
                    let hex = hsv_to_hex(s.accent_picker.hsv.0, s.accent_picker.hsv.1, s.accent_picker.hsv.2);
                    s.accent_picker.staged_hex = hex.clone();
                    let ms = win.global::<ModalState>();
                    ms.set_accent_h(s.accent_picker.hsv.0);
                    ms.set_accent_s(s.accent_picker.hsv.1);
                    ms.set_accent_v(s.accent_picker.hsv.2);
                    ms.set_accent_hex_input(SharedString::from(hex.as_str()));
                    if let Some(col) = parse_hex(&hex) {
                        ms.set_accent_preview_color(col.to_slint());
                    }
                    s.dirty.set(DirtyFlags::CHART_ACCENT);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_accent_hex_edited(move |txt| {
            if let Some(win) = w.upgrade() {
                let s_txt = txt.trim().to_string();
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.accent_picker.staged_hex = s_txt.clone();
                    if let Some(col) = (s_txt.len() == 7).then(|| parse_hex(&s_txt)).flatten() {
                        let ms = win.global::<ModalState>();
                        ms.set_accent_preview_color(col.to_slint());
                        s.accent_picker.hsv = hex_to_hsv(&s_txt);
                        ms.set_accent_h(s.accent_picker.hsv.0);
                        ms.set_accent_s(s.accent_picker.hsv.1);
                        ms.set_accent_v(s.accent_picker.hsv.2);
                        s.dirty.set(DirtyFlags::CHART_ACCENT);
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        ms.on_accent_apply(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    let hex = s.accent_picker.staged_hex.trim().to_string();
                    let Some(col) = (hex.len() == 7).then(|| parse_hex(&hex)).flatten() else {
                        s.push_toast(
                            &win,
                            "Enter a valid #RRGGBB hex color (e.g. #ec4899)",
                            ToastTone::Amber,
                            2800,
                        );
                        return;
                    };
                    let normalized = col.to_hex();
                    if s.accent_picker.edit_mode == MODE_MASC {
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
                    s.dirty.set(DirtyFlags::ALL | DirtyFlags::CONFIG_SAVE);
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
                    if !s.quitting && s.cfg.tray && s.cfg.close_to_tray && s.hub.tray.is_some() {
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
