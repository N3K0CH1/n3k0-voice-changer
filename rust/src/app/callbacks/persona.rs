//! Persona / RVC v2 callbacks (async file dialogs, off-thread `.onnx` copy, separate FCPE download).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use slint::ComponentHandle;

use crate::config::parse_param_text;
use crate::integrations::{valid_base_file, BaseModelDownloader};

use super::super::core::{apply_rvc_param_change, ConfigUndoSnap};
use super::super::state::{DirtyFlags, StudioController, ToastTone, UiEvent};
use super::super::{MainWindow, ModalState, PersonaState};
use super::{run_ctrl, EditPolicy};

pub fn wire(win: &MainWindow, ctrl: &Rc<RefCell<StudioController>>) {
    let per = win.global::<PersonaState>();

    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_rvc_enable_toggled(move |on| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    let _ = s.set_rvc_enabled(&win, on, true);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_rvc_unload_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::CommitAlways, |s| {
                    let before = ConfigUndoSnap::capture(&s.cfg);
                    if let Some(ref host) = s.engine {
                        host.rvc_unload();
                    }
                    s.cfg.rvc_enable = false;
                    let after = ConfigUndoSnap::capture(&s.cfg);
                    s.push_undo_snapshot(before, after, &win);
                    s.persona_lib.loaded_key = None;
                    s.persona_lib.load_req_at = None;
                    s.persona_lib.load_error = false;
                    s.send_param("rvc_enable", 0.0);
                    s.send_param("target_hz", s.cfg.effective_engine_target_hz());
                    s.dirty.set(
                        DirtyFlags::PARAMS
                            | DirtyFlags::PROFILE
                            | DirtyFlags::RVC
                            | DirtyFlags::COACH
                            | DirtyFlags::CHART_PITCH
                            | DirtyFlags::HUD
                            | DirtyFlags::OPTICAL_SCENE
                            | DirtyFlags::STATUS_SNAP
                            | DirtyFlags::CONFIG_SAVE,
                    );
                    s.push_toast(
                        &win,
                        "Unloaded Persona ONNX sessions from memory",
                        ToastTone::Muted,
                        2400,
                    );
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_rvc_import_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::CommitAlways, |s| {
                    s.spawn_host_dialog(async {
                        let handles = rfd::AsyncFileDialog::new()
                            .set_title("Import RVC v2 Persona Voice (.onnx / .index / .npy)")
                            .add_filter("RVC v2 Files", &["onnx", "index", "npy"])
                            .pick_files()
                            .await?;
                        Some(UiEvent::AsyncImportRvc(
                            handles.into_iter().map(|h| h.path().to_path_buf()).collect(),
                        ))
                    });
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_rvc_open_folder_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    let dir = s.paths.rvc_voices_dir.clone();
                    s.host_open_folder(&dir);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_rvc_refresh_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    if s.host_env().allow_host_io() {
                        s.refresh_rvc_models(&win);
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_rvc_download_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    if !s.host_env().allow_host_io() {
                        return;
                    }
                    if let Some(ref dl) = s.persona_lib.downloader {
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
                    s.persona_lib.dl_gen = s.persona_lib.dl_gen.wrapping_add(1);
                    let dl_gen = s.persona_lib.dl_gen;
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
                    s.persona_lib.downloader = Some(dl);
                    s.wake_ui();
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_rvc_voice_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    let _ = s.select_rvc_voice(&win, idx);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_rvc_browse_index_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::CommitAlways, |s| {
                    s.spawn_host_dialog(async {
                        let handle = rfd::AsyncFileDialog::new()
                            .set_title("Select Feature Index (.index or .npy)")
                            .add_filter("Feature Index", &["index", "npy"])
                            .pick_file()
                            .await?;
                        Some(UiEvent::AsyncPickIndex(handle.path().to_path_buf()))
                    });
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_rvc_clear_index_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    s.cfg.rvc_index_path.clear();
                    s.save_current_persona_profile();
                    s.refresh_rvc_models(&win);
                    if s.cfg.rvc_enable && s.engine_state.is_live() {
                        s.ensure_rvc_loaded_or_disarm(&win, true);
                    }
                    s.dirty.set(DirtyFlags::CONFIG_SAVE);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_rvc_voice2_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    if idx <= 0 {
                        s.cfg.rvc_voice2_path.clear();
                        s.cfg.rvc_morph = 0.0;
                        s.send_param("rvc_morph", 0.0);
                    } else if ((idx - 1) as usize) < s.persona_lib.voice2_paths.len() {
                        s.cfg.rvc_voice2_path = s.persona_lib.voice2_paths[(idx - 1) as usize]
                            .to_string_lossy()
                            .into_owned();
                    }
                    s.persona_lib.load_error = false;
                    win.global::<PersonaState>()
                        .set_has_voice2(!s.cfg.rvc_voice2_path.is_empty());
                    if s.cfg.rvc_enable && s.engine_state.is_live() {
                        s.ensure_rvc_loaded_or_disarm(&win, true);
                    }
                    s.dirty.set(
                        DirtyFlags::PARAMS
                            | DirtyFlags::RVC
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
        per.on_rvc_clear_voice2_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    s.cfg.rvc_voice2_path.clear();
                    s.cfg.rvc_morph = 0.0;
                    s.persona_lib.load_error = false;
                    let per = win.global::<PersonaState>();
                    per.set_voice2_idx(0);
                    per.set_has_voice2(false);
                    s.send_param("rvc_morph", 0.0);
                    if s.cfg.rvc_enable && s.engine_state.is_live() {
                        s.ensure_rvc_loaded_or_disarm(&win, true);
                    }
                    s.dirty.set(
                        DirtyFlags::PARAMS
                            | DirtyFlags::RVC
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
        per.on_rvc_auto_pitch_toggled(move |on| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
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
                    s.dirty.set(
                        DirtyFlags::PARAMS
                            | DirtyFlags::PROFILE
                            | DirtyFlags::CHART_PITCH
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
        per.on_rvc_param_changed(move |key, val| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    apply_rvc_param(s, key.as_str(), val as f64);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_rvc_param_text_submitted(move |key, txt| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    if let Some(v) = parse_param_text(key.as_str(), txt.as_str()) {
                        apply_rvc_param(s, key.as_str(), v);
                    } else {
                        s.dirty.set(DirtyFlags::PARAMS);
                    }
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_rvc_param_reset(move |key| {
            if let Some(win) = w.upgrade() {
                let Some(def) = crate::config::param_default(key.as_str()) else {
                    return;
                };
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    apply_rvc_param(s, key.as_str(), def);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_rvc_compute_ep_changed(move |ep| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    s.persona_lib.load_error = false;
                    s.cfg.rvc_ep = ep.clamp(0, 2);
                    win.global::<PersonaState>().set_compute_ep(s.cfg.rvc_ep);
                    s.send_param("rvc_ep", s.cfg.rvc_ep as f64);
                    if s.cfg.rvc_enable && s.engine_state.is_live() {
                        s.ensure_rvc_loaded_or_disarm(&win, true);
                    }
                    s.dirty.set(
                        DirtyFlags::RVC | DirtyFlags::OPTICAL_SCENE | DirtyFlags::CONFIG_SAVE,
                    );
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_rvc_chunk_changed(move |idx| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    let ci = idx.clamp(0, 3);
                    let ms = [80, 120, 160, 240][ci as usize];
                    s.cfg.rvc_chunk_ms = ms;
                    win.global::<PersonaState>().set_chunk_idx(ci);
                    s.send_param("rvc_chunk_ms", ms as f64);
                    s.sync_signal_chain_idle();
                    s.dirty.set(DirtyFlags::PARAMS | DirtyFlags::CHART_CHAIN | DirtyFlags::CONFIG_SAVE);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_rvc_speaker_id_changed(move |sid| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.cfg.rvc_sid = sid.clamp(0, 63);
                    s.send_param("rvc_sid", s.cfg.rvc_sid as f64);
                    s.save_current_persona_profile();
                    s.dirty.set(DirtyFlags::CONFIG_SAVE);
                });
            }
        });
    }
}

fn apply_rvc_param(s: &mut StudioController, key: &str, v: f64) {
    let Some((engine_key, engine_val, dirty_bits)) =
        apply_rvc_param_change(&mut s.cfg, &mut s.undo, key, v, Instant::now())
    else {
        return;
    };
    s.send_param(engine_key, engine_val);
    s.save_current_persona_profile();
    s.dirty.set(
        dirty_bits | DirtyFlags::UNDO_BUTTONS | DirtyFlags::OPTICAL_SCENE | DirtyFlags::CONFIG_SAVE,
    );
}
