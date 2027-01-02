// SPDX-License-Identifier: GPL-3.0-or-later
//! Live engine lifecycle (Tier 0 Standalone + Tier 1/2 UID 2000 Bridge), preset & voice-mode
//! profile management, FlashSR <-> Persona mutual exclusion, and Test Lab preview muting.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use slint::ComponentHandle;

use crate::config::{preset_by_name, CoachSession, ModeProfile, MODE_FEM, MODE_MASC};
use crate::domain::coach::{COACH_BANDS, COACH_HISTORY_CAP, COACH_PB_MIN_PCT};
use crate::domain::optical_sync::{build_runtime_engine_params, RuntimeParamOverrides};
use crate::engine_ffi::{EngineHost, FullTelemetry, HostStartConfig, ParamId};
use crate::engine_transport::{EngineTransport, LocalEngineTransport};
use crate::jni_bridge::{self, BridgeEngineTransport};
use crate::motion::tokens;
use crate::{
    MobileCalib, MobileCoach, MobileLab, MobileOptical, MobileShell, MobileStudio, MobileWindow,
};

use super::state::MobileCtrl;

/// Pure SSOT mapping from Voice Mode to default Voice Coach target band index (0=Fem, 2=Masc).
pub(crate) fn coach_goal_for_voice_mode(voice_mode: i32) -> usize {
    if voice_mode == MODE_MASC { 2 } else { 0 }
}

/// Pure guard: only supply RVC ONNX model paths to C11 when Persona Mode is actually enabled,
/// preventing 378 MB ContentVec + voice loads in Pure DSP / Hybrid FlashSR sessions.
pub(crate) fn resolve_rvc_paths_for_run(
    rvc_enable: bool,
    voice: &str,
    voice2: &str,
    vec_path: &str,
    index: &str,
) -> (String, String, String, String) {
    if rvc_enable {
        (
            voice.to_string(),
            voice2.to_string(),
            vec_path.to_string(),
            index.to_string(),
        )
    } else {
        (String::new(), String::new(), String::new(), String::new())
    }
}

/// Pure validation helper before arming Persona / Neural Mode.
pub(crate) fn validate_persona_activation(
    has_contentvec: bool,
    voice_path: &str,
    voice_exists: bool,
) -> Result<(), &'static str> {
    if !has_contentvec {
        return Err("Install ContentVec v2 in the Persona tab first to enable Persona Mode");
    }
    if voice_path.is_empty() || !voice_exists {
        return Err("Import or select an RVC v2 .onnx voice in the Persona tab first");
    }
    Ok(())
}

impl MobileCtrl {
    pub(crate) fn build_engine_params(&self) -> Vec<(String, f64)> {
        build_runtime_engine_params(
            &self.cfg,
            RuntimeParamOverrides {
                bypass: self.effective_bypass(),
                mute: self.effective_mute(),
                spectrum: self.active_tab == 1 && !self.paused,
                mon_enable: self.monitor_on && self.headphones_connected,
                mon_gain_db: self.cfg.mon_gain,
                bt_sco_active: self.bt_sco_active,
                thermal_stepped_down: self.thermal_stepped_down,
                force_target_hz: None,
            },
        )
    }

    pub(crate) fn send_param(&self, id: ParamId, val: f64) {
        if let Some(ref tr) = self.transport {
            tr.set_param_id(id, val);
        }
    }

    pub(crate) fn push_all_params_to_engine(&self) {
        if let Some(ref tr) = self.transport {
            let batch: Vec<(ParamId, f64)> = self
                .build_engine_params()
                .into_iter()
                .filter_map(|(k, v)| ParamId::from_key(&k).map(|id| (id, v)))
                .collect();
            tr.set_params_batch(&batch);
        }
    }

    pub(crate) fn load_rvc_into_transport(&mut self) {
        if self.thermal_stepped_down
            || self.cfg.rvc_voice_path.is_empty()
            || self.resolve_contentvec_path().is_none()
        {
            return;
        }
        let vec_path = self.contentvec_path_string();
        if let Some(ref tr) = self.transport {
            self.rvc_load_req_at = Some(Instant::now());
            tr.rvc_load(
                &self.cfg.rvc_voice_path,
                &self.cfg.rvc_voice2_path,
                &vec_path,
                "",
                &self.cfg.rvc_index_path,
            );
        }
    }

    pub(crate) fn set_engine_mode(&mut self, win: &MobileWindow, mode: i32) {
        let was_rvc = self.cfg.rvc_enable;
        self.cfg.pcnsf_enable = false;
        self.cfg.meanvc_enable = false;
        self.cfg.seedvc_enable = false;
        match mode {
            0 => {
                self.cfg.neural_polish = false;
                self.cfg.rvc_enable = false;
            }
            1 => {
                self.cfg.neural_polish = true;
                self.cfg.rvc_enable = false;
            }
            2 => {
                let has_vec = self.resolve_contentvec_path().is_some();
                let voice_ok = !self.cfg.rvc_voice_path.is_empty()
                    && Path::new(&self.cfg.rvc_voice_path).is_file();
                if let Err(msg) =
                    validate_persona_activation(has_vec, &self.cfg.rvc_voice_path, voice_ok)
                {
                    self.cfg.rvc_enable = false;
                    self.sync_shell(win);
                    self.set_active_tab(win, 2);
                    self.show_toast(win, "warn", msg);
                    return;
                }
                self.cfg.neural_polish = false;
                self.cfg.rvc_enable = true;
            }
            _ => {}
        }
        self.sync_pitch_chart_target();
        self.push_all_params_to_engine();
        if self.cfg.rvc_enable {
            if self.thermal_stepped_down {
                self.show_toast(
                    win,
                    "warn",
                    "Persona queued — paused while device thermal protection is active",
                );
            } else {
                self.load_rvc_into_transport();
            }
        } else if was_rvc {
            if let Some(ref tr) = self.transport {
                tr.rvc_unload();
            }
        }
        self.mark_cfg_dirty();
        self.sync_shell(win);
        self.sync_foreground_notification();
    }

