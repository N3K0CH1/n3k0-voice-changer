//! Persona & Zero-Shot Neural Engine callbacks (RVC v2, MeanVC2, Seed-VC v2).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use slint::ComponentHandle;

use crate::config::parse_param_text;
use crate::integrations::ModelPackKind;

use super::super::core::{apply_rvc_param_change, ConfigUndoSnap};
use super::super::state::{DirtyFlags, StudioController, UiEvent};
use super::super::{MainWindow, ModalState, PersonaState};
use super::{run_ctrl, EditPolicy};

pub fn wire(win: &MainWindow, ctrl: &Rc<RefCell<StudioController>>) {
    let per = win.global::<PersonaState>();

    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_persona_engine_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    s.cfg.persona_engine = idx.clamp(0, 2);
                    win.global::<PersonaState>()
                        .set_persona_engine(s.cfg.persona_engine);
                    s.dirty.set(DirtyFlags::RVC | DirtyFlags::CONFIG_SAVE);
                });
            }
        });
    }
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
                    s.unload_active_neural_engine(&win);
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
                    s.start_model_pack_download(&win, ModelPackKind::RvcBase);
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
                    if s.engine_state.is_live() {
                        if s.cfg.rvc_enable {
                            s.ensure_rvc_loaded_or_disarm(&win, true);
                        } else if s.cfg.meanvc_enable {
                            s.ensure_meanvc_loaded_or_disarm(&win, true);
                        } else if s.cfg.seedvc_enable {
                            s.ensure_seedvc_loaded_or_disarm(&win, true);
                        } else if s.cfg.pcnsf_enable {
                            s.ensure_pcnsf_loaded_or_disarm(&win, true);
                        }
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

    // ---- MeanVC2 Zero-Shot Callbacks
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_meanvc_enable_toggled(move |on| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    let _ = s.set_meanvc_enabled(&win, on, true);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_meanvc_download_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    s.start_model_pack_download(&win, ModelPackKind::MeanVc2);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_meanvc_browse_ref_clicked(move |slot| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::CommitAlways, |s| {
                    let title = if slot == 1 {
                        "Select MeanVC2 Morph Reference B (.wav)"
                    } else {
                        "Select MeanVC2 Target Reference Voice (.wav)"
                    };
                    s.spawn_host_dialog(async move {
                        let handle = rfd::AsyncFileDialog::new()
                            .set_title(title)
                            .add_filter("WAV Audio", &["wav"])
                            .pick_file()
                            .await?;
                        Some(UiEvent::AsyncPickMeanVcRef {
                            slot,
                            path: handle.path().to_path_buf(),
                        })
                    });
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_meanvc_clear_ref_clicked(move |slot| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    if slot == 1 {
                        s.cfg.meanvc_ref2_path.clear();
                        s.cfg.meanvc_morph = 0.0;
                        s.send_param("meanvc_morph", 0.0);
                    } else {
                        s.cfg.meanvc_ref_path.clear();
                        if s.cfg.meanvc_enable {
                            let _ = s.set_meanvc_enabled(&win, false, false);
                        }
                    }
                    s.refresh_rvc_models(&win);
                    if s.cfg.meanvc_enable && s.engine_state.is_live() {
                        s.ensure_meanvc_loaded_or_disarm(&win, true);
                    }
                    s.dirty.set(DirtyFlags::PARAMS | DirtyFlags::RVC | DirtyFlags::CONFIG_SAVE);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_meanvc_preset_changed(move |preset| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    s.cfg.meanvc_preset = if preset == 1 { 1 } else { 0 };
                    win.global::<PersonaState>()
                        .set_meanvc_preset(s.cfg.meanvc_preset);
                    s.send_param("meanvc_preset", s.cfg.meanvc_preset as f64);
                    if s.cfg.meanvc_enable && s.engine_state.is_live() {
                        s.ensure_meanvc_loaded_or_disarm(&win, true);
                    }
                    s.sync_signal_chain_idle();
                    s.dirty.set(
                        DirtyFlags::PARAMS
                            | DirtyFlags::RVC
                            | DirtyFlags::CHART_CHAIN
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
        per.on_meanvc_steps_changed(move |idx| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    let steps = [2, 3, 4][idx.clamp(0, 2) as usize];
                    s.cfg.meanvc_steps = steps;
                    win.global::<PersonaState>()
                        .set_meanvc_steps_idx(idx.clamp(0, 2));
                    s.send_param("meanvc_steps", steps as f64);
                    s.dirty.set(DirtyFlags::CONFIG_SAVE);
                });
            }
        });
    }

    // ---- Seed-VC v2 Ultra-Natural Callbacks
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_seedvc_enable_toggled(move |on| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    let _ = s.set_seedvc_enabled(&win, on, true);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_seedvc_download_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    s.start_model_pack_download(&win, ModelPackKind::SeedVc2);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_seedvc_browse_ref_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::CommitAlways, |s| {
                    s.spawn_host_dialog(async {
                        let handle = rfd::AsyncFileDialog::new()
                            .set_title("Select Seed-VC v2 Target Reference Voice (.wav)")
                            .add_filter("WAV Audio", &["wav"])
                            .pick_file()
                            .await?;
                        Some(UiEvent::AsyncPickSeedVcRef(handle.path().to_path_buf()))
                    });
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_seedvc_clear_ref_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    s.cfg.seedvc_ref_path.clear();
                    if s.cfg.seedvc_enable {
                        let _ = s.set_seedvc_enabled(&win, false, false);
                    }
                    s.refresh_rvc_models(&win);
                    s.dirty.set(DirtyFlags::PARAMS | DirtyFlags::RVC | DirtyFlags::CONFIG_SAVE);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_seedvc_steps_changed(move |steps| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Keep, |s| {
                    s.cfg.seedvc_steps = steps.clamp(4, 16);
                    s.send_param("seedvc_steps", s.cfg.seedvc_steps as f64);
                    s.dirty.set(DirtyFlags::CONFIG_SAVE);
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        per.on_seedvc_chunk_changed(move |idx| {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    let ci = idx.clamp(0, 3);
                    let ms = [240, 320, 400, 500][ci as usize];
                    s.cfg.seedvc_chunk_ms = ms;
                    win.global::<PersonaState>().set_seedvc_chunk_idx(ci);
                    s.send_param("seedvc_chunk_ms", ms as f64);
                    s.sync_signal_chain_idle();
                    s.dirty.set(
                        DirtyFlags::PARAMS
                            | DirtyFlags::RVC
                            | DirtyFlags::CHART_CHAIN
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
        per.on_capture_self_ref_clicked(move || {
            if let Some(win) = w.upgrade() {
                run_ctrl(&win, &c, EditPolicy::Commit, |s| {
                    s.start_self_ref_capture(&win);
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
    if !matches!(key, "meanvc_morph" | "seedvc_cfg") {
        s.save_current_persona_profile();
    }
    s.dirty.set(
        dirty_bits | DirtyFlags::UNDO_BUTTONS | DirtyFlags::OPTICAL_SCENE | DirtyFlags::CONFIG_SAVE,
    );
}
