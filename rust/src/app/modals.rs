//! Modal flows: Voice Calibration, First-Run Setup Wizard, 1-Click VB-Cable Setup,
//! Preset Share / JSON / Full Backup Import, Custom Accent Picker, and Diagnostics.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use serde_json::{json, Value};
use slint::{ComponentHandle, SharedString};

use crate::audio_sys::{
    active_virtual_mic_target, default_device_fresh, find_vbcable_sink, is_own_virtual_mic,
    set_default_source, virtual_mic_display_name,
};
use crate::charts::hex_to_hsv;
use crate::config::{
    import_full_profile, sanitize, virtual_mic_desc, DENOISE_GTCRN, IS_WIN, MODE_MASC, PITCH_AUTO,
    PRESET_KEYS,
};
use crate::integrations::build_diagnostics_report;
use crate::theme::parse_hex;
use crate::vbcable::{VbCableInstaller, VbCableOutcomeKind};

use super::core::{ActiveModal, ConfigUndoSnap, EngineState};
use super::state::{
    CalibState, DirtyFlags, FocusOp, StudioController, ToastTone, UiEvent, COACH_BANDS,
};
use super::{MainWindow, ModalState, StageState, SystemState};

impl StudioController {
    // ========================================================================
    // Calibration & Setup Wizard Helpers
    // ========================================================================

    pub fn calib_warning_text(&self) -> String {
        let mut parts = Vec::new();
        let pitch_paused = self.cfg.pitch_mode != PITCH_AUTO
            && !(self.cfg.rvc_enable && self.cfg.rvc_auto_pitch);
        if pitch_paused {
            parts.push(
                "Pitch learning paused — switch back to Auto · speech to finish calibration.",
            );
        }
        if !self.cfg.auto_formant {
            parts.push(
                "Timbre learning paused — enable 'Adapt to my voice' to learn vowel clusters.",
            );
        }
        parts.join(" ")
    }

    pub fn open_calibration(&mut self, win: &MainWindow) {
        if !self.engine_state.is_live() && !self.demo_mode {
            self.push_toast(
                win,
                "Start the voice changer first to calibrate your voice",
                ToastTone::Amber,
                3200,
            );
            return;
        }
        let cur_epoch = self.last_tel.relearn_epoch;

        if let Some(ref host) = self.engine {
            host.relearn();
        }
        self.calib = CalibState::begin_with_opts(
            &self.cfg,
            Some(&self.calib),
            cur_epoch,
            self.last_tel.noise_db,
            self.demo_mode,
            Instant::now(),
        );
        let ms = win.global::<ModalState>();
        ms.set_cal_phase_title(
            "Phase 1 of 2 — Room Noise Floor Check (stay quiet for 2 seconds…)".into(),
        );
        ms.set_cal_show_quiet(true);
        ms.set_cal_quiet_prog(0.0);
        ms.set_cal_warn_text(SharedString::from(self.calib_warning_text()));
        ms.set_cal_pitch_prog(0.0);
        ms.set_cal_pitch_pct("0%".into());
        ms.set_cal_vbins(0);
        ms.set_cal_summary(
            "Measuring ambient room floor… then read the sentence above in your normal speaking voice."
                .into(),
        );
        self.set_active_modal(win, ActiveModal::Calib);
        self.pending_win.queue_focus(FocusOp::FocusShortcuts);
        self.dirty.set(DirtyFlags::CHART_CALIB);
        self.sync_dirty(win);
        self.wake_ui();
    }

    pub fn open_setup_wizard(&mut self, win: &MainWindow) {
        self.open_setup_wizard_at_step(win, 0);
    }

    pub fn open_setup_wizard_at_step(&mut self, win: &MainWindow, step: i32) {
        let cur_mic_idx = if !self.cfg.input_device.is_empty() {
            self.sources
                .iter()
                .position(|d| d.name == self.cfg.input_device)
                .map(|i| i as i32)
                .unwrap_or(self.selected_mic_idx)
        } else {
            self.selected_mic_idx
        };
        let ms = win.global::<ModalState>();
        self.wiz_mic_idx = cur_mic_idx;
        ms.set_wiz_mic_idx(cur_mic_idx);
        self.refresh_devices_async(win, true);
        self.wiz_room_touched = false;
        ms.set_wiz_step(step.clamp(0, 3));
        // 3-state room choice: 0=Quiet(off), 1=Noisy(GTCRN), -1=Bark DSP active
        let rc = if self.cfg.denoise < 0.02 {
            0
        } else if self.cfg.denoise_mode == DENOISE_GTCRN {
            1
        } else {
            -1
        };
        self.wiz_room_choice = rc;
        ms.set_wiz_room_choice(rc);
        if IS_WIN && self.worker.is_some() && !self.demo_mode {
            // Paint immediately from cached state while `refresh_devices_async(win, true)` runs off-thread
            if self.vbcable_installer.as_ref().is_some_and(|i| i.is_running()) {
                self.refresh_wizard_vmic(win);
            } else {
                let present = !self.vbcable_missing;
                let vm = self.vmic_display.clone();
                self.apply_wizard_vmic_ui(win, present, &vm);
            }
        } else {
            self.refresh_wizard_vmic(win);
        }
        self.set_active_modal(win, ActiveModal::Wizard);
        self.pending_win.queue_focus(FocusOp::FocusShortcuts);
    }