    pub(crate) fn switch_voice_mode(&mut self, win: &MobileWindow, next_mode: i32) {
        let next = if next_mode == MODE_MASC {
            MODE_MASC
        } else {
            MODE_FEM
        };
        if next == self.cfg.voice_mode {
            return;
        }
        let old_key = if self.cfg.voice_mode == MODE_MASC { "1" } else { "0" };
        let new_key = if next == MODE_MASC { "1" } else { "0" };
        self.cfg
            .mode_profiles
            .insert(old_key.to_string(), ModeProfile::capture(&self.cfg).to_json());
        self.cfg.voice_mode = next;
        if let Some(saved) = self
            .cfg
            .mode_profiles
            .get(new_key)
            .and_then(ModeProfile::from_json)
        {
            if let Some(p) = saved.preset {
                self.cfg.preset = p;
            }
            if let Some(pm) = saved.pitch_mode {
                self.cfg.pitch_mode = pm.as_i32();
            }
            if let Some(af) = saved.auto_formant {
                self.cfg.auto_formant = af;
            }
            if let Some(ac) = saved.auto_cep {
                self.cfg.auto_cep = ac;
            }
            for (k, v) in saved.params {
                self.cfg.set_param(&k, v);
            }
        } else {
            let p = preset_by_name(next, &self.cfg.preset);
            self.cfg.preset = p.name.to_string();
            self.cfg.apply_preset_def(p);
        }
        self.eq_chart.gains = [
            self.cfg.body,
            self.cfg.eq_pres,
            self.cfg.eq_sib,
            self.cfg.eq_air,
        ];
        self.sync_pitch_chart_target();
        self.sync_coach_goal_for_voice_mode();
        self.apply_theme(win);
        self.push_all_params_to_engine();
        self.mark_cfg_dirty();
        self.sync_shell(win);
        self.sync_foreground_notification();
    }

    pub(crate) fn apply_preset(&mut self, win: &MobileWindow, name: &str) {
        let p = preset_by_name(self.cfg.voice_mode, name);
        self.cfg.preset = p.name.to_string();
        self.cfg.apply_preset_def(p);
        self.eq_chart.gains = [
            self.cfg.body,
            self.cfg.eq_pres,
            self.cfg.eq_sib,
            self.cfg.eq_air,
        ];
        self.sync_pitch_chart_target();
        self.push_all_params_to_engine();
        self.mark_cfg_dirty();
        self.sync_shell(win);
        self.sync_foreground_notification();
    }

    pub(crate) fn start_live(&mut self, win: &MobileWindow) {
        if self.live {
            return;
        }
        if !self.routing.bridge_connected && !jni_bridge::has_record_permission() {
            self.pending_live_after_perm = true;
            jni_bridge::request_record_permission();
            return;
        }
        let sh = win.global::<MobileShell>();
        sh.set_engine_state("starting".into());

        let params = self.build_engine_params();
        let vec_path = self.contentvec_path_string();
        let started: Result<Box<dyn EngineTransport>, String> = if self.routing.bridge_connected {
            BridgeEngineTransport::start_remote(
                self.cfg.low_latency,
                self.cfg.echo_cancel,
                self.cfg.f0_est,
                self.cfg.timbre_est,
                self.cfg.h12_est.unwrap_or(f64::NAN),
                self.cfg.profile_conf,
                &params,
            )
            .map(|b| Box::new(b) as Box<dyn EngineTransport>)
        } else {
            let (rvc_voice, rvc_voice2, rvc_vec, rvc_index) = resolve_rvc_paths_for_run(
                self.cfg.rvc_enable
                    && !self.thermal_stepped_down
                    && self.resolve_contentvec_path().is_some(),
                &self.cfg.rvc_voice_path,
                &self.cfg.rvc_voice2_path,
                &vec_path,
                &self.cfg.rvc_index_path,
            );
            let hcfg = HostStartConfig {
                in_dev: "default".into(),
                out_dev: "standalone".into(),
                mon_dev: "default".into(),
                low_latency: self.cfg.low_latency,
                echo_cancel: self.cfg.echo_cancel,
                f0_init: self.cfg.f0_est,
                timbre_init: self.cfg.timbre_est,
                h12_init: self.cfg.h12_est,
                conf_init: self.cfg.profile_conf,
                rvc_voice,
                rvc_voice2,
                rvc_vec,
                rvc_fcpe: String::new(),
                rvc_index,
                params,
                ..Default::default()
            };
            EngineHost::start(&hcfg)
                .map(|h| Box::new(LocalEngineTransport::new(Arc::new(h))) as Box<dyn EngineTransport>)
        };

        self.finish_start_live_result(win, started);
    }

