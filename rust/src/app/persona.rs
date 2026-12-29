//! Neural Voice Engine library & lifecycle controller:
//! - RVC v2 Persona (custom `.onnx`, FAISS `.index`, Dual-Voice Morph, ContentVec v2 + FCPE)
//! - PC-NSF-HiFiGAN 44.1 kHz Hybrid Neural Vocoder
//! - MeanVC2 Zero-Shot Streaming (CPU/GPU cloning + dual-ref morph)
//! - Seed-VC v2 Ultra-Natural Zero-Shot Streaming (2 s ASTRAL + DiT Mel-Inpainting + BigVGAN v2)
//! - 1-click SHA-256 verified ONNX model pack downloaders + 6 s Self-Voice reference recorder

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Local;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::config::{
    PersonaProfile, PCNSF_FILENAME, RVC_FCPE_FILENAME, RVC_VEC_FILENAME,
};
use crate::integrations::{
    valid_base_file, valid_meanvc2_dir, valid_pcnsf_model, valid_seedvc2_dir,
    BaseModelDownloader, ModelPackKind,
};

use super::core::ConfigUndoSnap;
use super::engine_worker::WorkerJob;
use super::state::{DirtyFlags, StudioController, ToastTone, UiEvent, EP_NAMES};
use super::ui_sync::slider_param_for;
use super::{MainWindow, ModalState, PersonaCardRow, PersonaState, ShellState, StudioState};

impl StudioController {
    pub fn rvc_base_paths(&self) -> (PathBuf, PathBuf) {
        let vec = self.paths.rvc_models_dir.join(RVC_VEC_FILENAME);
        let fcpe = self.paths.rvc_models_dir.join(RVC_FCPE_FILENAME);
        (vec, fcpe)
    }

    pub fn pcnsf_model_path(&self) -> PathBuf {
        if !self.cfg.pcnsf_model_path.is_empty() {
            let p = PathBuf::from(&self.cfg.pcnsf_model_path);
            if valid_pcnsf_model(&p) {
                return p;
            }
        }
        let user_p = self.paths.rvc_models_dir.join(PCNSF_FILENAME);
        if valid_pcnsf_model(&user_p) {
            return user_p;
        }
        let bundled = self.paths.assets_dir.join("models").join(PCNSF_FILENAME);
        if valid_pcnsf_model(&bundled) {
            return bundled;
        }
        user_p
    }

    pub fn meanvc_dir_path(&self) -> PathBuf {
        if !self.cfg.meanvc_dir.is_empty() {
            let p = PathBuf::from(&self.cfg.meanvc_dir);
            if valid_meanvc2_dir(&p) {
                return p;
            }
        }
        let user_p = self.paths.rvc_models_dir.join("meanvc2");
        if valid_meanvc2_dir(&user_p) {
            return user_p;
        }
        let bundled = self.paths.assets_dir.join("models").join("meanvc2");
        if valid_meanvc2_dir(&bundled) {
            return bundled;
        }
        user_p
    }

    pub fn seedvc_dir_path(&self) -> PathBuf {
        if !self.cfg.seedvc_dir.is_empty() {
            let p = PathBuf::from(&self.cfg.seedvc_dir);
            if valid_seedvc2_dir(&p) {
                return p;
            }
        }
        let user_p = self.paths.rvc_models_dir.join("seedvc2");
        if valid_seedvc2_dir(&user_p) {
            return user_p;
        }
        let bundled = self.paths.assets_dir.join("models").join("seedvc2");
        if valid_seedvc2_dir(&bundled) {
            return bundled;
        }
        user_p
    }