    pub(super) fn apply_wizard_vmic_ui(&self, win: &MainWindow, present: bool, vm: &str) {
        let ms = win.global::<ModalState>();
        if IS_WIN {
            if present {
                ms.set_wiz_vmic_title(SharedString::from(format!(
                    "Virtual audio cable detected: {vm}"
                )));
                ms.set_wiz_vmic_color(self.pal.green.to_slint());
                ms.set_wiz_vmic_desc(
                    "Windows virtual routing is ready out of the box. You can also toggle 'Make it the system default mic while live' in System.".into(),
                );
            } else if self.vbcable_needs_reboot {
                ms.set_wiz_vmic_title(
                    "VB-Cable installed — restart Windows once to finalize".into(),
                );
                ms.set_wiz_vmic_color(self.pal.amber.to_slint());
                ms.set_wiz_vmic_desc(
                    "VB-Cable finished installing. Restart Windows once so Discord, VRChat, and N3K0 can see CABLE Input / Output, or click Re-check if you already restarted.".into(),
                );
            } else {
                ms.set_wiz_vmic_title("Virtual audio cable not found yet".into());
                ms.set_wiz_vmic_color(self.pal.amber.to_slint());
                ms.set_wiz_vmic_desc(
                    "Click 'Install VB-Cable (1-Click)' below to download the official verified VB-Cable driver from vb-audio.com and launch its installer. N3K0 automatically preserves your current Windows default speakers.".into(),
                );
            }
        } else {
            ms.set_wiz_vmic_title(SharedString::from(format!(
                "PipeWire virtual microphone ready: {vm}"
            )));
            ms.set_wiz_vmic_color(self.pal.green.to_slint());
            ms.set_wiz_vmic_desc(
                "On Linux (PipeWire), N3K0 creates its virtual microphone automatically the moment you go Live and safely detaches apps like VRChat before closing.".into(),
            );
        }
    }

    pub fn refresh_wizard_vmic(&mut self, win: &MainWindow) {
        let ms = win.global::<ModalState>();
        let sys = win.global::<SystemState>();
        let st = win.global::<StageState>();
        if self.demo_mode {
            let vm = virtual_mic_desc();
            self.vmic_display = vm.clone();
            self.vbcable_missing = false;
            sys.set_vbcable_missing(false);
            st.set_vmic_name(SharedString::from(vm.as_str()));
            self.apply_wizard_vmic_ui(win, true, &vm);
            return;
        }
        if IS_WIN {
            if self.vbcable_installer.as_ref().is_some_and(|i| i.is_running()) {
                ms.set_wiz_vmic_title("Installing VB-Cable…".into());
                ms.set_wiz_vmic_color(self.pal.accent_hi.to_slint());
                ms.set_wiz_vmic_desc(
                    "VB-Cable setup is in progress. Approve the Windows administrator prompt and follow the installer dialog — your default speakers will be preserved automatically.".into(),
                );
                return;
            }
            let present = !find_vbcable_sink(true).is_empty();
            let vm = virtual_mic_display_name(false);
            self.vmic_display = vm.clone();
            if present {
                self.vbcable_needs_reboot = false;
                if self.vbcable_last_outcome != Some(VbCableOutcomeKind::InstalledReady) {
                    sys.set_vbcable_status("".into());
                    sys.set_vbcable_progress(0.0);
                }
            }
            self.vbcable_missing = !self.demo_mode && !present;
            sys.set_vbcable_missing(self.vbcable_missing);
            st.set_vmic_name(SharedString::from(vm.as_str()));
            self.apply_wizard_vmic_ui(win, present, &vm);
        } else {
            let vm = virtual_mic_desc();
            self.vmic_display = vm.clone();
            self.vbcable_missing = false;
            sys.set_vbcable_missing(false);
            st.set_vmic_name(SharedString::from(vm.as_str()));
            self.apply_wizard_vmic_ui(win, true, &vm);
        }
    }