    pub(crate) fn finish_start_live_result(
        &mut self,
        win: &MobileWindow,
        started: Result<Box<dyn EngineTransport>, String>,
    ) {
        let sh = win.global::<MobileShell>();
        match started {
            Ok(tr) => {
                self.transport = Some(tr);
                if self.routing.bridge_connected
                    && self.cfg.rvc_enable
                    && !self.thermal_stepped_down
                    && !self.cfg.rvc_voice_path.is_empty()
                {
                    self.load_rvc_into_transport();
                } else if !self.routing.bridge_connected
                    && self.cfg.rvc_enable
                    && !self.thermal_stepped_down
                {
                    self.rvc_load_req_at = Some(Instant::now());
                }
                self.live = true;
                self.mark_charts_dirty();
                self.last_tel = FullTelemetry::default();
                self.motion.snap_error_alert(false);
                if !self.routing.bridge_connected && self.headphones_connected && !self.monitor_on {
                    self.monitor_on = true;
                    super::state::update_recreated_state(|st| st.monitor_on = true);
                    self.send_param(ParamId::MonEnable, 1.0);
                }
                self.sync_shell(win);
                self.sync_foreground_notification();
                let mode_msg = if self.routing.bridge_connected {
                    "Virtual Mic LIVE for Discord & target apps"
                } else if self.headphones_connected {
                    "Standalone Live Monitor active on headphones"
                } else {
                    "Live processing active (plug in headphones to monitor)"
                };
                self.show_toast(win, "ok", mode_msg);
            }
            Err(err) => {
                self.live = false;
                self.transport = None;
                self.monitor_on = false;
                super::state::update_recreated_state(|st| st.monitor_on = false);
                self.last_tel = FullTelemetry::default();
                self.motion.set_error_alert(true);
                self.sync_shell(win);
                sh.set_engine_state("error".into());
                self.sync_foreground_notification();
                self.show_toast(win, "err", &err);
            }
        }
    }

    /// Re-attaches Rust UI state and ashmem telemetry to a live UID 2000 bridge session
    /// preserved across Activity recreation (e.g. rotation or OS background reclamation).
    pub(crate) fn reattach_preserved_bridge(&mut self, win: &MobileWindow) -> bool {
        if self.live || !self.routing.bridge_connected {
            return false;
        }
        if !jni_bridge::has_preserved_live_bridge_session() {
            return false;
        }
        let res = BridgeEngineTransport::reattach_remote()
            .map(|tr| Box::new(tr) as Box<dyn EngineTransport>);
        self.finish_reattach_result(win, res)
    }

    pub(crate) fn finish_reattach_result(
        &mut self,
        win: &MobileWindow,
        res: Result<Box<dyn EngineTransport>, String>,
    ) -> bool {
        match res {
            Ok(tr) => {
                self.transport = Some(tr);
                self.live = true;
                self.bypassed = jni_bridge::last_bypassed_state();
                self.muted = jni_bridge::last_muted_state();
                let saved_mon = super::state::snapshot_recreated_state().monitor_on;
                self.monitor_on = saved_mon && self.headphones_connected;
                self.send_param(ParamId::MonEnable, if self.monitor_on { 1.0 } else { 0.0 });
                self.last_tel = FullTelemetry::default();
                self.motion.snap_error_alert(false);
                self.mark_charts_dirty();
                self.sync_shell(win);
                self.sync_foreground_notification();
                true
            }
            Err(err) => {
                log::warn!("Preserved bridge reattach declined: {err}");
                self.live = false;
                self.transport = None;
                // Stop any unattachable remote engine and synchronize Kotlin FGS/bridge state
                // so a stale preserved session can never linger after a failed reattach.
                jni_bridge::bridge_stop_engine();
                self.sync_shell(win);
                self.sync_foreground_notification();
                false
            }
        }
    }

