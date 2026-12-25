//! Persona / RVC v2 callbacks (async file dialogs, off-thread `.onnx` copy, separate FCPE download).

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;
use std::sync::Arc;

use slint::ComponentHandle;

use crate::audio_sys::open_folder_in_os;
use crate::config::parse_param_text;
use crate::integrations::{valid_base_file, BaseModelDownloader};

use super::super::core::ConfigUndoSnap;
use super::super::state::{DirtyFlags, StudioController, ToastTone, UiEvent};
use super::super::{FocusBus, MainWindow, ModalState, PersonaState};

pub fn wire(win: &MainWindow, ctrl: &Rc<RefCell<StudioController>>) {
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_enable_toggled(move |on| {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let _ = c.borrow_mut().set_rvc_enabled(&win, on);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_unload_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let mut s = c.borrow_mut();
                if let Some(ref host) = s.engine {
                    host.rvc_unload();
                }
                s.cfg.rvc_enable = false;
                s.rvc_loaded_key = None;
                s.rvc_load_req_at = None;
                s.rvc_load_error = false;
                s.send_param("rvc_enable", 0.0);
                s.send_param("target_hz", s.cfg.effective_engine_target_hz());
                s.dirty.set(
                    DirtyFlags::PARAMS
                        | DirtyFlags::RVC
                        | DirtyFlags::COACH
                        | DirtyFlags::CHART_PITCH
                        | DirtyFlags::HUD,
                );
                s.sync_dirty(&win);
                s.refresh_status_snapshot();
                s.push_toast(&win, "Unloaded Persona ONNX sessions from memory", ToastTone::Muted, 2400);
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_import_clicked(move || {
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
                    if let Some(handles) = rfd::AsyncFileDialog::new()
                        .set_title("Import RVC v2 Persona Voice (.onnx / .index / .npy)")
                        .add_filter("RVC v2 Files", &["onnx", "index", "npy"])
                        .pick_files()
                        .await
                    {
                        let paths = handles.into_iter().map(|h| h.path().to_path_buf()).collect();
                        let _ = tx.send(UiEvent::AsyncImportRvc(paths));
                        wake();
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_open_folder_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
            }
            if c.borrow().demo_mode {
                return;
            }
            let dir = c.borrow().paths.rvc_voices_dir.clone();
            let _ = fs::create_dir_all(&dir);
            let _ = open_folder_in_os(&dir);
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_refresh_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let mut s = c.borrow_mut();
                if s.demo_mode {
                    return;
                }
                s.refresh_rvc_models(&win);
                s.sync_dirty(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_download_clicked(move || {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let mut s = c.borrow_mut();
                if s.demo_mode {
                    return;
                }
                if let Some(ref dl) = s.rvc_downloader {
                    if dl.is_running() {
                        dl.cancel();
                        win.global::<PersonaState>().set_dl_btn_text("Cancelling…".into());
                        return;
                    }
                }
                let (vec, fcpe) = s.rvc_base_paths();
                // Only re-hash existing files when BOTH vec + fcpe are already installed ("Re-check")!
                // When adding optional FCPE on top of existing ContentVec, skip re-hashing 378 MB ContentVec!
                let verify_existing = valid_base_file(&vec) && valid_base_file(&fcpe);
                s.rvc_dl_gen = s.rvc_dl_gen.wrapping_add(1);
                let dl_gen = s.rvc_dl_gen;
                let per = win.global::<PersonaState>();
                per.set_dl_running(true);
                per.set_dl_progress(0.0);
                per.set_dl_btn_text("Cancel".into());

                let tx_p = s.ui_tx.clone();
                let wake_p = s.ui_wake.clone();
                let on_prog = Arc::new(move |pct: u32, msg: String| {
                    let _ = tx_p.send(UiEvent::RvcDlProgress { dl_gen, pct, msg });
                    wake_p();
                });
                let tx_d = s.ui_tx.clone();
                let wake_d = s.ui_wake.clone();
                let on_done = Arc::new(move |ok: bool, msg: String| {
                    let _ = tx_d.send(UiEvent::RvcDlDone { dl_gen, ok, msg });
                    wake_d();
                });
                let dl = BaseModelDownloader::start(s.paths.clone(), verify_existing, on_prog, on_done);
                s.rvc_downloader = Some(dl);
                s.wake_ui();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_voice_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let mut s = c.borrow_mut();
                if idx >= 0 && (idx as usize) < s.rvc_voices.len() {
                    s.save_current_persona_profile();
                    s.rvc_load_error = false;
                    let vp = s.rvc_voices[idx as usize].to_string_lossy().into_owned();
                    s.cfg.rvc_voice_path = vp.clone();
                    s.restore_persona_profile(&vp);
                    s.refresh_rvc_models(&win);
                    s.dirty.set(DirtyFlags::PARAMS | DirtyFlags::PROFILE | DirtyFlags::RVC | DirtyFlags::CHART_PITCH);
                    s.sync_dirty(&win);
                    s.push_all_params_to_engine();
                    if s.cfg.rvc_enable && s.engine_state.is_live() {
                        s.ensure_rvc_loaded_or_disarm(&win, true);
                    }
                    s.mark_dirty();
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_browse_index_clicked(move || {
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
                        .set_title("Select Feature Index (.index or .npy)")
                        .add_filter("Feature Index", &["index", "npy"])
                        .pick_file()
                        .await
                    {
                        let _ = tx.send(UiEvent::AsyncPickIndex(handle.path().to_path_buf()));
                        wake();
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_clear_index_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let mut s = c.borrow_mut();
                s.cfg.rvc_index_path.clear();
                s.save_current_persona_profile();
                s.refresh_rvc_models(&win);
                if s.cfg.rvc_enable && s.engine_state.is_live() {
                    s.ensure_rvc_loaded_or_disarm(&win, true);
                }
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_voice2_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let mut s = c.borrow_mut();
                if idx <= 0 {
                    s.cfg.rvc_voice2_path.clear();
                    s.cfg.rvc_morph = 0.0;
                    s.send_param("rvc_morph", 0.0);
                } else if ((idx - 1) as usize) < s.rvc_voice2_paths.len() {
                    s.cfg.rvc_voice2_path = s.rvc_voice2_paths[(idx - 1) as usize].to_string_lossy().into_owned();
                }
                win.global::<PersonaState>().set_has_voice2(!s.cfg.rvc_voice2_path.is_empty());
                s.dirty.set(DirtyFlags::PARAMS);
                s.sync_dirty(&win);
                if s.cfg.rvc_enable && s.engine_state.is_live() {
                    s.ensure_rvc_loaded_or_disarm(&win, true);
                }
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_clear_voice2_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let mut s = c.borrow_mut();
                s.cfg.rvc_voice2_path.clear();
                s.cfg.rvc_morph = 0.0;
                let per = win.global::<PersonaState>();
                per.set_voice2_idx(0);
                per.set_has_voice2(false);
                s.send_param("rvc_morph", 0.0);
                s.dirty.set(DirtyFlags::PARAMS);
                s.sync_dirty(&win);
                if s.cfg.rvc_enable && s.engine_state.is_live() {
                    s.ensure_rvc_loaded_or_disarm(&win, true);
                }
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_auto_pitch_toggled(move |on| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let before = ConfigUndoSnap::capture(&s.cfg);
                s.cfg.rvc_auto_pitch = on;
                let after = ConfigUndoSnap::capture(&s.cfg);
                s.push_undo_snapshot(before, after, &win);
                s.send_param("rvc_auto_pitch", if on { 1.0 } else { 0.0 });
                s.send_param("target_hz", s.cfg.effective_engine_target_hz());
                s.save_current_persona_profile();
                if s.calib.active {
                    win.global::<ModalState>()
                        .set_cal_warn_text(slint::SharedString::from(s.calib_warning_text()));
                }
                s.dirty.set(DirtyFlags::PARAMS | DirtyFlags::PROFILE | DirtyFlags::CHART_PITCH);
                s.sync_dirty(&win);
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_param_changed(move |key, val| {
            if let Some(win) = w.upgrade() {
                apply_rvc_param(&mut c.borrow_mut(), &win, key.as_str(), val as f64);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_param_text_submitted(move |key, txt| {
            if let Some(win) = w.upgrade() {
                if let Some(v) = parse_param_text(key.as_str(), txt.as_str()) {
                    apply_rvc_param(&mut c.borrow_mut(), &win, key.as_str(), v);
                } else {
                    let mut s = c.borrow_mut();
                    s.dirty.set(DirtyFlags::PARAMS);
                    s.sync_dirty(&win);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_param_reset(move |key| {
            if let Some(win) = w.upgrade() {
                let def = match key.as_str() {
                    "rvc_pitch_st" => 0.0,
                    "rvc_target_hz" => 185.0,
                    "rvc_protect" => 0.33,
                    "rvc_index_rate" => 0.35,
                    "rvc_rms_mix" => 0.25,
                    "rvc_morph" => 0.0,
                    _ => return,
                };
                apply_rvc_param(&mut c.borrow_mut(), &win, key.as_str(), def);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_compute_ep_changed(move |ep| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let mut s = c.borrow_mut();
                s.cfg.rvc_ep = ep.clamp(0, 2);
                win.global::<PersonaState>().set_compute_ep(s.cfg.rvc_ep);
                s.send_param("rvc_ep", s.cfg.rvc_ep as f64);
                if s.cfg.rvc_enable && s.engine_state.is_live() {
                    s.ensure_rvc_loaded_or_disarm(&win, true);
                }
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_chunk_changed(move |idx| {
            if let Some(win) = w.upgrade() {
                if win.global::<FocusBus>().get_text_input_count() > 0 {
                    win.invoke_commit_and_refocus();
                }
                let mut s = c.borrow_mut();
                let ci = idx.clamp(0, 3);
                let ms = [80, 120, 160, 240][ci as usize];
                s.cfg.rvc_chunk_ms = ms;
                win.global::<PersonaState>().set_chunk_idx(ci);
                s.send_param("rvc_chunk_ms", ms as f64);
                s.sync_signal_chain_idle();
                s.dirty.set(DirtyFlags::PARAMS | DirtyFlags::CHART_CHAIN);
                s.sync_dirty(&win);
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        win.on_rvc_speaker_id_changed(move |sid| {
            let mut s = c.borrow_mut();
            s.cfg.rvc_sid = sid.clamp(0, 63);
            s.send_param("rvc_sid", s.cfg.rvc_sid as f64);
            s.save_current_persona_profile();
            s.mark_dirty();
        });
    }
}

fn apply_rvc_param(s: &mut StudioController, win: &MainWindow, key: &str, v: f64) {
    let before = ConfigUndoSnap::capture(&s.cfg);
    match key {
        "rvc_pitch_st" => {
            s.cfg.rvc_pitch_st = v.clamp(-24.0, 24.0);
            s.send_param("rvc_pitch_st", s.cfg.rvc_pitch_st);
        }
        "rvc_target_hz" => {
            s.cfg.rvc_target_hz = v.clamp(80.0, 320.0);
            s.send_param("target_hz", s.cfg.effective_engine_target_hz());
            s.dirty.set(DirtyFlags::CHART_PITCH);
        }
        "rvc_protect" => {
            s.cfg.rvc_protect = v.clamp(0.0, 0.5);
            s.send_param("rvc_protect", s.cfg.rvc_protect);
        }
        "rvc_index_rate" => {
            s.cfg.rvc_index_rate = v.clamp(0.0, 1.0);
            s.send_param("rvc_index_rate", s.cfg.rvc_index_rate);
        }
        "rvc_rms_mix" => {
            s.cfg.rvc_rms_mix = v.clamp(0.0, 1.0);
            s.send_param("rvc_rms_mix", s.cfg.rvc_rms_mix);
        }
        "rvc_morph" => {
            s.cfg.rvc_morph = v.clamp(0.0, 1.0);
            s.send_param("rvc_morph", s.cfg.rvc_morph);
        }
        _ => return,
    }
    let after = ConfigUndoSnap::capture(&s.cfg);
    s.push_undo_snapshot(before, after, win);
    s.save_current_persona_profile();
    s.dirty.set(DirtyFlags::PARAMS);
    s.sync_dirty(win);
    s.mark_dirty();
}
