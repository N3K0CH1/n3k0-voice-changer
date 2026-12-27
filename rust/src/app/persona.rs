//! Persona / RVC v2 voice model library, profile persistence, import, and ONNX session control.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::config::{PersonaProfile, RVC_FCPE_FILENAME, RVC_VEC_FILENAME};
use crate::integrations::valid_base_file;

use super::engine_worker::WorkerJob;
use super::state::{DirtyFlags, StudioController, ToastTone, EP_NAMES};
use super::ui_sync::slider_param_for;
use super::{MainWindow, ModalState, PersonaCardRow, PersonaState, ShellState};

impl StudioController {
    pub fn rvc_base_paths(&self) -> (PathBuf, PathBuf) {
        let vec = self.paths.rvc_models_dir.join(RVC_VEC_FILENAME);
        let fcpe = self.paths.rvc_models_dir.join(RVC_FCPE_FILENAME);
        (vec, fcpe)
    }

    pub fn refresh_rvc_models(&mut self, win: &MainWindow) {
        if self.demo_mode {
            return;
        }
        let (vec, fcpe) = self.rvc_base_paths();
        let has_vec = valid_base_file(&vec);
        let has_fcpe = valid_base_file(&fcpe);
        let has_swiftf0 = self.paths.assets_dir.join("models/swiftf0.onnx").exists();

        let per = win.global::<PersonaState>();
        if self.persona_lib.downloader.as_ref().is_none_or(|d| !d.is_running()) {
            if has_vec && has_fcpe {
                per.set_base_text(SharedString::from(if has_swiftf0 {
                    "Base models ready: ContentVec v2 + FCPE + bundled SwiftF0"
                } else {
                    "Base models ready: ContentVec v2 + FCPE"
                }));
                per.set_base_color(self.pal.green.to_slint());
                per.set_dl_btn_text("Re-check".into());
                per.set_dl_running(false);
            } else if has_vec {
                per.set_base_text(SharedString::from(if has_swiftf0 {
                    "Base models ready: ContentVec v2 + bundled SwiftF0 (optional FCPE available)"
                } else {
                    "Base models ready: ContentVec v2 (optional FCPE available)"
                }));
                per.set_base_color(self.pal.green.to_slint());
                per.set_dl_btn_text("Add optional FCPE".into());
                per.set_dl_running(false);
            } else {
                per.set_base_text(SharedString::from(if has_swiftf0 {
                    "ContentVec v2 (~378 MB) required once · SwiftF0 neural pitch is already bundled!"
                } else {
                    "ContentVec v2 (~378 MB) required once before enabling Persona Mode"
                }));
                per.set_base_color(self.pal.amber.to_slint());
                per.set_dl_btn_text("Download ContentVec".into());
                per.set_dl_running(false);
            }
        }

        self.persona_lib.voices.clear();
        if let Ok(rd) = fs::read_dir(&self.paths.rvc_voices_dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("onnx"))
                {
                    self.persona_lib.voices.push(p);
                }
            }
        }
        self.persona_lib.voices.sort();

        // Preserve valid external `.onnx` paths outside `rvc_voices_dir`!
        if !self.cfg.rvc_voice_path.is_empty() {
            let cur = PathBuf::from(&self.cfg.rvc_voice_path);
            if cur.is_file() {
                if !self
                    .persona_lib.voices
                    .iter()
                    .any(|p| p.to_string_lossy() == self.cfg.rvc_voice_path)
                {
                    self.persona_lib.voices.push(cur);
                }
            } else {
                self.cfg.rvc_voice_path.clear();
                self.mark_dirty();
            }
        }

        let names: Vec<SharedString> = self
            .persona_lib.voices
            .iter()
            .map(|p| SharedString::from(p.file_stem().and_then(|s| s.to_str()).unwrap_or("voice")))
            .collect();
        per.set_voice_names(ModelRc::new(VecModel::from(names)));

        let card_meta = |p: &Path| -> (String, String) {
            let nm = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("voice")
                .to_string();
            let mb = fs::metadata(p)
                .map(|m| m.len() as f64 / (1024.0 * 1024.0))
                .unwrap_or(0.0);
            let has_sibling_idx = p.parent().is_some_and(|par| {
                par.join(format!("{nm}.index")).is_file() || par.join(format!("{nm}.npy")).is_file()
            });
            let meta = if has_sibling_idx {
                format!("{mb:.0} MB · +index")
            } else {
                format!("{mb:.0} MB")
            };
            (nm, meta)
        };
        let mut rows: Vec<PersonaCardRow> = Vec::new();
        let mut i = 0;
        while i < self.persona_lib.voices.len() {
            let (ln, lm) = card_meta(&self.persona_lib.voices[i]);
            let (has_r, rn, rm) = if i + 1 < self.persona_lib.voices.len() {
                let (n, m) = card_meta(&self.persona_lib.voices[i + 1]);
                (true, n, m)
            } else {
                (false, String::new(), String::new())
            };
            rows.push(PersonaCardRow {
                left_idx: i as i32,
                left_name: SharedString::from(ln),
                left_meta: SharedString::from(lm),
                has_right: has_r,
                right_idx: (i + 1) as i32,
                right_name: SharedString::from(rn),
                right_meta: SharedString::from(rm),
            });
            i += 2;
        }
        per.set_voice_card_rows(ModelRc::new(VecModel::from(rows)));
        per.set_voice_cards_rev(per.get_voice_cards_rev().wrapping_add(1));

        // If base models or selected voice vanished, safely disarm Persona
        if self.cfg.rvc_enable
            && (!has_vec
                || self.cfg.rvc_voice_path.is_empty()
                || !Path::new(&self.cfg.rvc_voice_path).is_file())
        {
            self.cfg.rvc_enable = false;
            self.persona_lib.loaded_key = None;
            self.persona_lib.load_req_at = None;
            per.set_rvc_enable(false);
            win.global::<ShellState>()
                .set_engine_mode(self.cfg.engine_mode().as_i32());
            self.send_param("rvc_enable", 0.0);
            self.send_param("target_hz", self.cfg.effective_engine_target_hz());
            self.sync_pitch_hint(win);
            self.sync_eq_from_cfg();
            self.sync_signal_chain_idle();
            self.dirty.set(
                DirtyFlags::PARAMS
                    | DirtyFlags::PROFILE
                    | DirtyFlags::COACH
                    | DirtyFlags::HUD
                    | DirtyFlags::CHART_PITCH
                    | DirtyFlags::OPTICAL_SCENE,
            );
            self.refresh_status_snapshot();
            self.mark_dirty();
        }

        let vidx = self
            .persona_lib.voices
            .iter()
            .position(|p| p.to_string_lossy() == self.cfg.rvc_voice_path)
            .map(|i| i as i32)
            .unwrap_or(if self.persona_lib.voices.is_empty() { -1 } else { 0 });
        if vidx >= 0 && self.cfg.rvc_voice_path.is_empty() {
            let vp = self.persona_lib.voices[vidx as usize].to_string_lossy().into_owned();
            self.cfg.rvc_voice_path = vp.clone();
            self.restore_persona_profile(&vp);
            self.dirty.set(DirtyFlags::PARAMS_RVC);
            self.mark_dirty();
        }
        per.set_voice_idx(vidx);

        self.persona_lib.voice2_paths = self
            .persona_lib.voices
            .iter()
            .filter(|p| p.to_string_lossy() != self.cfg.rvc_voice_path)
            .cloned()
            .collect();
        let mut v2_names = vec![SharedString::from("None (single Persona)")];
        v2_names.extend(self.persona_lib.voice2_paths.iter().map(|p| {
            SharedString::from(p.file_stem().and_then(|s| s.to_str()).unwrap_or("voice"))
        }));
        per.set_voice2_names(ModelRc::new(VecModel::from(v2_names)));

        if !self.cfg.rvc_voice2_path.is_empty()
            && (self.cfg.rvc_voice2_path == self.cfg.rvc_voice_path
                || !Path::new(&self.cfg.rvc_voice2_path).is_file())
        {
            self.cfg.rvc_voice2_path.clear();
            self.cfg.rvc_morph = 0.0;
            per.set_morph(slider_param_for("rvc_morph", 0.0, None));
            self.send_param("rvc_morph", 0.0);
            self.mark_dirty();
        }

        let v2idx = if self.cfg.rvc_voice2_path.is_empty() {
            0
        } else {
            self.persona_lib.voice2_paths
                .iter()
                .position(|p| p.to_string_lossy() == self.cfg.rvc_voice2_path)
                .map(|i| (i + 1) as i32)
                .unwrap_or(0)
        };
        per.set_voice2_idx(v2idx);
        per.set_has_voice2(v2idx > 0);

        if !self.cfg.rvc_index_path.is_empty() && !Path::new(&self.cfg.rvc_index_path).is_file() {
            self.cfg.rvc_index_path.clear();
            self.mark_dirty();
        }
        let idx_lbl = if self.cfg.rvc_index_path.is_empty() {
            "None (optional)".to_string()
        } else {
            let p = Path::new(&self.cfg.rvc_index_path);
            let nm = p.file_name().and_then(|n| n.to_str()).unwrap_or("index");
            let kind = match p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str()
            {
                "index" => " (FAISS)",
                "npy" => " (NumPy)",
                _ => "",
            };
            format!("{nm}{kind}")
        };
        per.set_index_label(SharedString::from(idx_lbl));
        self.sync_rvc_status_ui(win);
    }

    pub fn sync_rvc_status_ui(&self, win: &MainWindow) {
        let p = &self.pal;
        let per = win.global::<PersonaState>();
        let live = self.engine_state.is_live();
        let loaded_in_mem = live && (self.last_tel.rvc_state == 1 || self.last_tel.rvc_state == 2);
        if self.persona_lib.load_error {
            per.set_status_text("Status: load failed — reverted to Pure DSP".into());
            per.set_status_color(p.red.to_slint());
            per.set_show_unload(loaded_in_mem);
            return;
        }
        if !live || !self.cfg.rvc_enable {
            if loaded_in_mem {
                per.set_status_text("Status: standby in memory (using Pure DSP)".into());
                per.set_status_color(p.muted.to_slint());
                per.set_show_unload(true);
            } else {
                per.set_status_text("Status: inactive (using Pure DSP)".into());
                per.set_status_color(p.faint.to_slint());
                per.set_show_unload(false);
            }
            return;
        }
        let ep_name = EP_NAMES
            .get(self.last_tel.rvc_ep as usize)
            .copied()
            .unwrap_or("CPU");
        match self.last_tel.rvc_state {
            3 => {
                per.set_status_text("Status: loading Persona ONNX session…".into());
                per.set_status_color(p.amber.to_slint());
                per.set_show_unload(false);
            }
            1 => {
                let rt = self.last_tel.rvc_ms <= self.cfg.rvc_chunk_ms as f64;
                per.set_status_text(SharedString::from(format!(
                    "Status: LIVE on {ep_name} ({:.1} ms / {} ms — {})",
                    self.last_tel.rvc_ms,
                    self.cfg.rvc_chunk_ms,
                    if rt {
                        "real-time"
                    } else {
                        "tight — try larger chunk"
                    }
                )));
                per.set_status_color(if rt {
                    p.green.to_slint()
                } else {
                    p.amber.to_slint()
                });
                per.set_show_unload(true);
            }
            2 => {
                per.set_status_text("Status: loaded (waiting for audio)".into());
                per.set_status_color(p.muted.to_slint());
                per.set_show_unload(true);
            }
            -1 => {
                per.set_status_text("Status: load failed — reverted to Pure DSP".into());
                per.set_status_color(p.red.to_slint());
                per.set_show_unload(false);
            }
            _ => {
                per.set_status_text("Status: armed (starts with engine)".into());
                per.set_status_color(p.muted.to_slint());
                per.set_show_unload(false);
            }
        }
    }

    pub fn save_current_persona_profile(&mut self) {
        if self.cfg.rvc_voice_path.is_empty() {
            return;
        }
        let name = Path::new(&self.cfg.rvc_voice_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if name.is_empty() {
            return;
        }
        self.cfg.persona_profiles.insert(
            name,
            PersonaProfile {
                rvc_pitch_st: Some(self.cfg.rvc_pitch_st),
                rvc_auto_pitch: Some(self.cfg.rvc_auto_pitch),
                rvc_target_hz: Some(self.cfg.rvc_target_hz),
                rvc_protect: Some(self.cfg.rvc_protect),
                rvc_index_rate: Some(self.cfg.rvc_index_rate),
                rvc_rms_mix: Some(self.cfg.rvc_rms_mix),
                rvc_index_path: Some(self.cfg.rvc_index_path.clone()),
                rvc_sid: Some(self.cfg.rvc_sid),
            },
        );
    }

    pub fn restore_persona_profile(&mut self, voice_path: &str) {
        let vp = Path::new(voice_path);
        let find_sibling_index = || -> String {
            if let (Some(parent), Some(stem)) =
                (vp.parent(), vp.file_stem().and_then(|s| s.to_str()))
            {
                for ext in ["index", "npy"] {
                    let cand = parent.join(format!("{stem}.{ext}"));
                    if cand.is_file() {
                        return cand.to_string_lossy().into_owned();
                    }
                }
            }
            String::new()
        };
        let defaults = crate::config::AppConfig::default();
        let name = vp.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if let Some(prof) = self.cfg.persona_profiles.get(name).cloned() {
            self.cfg.rvc_pitch_st = prof.rvc_pitch_st.unwrap_or(defaults.rvc_pitch_st);
            self.cfg.rvc_auto_pitch = prof.rvc_auto_pitch.unwrap_or(defaults.rvc_auto_pitch);
            self.cfg.rvc_target_hz = prof.rvc_target_hz.unwrap_or(defaults.rvc_target_hz);
            self.cfg.rvc_protect = prof.rvc_protect.unwrap_or(defaults.rvc_protect);
            self.cfg.rvc_index_rate = prof.rvc_index_rate.unwrap_or(defaults.rvc_index_rate);
            self.cfg.rvc_rms_mix = prof.rvc_rms_mix.unwrap_or(defaults.rvc_rms_mix);
            self.cfg.rvc_sid = prof.rvc_sid.unwrap_or(defaults.rvc_sid);
            if let Some(v) = prof.rvc_index_path {
                self.cfg.rvc_index_path = if !v.is_empty() && Path::new(&v).is_file() {
                    v
                } else {
                    String::new()
                };
            } else {
                self.cfg.rvc_index_path = find_sibling_index();
            }
        } else {
            self.cfg.rvc_pitch_st = defaults.rvc_pitch_st;
            self.cfg.rvc_auto_pitch = defaults.rvc_auto_pitch;
            self.cfg.rvc_target_hz = defaults.rvc_target_hz;
            self.cfg.rvc_protect = defaults.rvc_protect;
            self.cfg.rvc_index_rate = defaults.rvc_index_rate;
            self.cfg.rvc_rms_mix = defaults.rvc_rms_mix;
            self.cfg.rvc_sid = defaults.rvc_sid;
            self.cfg.rvc_index_path = find_sibling_index();
        }
    }

    pub fn request_rvc_load_if_ready(&mut self, win: &MainWindow, force: bool) -> bool {
        let (vec, fcpe) = self.rvc_base_paths();
        if !valid_base_file(&vec) {
            self.push_toast(
                win,
                "Download ContentVec v2 base model first",
                ToastTone::Amber,
                3200,
            );
            return false;
        }
        let voice = PathBuf::from(&self.cfg.rvc_voice_path);
        if self.cfg.rvc_voice_path.is_empty() || !voice.is_file() {
            self.push_toast(
                win,
                "Import and select an RVC v2 .onnx Persona voice first",
                ToastTone::Amber,
                3200,
            );
            return false;
        }
        let fcpe_s = if valid_base_file(&fcpe) {
            fcpe.to_string_lossy().into_owned()
        } else {
            String::new()
        };
        let key = format!(
            "{}|{}|{}|{}|{}|{}",
            self.cfg.rvc_voice_path,
            self.cfg.rvc_voice2_path,
            vec.display(),
            fcpe_s,
            self.cfg.rvc_index_path,
            self.cfg.rvc_ep
        );
        if !force && self.persona_lib.loaded_key.as_deref() == Some(key.as_str()) {
            return true;
        }
        if let Some(ref host) = self.engine {
            host.set_param("rvc_ep", self.cfg.rvc_ep as f64);
            host.set_param("rvc_chunk_ms", self.cfg.rvc_chunk_ms as f64);
            host.rvc_load(
                &self.cfg.rvc_voice_path,
                &self.cfg.rvc_voice2_path,
                &vec.to_string_lossy(),
                &fcpe_s,
                &self.cfg.rvc_index_path,
            );
            self.persona_lib.loaded_key = Some(key);
            self.persona_lib.load_req_at = Some(Instant::now());
        }
        true
    }

    pub fn ensure_rvc_loaded_or_disarm(&mut self, win: &MainWindow, force: bool) {
        if self.cfg.rvc_enable && !self.request_rvc_load_if_ready(win, force) {
            self.cfg.rvc_enable = false;
            self.persona_lib.loaded_key = None;
            self.persona_lib.load_req_at = None;
            win.global::<PersonaState>().set_rvc_enable(false);
            self.send_param("rvc_enable", 0.0);
            self.send_param("target_hz", self.cfg.effective_engine_target_hz());
            self.dirty.set(
                DirtyFlags::PARAMS
                    | DirtyFlags::PROFILE
                    | DirtyFlags::RVC
                    | DirtyFlags::COACH
                    | DirtyFlags::HUD
                    | DirtyFlags::CHART_PITCH
                    | DirtyFlags::OPTICAL_SCENE
                    | DirtyFlags::STATUS_SNAP
                    | DirtyFlags::CONFIG_SAVE,
            );
            self.commit(win);
        }
    }

    pub fn set_rvc_enabled(&mut self, win: &MainWindow, want: bool, record_undo: bool) -> bool {
        let before = if record_undo {
            Some(super::core::ConfigUndoSnap::capture(&self.cfg))
        } else {
            None
        };
        self.persona_lib.load_error = false;
        if want {
            let (vec, _) = self.rvc_base_paths();
            if !valid_base_file(&vec)
                || self.cfg.rvc_voice_path.is_empty()
                || !Path::new(&self.cfg.rvc_voice_path).is_file()
            {
                let was_enabled = self.cfg.rvc_enable;
                self.cfg.rvc_enable = false;
                win.global::<PersonaState>().set_rvc_enable(false);
                self.push_toast(
                    win,
                    "Install ContentVec v2 + import an .onnx Persona voice first",
                    ToastTone::Amber,
                    3400,
                );
                if was_enabled {
                    self.persona_lib.loaded_key = None;
                    self.persona_lib.load_req_at = None;
                    self.send_param("rvc_enable", 0.0);
                    self.send_param("target_hz", self.cfg.effective_engine_target_hz());
                    self.dirty.set(
                        DirtyFlags::PARAMS
                            | DirtyFlags::PROFILE
                            | DirtyFlags::RVC
                            | DirtyFlags::COACH
                            | DirtyFlags::HUD
                            | DirtyFlags::CHART_PITCH
                            | DirtyFlags::CHART_CHAIN
                            | DirtyFlags::OPTICAL_SCENE
                            | DirtyFlags::STATUS_SNAP
                            | DirtyFlags::CONFIG_SAVE,
                    );
                    self.commit(win);
                } else {
                    self.dirty.set(DirtyFlags::PARAMS | DirtyFlags::RVC);
                    self.commit(win);
                }
                return false;
            }
            self.cfg.rvc_enable = true;
            if self.cfg.neural_polish {
                self.cfg.neural_polish = false;
                self.send_param("neural_polish", 0.0);
            }
            self.send_param("rvc_enable", 1.0);
            self.send_param("target_hz", self.cfg.effective_engine_target_hz());
            self.request_rvc_load_if_ready(win, false);
        } else {
            self.cfg.rvc_enable = false;
            self.send_param("rvc_enable", 0.0);
            self.send_param("target_hz", self.cfg.effective_engine_target_hz());
        }
        if self.calib.active {
            win.global::<ModalState>()
                .set_cal_warn_text(SharedString::from(self.calib_warning_text()));
        }
        if let Some(before) = before {
            let after = super::core::ConfigUndoSnap::capture(&self.cfg);
            self.push_undo_snapshot(before, after, win);
        }
        self.dirty.set(
            DirtyFlags::PARAMS
                | DirtyFlags::PROFILE
                | DirtyFlags::RVC
                | DirtyFlags::COACH
                | DirtyFlags::HUD
                | DirtyFlags::CHART_PITCH
                | DirtyFlags::CHART_CHAIN
                | DirtyFlags::OPTICAL_SCENE
                | DirtyFlags::STATUS_SNAP
                | DirtyFlags::CONFIG_SAVE,
        );
        self.commit(win);
        true
    }

    pub fn select_rvc_voice(&mut self, win: &MainWindow, idx: i32) -> bool {
        if idx < 0 || (idx as usize) >= self.persona_lib.voices.len() {
            return false;
        }
        let vp = self.persona_lib.voices[idx as usize].to_string_lossy().into_owned();
        if vp == self.cfg.rvc_voice_path && !self.persona_lib.load_error {
            return true;
        }
        self.save_current_persona_profile();
        self.undo.drop_rvc_entries();
        self.persona_lib.load_error = false;
        self.cfg.rvc_voice_path = vp.clone();
        self.restore_persona_profile(&vp);
        self.refresh_rvc_models(win);
        self.push_all_params_to_engine();
        if self.cfg.rvc_enable && self.engine_state.is_live() {
            self.ensure_rvc_loaded_or_disarm(win, true);
        }
        self.dirty.set(
            DirtyFlags::PARAMS
                | DirtyFlags::PROFILE
                | DirtyFlags::RVC
                | DirtyFlags::CHART_PITCH
                | DirtyFlags::UNDO_BUTTONS
                | DirtyFlags::OPTICAL_SCENE
                | DirtyFlags::CONFIG_SAVE,
        );
        self.commit(win);
        true
    }

    pub fn enqueue_rvc_file_import(&mut self, win: &MainWindow, files: Vec<PathBuf>) {
        if self.demo_mode || files.is_empty() {
            return;
        }
        if let Some(ref w) = self.worker {
            w.send(WorkerJob::CopyRvcFiles {
                files,
                dst_dir: self.paths.rvc_voices_dir.clone(),
            });
            self.push_toast(
                win,
                "Importing Persona voice file(s)…",
                ToastTone::Accent,
                2400,
            );
        }
    }
}