    pub(crate) fn finish_coach_session(&mut self, win: &MobileWindow) {
        if !self.coach_active {
            return;
        }
        self.coach_active = false;
        self.coach_last_tel_at = None;
        if self.coach_forced_bypass {
            self.coach_forced_bypass = false;
        }
        let secs = self
            .coach_start
            .take()
            .map(|t| t.elapsed().as_secs() as u32)
            .unwrap_or(0);
        // Require >= 5 voiced frames (parity with Desktop Voice Coach!)
        if self.coach_voiced >= 5 {
            let pct = 100.0 * (self.coach_in_zone as f64) / (self.coach_voiced as f64);
            let avg = self.coach_f0_sum / (self.coach_voiced as f64);
            let goal_name = COACH_BANDS[self.coach_goal].2.to_string();
            let avg_vtl = self.last_tel.timbre_est.round();
            let prev_best = self
                .cfg
                .coach_history
                .iter()
                .map(|h| h.in_zone_pct)
                .fold(0.0_f64, f64::max);
            let is_pb = pct > prev_best && pct >= COACH_PB_MIN_PCT;
            self.cfg.coach_history.push(CoachSession {
                date: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
                goal: goal_name,
                in_zone_pct: (pct * 10.0).round() / 10.0,
                avg_f0: (avg * 10.0).round() / 10.0,
                avg_vtl,
                seconds: secs.max(1),
            });
            if self.cfg.coach_history.len() > COACH_HISTORY_CAP {
                let drop_n = self.cfg.coach_history.len() - COACH_HISTORY_CAP;
                self.cfg.coach_history.drain(0..drop_n);
            }
            self.motion.trigger_star_comet(
                [0.50, 0.54],
                [0.72, 0.16],
                if is_pb {
                    tokens::GOLD_DARK
                } else {
                    tokens::FEM_B_DARK
                },
            );
            if is_pb {
                self.motion.trigger_gold_milestone([0.50, 0.35]);
                self.show_toast(
                    win,
                    "ok",
                    &format!("New Personal Best: {pct:.0}% in target zone!"),
                );
            }
            self.mark_cfg_dirty();
        }
        self.coach_streak_s = 0.0;
        self.motion.set_gold_streak(false);
        win.global::<MobileOptical>().set_gold_streak_active(false);
        win.global::<MobileCoach>().set_active(false);
        self.push_all_params_to_engine();
        self.sync_shell(win);
        self.sync_foreground_notification();
    }

    pub(crate) fn stop_live(&mut self, win: &MobileWindow) {
        self.stop_live_inner(win, true, false);
    }

    /// Detaches an active UID 2000 bridge transport without stopping the remote audio session
    /// or Foreground Service (used on Activity recreation or OS background reclamation).
    /// Cleanly terminates any active remote Test Lab recording, Coach practice session
    /// (releasing Auto A/B Bypass & syncing Kotlin foreground state), and in-progress calibration
    /// so no unowned remote state leaks across recreation!
    pub(crate) fn detach_bridge_for_recreate(&mut self, win: &MobileWindow) {
        if self.lab_recording {
            if let Some(ref tr) = self.transport {
                tr.record_stop();
            }
            self.lab_recording = false;
            win.global::<MobileLab>().set_recording(false);
        }
        if self.coach_active {
            self.finish_coach_session(win);
        }
        if self.calib_phase == 1 || self.calib_started_relearn {
            let had_relearn = self.calib_started_relearn;
            self.calib_phase = 0;
            self.calib_start = None;
            self.calib_started_relearn = false;
            win.global::<MobileCalib>().set_phase(0);
            if had_relearn {
                self.cfg.f0_est = self.calib_prev_f0;
                self.cfg.timbre_est = self.calib_prev_vtl;
                self.cfg.h12_est = self.calib_prev_h12;
                self.cfg.profile_conf = self.calib_prev_conf;
                self.mark_cfg_dirty();
                if let Some(ref tr) = self.transport {
                    tr.relearn();
                }
            }
        }
        if self.routing.bridge_connected {
            if let Some(tr) = self.transport.take() {
                tr.detach_without_stopping();
            }
            self.live = false;
        } else if let Some(tr) = self.transport.take() {
            tr.stop();
            self.live = false;
        }
    }

    fn stop_live_inner(&mut self, win: &MobileWindow, save_coach: bool, keep_fgs: bool) {
        if save_coach && self.coach_active {
            self.finish_coach_session(win);
        }
        if let Some(tr) = self.transport.take() {
            tr.stop();
        }
        self.live = false;
        self.rvc_load_req_at = None;
        self.lab_recording = false;
        self.lab_muted_live_for_preview = false;
        self.bt_sco_active = false;
        self.coach_active = false;
        self.coach_forced_bypass = false;
        self.coach_start = None;
        self.coach_last_tel_at = None;
        self.coach_streak_s = 0.0;
        win.global::<MobileCoach>().set_active(false);
        if self.calib_phase == 1 || self.calib_started_relearn {
            let had_relearn = self.calib_started_relearn;
            self.calib_phase = 0;
            self.calib_start = None;
            self.calib_started_relearn = false;
            win.global::<MobileCalib>().set_phase(0);
            if had_relearn {
                self.cfg.f0_est = self.calib_prev_f0;
                self.cfg.timbre_est = self.calib_prev_vtl;
                self.cfg.h12_est = self.calib_prev_h12;
                self.cfg.profile_conf = self.calib_prev_conf;
                self.mark_cfg_dirty();
            }
        }
        self.motion.set_voice_telemetry(false, -90.0, 0.0, false);
        self.motion.set_gold_streak(false);
        self.pitch_chart.live = false;
        self.coach_chart.live = false;
        self.last_tel = FullTelemetry::default();
        self.mark_charts_dirty();
        win.global::<MobileStudio>().set_weight_text("waiting…".into());
        win.global::<MobileLab>().set_recording(false);
        let sh = win.global::<MobileShell>();
        sh.set_capture_silenced(false);
        sh.set_latency_text("Ready".into());
        let opt = win.global::<MobileOptical>();
        opt.set_hero_hz("— Hz".into());
        opt.set_hero_delta("+0.0 st · 1.00×".into());
        opt.set_hero_vowel("listening…".into());
        opt.set_input_level(0.0);
        opt.set_output_level(0.0);
        opt.set_input_db_text("-∞ dB".into());
        opt.set_output_db_text("-∞ dB".into());
        opt.set_voice_active(false);
        opt.set_gold_streak_active(false);
        self.sync_shell(win);
        if !keep_fgs {
            self.sync_foreground_notification();
        }
    }