    pub fn start_vbcable_install(&mut self, win: &MainWindow) {
        if !IS_WIN || self.demo_mode {
            return;
        }
        if self.vbcable_installer.as_ref().is_some_and(|i| i.is_running()) {
            return;
        }
        self.vbcable_needs_reboot = false;
        self.vbcable_last_outcome = None;
        self.vbcable_setup_gen = self.vbcable_setup_gen.wrapping_add(1);
        let setup_gen = self.vbcable_setup_gen;
        let sys = win.global::<SystemState>();
        sys.set_vbcable_busy(true);
        sys.set_vbcable_progress(0.05);
        sys.set_vbcable_status("Preparing official VB-Cable download…".into());
        if self.active_modal == ActiveModal::Wizard {
            let ms = win.global::<ModalState>();
            ms.set_wiz_vmic_title("Installing VB-Cable…".into());
            ms.set_wiz_vmic_color(self.pal.accent_hi.to_slint());
            ms.set_wiz_vmic_desc(
                "Downloading and verifying VB-Cable from vb-audio.com. Approve the administrator prompt when it appears — N3K0 preserves your default speakers automatically.".into(),
            );
        }

        let tx_p = self.ui_tx.clone();
        let wake_p = self.ui_wake.clone();
        let tx_d = self.ui_tx.clone();
        let wake_d = self.ui_wake.clone();
        let inst = VbCableInstaller::start(
            Arc::new(move |pct, msg| {
                let _ = tx_p.send(UiEvent::VbCableSetupProgress {
                    setup_gen,
                    pct,
                    msg,
                });
                wake_p();
            }),
            Arc::new(move |outcome| {
                let _ = tx_d.send(UiEvent::VbCableSetupDone { setup_gen, outcome });
                wake_d();
            }),
        );
        self.vbcable_installer = Some(inst);
        self.wake_ui();
    }

    // ========================================================================
    // Preset Share / JSON / Backup Import Helpers
    // ========================================================================

    pub fn build_preset_share_payload(&self) -> Value {
        json!({
            "name": self.cfg.preset,
            "voice_mode": self.cfg.voice_mode,
            "pitch_mode": self.cfg.pitch_mode,
            "auto_formant": self.cfg.auto_formant,
            "params": self.cfg.preset_param_snapshot(),
        })
    }

    pub fn apply_imported_preset_payload(&mut self, win: &MainWindow, val: &Value) -> bool {
        let Some(Value::Object(pmap)) = val.get("params") else {
            return false;
        };
        if let Some(vm) = val.get("voice_mode").and_then(|v| v.as_i64()) {
            self.switch_voice_mode(win, vm as i32);
        }
        let before = ConfigUndoSnap::capture(&self.cfg);
        for (k, v) in pmap {
            // Strict allowlist to voice-shaping PRESET_KEYS (never hardware gain / monitor / gate!)
            if PRESET_KEYS.contains(&k.as_str()) {
                if let Some(fv) = v.as_f64() {
                    self.cfg.set_param(k, fv);
                }
            }
        }
        if let Some(pm) = val.get("pitch_mode").and_then(|v| v.as_i64()) {
            if (0..=2).contains(&pm) {
                self.cfg.pitch_mode = pm as i32;
            }
        }
        if let Some(af) = val.get("auto_formant").and_then(|v| v.as_bool()) {
            self.cfg.auto_formant = af;
        }
        let after = ConfigUndoSnap::capture(&self.cfg);
        self.push_undo_snapshot(before, after, win);
        self.push_all_params_to_engine();
        if self.calib.active {
            win.global::<ModalState>()
                .set_cal_warn_text(SharedString::from(self.calib_warning_text()));
        }
        self.set_custom_preset_sel(win, -1);
        self.dirty.set(DirtyFlags::ALL);
        self.sync_dirty(win);
        self.mark_dirty();
        true
    }