    pub fn refresh_rvc_models(&mut self, win: &MainWindow) {
        if self.demo_mode {
            return;
        }
        let (vec, fcpe) = self.rvc_base_paths();
        let has_vec = valid_base_file(&vec);
        let has_fcpe = valid_base_file(&fcpe);
        let has_swiftf0 = self.paths.assets_dir.join("models/swiftf0.onnx").exists();
        let dl_running = self
            .persona_lib
            .downloader
            .as_ref()
            .is_some_and(|d| d.is_running());
        let active_pack = if dl_running {
            self.persona_lib.dl_pack
        } else {
            None
        };

        let per = win.global::<PersonaState>();
        let stu = win.global::<StudioState>();

        // 1. RVC v2 base pack UI
        if active_pack != Some(ModelPackKind::RvcBase) {
            if has_vec && has_fcpe {
                per.set_base_text(SharedString::from(if has_swiftf0 {
                    "Base models ready: ContentVec v2 + FCPE + bundled SwiftF0"
                } else {
                    "Base models ready: ContentVec v2 + FCPE"
                }));
                per.set_base_color(self.pal.green.to_slint());
                per.set_dl_btn_text("Re-check".into());
            } else if has_vec {
                per.set_base_text(SharedString::from(if has_swiftf0 {
                    "Base models ready: ContentVec v2 + bundled SwiftF0 (optional FCPE available)"
                } else {
                    "Base models ready: ContentVec v2 (optional FCPE available)"
                }));
                per.set_base_color(self.pal.green.to_slint());
                per.set_dl_btn_text("Add optional FCPE".into());
            } else {
                per.set_base_text(SharedString::from(if has_swiftf0 {
                    "ContentVec v2 (~378 MB) required once · SwiftF0 neural pitch is already bundled!"
                } else {
                    "ContentVec v2 (~378 MB) required once before enabling Persona Mode"
                }));
                per.set_base_color(self.pal.amber.to_slint());
                per.set_dl_btn_text("Download ContentVec".into());
            }
        }

        // 2. PC-NSF-HiFiGAN 44.1 kHz model UI
        let pcnsf_p = self.pcnsf_model_path();
        let has_pcnsf = valid_pcnsf_model(&pcnsf_p);
        stu.set_pcnsf_installed(has_pcnsf);
        if active_pack != Some(ModelPackKind::PcNsf) {
            stu.set_pcnsf_dl_running(false);
            stu.set_pcnsf_dl_btn_text(SharedString::from(if has_pcnsf {
                "Re-verify"
            } else {
                "Download 55 MB"
            }));
            self.last_pcnsf_sub_state = -128;
            let pcnsf_live_now = has_pcnsf
                && self.cfg.pcnsf_enable
                && self.engine_state.is_live()
                && self.persona_lib.pcnsf_loaded_key.is_some();
            if !pcnsf_live_now {
                stu.set_pcnsf_sub(SharedString::from(if has_pcnsf {
                    "44.1 kHz neural source-filter ready — eliminates TD-PSOLA buzz while keeping your own voice (~87–110 ms)."
                } else {
                    "44.1 kHz neural source-filter — download 55 MB OpenVPI model once below."
                }));
            }
        }

        // 3. MeanVC2 Zero-Shot pack & reference WAVs UI
        let mvc_dir = self.meanvc_dir_path();
        let has_mvc = valid_meanvc2_dir(&mvc_dir);
        per.set_meanvc_ready_pack(has_mvc);
        if active_pack != Some(ModelPackKind::MeanVc2) {
            if has_mvc {
                per.set_meanvc_pack_text(
                    "MeanVC2 int8 ONNX pack ready (120 ms Quality + 40 ms Low-Latency + Vocos)".into(),
                );
                per.set_meanvc_pack_color(self.pal.green.to_slint());
                per.set_meanvc_dl_btn_text("Re-check".into());
            } else {
                per.set_meanvc_pack_text(
                    "MeanVC2 int8 ONNX pack (~280 MB) required once for CPU/GPU zero-shot voice cloning"
                        .into(),
                );
                per.set_meanvc_pack_color(self.pal.amber.to_slint());
                per.set_meanvc_dl_btn_text("Download Pack".into());
            }
        }
        if !self.cfg.meanvc_ref_path.is_empty() && !Path::new(&self.cfg.meanvc_ref_path).is_file() {
            self.cfg.meanvc_ref_path.clear();
            self.mark_dirty();
        }
        if !self.cfg.meanvc_ref2_path.is_empty()
            && !Path::new(&self.cfg.meanvc_ref2_path).is_file()
        {
            self.cfg.meanvc_ref2_path.clear();
            self.cfg.meanvc_morph = 0.0;
            per.set_meanvc_morph(slider_param_for("meanvc_morph", 0.0, None));
            self.send_param("meanvc_morph", 0.0);
            self.mark_dirty();
        }
        per.set_meanvc_ref_label(SharedString::from(if self.cfg.meanvc_ref_path.is_empty() {
            "No target reference WAV selected".to_string()
        } else {
            Path::new(&self.cfg.meanvc_ref_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("reference.wav")
                .to_string()
        }));
        per.set_meanvc_has_ref1(!self.cfg.meanvc_ref_path.is_empty());
        per.set_meanvc_ref2_label(SharedString::from(if self.cfg.meanvc_ref2_path.is_empty() {
            "None (optional Morph Voice B)".to_string()
        } else {
            Path::new(&self.cfg.meanvc_ref2_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("reference2.wav")
                .to_string()
        }));
        per.set_meanvc_has_ref2(!self.cfg.meanvc_ref2_path.is_empty());

        // 4. Seed-VC v2 Ultra-Natural pack & reference WAV UI
        let svc_dir = self.seedvc_dir_path();
        let has_svc = valid_seedvc2_dir(&svc_dir);
        per.set_seedvc_ready_pack(has_svc);
        if active_pack != Some(ModelPackKind::SeedVc2) {
            if has_svc {
                per.set_seedvc_pack_text(
                    "Seed-VC v2 int8 ONNX pack ready (ASTRAL + CAM++ + DiT + BigVGAN v2 22.05 kHz)"
                        .into(),
                );
                per.set_seedvc_pack_color(self.pal.green.to_slint());
                per.set_seedvc_dl_btn_text("Re-check".into());
            } else {
                per.set_seedvc_pack_text(
                    "Seed-VC v2 int8 ONNX pack (~686 MB) required once for ultra-natural BigVGAN v2 streaming"
                        .into(),
                );
                per.set_seedvc_pack_color(self.pal.amber.to_slint());
                per.set_seedvc_dl_btn_text("Download Pack".into());
            }
        }
        if !self.cfg.seedvc_ref_path.is_empty() && !Path::new(&self.cfg.seedvc_ref_path).is_file() {
            self.cfg.seedvc_ref_path.clear();
            self.mark_dirty();
        }
        per.set_seedvc_ref_label(SharedString::from(if self.cfg.seedvc_ref_path.is_empty() {
            "No target reference WAV selected".to_string()
        } else {
            Path::new(&self.cfg.seedvc_ref_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("reference.wav")
                .to_string()
        }));

        per.set_seedvc_has_ref(!self.cfg.seedvc_ref_path.is_empty());

        let dl_pack_idx = match active_pack {
            Some(ModelPackKind::RvcBase) => 0,
            Some(ModelPackKind::MeanVc2) => 1,
            Some(ModelPackKind::SeedVc2) => 2,
            _ => -1,
        };
        per.set_dl_pack(dl_pack_idx);
        per.set_dl_running(dl_pack_idx >= 0);

        // 5. Scan RVC v2 voice library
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

        if !self.cfg.rvc_voice_path.is_empty() {
            let cur = PathBuf::from(&self.cfg.rvc_voice_path);
            if cur.is_file() {
                if !self
                    .persona_lib
                    .voices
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
            .persona_lib
            .voices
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

        // 6. Safely disarm any neural engine whose required model/reference vanished on disk
        let mut disarmed_any = false;
        if self.cfg.rvc_enable
            && (!has_vec
                || self.cfg.rvc_voice_path.is_empty()
                || !Path::new(&self.cfg.rvc_voice_path).is_file())
        {
            self.cfg.rvc_enable = false;
            self.persona_lib.loaded_key = None;
            self.persona_lib.load_req_at = None;
            per.set_rvc_enable(false);
            self.send_param("rvc_enable", 0.0);
            disarmed_any = true;
        }
        if self.cfg.meanvc_enable
            && (!has_mvc
                || self.cfg.meanvc_ref_path.is_empty()
                || !Path::new(&self.cfg.meanvc_ref_path).is_file())
        {
            self.cfg.meanvc_enable = false;
            self.persona_lib.mvc_loaded_key = None;
            self.persona_lib.load_req_at = None;
            per.set_meanvc_enable(false);
            self.send_param("meanvc_enable", 0.0);
            disarmed_any = true;
        }
        if self.cfg.seedvc_enable
            && (!has_svc
                || self.cfg.seedvc_ref_path.is_empty()
                || !Path::new(&self.cfg.seedvc_ref_path).is_file())
        {
            self.cfg.seedvc_enable = false;
            self.persona_lib.svc_loaded_key = None;
            self.persona_lib.load_req_at = None;
            per.set_seedvc_enable(false);
            self.send_param("seedvc_enable", 0.0);
            disarmed_any = true;
        }
        if self.cfg.pcnsf_enable && !has_pcnsf {
            self.cfg.pcnsf_enable = false;
            self.persona_lib.pcnsf_loaded_key = None;
            stu.set_pcnsf_enable(false);
            self.send_param("pcnsf_enable", 0.0);
            disarmed_any = true;
        }
        if disarmed_any {
            per.set_any_persona_enable(self.cfg.any_persona_enabled());
            win.global::<ShellState>()
                .set_engine_mode(self.cfg.engine_mode().as_i32());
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
            .persona_lib
            .voices
            .iter()
            .position(|p| p.to_string_lossy() == self.cfg.rvc_voice_path)
            .map(|i| i as i32)
            .unwrap_or(if self.persona_lib.voices.is_empty() { -1 } else { 0 });
        if vidx >= 0 && self.cfg.rvc_voice_path.is_empty() {
            let vp = self.persona_lib.voices[vidx as usize]
                .to_string_lossy()
                .into_owned();
            self.cfg.rvc_voice_path = vp.clone();
            self.restore_persona_profile(&vp);
            self.dirty.set(DirtyFlags::PARAMS_RVC);
            self.mark_dirty();
        }
        per.set_voice_idx(vidx);

        self.persona_lib.voice2_paths = self
            .persona_lib
            .voices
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
            self.persona_lib
                .voice2_paths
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
        per.set_any_persona_enable(self.cfg.any_persona_enabled());
        self.sync_rvc_status_ui(win);
    }

    pub fn sync_rvc_status_ui(&self, win: &MainWindow) {
        let p = &self.pal;
        let per = win.global::<PersonaState>();
        let live = self.engine_state.is_live();
        let any_enabled = self.cfg.any_persona_enabled();
        let loaded_in_mem = live && (self.last_tel.rvc_state == 1 || self.last_tel.rvc_state == 2);

        let engine_label = if self.cfg.seedvc_enable {
            "Seed-VC v2"
        } else if self.cfg.meanvc_enable {
            "MeanVC2"
        } else if self.cfg.rvc_enable {
            "RVC v2"
        } else {
            "Persona"
        };
        let active_tab_matches = match self.cfg.persona_engine {
            1 => self.cfg.meanvc_enable,
            2 => self.cfg.seedvc_enable,
            _ => self.cfg.rvc_enable,
        };
        let budget_ms = if self.cfg.seedvc_enable {
            self.cfg.seedvc_chunk_ms
        } else if self.cfg.meanvc_enable {
            if self.cfg.meanvc_preset == 1 { 40 } else { 120 }
        } else {
            self.cfg.rvc_chunk_ms
        };

        if self.persona_lib.load_error {
            per.set_status_text("Status: load failed — reverted to Pure DSP".into());
            per.set_status_color(p.red.to_slint());
            per.set_show_unload(loaded_in_mem);
            return;
        }
        if !live || !any_enabled {
            if loaded_in_mem {
                per.set_status_text("Status: standby in memory (using Pure DSP)".into());
                per.set_status_color(p.muted.to_slint());
                per.set_show_unload(true);
            } else if any_enabled {
                per.set_status_text(SharedString::from(format!(
                    "Status: {engine_label} armed (starts with engine)"
                )));
                per.set_status_color(p.muted.to_slint());
                per.set_show_unload(false);
            } else {
                per.set_status_text("Status: inactive (using Pure DSP)".into());
                per.set_status_color(p.faint.to_slint());
                per.set_show_unload(false);
            }
            return;
        }
        if !active_tab_matches {
            per.set_status_text(SharedString::from(format!(
                "Status: {engine_label} is active in another tab (enable above to switch here)"
            )));
            per.set_status_color(p.muted.to_slint());
            per.set_show_unload(loaded_in_mem);
            return;
        }
        let ep_name = EP_NAMES
            .get(self.last_tel.rvc_ep as usize)
            .copied()
            .unwrap_or("CPU");
        match self.last_tel.rvc_state {
            3 => {
                per.set_status_text(SharedString::from(format!(
                    "Status: loading {engine_label} ONNX session…"
                )));
                per.set_status_color(p.amber.to_slint());
                per.set_show_unload(false);
            }
            1 => {
                let rt = self.last_tel.rvc_ms <= budget_ms as f64;
                per.set_status_text(SharedString::from(format!(
                    "Status: {engine_label} LIVE on {ep_name} ({:.1} ms / {budget_ms} ms — {})",
                    self.last_tel.rvc_ms,
                    if rt {
                        "real-time"
                    } else {
                        "tight — try GPU or larger chunk"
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
                per.set_status_text(SharedString::from(format!(
                    "Status: {engine_label} loaded (waiting for audio)"
                )));
                per.set_status_color(p.muted.to_slint());
                per.set_show_unload(true);
            }
            -1 => {
                per.set_status_text("Status: load failed — reverted to Pure DSP".into());
                per.set_status_color(p.red.to_slint());
                per.set_show_unload(false);
            }
            _ => {
                per.set_status_text(SharedString::from(format!(
                    "Status: {engine_label} armed (starts with engine)"
                )));
                per.set_status_color(p.muted.to_slint());
                per.set_show_unload(false);
            }
        }
    }

    pub fn start_model_pack_download(&mut self, win: &MainWindow, pack: ModelPackKind) {
        if !self.host_env().allow_host_io() {
            return;
        }
        if let Some(ref dl) = self.persona_lib.downloader {
            if dl.is_running() {
                if self.persona_lib.dl_pack == Some(pack) {
                    dl.cancel();
                    match pack {
                        ModelPackKind::RvcBase => {
                            win.global::<PersonaState>().set_dl_btn_text("Cancelling…".into());
                        }
                        ModelPackKind::PcNsf => {
                            win.global::<StudioState>().set_pcnsf_dl_btn_text("Cancelling…".into());
                        }
                        ModelPackKind::MeanVc2 => {
                            win.global::<PersonaState>()
                                .set_meanvc_dl_btn_text("Cancelling…".into());
                        }
                        ModelPackKind::SeedVc2 => {
                            win.global::<PersonaState>()
                                .set_seedvc_dl_btn_text("Cancelling…".into());
                        }
                    }
                } else {
                    self.push_toast(
                        win,
                        "Another model pack download is already running — wait or cancel it first",
                        ToastTone::Amber,
                        3200,
                    );
                }
                return;
            }
        }

        let verify_existing = match pack {
            ModelPackKind::RvcBase => {
                let (vec, fcpe) = self.rvc_base_paths();
                valid_base_file(&vec) && valid_base_file(&fcpe)
            }
            ModelPackKind::PcNsf => valid_pcnsf_model(&self.pcnsf_model_path()),
            ModelPackKind::MeanVc2 => valid_meanvc2_dir(&self.meanvc_dir_path()),
            ModelPackKind::SeedVc2 => valid_seedvc2_dir(&self.seedvc_dir_path()),
        };

        self.persona_lib.dl_gen = self.persona_lib.dl_gen.wrapping_add(1);
        self.persona_lib.dl_pack = Some(pack);
        let dl_gen = self.persona_lib.dl_gen;
        let per = win.global::<PersonaState>();
        let stu = win.global::<StudioState>();
        match pack {
            ModelPackKind::RvcBase => {
                per.set_dl_pack(0);
                per.set_dl_running(true);
                per.set_dl_progress(0.0);
                per.set_dl_btn_text("Cancel".into());
            }
            ModelPackKind::PcNsf => {
                per.set_dl_pack(-1);
                stu.set_pcnsf_dl_running(true);
                stu.set_pcnsf_dl_progress(0.0);
                stu.set_pcnsf_dl_btn_text("Cancel".into());
            }
            ModelPackKind::MeanVc2 => {
                per.set_dl_pack(1);
                per.set_dl_running(true);
                per.set_dl_progress(0.0);
                per.set_meanvc_dl_btn_text("Cancel".into());
            }
            ModelPackKind::SeedVc2 => {
                per.set_dl_pack(2);
                per.set_dl_running(true);
                per.set_dl_progress(0.0);
                per.set_seedvc_dl_btn_text("Cancel".into());
            }
        }

        let tx_p = self.ui_tx.clone();
        let wake_p = self.ui_wake.clone();
        let on_prog = Arc::new(move |pct: u32, msg: String| {
            let _ = tx_p.send(UiEvent::ModelPackDlProgress {
                dl_gen,
                pack,
                pct,
                msg,
            });
            wake_p();
        });
        let tx_d = self.ui_tx.clone();
        let wake_d = self.ui_wake.clone();
        let on_done = Arc::new(move |ok: bool, msg: String| {
            let _ = tx_d.send(UiEvent::ModelPackDlDone {
                dl_gen,
                pack,
                ok,
                msg,
            });
            wake_d();
        });
        let dl = BaseModelDownloader::start_pack(
            self.paths.clone(),
            pack,
            verify_existing,
            on_prog,
            on_done,
        );
        self.persona_lib.downloader = Some(dl);
        self.wake_ui();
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

    // ========================================================================
    // RVC v2 Load / Enable
    // ========================================================================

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
            "{}\0{}\0{}\0{}\0{}\0{}",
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
            self.mark_neural_mode_dirty(win);
        }
    }

    pub fn set_rvc_enabled(&mut self, win: &MainWindow, want: bool, record_undo: bool) -> bool {
        let before = record_undo.then(|| ConfigUndoSnap::capture(&self.cfg));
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
                    self.mark_neural_mode_dirty(win);
                } else {
                    self.dirty.set(DirtyFlags::PARAMS | DirtyFlags::RVC);
                    self.commit(win);
                }
                return false;
            }
            self.cfg.rvc_enable = true;
            self.cfg.persona_engine = 0;
            self.disarm_other_neural_engines(false, true, true, true, true);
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
            let after = ConfigUndoSnap::capture(&self.cfg);
            self.push_undo_snapshot(before, after, win);
        }
        self.mark_neural_mode_dirty(win);
        true
    }

    // ========================================================================
    // PC-NSF-HiFiGAN 44.1 kHz Load / Enable
    // ========================================================================

    pub fn request_pcnsf_load_if_ready(&mut self, win: &MainWindow, force: bool) -> bool {
        let model = self.pcnsf_model_path();
        if !valid_pcnsf_model(&model) {
            self.push_toast(
                win,
                "Download the 55 MB PC-NSF-HiFiGAN model in Studio first",
                ToastTone::Amber,
                3400,
            );
            return false;
        }
        let key = format!("{}\0{}", model.display(), self.cfg.rvc_ep);
        if !force && self.persona_lib.pcnsf_loaded_key.as_deref() == Some(key.as_str()) {
            return true;
        }
        if let Some(ref host) = self.engine {
            host.set_param("rvc_ep", self.cfg.rvc_ep as f64);
            host.pcnsf_load(&model.to_string_lossy());
            self.persona_lib.pcnsf_loaded_key = Some(key);
        }
        true
    }

    pub fn ensure_pcnsf_loaded_or_disarm(&mut self, win: &MainWindow, force: bool) {
        if self.cfg.pcnsf_enable && !self.request_pcnsf_load_if_ready(win, force) {
            self.cfg.pcnsf_enable = false;
            self.persona_lib.pcnsf_loaded_key = None;
            win.global::<StudioState>().set_pcnsf_enable(false);
            self.send_param("pcnsf_enable", 0.0);
            self.mark_neural_mode_dirty(win);
        }
    }

    pub fn reset_pcnsf_sub(&mut self, win: &MainWindow) {
        self.last_pcnsf_sub_state = -128;
        if self.persona_lib.dl_pack == Some(ModelPackKind::PcNsf) {
            return;
        }
        let has_pcnsf = valid_pcnsf_model(&self.pcnsf_model_path());
        win.global::<StudioState>()
            .set_pcnsf_sub(SharedString::from(if has_pcnsf {
                "44.1 kHz neural source-filter ready — eliminates TD-PSOLA buzz while keeping your own voice (~87–110 ms)."
            } else {
                "44.1 kHz neural source-filter — download 55 MB OpenVPI model once below."
            }));
    }

    pub fn set_pcnsf_enabled(&mut self, win: &MainWindow, want: bool, record_undo: bool) -> bool {
        let before = record_undo.then(|| ConfigUndoSnap::capture(&self.cfg));
        if want {
            let model = self.pcnsf_model_path();
            if !valid_pcnsf_model(&model) {
                let was_enabled = self.cfg.pcnsf_enable;
                self.cfg.pcnsf_enable = false;
                win.global::<StudioState>().set_pcnsf_enable(false);
                self.push_toast(
                    win,
                    "Click 'Download 55 MB' in Studio to install PC-NSF-HiFiGAN first",
                    ToastTone::Amber,
                    3400,
                );
                if was_enabled {
                    self.persona_lib.pcnsf_loaded_key = None;
                    self.persona_lib.load_req_at = None;
                    self.send_param("pcnsf_enable", 0.0);
                    self.reset_pcnsf_sub(win);
                    self.mark_neural_mode_dirty(win);
                } else {
                    self.dirty.set(DirtyFlags::PARAMS);
                    self.commit(win);
                }
                return false;
            }
            self.cfg.pcnsf_enable = true;
            // PC-NSF replaces Pure-DSP + FlashSR and all Persona modes
            self.disarm_other_neural_engines(true, true, true, false, true);
            self.send_param("pcnsf_enable", 1.0);
            self.send_param("target_hz", self.cfg.effective_engine_target_hz());
            self.request_pcnsf_load_if_ready(win, false);
        } else {
            self.cfg.pcnsf_enable = false;
            self.send_param("pcnsf_enable", 0.0);
            if self.persona_lib.pcnsf_loaded_key.take().is_some() {
                if let Some(ref host) = self.engine {
                    host.pcnsf_unload();
                }
            }
            self.reset_pcnsf_sub(win);
        }
        if let Some(before) = before {
            let after = ConfigUndoSnap::capture(&self.cfg);
            self.push_undo_snapshot(before, after, win);
        }
        self.mark_neural_mode_dirty(win);
        true
    }

    // ========================================================================
    // MeanVC2 Zero-Shot Streaming Load / Enable
    // ========================================================================

    pub fn request_meanvc_load_if_ready(&mut self, win: &MainWindow, force: bool) -> bool {
        let dir = self.meanvc_dir_path();
        if !valid_meanvc2_dir(&dir) {
            self.push_toast(
                win,
                "Download the MeanVC2 int8 ONNX pack first",
                ToastTone::Amber,
                3400,
            );
            return false;
        }
        if self.cfg.meanvc_ref_path.is_empty() || !Path::new(&self.cfg.meanvc_ref_path).is_file() {
            self.push_toast(
                win,
                "Select or record a 3–8 s target reference WAV clip first",
                ToastTone::Amber,
                3400,
            );
            return false;
        }
        let key = format!(
            "{}\0{}\0{}\0{}\0{}",
            dir.display(),
            self.cfg.meanvc_ref_path,
            self.cfg.meanvc_ref2_path,
            self.cfg.meanvc_preset,
            self.cfg.rvc_ep
        );
        if !force && self.persona_lib.mvc_loaded_key.as_deref() == Some(key.as_str()) {
            return true;
        }
        if let Some(ref host) = self.engine {
            host.set_param("rvc_ep", self.cfg.rvc_ep as f64);
            host.set_param("meanvc_preset", self.cfg.meanvc_preset as f64);
            host.set_param("meanvc_steps", self.cfg.meanvc_steps as f64);
            host.set_param("meanvc_morph", self.cfg.meanvc_morph);
            host.meanvc_load(
                &dir.to_string_lossy(),
                &self.cfg.meanvc_ref_path,
                &self.cfg.meanvc_ref2_path,
                self.cfg.meanvc_preset,
            );
            self.persona_lib.mvc_loaded_key = Some(key);
            self.persona_lib.load_req_at = Some(Instant::now());
        }
        true
    }

    pub fn ensure_meanvc_loaded_or_disarm(&mut self, win: &MainWindow, force: bool) {
        if self.cfg.meanvc_enable && !self.request_meanvc_load_if_ready(win, force) {
            self.cfg.meanvc_enable = false;
            self.persona_lib.mvc_loaded_key = None;
            self.persona_lib.load_req_at = None;
            win.global::<PersonaState>().set_meanvc_enable(false);
            self.send_param("meanvc_enable", 0.0);
            self.mark_neural_mode_dirty(win);
        }
    }

    pub fn set_meanvc_enabled(&mut self, win: &MainWindow, want: bool, record_undo: bool) -> bool {
        let before = record_undo.then(|| ConfigUndoSnap::capture(&self.cfg));
        self.persona_lib.load_error = false;
        if want {
            let dir = self.meanvc_dir_path();
            if !valid_meanvc2_dir(&dir)
                || self.cfg.meanvc_ref_path.is_empty()
                || !Path::new(&self.cfg.meanvc_ref_path).is_file()
            {
                let was_enabled = self.cfg.meanvc_enable;
                self.cfg.meanvc_enable = false;
                win.global::<PersonaState>().set_meanvc_enable(false);
                self.push_toast(
                    win,
                    "Install MeanVC2 ONNX pack + choose a target reference WAV first",
                    ToastTone::Amber,
                    3600,
                );
                if was_enabled {
                    self.persona_lib.mvc_loaded_key = None;
                    self.persona_lib.load_req_at = None;
                    self.send_param("meanvc_enable", 0.0);
                    self.mark_neural_mode_dirty(win);
                } else {
                    self.dirty.set(DirtyFlags::PARAMS | DirtyFlags::RVC);
                    self.commit(win);
                }
                return false;
            }
            self.cfg.meanvc_enable = true;
            self.cfg.persona_engine = 1;
            // FlashSR 48 kHz Air stays compatible with MeanVC2!
            self.disarm_other_neural_engines(true, false, true, true, false);
            self.send_param("meanvc_enable", 1.0);
            self.send_param("meanvc_preset", self.cfg.meanvc_preset as f64);
            self.send_param("meanvc_steps", self.cfg.meanvc_steps as f64);
            self.send_param("meanvc_morph", self.cfg.meanvc_morph);
            self.request_meanvc_load_if_ready(win, false);
        } else {
            self.cfg.meanvc_enable = false;
            self.send_param("meanvc_enable", 0.0);
        }
        if let Some(before) = before {
            let after = ConfigUndoSnap::capture(&self.cfg);
            self.push_undo_snapshot(before, after, win);
        }
        self.mark_neural_mode_dirty(win);
        true
    }

    // ========================================================================
    // Seed-VC v2 Ultra-Natural Zero-Shot Streaming Load / Enable
    // ========================================================================

    pub fn request_seedvc_load_if_ready(&mut self, win: &MainWindow, force: bool) -> bool {
        let dir = self.seedvc_dir_path();
        if !valid_seedvc2_dir(&dir) {
            self.push_toast(
                win,
                "Download the Seed-VC v2 int8 ONNX pack first",
                ToastTone::Amber,
                3400,
            );
            return false;
        }
        if self.cfg.seedvc_ref_path.is_empty() || !Path::new(&self.cfg.seedvc_ref_path).is_file() {
            self.push_toast(
                win,
                "Select or record a 2.5+ s target reference WAV clip first",
                ToastTone::Amber,
                3400,
            );
            return false;
        }
        let key = format!(
            "{}\0{}\0{}",
            dir.display(),
            self.cfg.seedvc_ref_path,
            self.cfg.rvc_ep
        );
        if !force && self.persona_lib.svc_loaded_key.as_deref() == Some(key.as_str()) {
            return true;
        }
        if let Some(ref host) = self.engine {
            host.set_param("rvc_ep", self.cfg.rvc_ep as f64);
            host.set_param("seedvc_steps", self.cfg.seedvc_steps as f64);
            host.set_param("seedvc_cfg", self.cfg.seedvc_cfg);
            host.set_param("seedvc_chunk_ms", self.cfg.seedvc_chunk_ms as f64);
            host.seedvc_load(&dir.to_string_lossy(), &self.cfg.seedvc_ref_path);
            self.persona_lib.svc_loaded_key = Some(key);
            self.persona_lib.load_req_at = Some(Instant::now());
        }
        true
    }

    pub fn ensure_seedvc_loaded_or_disarm(&mut self, win: &MainWindow, force: bool) {
        if self.cfg.seedvc_enable && !self.request_seedvc_load_if_ready(win, force) {
            self.cfg.seedvc_enable = false;
            self.persona_lib.svc_loaded_key = None;
            self.persona_lib.load_req_at = None;
            win.global::<PersonaState>().set_seedvc_enable(false);
            self.send_param("seedvc_enable", 0.0);
            self.mark_neural_mode_dirty(win);
        }
    }

    pub fn set_seedvc_enabled(&mut self, win: &MainWindow, want: bool, record_undo: bool) -> bool {
        let before = record_undo.then(|| ConfigUndoSnap::capture(&self.cfg));
        self.persona_lib.load_error = false;
        if want {
            let dir = self.seedvc_dir_path();
            if !valid_seedvc2_dir(&dir)
                || self.cfg.seedvc_ref_path.is_empty()
                || !Path::new(&self.cfg.seedvc_ref_path).is_file()
            {
                let was_enabled = self.cfg.seedvc_enable;
                self.cfg.seedvc_enable = false;
                win.global::<PersonaState>().set_seedvc_enable(false);
                self.push_toast(
                    win,
                    "Install Seed-VC v2 ONNX pack + choose a target reference WAV first",
                    ToastTone::Amber,
                    3600,
                );
                if was_enabled {
                    self.persona_lib.svc_loaded_key = None;
                    self.persona_lib.load_req_at = None;
                    self.send_param("seedvc_enable", 0.0);
                    self.mark_neural_mode_dirty(win);
                } else {
                    self.dirty.set(DirtyFlags::PARAMS | DirtyFlags::RVC);
                    self.commit(win);
                }
                return false;
            }
            self.cfg.seedvc_enable = true;
            self.cfg.persona_engine = 2;
            // FlashSR 48 kHz Air stays compatible with Seed-VC v2!
            self.disarm_other_neural_engines(true, true, false, true, false);
            self.send_param("seedvc_enable", 1.0);
            self.send_param("seedvc_steps", self.cfg.seedvc_steps as f64);
            self.send_param("seedvc_cfg", self.cfg.seedvc_cfg);
            self.send_param("seedvc_chunk_ms", self.cfg.seedvc_chunk_ms as f64);
            self.request_seedvc_load_if_ready(win, false);
        } else {
            self.cfg.seedvc_enable = false;
            self.send_param("seedvc_enable", 0.0);
        }
        if let Some(before) = before {
            let after = ConfigUndoSnap::capture(&self.cfg);
            self.push_undo_snapshot(before, after, win);
        }
        self.mark_neural_mode_dirty(win);
        true
    }

    /// Toggles whichever Persona engine tab is selected (`0=RVC v2`, `1=MeanVC2`, `2=Seed-VC v2`).
    pub fn set_active_persona_enabled(
        &mut self,
        win: &MainWindow,
        want: bool,
        record_undo: bool,
    ) -> bool {
        if !want {
            let before = record_undo.then(|| ConfigUndoSnap::capture(&self.cfg));
            let changed = self.cfg.rvc_enable || self.cfg.meanvc_enable || self.cfg.seedvc_enable;
            if self.cfg.rvc_enable {
                self.cfg.rvc_enable = false;
                self.send_param("rvc_enable", 0.0);
            }
            if self.cfg.meanvc_enable {
                self.cfg.meanvc_enable = false;
                self.send_param("meanvc_enable", 0.0);
            }
            if self.cfg.seedvc_enable {
                self.cfg.seedvc_enable = false;
                self.send_param("seedvc_enable", 0.0);
            }
            if changed {
                self.send_param("target_hz", self.cfg.effective_engine_target_hz());
                if let Some(before) = before {
                    let after = ConfigUndoSnap::capture(&self.cfg);
                    self.push_undo_snapshot(before, after, win);
                }
                self.mark_neural_mode_dirty(win);
            }
            return true;
        }
        match self.cfg.persona_engine {
            1 => self.set_meanvc_enabled(win, true, record_undo),
            2 => self.set_seedvc_enabled(win, true, record_undo),
            _ => self.set_rvc_enabled(win, true, record_undo),
        }
    }

    pub fn unload_active_neural_engine(&mut self, win: &MainWindow) {
        let before = ConfigUndoSnap::capture(&self.cfg);
        if let Some(ref host) = self.engine {
            host.rvc_unload();
            host.meanvc_unload();
            host.seedvc_unload();
            host.pcnsf_unload();
        }
        self.cfg.rvc_enable = false;
        self.cfg.meanvc_enable = false;
        self.cfg.seedvc_enable = false;
        self.cfg.pcnsf_enable = false;
        let after = ConfigUndoSnap::capture(&self.cfg);
        self.push_undo_snapshot(before, after, win);
        self.persona_lib.loaded_key = None;
        self.persona_lib.mvc_loaded_key = None;
        self.persona_lib.svc_loaded_key = None;
        self.persona_lib.pcnsf_loaded_key = None;
        self.persona_lib.load_req_at = None;
        self.persona_lib.load_error = false;
        self.send_param("rvc_enable", 0.0);
        self.send_param("meanvc_enable", 0.0);
        self.send_param("seedvc_enable", 0.0);
        self.send_param("pcnsf_enable", 0.0);
        self.send_param("target_hz", self.cfg.effective_engine_target_hz());
        self.reset_pcnsf_sub(win);
        self.mark_neural_mode_dirty(win);
        self.push_toast(
            win,
            "Unloaded neural ONNX sessions from memory",
            ToastTone::Muted,
            2400,
        );
    }

    /// Resolves validated ONNX model paths + exact dedup load key for ONLY the single armed neural
    /// engine at live session startup, so C11 overlaps ONNX load with audio-stream initialization
    /// immediately (zero seconds of leaked Pure DSP, zero idle-engine RAM, zero duplicate reload on Ready!).
    pub(super) fn build_initial_neural_models(&self) -> super::engine_worker::InitialNeuralModels {
        let mut out = super::engine_worker::InitialNeuralModels::default();
        if self.cfg.seedvc_enable {
            let dir = self.seedvc_dir_path();
            if valid_seedvc2_dir(&dir)
                && !self.cfg.seedvc_ref_path.is_empty()
                && Path::new(&self.cfg.seedvc_ref_path).is_file()
            {
                let key = format!(
                    "{}\0{}\0{}",
                    dir.display(),
                    self.cfg.seedvc_ref_path,
                    self.cfg.rvc_ep
                );
                out.seedvc_dir = dir.to_string_lossy().into_owned();
                out.seedvc_ref = self.cfg.seedvc_ref_path.clone();
                out.svc_key = Some(key);
            }
        } else if self.cfg.meanvc_enable {
            let dir = self.meanvc_dir_path();
            if valid_meanvc2_dir(&dir)
                && !self.cfg.meanvc_ref_path.is_empty()
                && Path::new(&self.cfg.meanvc_ref_path).is_file()
            {
                let key = format!(
                    "{}\0{}\0{}\0{}\0{}",
                    dir.display(),
                    self.cfg.meanvc_ref_path,
                    self.cfg.meanvc_ref2_path,
                    self.cfg.meanvc_preset,
                    self.cfg.rvc_ep
                );
                out.meanvc_dir = dir.to_string_lossy().into_owned();
                out.meanvc_ref = self.cfg.meanvc_ref_path.clone();
                out.meanvc_ref2 = self.cfg.meanvc_ref2_path.clone();
                out.mvc_key = Some(key);
            }
        } else if self.cfg.rvc_enable {
            let (vec, fcpe) = self.rvc_base_paths();
            if valid_base_file(&vec)
                && !self.cfg.rvc_voice_path.is_empty()
                && Path::new(&self.cfg.rvc_voice_path).is_file()
            {
                let fcpe_s = if valid_base_file(&fcpe) {
                    fcpe.to_string_lossy().into_owned()
                } else {
                    String::new()
                };
                let key = format!(
                    "{}\0{}\0{}\0{}\0{}\0{}",
                    self.cfg.rvc_voice_path,
                    self.cfg.rvc_voice2_path,
                    vec.display(),
                    fcpe_s,
                    self.cfg.rvc_index_path,
                    self.cfg.rvc_ep
                );
                out.rvc_voice = self.cfg.rvc_voice_path.clone();
                out.rvc_voice2 = self.cfg.rvc_voice2_path.clone();
                out.rvc_vec = vec.to_string_lossy().into_owned();
                out.rvc_fcpe = fcpe_s;
                out.rvc_index = self.cfg.rvc_index_path.clone();
                out.rvc_key = Some(key);
            }
        } else if self.cfg.pcnsf_enable {
            let model = self.pcnsf_model_path();
            if valid_pcnsf_model(&model) {
                let key = format!("{}\0{}", model.display(), self.cfg.rvc_ep);
                out.pcnsf_model = model.to_string_lossy().into_owned();
                out.pcnsf_key = Some(key);
            }
        }
        out
    }

    pub(super) fn disarm_other_neural_engines(
        &mut self,
        rvc: bool,
        meanvc: bool,
        seedvc: bool,
        pcnsf: bool,
        flashsr: bool,
    ) {
        if rvc {
            if self.cfg.rvc_enable {
                self.cfg.rvc_enable = false;
                self.send_param("rvc_enable", 0.0);
            }
            if self.persona_lib.loaded_key.take().is_some() {
                if let Some(ref host) = self.engine {
                    host.rvc_unload();
                }
            }
        }
        if meanvc {
            if self.cfg.meanvc_enable {
                self.cfg.meanvc_enable = false;
                self.send_param("meanvc_enable", 0.0);
            }
            if self.persona_lib.mvc_loaded_key.take().is_some() {
                if let Some(ref host) = self.engine {
                    host.meanvc_unload();
                }
            }
        }
        if seedvc {
            if self.cfg.seedvc_enable {
                self.cfg.seedvc_enable = false;
                self.send_param("seedvc_enable", 0.0);
            }
            if self.persona_lib.svc_loaded_key.take().is_some() {
                if let Some(ref host) = self.engine {
                    host.seedvc_unload();
                }
            }
        }
        if pcnsf {
            if self.cfg.pcnsf_enable {
                self.cfg.pcnsf_enable = false;
                self.send_param("pcnsf_enable", 0.0);
            }
            if self.persona_lib.pcnsf_loaded_key.take().is_some() {
                if let Some(ref host) = self.engine {
                    host.pcnsf_unload();
                }
            }
            self.last_pcnsf_sub_state = -128;
        }
        if flashsr && self.cfg.neural_polish {
            self.cfg.neural_polish = false;
            self.send_param("neural_polish", 0.0);
        }
    }

    pub(super) fn mark_neural_mode_dirty(&mut self, win: &MainWindow) {
        self.send_param("target_hz", self.cfg.effective_engine_target_hz());
        if self.calib.active {
            win.global::<ModalState>()
                .set_cal_warn_text(SharedString::from(self.calib_warning_text()));
        }
        if !self.cfg.pcnsf_enable {
            self.reset_pcnsf_sub(win);
        }
        self.dirty.set(
            DirtyFlags::PARAMS
                | DirtyFlags::PROFILE
                | DirtyFlags::RVC
                | DirtyFlags::COACH
                | DirtyFlags::HUD
                | DirtyFlags::CHART_PITCH
                | DirtyFlags::CHART_CHAIN
                | DirtyFlags::CHART_STUDIO
                | DirtyFlags::OPTICAL_SCENE
                | DirtyFlags::STATUS_SNAP
                | DirtyFlags::CONFIG_SAVE,
        );
        self.commit(win);
    }

    // ========================================================================
    // 6-Second Self-Voice Reference Capture (for MeanVC2 & Seed-VC v2)
    // ========================================================================

    pub fn start_self_ref_capture(&mut self, win: &MainWindow) {
        if self.demo_mode {
            self.push_toast(
                win,
                "Self-voice reference recording is unavailable in demo mode",
                ToastTone::Muted,
                2600,
            );
            return;
        }
        if self.persona_lib.ref_rec_active {
            self.finish_self_ref_capture(win);
            return;
        }
        if self.lab.recording_active {
            self.push_toast(
                win,
                "Stop the active Test Lab recording first",
                ToastTone::Amber,
                2800,
            );
            return;
        }
        if self.engine.is_none() || !self.engine_state.is_live() {
            self.push_toast(
                win,
                "Press Start first to record a 6 s reference clip from your microphone",
                ToastTone::Amber,
                3200,
            );
            return;
        }
        if self.muted {
            self.push_toast(
                win,
                "Unmute your microphone before recording a 6 s reference clip",
                ToastTone::Amber,
                3200,
            );
            return;
        }
        let ref_dir = self.paths.record_dir.join("refs");
        let _ = fs::create_dir_all(&ref_dir);
        let stamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
        let wav_path = ref_dir.join(format!("self-ref-{stamp}.wav"));
        if let Some(ref host) = self.engine {
            host.record_start(&wav_path.to_string_lossy(), "");
        }
        self.persona_lib.ref_rec_active = true;
        self.persona_lib.ref_rec_target_engine = self.cfg.persona_engine.clamp(1, 2);
        self.persona_lib.ref_rec_end = Some(Instant::now() + Duration::from_secs(6));
        self.persona_lib.ref_rec_path = Some(wav_path);
        let per = win.global::<PersonaState>();
        per.set_ref_rec_active(true);
        per.set_ref_rec_btn_text("Stop & Save (6 s)".into());
        self.push_toast(
            win,
            "Recording 6 s reference clip — speak naturally now…",
            ToastTone::Accent,
            6000,
        );
        self.wake_ui();
    }

    pub fn finish_self_ref_capture(&mut self, win: &MainWindow) {
        if !self.persona_lib.ref_rec_active {
            return;
        }
        if let Some(ref host) = self.engine {
            host.record_stop();
        }
        self.persona_lib.ref_rec_active = false;
        self.persona_lib.ref_rec_end = None;
        let per = win.global::<PersonaState>();
        per.set_ref_rec_active(false);
        per.set_ref_rec_btn_text("Record 6 s Self".into());
        let target_eng = self.persona_lib.ref_rec_target_engine;
        let Some(path) = self.persona_lib.ref_rec_path.take() else {
            return;
        };
        if !path.is_file() || fs::metadata(&path).map(|m| m.len()).unwrap_or(0) < 4096 {
            let _ = fs::remove_file(&path);
            self.push_toast(
                win,
                "Reference capture was too short — please try again",
                ToastTone::Amber,
                3000,
            );
            return;
        }
        self.persona_lib.load_error = false;
        let ps = path.to_string_lossy().into_owned();
        if target_eng == 2 {
            self.cfg.seedvc_ref_path = ps;
            self.refresh_rvc_models(win);
            if self.cfg.seedvc_enable && self.engine_state.is_live() {
                self.ensure_seedvc_loaded_or_disarm(win, true);
            }
        } else {
            self.cfg.meanvc_ref_path = ps;
            self.refresh_rvc_models(win);
            if self.cfg.meanvc_enable && self.engine_state.is_live() {
                self.ensure_meanvc_loaded_or_disarm(win, true);
            }
        }
        self.mark_dirty();
        self.push_toast(
            win,
            "Saved 6 s reference clip and assigned it as target voice!",
            ToastTone::Green,
            3200,
        );
    }

    pub fn cancel_self_ref_capture(&mut self, win: &MainWindow) {
        if !self.persona_lib.ref_rec_active {
            return;
        }
        if let Some(ref host) = self.engine {
            host.record_stop();
        }
        self.persona_lib.ref_rec_active = false;
        self.persona_lib.ref_rec_end = None;
        let per = win.global::<PersonaState>();
        per.set_ref_rec_active(false);
        per.set_ref_rec_btn_text("Record 6 s Self".into());
        if let Some(p) = self.persona_lib.ref_rec_path.take() {
            let _ = fs::remove_file(&p);
        }
    }

    pub fn select_rvc_voice(&mut self, win: &MainWindow, idx: i32) -> bool {
        if idx < 0 || (idx as usize) >= self.persona_lib.voices.len() {
            return false;
        }
        let vp = self.persona_lib.voices[idx as usize]
            .to_string_lossy()
            .into_owned();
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