    pub(crate) fn restart_live_preserving_coach(&mut self, win: &MobileWindow) {
        if !self.live {
            return;
        }
        let prev_coach_active = self.coach_active;
        let prev_coach_start = self.coach_start;
        let prev_coach_streak = self.coach_streak_s;
        let prev_forced_bypass = self.coach_forced_bypass;
        // Keep the Foreground Service alive across hot-restart so background restarts on
        // Android 12-16 never hit ForegroundServiceStartNotAllowedException!
        self.stop_live_inner(win, false, true);
        self.start_live(win);
        if !self.live {
            self.sync_foreground_notification();
            return;
        }
        if prev_coach_active {
            self.coach_active = true;
            self.coach_start = prev_coach_start;
            self.coach_streak_s = prev_coach_streak;
            self.coach_forced_bypass = prev_forced_bypass;
            self.coach_last_tel_at = Some(Instant::now());
            self.coach_chart.live = true;
            self.mark_charts_dirty();
            self.send_param(ParamId::Bypass, if self.effective_bypass() { 1.0 } else { 0.0 });
            win.global::<MobileCoach>().set_active(true);
            self.sync_foreground_notification();
        }
    }

    /// Commits a finished calibration result and restarts the live transport without letting
    /// `stop_live_inner()` roll the newly calibrated baseline back to `calib_prev_*`.
    pub(crate) fn apply_calibration_result(&mut self, win: &MobileWindow) {
        let valid = self.calib_f0_res > 50.0;
        let was_live = self.live;
        if valid {
            self.cfg.f0_est = (self.calib_f0_res * 10.0).round() / 10.0;
            if self.calib_vtl_res > 500.0 {
                self.cfg.timbre_est = self.calib_vtl_res.round();
            }
            if let Some(h12) = self.calib_h12_res {
                self.cfg.h12_est = Some(h12);
            }
            self.cfg.profile_conf = 1.0;
            self.mark_cfg_dirty();
            // Clear rollback state BEFORE stopping/restarting live transport so `stop_live_inner()`
            // cannot overwrite the freshly applied baseline with `calib_prev_*`!
            self.calib_started_relearn = false;
            self.calib_phase = 0;
            self.calib_start = None;
            if was_live {
                self.restart_live_preserving_coach(win);
            }
        }
        let restart_failed = valid && was_live && !self.live;
        if !restart_failed {
            self.calib_phase = 0;
            self.calib_start = None;
            self.calib_started_relearn = false;
            self.set_active_modal(win, "");
            self.sync_shell(win);
            if valid {
                self.show_toast(win, "ok", "Voice baseline calibrated & applied!");
            } else {
                self.show_toast(win, "warn", "Calibration incomplete — no baseline applied");
            }
        } else {
            self.calib_phase = 3;
            self.set_active_modal(win, "");
        }
    }