    pub fn import_preset_json_file(&mut self, win: &MainWindow, src: &Path) {
        const MAX_PRESET_BYTES: usize = 256 * 1024;
        let Ok(file) = fs::File::open(src) else {
            self.push_toast(
                win,
                "Preset JSON file is missing or cannot be opened",
                ToastTone::Red,
                3200,
            );
            return;
        };
        let meta_ok = file
            .metadata()
            .map(|m| m.is_file() && m.len() <= MAX_PRESET_BYTES as u64)
            .unwrap_or(false);
        if !meta_ok {
            self.push_toast(
                win,
                "Preset JSON file is not a regular file or exceeds 256 KiB limit",
                ToastTone::Red,
                3200,
            );
            return;
        }
        let mut raw = Vec::new();
        let read_ok = file
            .take((MAX_PRESET_BYTES + 1) as u64)
            .read_to_end(&mut raw)
            .is_ok_and(|n| n <= MAX_PRESET_BYTES);
        if !read_ok {
            self.push_toast(
                win,
                "Preset JSON file exceeds 256 KiB limit",
                ToastTone::Red,
                3200,
            );
            return;
        }
        if let Ok(txt) = String::from_utf8(raw) {
            if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                self.pending_win.queue_focus(FocusOp::CancelEditsAndRefocus);
                if self.apply_imported_preset_payload(win, &val) {
                    if self.active_modal == ActiveModal::Share {
                        self.set_active_modal(win, ActiveModal::None);
                    }
                    self.push_toast(win, "Imported preset JSON!", ToastTone::Green, 2800);
                    return;
                }
            }
        }
        self.push_toast(win, "Could not parse preset JSON", ToastTone::Red, 3000);
    }

    pub fn import_backup_file(&mut self, win: &MainWindow, src: &Path) {
        let Some(val) = import_full_profile(src) else {
            self.push_toast(win, "Invalid or corrupt backup file", ToastTone::Red, 3500);
            return;
        };
        self.pending_win.queue_focus(FocusOp::CancelEditsAndRefocus);
        let keep_in = self.cfg.input_device.clone();
        let keep_mon = self.cfg.monitor_device.clone();
        let keep_prev = self.cfg.prev_default_source.clone();
        let keep_v1 = self.cfg.rvc_voice_path.clone();
        let keep_v2 = self.cfg.rvc_voice2_path.clone();
        let keep_idx = self.cfg.rvc_index_path.clone();
        let keep_ws = self.cfg.last_workspace;
        let keep_compact = self.cfg.compact_mode;
        let prev_ll = self.cfg.low_latency;
        let prev_aec = self.cfg.echo_cancel;
        let prev_def_mic = self.cfg.set_default_mic;
        let prev_hotkeys = self.cfg.hotkeys.clone();

        let restored = sanitize(Some(&val));
        if restored.simple_mode && keep_ws == 3 && self.coach.active {
            self.finish_coach_session(win);
        }
        self.cfg = restored;
        self.cfg.input_device = keep_in;
        self.cfg.monitor_device = keep_mon;
        self.cfg.prev_default_source = keep_prev;
        self.cfg.rvc_voice_path = keep_v1;
        self.cfg.rvc_voice2_path = keep_v2;
        self.cfg.rvc_index_path = keep_idx;
        self.cfg.last_workspace = keep_ws;
        self.cfg.compact_mode = keep_compact;
        if self.cfg.simple_mode && (self.cfg.last_workspace == 1 || self.cfg.last_workspace == 3) {
            self.cfg.last_workspace = 0;
        }
        if self.cfg.hud_pos.len() == 2 {
            self.hud_pos = (self.cfg.hud_pos[0], self.cfg.hud_pos[1]);
        }
        if !self.coach.active {
            self.coach.goal_idx = if self.cfg.voice_mode == MODE_MASC { 2 } else { 0 };
            self.coach_pitch_graph.target_band = Some((
                COACH_BANDS[self.coach.goal_idx].0,
                COACH_BANDS[self.coach.goal_idx].1,
            ));
        }

        self.undo.clear();
        self.sync_undo_buttons(win);
        self.set_custom_preset_sel(win, -1);
        self.rvc_load_error = false;
        self.apply_theme(win);
        self.refresh_rvc_models(win);

        let want_api = self.cfg.ws_enable;
        let want_api_port = self.cfg.ws_port;
        self.toggle_api(win, want_api, want_api_port);
        let want_osc = self.cfg.osc_enable;
        let want_osc_port = self.cfg.osc_port;
        self.toggle_osc(win, want_osc, want_osc_port);

        if self.cfg.tray && self.tray.is_none() {
            self.start_tray();
        } else if !self.cfg.tray {
            if let Some(mut tr) = self.tray.take() {
                tr.stop();
            }
        }

        if self.cfg.global_hotkeys {
            if self.hotkeys.is_some() && self.cfg.hotkeys != prev_hotkeys {
                if let Some(mut hk) = self.hotkeys.take() {
                    hk.stop();
                }
            }
            if self.hotkeys.is_none() {
                self.start_hotkeys();
                if self.hotkeys.is_none() {
                    self.cfg.global_hotkeys = false;
                }
            }
        } else if let Some(mut hk) = self.hotkeys.take() {
            hk.stop();
        }

        if self.cfg.hud_visible != self.hud_is_open() {
            self.toggle_hud(win);
        } else if self.hud_win.is_some() {
            let clamped = super::clamp_pos_to_monitors(win, self.hud_pos, 462, 76);
            self.hud_pos = clamped;
            self.pending_win.queue_reposition_hud(clamped.0, clamped.1);
            self.apply_hud_clickthrough();
        }

        if matches!(
            self.engine_state,
            EngineState::Live | EngineState::Reconnecting
        ) && self.cfg.set_default_mic != prev_def_mic
        {
            if self.cfg.set_default_mic && self.engine_state.is_live() {
                let target = active_virtual_mic_target();
                if !target.is_empty() {
                    let cur = default_device_fresh("sources");
                    if !cur.is_empty() && !is_own_virtual_mic(&cur) {
                        self.default_mic_guard.record_original(&cur);
                        self.cfg.prev_default_source = cur;
                        self.mark_dirty();
                        self.flush_save(true);
                    }
                    if set_default_source(&target).is_ok() {
                        self.prev_default_restored = false;
                        let saved = self.valid_prev_default_source();
                        self.sync_worker_saved_default(Some(saved));
                    }
                }
            } else if !self.cfg.set_default_mic {
                self.restore_default_source_if_needed();
            }
        }

        if self.calib.active {
            self.calib.active = false;
            if self.active_modal == ActiveModal::Calib {
                self.set_active_modal(win, ActiveModal::None);
                self.pending_win.queue_focus(FocusOp::FocusShortcuts);
            }
        }
        self.dirty.set(DirtyFlags::ALL);
        self.sync_dirty(win);
        let active_or_booting = self.engine.is_some()
            || self.engine_state == EngineState::Starting
            || self.reconnect.active;
        if active_or_booting
            && (self.cfg.low_latency != prev_ll || self.cfg.echo_cancel != prev_aec)
        {
            self.restart_engine_if_live(win);
        } else {
            self.push_all_params_to_engine();
            if self.cfg.rvc_enable && self.engine_state.is_live() {
                self.ensure_rvc_loaded_or_disarm(win, true);
            }
        }
        self.refresh_status_snapshot();
        self.mark_dirty();
        self.flush_save(true);
        self.push_toast(
            win,
            "Restored settings & custom presets from backup!",
            ToastTone::Green,
            3000,
        );
    }

    pub fn open_accent_picker(&mut self, win: &MainWindow, mode: i32) {
        self.accent_edit_mode = mode;
        let hex = if mode == MODE_MASC {
            self.cfg.custom_accent_masc.clone()
        } else {
            self.cfg.custom_accent_fem.clone()
        };
        self.accent_staged_hex = hex.clone();
        self.accent_hsv = hex_to_hsv(&hex);
        let ms = win.global::<ModalState>();
        ms.set_accent_h(self.accent_hsv.0);
        ms.set_accent_s(self.accent_hsv.1);
        ms.set_accent_v(self.accent_hsv.2);
        ms.set_accent_modal_title(SharedString::from(if mode == MODE_MASC {
            "Pick Masculine Custom Accent"
        } else {
            "Pick Feminine Custom Accent"
        }));
        ms.set_accent_hex_input(SharedString::from(hex.as_str()));
        if let Some(col) = parse_hex(&hex) {
            ms.set_accent_preview_color(col.to_slint());
        }
        self.set_active_modal(win, ActiveModal::Accent);
        self.dirty.set(DirtyFlags::CHART_ACCENT);
        self.sync_dirty(win);
    }

    pub fn open_diagnostics(&mut self, win: &MainWindow) {
        self.flush_save(true);
        let rep = build_diagnostics_report(
            &self.paths,
            &self.cfg,
            self.engine_state.as_str(),
            &self.last_tel,
            &self.connected_apps,
            &self.warnings_log,
        );
        self.set_diag_report(win, rep);
        win.global::<ModalState>().set_diag_copied(false);
        self.set_active_modal(win, ActiveModal::Diag);
        self.pending_win.queue_focus(FocusOp::FocusShortcuts);
    }
}