    pub(crate) fn pause_live_output_for_preview(&mut self, pause: bool) {
        if self.lab_muted_live_for_preview == pause {
            return;
        }
        self.lab_muted_live_for_preview = pause;
        self.send_param(ParamId::Mute, if self.effective_mute() { 1.0 } else { 0.0 });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coach_goal_tracks_voice_mode_ssot() {
        assert_eq!(coach_goal_for_voice_mode(MODE_FEM), 0);
        assert_eq!(coach_goal_for_voice_mode(MODE_MASC), 2);
    }

    #[test]
    fn resolve_rvc_paths_skips_models_when_persona_disabled() {
        let off = resolve_rvc_paths_for_run(
            false,
            "/data/voices/a.onnx",
            "/data/voices/b.onnx",
            "/data/rvc/vec-768-layer-12.onnx",
            "/data/voices/a.index",
        );
        assert_eq!(off, (String::new(), String::new(), String::new(), String::new()));

        let on = resolve_rvc_paths_for_run(
            true,
            "/data/voices/a.onnx",
            "/data/voices/b.onnx",
            "/data/rvc/vec-768-layer-12.onnx",
            "/data/voices/a.index",
        );
        assert_eq!(on.0, "/data/voices/a.onnx");
        assert_eq!(on.1, "/data/voices/b.onnx");
        assert_eq!(on.2, "/data/rvc/vec-768-layer-12.onnx");
        assert_eq!(on.3, "/data/voices/a.index");
    }

    #[test]
    fn validate_persona_activation_requires_contentvec_and_existing_voice() {
        assert!(validate_persona_activation(false, "/data/v.onnx", true).is_err());
        assert!(validate_persona_activation(true, "", true).is_err());
        assert!(validate_persona_activation(true, "/data/missing.onnx", false).is_err());
        assert!(validate_persona_activation(true, "/data/v.onnx", true).is_ok());
    }

    #[test]
    fn attach_shm_fd_rejects_invalid_fd() {
        assert!(crate::jni_bridge::attach_shm_fd(-1).is_err());
    }

    #[test]
    fn recreated_mobile_state_roundtrips_focus_monitor_teleprompter_and_passage() {
        use super::super::state::{
            clear_recreated_state, snapshot_recreated_state, update_recreated_state,
        };
        clear_recreated_state();
        update_recreated_state(|st| {
            st.focus_mode = true;
            st.teleprompter = true;
            st.coach_passage = 2;
            st.monitor_on = true;
        });
        let snap = snapshot_recreated_state();
        assert!(snap.focus_mode);
        assert!(snap.teleprompter);
        assert_eq!(snap.coach_passage, 2);
        assert!(snap.monitor_on);
        clear_recreated_state();
        assert_eq!(snapshot_recreated_state().coach_passage, 0);
        assert!(!snapshot_recreated_state().focus_mode);
        assert!(!snapshot_recreated_state().monitor_on);
    }

    #[cfg(not(target_os = "android"))]
    fn with_headless_mobile_window<
        F: FnOnce(&MobileWindow, &std::rc::Rc<slint::platform::software_renderer::MinimalSoftwareWindow>),
    >(
        f: F,
    ) {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::sync::Mutex;
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        use slint::platform::{Platform, WindowAdapter};

        static UI_TEST_LOCK: Mutex<()> = Mutex::new(());
        thread_local! {
            static LAST_SW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
        }

        struct HeadlessSwPlatform;
        impl Platform for HeadlessSwPlatform {
            fn create_window_adapter(
                &self,
            ) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                let sw = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
                LAST_SW.with(|cell| *cell.borrow_mut() = Some(sw.clone()));
                Ok(sw)
            }
        }

        let _guard = UI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = slint::platform::set_platform(Box::new(HeadlessSwPlatform));
        let win = MobileWindow::new().expect("MobileWindow::new");
        let sw = LAST_SW
            .with(|cell| cell.borrow_mut().take())
            .expect("HeadlessSwPlatform should create MinimalSoftwareWindow");
        f(&win, &sw);
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn focus_mode_renders_ribbon_and_hero_across_orientations() {
        use slint::{PhysicalSize, Rgb8Pixel};

        with_headless_mobile_window(|win, sw| {
        let sh = win.global::<MobileShell>();
        sh.set_focus_mode(true);
        sh.set_engine_state("live".into());
        sh.set_inset_top(0.0);
        sh.set_inset_bottom(0.0);
        let co = win.global::<MobileCoach>();
        co.set_passage_text(
            "When the sunlight strikes raindrops in the air, they act as a prism and form a rainbow."
                .into(),
        );
        let mut motion = crate::motion::MotionEngine::new();
        motion.snap_dark_mode(true);
        motion.snap_voice_mode(false);
        motion.set_voice_telemetry(true, -18.0, 185.0, true);
        motion.step(0.05);
        let opt = win.global::<MobileOptical>();
        opt.set_hero_hz("185 Hz".into());
        opt.set_hero_delta("+8.0 st · 1.19×".into());
        opt.set_hero_vowel("/æ/ open bright".into());
        opt.set_core_image(crate::software_canvas::render_core_software(
            &motion.scene,
            256,
        ));
        opt.set_ribbon_image(crate::software_canvas::render_pitch_ribbon_software(
            &motion.scene,
            640,
            108,
        ));

        let shot_dir = std::env::var("N3K0_MOBILE_SHOT_DIR").ok();
        // (filename, w, h, min_ribbon_h, expect_landscape, teleprompter, toast_visible)
        let cases = [
            ("focus_360x780.png", 360u32, 780u32, 60.0f32, false, false, false),
            ("focus_360x515_tele_toast.png", 360u32, 515u32, 50.0f32, false, true, true),
            ("focus_800x360.png", 800u32, 360u32, 50.0f32, true, false, false),
            ("focus_1024x600.png", 1024u32, 600u32, 50.0f32, true, true, true),
        ];

        for (fname, w, h, min_rh, expect_land, tele_on, toast_on) in cases {
            sh.set_coach_focus_teleprompter(tele_on);
            sh.set_toast_visible(toast_on);
            sh.set_toast_kind("ok".into());
            sh.set_toast_text("Virtual Mic Bridge connected!".into());

            sw.set_size(PhysicalSize::new(w, h));
            let mut buf = vec![Rgb8Pixel::new(0, 0, 0); (w * h) as usize];
            sw.draw_if_needed(|renderer| {
                renderer.render(&mut buf, w as usize);
            });
            sw.request_redraw();
            sw.draw_if_needed(|renderer| {
                renderer.render(&mut buf, w as usize);
            });

            let rw = win.get_focus_ribbon_w();
            let rh = win.get_focus_ribbon_h();
            assert_eq!(
                win.get_focus_is_landscape(),
                expect_land,
                "Focus Mode {w}x{h} expected is_landscape={expect_land}"
            );
            assert!(
                rw >= 200.0 && rh >= min_rh,
                "Focus Mode {w}x{h} collapsed Pitch Ribbon: {rw:.1}x{rh:.1} (min_rh={min_rh})"
            );
            if tele_on {
                let th = win.get_focus_tele_h();
                assert!(
                    th >= 40.0,
                    "Focus Mode {w}x{h} collapsed Teleprompter card: h={th:.1}"
                );
            }
            if toast_on {
                assert!(
                    win.get_toast_y() >= 60.0,
                    "Focus Mode {w}x{h} toast overlapped top bar: toast_y={:.1}",
                    win.get_toast_y()
                );
            }

            if let Some(ref dir) = shot_dir {
                let path = std::path::Path::new(dir).join(fname);
                let mut raw = Vec::with_capacity((w * h * 3) as usize);
                for px in &buf {
                    raw.push(px.r);
                    raw.push(px.g);
                    raw.push(px.b);
                }
                let file = std::fs::File::create(&path).expect("create shot png");
                let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
                enc.set_color(png::ColorType::Rgb);
                enc.set_depth(png::BitDepth::Eight);
                let mut writer = enc.write_header().expect("png header");
                writer.write_image_data(&raw).expect("png data");
            }
        }
        });
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn failed_start_reattach_sync_foreground_and_detach_resets_calibration() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use crate::jni_bridge::test_spy;

        struct FakeTransport {
            relearn_calls: Arc<AtomicUsize>,
            detach_calls: Arc<AtomicUsize>,
            stop_calls: Arc<AtomicUsize>,
        }
        impl EngineTransport for FakeTransport {
            fn set_param_id(&self, _id: ParamId, _val: f64) {}
            fn set_params_batch(&self, _items: &[(ParamId, f64)]) {}
            fn relearn(&self) {
                self.relearn_calls.fetch_add(1, Ordering::SeqCst);
            }
            fn record_start(&self, _wet: &str, _dry: &str) {}
            fn record_stop(&self) {}
            fn rvc_load(&self, _v: &str, _v2: &str, _vec: &str, _fcpe: &str, _idx: &str) {}
            fn rvc_unload(&self) {}
            fn poll_telemetry(&self, _out: &mut FullTelemetry) -> bool {
                false
            }
            fn is_alive(&self) -> bool {
                true
            }
            fn stop(&self) {
                self.stop_calls.fetch_add(1, Ordering::SeqCst);
            }
            fn detach_without_stopping(&self) {
                self.detach_calls.fetch_add(1, Ordering::SeqCst);
            }
        }

        with_headless_mobile_window(|win, _sw| {
            let mirror = Arc::new(super::super::state::BackMirror::new());
            let mut ctrl = MobileCtrl::new(mirror);
            ctrl.routing.bridge_connected = true;

            // 1. Failed remote start must reset monitor_on/last_tel + recreated snapshot,
            //    sync shell to "error", and synchronize FGS stopped & lastLiveIsBridge = false
            test_spy::reset();
            test_spy::LAST_FGS_LIVE.store(true, Ordering::SeqCst);
            test_spy::LAST_LIVE_IS_BRIDGE.store(true, Ordering::SeqCst);
            crate::mobile_app::state::update_recreated_state(|st| st.monitor_on = true);
            ctrl.monitor_on = true;
            ctrl.last_tel.seq = 42;
            ctrl.finish_start_live_result(win, Err("injected attach_shm failure".into()));
            assert!(!ctrl.live);
            assert!(!ctrl.monitor_on);
            assert!(!crate::mobile_app::state::snapshot_recreated_state().monitor_on);
            assert_eq!(ctrl.last_tel.seq, 0);
            assert!(ctrl.transport.is_none());
            assert_eq!(win.global::<MobileShell>().get_engine_state().as_str(), "error");
            assert!(test_spy::FGS_SYNC_COUNT.load(Ordering::SeqCst) >= 1);
            assert!(!test_spy::LAST_FGS_LIVE.load(Ordering::SeqCst));
            assert!(!test_spy::LAST_LIVE_IS_BRIDGE.load(Ordering::SeqCst));

            // 2. Failed preserved-bridge reattach must stop unattachable bridge & sync FGS stopped
            test_spy::reset();
            test_spy::LAST_FGS_LIVE.store(true, Ordering::SeqCst);
            test_spy::LAST_LIVE_IS_BRIDGE.store(true, Ordering::SeqCst);
            let ok = ctrl.finish_reattach_result(win, Err("injected reattach failure".into()));
            assert!(!ok);
            assert!(!ctrl.live);
            assert_eq!(test_spy::BRIDGE_STOP_COUNT.load(Ordering::SeqCst), 1);
            assert!(test_spy::FGS_SYNC_COUNT.load(Ordering::SeqCst) >= 1);
            assert!(!test_spy::LAST_FGS_LIVE.load(Ordering::SeqCst));
            assert!(!test_spy::LAST_LIVE_IS_BRIDGE.load(Ordering::SeqCst));

            // 3. Detaching bridge during active calibration must restore baseline, mark cfg dirty,
            //    clear relearn flag, reset remote estimator via tr.relearn(), and detach without stopping bridge
            let relearn_calls = Arc::new(AtomicUsize::new(0));
            let detach_calls = Arc::new(AtomicUsize::new(0));
            let stop_calls = Arc::new(AtomicUsize::new(0));
            ctrl.transport = Some(Box::new(FakeTransport {
                relearn_calls: Arc::clone(&relearn_calls),
                detach_calls: Arc::clone(&detach_calls),
                stop_calls: Arc::clone(&stop_calls),
            }));
            ctrl.live = true;
            ctrl.cfg_dirty = false;
            ctrl.calib_phase = 1;
            ctrl.calib_start = Some(Instant::now());
            ctrl.calib_started_relearn = true;
            ctrl.calib_prev_f0 = 132.5;
            ctrl.calib_prev_vtl = 1280.0;
            ctrl.calib_prev_h12 = Some(2.4);
            ctrl.calib_prev_conf = 0.9;
            ctrl.cfg.f0_est = 0.0;
            ctrl.cfg.timbre_est = 0.0;
            ctrl.cfg.h12_est = None;
            ctrl.cfg.profile_conf = 0.0;

            ctrl.detach_bridge_for_recreate(win);

            assert!(!ctrl.live);
            assert!(ctrl.transport.is_none());
            assert_eq!(ctrl.calib_phase, 0);
            assert!(ctrl.calib_start.is_none());
            assert!(!ctrl.calib_started_relearn);
            assert!(ctrl.cfg_dirty, "restored baseline must mark cfg_dirty for persistence");
            assert!((ctrl.cfg.f0_est - 132.5).abs() < 1e-6);
            assert!((ctrl.cfg.timbre_est - 1280.0).abs() < 1e-6);
            assert_eq!(ctrl.cfg.h12_est, Some(2.4));
            assert!((ctrl.cfg.profile_conf - 0.9).abs() < 1e-6);
            assert_eq!(relearn_calls.load(Ordering::SeqCst), 1);
            assert_eq!(detach_calls.load(Ordering::SeqCst), 1);
            assert_eq!(stop_calls.load(Ordering::SeqCst), 0);

            // 4. Stopping live session mid-calibration must stop transport (without dead relearn),
            //    restore full baseline, and mark cfg dirty
            let relearn_calls2 = Arc::new(AtomicUsize::new(0));
            let stop_calls2 = Arc::new(AtomicUsize::new(0));
            ctrl.transport = Some(Box::new(FakeTransport {
                relearn_calls: Arc::clone(&relearn_calls2),
                detach_calls: Arc::new(AtomicUsize::new(0)),
                stop_calls: Arc::clone(&stop_calls2),
            }));
            ctrl.live = true;
            ctrl.cfg_dirty = false;
            ctrl.calib_phase = 1;
            ctrl.calib_started_relearn = true;
            ctrl.calib_prev_f0 = 141.0;
            ctrl.calib_prev_vtl = 1310.0;
            ctrl.calib_prev_h12 = Some(1.8);
            ctrl.calib_prev_conf = 0.85;
            ctrl.cfg.f0_est = 0.0;
            ctrl.cfg.timbre_est = 0.0;
            ctrl.cfg.h12_est = None;
            ctrl.cfg.profile_conf = 0.0;
            ctrl.stop_live(win);
            assert!(!ctrl.live);
            assert_eq!(ctrl.calib_phase, 0);
            assert!(!ctrl.calib_started_relearn);
            assert!(ctrl.cfg_dirty);
            assert!((ctrl.cfg.f0_est - 141.0).abs() < 1e-6);
            assert!((ctrl.cfg.timbre_est - 1310.0).abs() < 1e-6);
            assert_eq!(ctrl.cfg.h12_est, Some(1.8));
            assert!((ctrl.cfg.profile_conf - 0.85).abs() < 1e-6);
            assert_eq!(relearn_calls2.load(Ordering::SeqCst), 0);
            assert_eq!(stop_calls2.load(Ordering::SeqCst), 1);

            // 5. Applying calibration while live & calib_started_relearn==true must NOT roll back
            //    the newly applied f0/timbre/h12/conf to calib_prev_* during hot-restart
            ctrl.transport = Some(Box::new(FakeTransport {
                relearn_calls: Arc::new(AtomicUsize::new(0)),
                detach_calls: Arc::new(AtomicUsize::new(0)),
                stop_calls: Arc::new(AtomicUsize::new(0)),
            }));
            ctrl.live = true;
            ctrl.calib_phase = 2;
            ctrl.calib_started_relearn = true;
            ctrl.calib_prev_f0 = 118.0;
            ctrl.calib_prev_vtl = 1150.0;
            ctrl.calib_prev_h12 = Some(1.1);
            ctrl.calib_prev_conf = 0.4;
            ctrl.calib_f0_res = 204.34;
            ctrl.calib_vtl_res = 1420.6;
            ctrl.calib_h12_res = Some(3.2);
            ctrl.apply_calibration_result(win);
            assert!(
                (ctrl.cfg.f0_est - 204.3).abs() < 1e-6,
                "new f0_est must survive restart, got {}",
                ctrl.cfg.f0_est
            );
            assert!(
                (ctrl.cfg.timbre_est - 1421.0).abs() < 1e-6,
                "new timbre_est must survive restart, got {}",
                ctrl.cfg.timbre_est
            );
            assert_eq!(ctrl.cfg.h12_est, Some(3.2));
            assert!((ctrl.cfg.profile_conf - 1.0).abs() < 1e-6);
            assert!(!ctrl.calib_started_relearn);

            ctrl.shutdown_cfg_saver();
        });
    }
}
