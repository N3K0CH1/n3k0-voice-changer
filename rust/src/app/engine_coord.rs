//! Engine lifecycle, device enumeration, hotplug auto-reconnect, parameter/preset/mode
//! coordination, 60 Hz idle-gated tick, and real-time telemetry projection.

use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::audio_sys::{
    active_virtual_mic_target, any_default_capture_is_virtual, default_device_for,
    default_device_fresh_for, ensure_no_feedback, evacuate_stray_sink_writers,
    inspect_virtual_graph, is_own_virtual_mic, is_vbcable_installed, is_vbcable_output_disabled,
    linux_graph_event_seq, list_devices_for, restore_default_capture_target, set_default_source,
    virtual_mic_display_name, DeviceFlow,
};
use crate::config::{parse_param_text, preset_by_name, VoiceMode, IS_WIN};
use crate::engine_ffi::{EngineEvent, FullTelemetry};
use crate::vbcable::VbCableOutcomeKind;

use super::core::{
    apply_builtin_preset, apply_param_change, switch_voice_mode_core, ActiveModal, ConfigUndoSnap,
    EngineState, UndoApplied,
};
use super::engine_worker::{StartSpec, WorkerJob, WorkerResult};
use super::state::{
    DirtyFlags, FocusOp, StudioController, ToastActionKind, ToastTone, UiEvent, UndoEntry,
};
use super::{
    CoachState, LabState, MainWindow, ModalState, PersonaState, ShellState, StageState,
    StudioState, SystemState,
};

impl StudioController {
    // ========================================================================
    // Device Enumeration (Async on live app, Sync fallback for headless)
    // ========================================================================

    pub fn refresh_devices_async(&mut self, win: &MainWindow, force: bool) {
        if self.demo_mode {
            self.refresh_devices_sync(win, force);
            return;
        }
        if let Some(ref w) = self.worker {
            self.device_gen = self.device_gen.wrapping_add(1);
            w.send(WorkerJob::RefreshDevices {
                gen: self.device_gen,
                force,
            });
        } else {
            self.refresh_devices_sync(win, force);
        }
    }

    pub fn refresh_devices_sync(&mut self, win: &MainWindow, force: bool) {
        if self.demo_mode {
            let mics = vec![SharedString::from("Studio USB Microphone")];
            let mons = vec![SharedString::from("Studio Headphones")];
            let sys = win.global::<SystemState>();
            sys.set_mic_names(ModelRc::new(VecModel::from(mics)));
            sys.set_mon_names(ModelRc::new(VecModel::from(mons)));
            self.devices.selected_mic_idx = 0;
            self.devices.selected_mon_idx = 0;
            self.devices.wiz_mic_idx = 0;
            sys.set_mic_idx(0);
            sys.set_mon_idx(0);
            win.global::<ModalState>().set_wiz_mic_idx(0);
            self.devices.vbcable_missing = false;
            self.devices.vbcable_output_disabled = false;
            sys.set_vbcable_missing(false);
            sys.set_vbcable_output_disabled(false);
            return;
        }
        let sources = list_devices_for(DeviceFlow::Capture, force);
        let sinks = list_devices_for(DeviceFlow::Render, force);
        let def_src = default_device_for(DeviceFlow::Capture);
        let def_sink = default_device_for(DeviceFlow::Render);
        let vbcable_present = is_vbcable_installed(false);
        let vbcable_output_disabled = is_vbcable_output_disabled(false);
        let vmic_display = virtual_mic_display_name(false);
        self.apply_refreshed_devices(
            win,
            sources,
            sinks,
            def_src,
            def_sink,
            vbcable_present,
            vbcable_output_disabled,
            vmic_display,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_refreshed_devices(
        &mut self,
        win: &MainWindow,
        sources: Vec<crate::audio_sys::AudioDevice>,
        sinks: Vec<crate::audio_sys::AudioDevice>,
        default_source: String,
        default_sink: String,
        vbcable_present: bool,
        vbcable_output_disabled: bool,
        vmic_display: String,
    ) {
        let prev_selected_mic = (self.devices.selected_mic_idx >= 0
            && (self.devices.selected_mic_idx as usize) < self.devices.sources.len())
        .then(|| self.devices.sources[self.devices.selected_mic_idx as usize].name.clone());
        let prev_wiz_mic = if self.active_modal == ActiveModal::Wizard {
            (self.devices.wiz_mic_idx >= 0 && (self.devices.wiz_mic_idx as usize) < self.devices.sources.len())
                .then(|| self.devices.sources[self.devices.wiz_mic_idx as usize].name.clone())
        } else {
            None
        };
        self.devices.sources = sources;
        self.devices.sinks = sinks;

        let mic_labels: Vec<SharedString> = self
            .devices.sources
            .iter()
            .map(|d| SharedString::from(d.desc.as_str()))
            .collect();
        let mon_labels: Vec<SharedString> = self
            .devices.sinks
            .iter()
            .map(|d| SharedString::from(d.desc.as_str()))
            .collect();
        let sys = win.global::<SystemState>();
        sys.set_mic_names(ModelRc::new(VecModel::from(mic_labels)));
        sys.set_mon_names(ModelRc::new(VecModel::from(mon_labels)));

        // When `set_default_mic` is live and `cfg.input_device` is empty, `default_source` points
        // at our virtual mic (filtered out of `self.devices.sources`) — resolve from `prev_default_source`
        // or the previously selected physical mic so the dropdown never jumps to `sources[0]`!
        let want_src = if !self.cfg.input_device.is_empty() {
            self.cfg.input_device.clone()
        } else if !default_source.is_empty() && !is_own_virtual_mic(&default_source) {
            default_source
        } else {
            let saved = self.valid_prev_default_source();
            if !saved.is_empty() {
                saved
            } else {
                prev_selected_mic.unwrap_or_default()
            }
        };
        let mic_idx = self
            .devices.sources
            .iter()
            .position(|d| d.name == want_src)
            .unwrap_or(0) as i32;
        self.devices.selected_mic_idx = mic_idx;
        sys.set_mic_idx(mic_idx);
        let wiz_idx = prev_wiz_mic
            .and_then(|nm| self.devices.sources.iter().position(|d| d.name == nm).map(|i| i as i32))
            .unwrap_or(mic_idx);
        self.devices.wiz_mic_idx = wiz_idx;
        win.global::<ModalState>().set_wiz_mic_idx(wiz_idx);

        let want_sink = if self.cfg.monitor_device.is_empty() {
            default_sink
        } else {
            self.cfg.monitor_device.clone()
        };
        let mon_idx = self
            .devices.sinks
            .iter()
            .position(|d| d.name == want_sink)
            .unwrap_or(0) as i32;
        self.devices.selected_mon_idx = mon_idx;
        sys.set_mon_idx(mon_idx);

        let output_disabled = IS_WIN && !self.demo_mode && vbcable_present && vbcable_output_disabled;
        if vbcable_present {
            self.devices.vbcable_needs_reboot = false;
            if !self.devices.vbcable_installer.as_ref().is_some_and(|i| i.is_running()) {
                if output_disabled {
                    if !matches!(
                        self.devices.vbcable_last_outcome,
                        Some(VbCableOutcomeKind::Failed | VbCableOutcomeKind::Cancelled)
                    ) {
                        sys.set_vbcable_status(
                            "VB-Cable is installed, but 'CABLE Output' is disabled in Windows Sound settings — enable it under Recording devices.".into(),
                        );
                        sys.set_vbcable_progress(0.0);
                    }
                } else if !matches!(
                    self.devices.vbcable_last_outcome,
                    Some(
                        VbCableOutcomeKind::InstalledReady
                            | VbCableOutcomeKind::Failed
                            | VbCableOutcomeKind::Cancelled
                    )
                ) {
                    sys.set_vbcable_status("".into());
                    sys.set_vbcable_progress(0.0);
                }
            }
        }
        let prev_missing = self.devices.vbcable_missing;
        let prev_disabled = self.devices.vbcable_output_disabled;
        self.devices.vmic_display = vmic_display.clone();
        self.devices.vbcable_missing = IS_WIN && !self.demo_mode && !vbcable_present;
        self.devices.vbcable_output_disabled = output_disabled;
        sys.set_vbcable_missing(self.devices.vbcable_missing);
        sys.set_vbcable_output_disabled(self.devices.vbcable_output_disabled);
        win.global::<StageState>()
            .set_vmic_name(SharedString::from(vmic_display.as_str()));
        if IS_WIN
            && self.active_modal == ActiveModal::Wizard
            && !self.devices.vbcable_installer.as_ref().is_some_and(|i| i.is_running())
        {
            self.apply_wizard_vmic_ui(win, vbcable_present, &vmic_display);
        }
        if self.devices.vbcable_missing != prev_missing
            || self.devices.vbcable_output_disabled != prev_disabled
        {
            self.dirty.set(DirtyFlags::OPTICAL_SCENE);
            self.commit(win);
        }
    }

    pub fn selected_mic_name(&self) -> String {
        let idx = self.devices.selected_mic_idx;
        if idx >= 0 && (idx as usize) < self.devices.sources.len() {
            self.devices.sources[idx as usize].name.clone()
        } else {
            self.cfg.input_device.clone()
        }
    }

    pub fn selected_mon_name(&self) -> String {
        let idx = self.devices.selected_mon_idx;
        if idx >= 0 && (idx as usize) < self.devices.sinks.len() {
            self.devices.sinks[idx as usize].name.clone()
        } else {
            self.cfg.monitor_device.clone()
        }
    }

    // ========================================================================
    // Async Engine Lifecycle & Hotplug Auto-Reconnect
    // ========================================================================

    pub fn start_engine(&mut self, win: &MainWindow) {
        self.start_engine_inner(win, false, false);
    }

    fn start_engine_inner(&mut self, win: &MainWindow, is_reconnect: bool, is_restart: bool) {
        if self.quitting {
            return;
        }
        if self.demo_mode {
            self.engine_state = EngineState::Live;
            self.pitch_graph.live = true;
            self.coach_pitch_graph.live = true;
            self.sync_demo_dock_badge(win);
            win.global::<ShellState>()
                .set_dock_stats_text(SharedString::from(format!(
                    "noise -63 dB · lvl {:+.1} dB · GR -1.8 dB",
                    self.last_tel.lvl_gain_db
                )));
            self.dirty.set(
                DirtyFlags::STATUS
                    | DirtyFlags::PROFILE
                    | DirtyFlags::COACH
                    | DirtyFlags::CHART_DOCK
                    | DirtyFlags::CHART_CHAIN
                    | DirtyFlags::HUD,
            );
            self.sync_signal_chain_idle();
            self.sync_dirty(win);
            self.wake_ui();
            if self.pending_wizard_calib {
                self.pending_wizard_calib = false;
                self.open_calibration(win);
            }
            return;
        }
        if !is_reconnect && self.devices.vbcable_installer.as_ref().is_some_and(|i| i.is_running()) {
            self.pending_wizard_calib = false;
            self.push_toast(
                win,
                "VB-Cable installation is still in progress — please wait for it to finish",
                ToastTone::Amber,
                3600,
            );
            return;
        }
        if !is_restart
            && !is_reconnect
            && (self.engine.is_some() || self.engine_state == EngineState::Starting)
        {
            return;
        }
        let was_reconnecting = self.reconnect.active;
        if !is_reconnect {
            self.cancel_reconnect(win, false);
            self.was_live = false;
        }

        self.engine_gen = self.engine_gen.wrapping_add(1);
        if let Some(ref w) = self.worker {
            w.set_latest_gen(self.engine_gen);
        }
        self.engine_busy = true;
        self.engine_state = if is_reconnect {
            EngineState::Reconnecting
        } else {
            EngineState::Starting
        };
        self.np_warned = false;
        self.aec_bad_mon_warned = false;
        win.global::<StudioState>().set_neural_polish_sub(
            "Hybrid DSP + neural 48 kHz upper air (+24–30 ms latency).".into(),
        );

        if is_restart && self.lab.recording_active {
            self.cancel_recording(win);
        }
        if is_restart && self.persona_lib.ref_rec_active {
            self.cancel_self_ref_capture(win);
        }
        let existing_host = if is_restart { self.engine.take() } else { None };
        let spec_enable = self.cfg.last_workspace == 1;
        let initial_models = self.build_initial_neural_models();
        let spec = StartSpec {
            gen: self.engine_gen,
            paths: self.paths.clone(),
            real_mic: self.selected_mic_name(),
            mon_dev: self.selected_mon_name(),
            low_latency: self.cfg.low_latency,
            echo_cancel: self.cfg.echo_cancel,
            set_default_mic: self.cfg.set_default_mic,
            prev_default_source: self.cfg.prev_default_source.clone(),
            f0_init: self.cfg.f0_est,
            timbre_init: self.cfg.timbre_est,
            h12_init: self.cfg.h12_est,
            conf_init: self.cfg.profile_conf,
            initial_models,
            params: self.cfg.engine_param_pairs(self.bypass, self.muted, spec_enable),
            is_reconnect,
            existing_host,
            keep_vmic_on_restart: is_restart || was_reconnecting,
        };

        if is_restart {
            self.mic_meter.reset();
            self.out_meter.reset();
            self.last_level_hint.clear();
            self.last_tel = FullTelemetry::default();
            self.last_spk_sw = 0;
            self.persona_lib.last_state = 0;
            self.reset_dock_caches();
            let sh = win.global::<ShellState>();
            sh.set_dock_level_hint("".into());
            sh.set_dock_badge_text("starting".into());
            sh.set_dock_badge_live(false);
            sh.set_dock_badge_amber(true);
            sh.set_dock_badge_danger(false);
            sh.set_dock_stats_text("starting audio…".into());
        } else {
            self.reset_dock_caches();
        }
        self.pw_graph_ever_probed = false;
        let dispatched = self
            .worker
            .as_ref()
            .is_some_and(|w| w.send(WorkerJob::Start(Box::new(spec))));
        self.wake_ui();
        if !dispatched {
            self.engine_busy = false;
            self.pending_wizard_calib = false;
            self.engine_state = EngineState::Error;
            self.log_warn("Background audio lifecycle worker is unavailable.".into());
            win.global::<ShellState>()
                .set_dock_stats_text("audio worker unavailable".into());
            self.push_toast(
                win,
                "Audio worker thread unavailable — please restart N3K0.",
                ToastTone::Red,
                5000,
            );
        }
        self.dirty.set(
            DirtyFlags::STATUS
                | DirtyFlags::RVC
                | DirtyFlags::CHART_DOCK
                | DirtyFlags::HUD
                | DirtyFlags::TRAY
                | DirtyFlags::OPTICAL_SCENE
                | DirtyFlags::STATUS_SNAP,
        );
        self.commit(win);
        self.wake_ui();
    }

    pub(super) fn reset_dock_caches(&mut self) {
        self.last_dock_badge = "";
        self.last_dock_stats.clear();
        self.last_dock_stats_sig = None;
        self.last_dock_lat_ms = -1;
    }

    pub fn stop_engine(&mut self, win: &MainWindow, keep_vmic: bool) {
        self.stop_engine_inner(win, keep_vmic, false);
    }

    pub fn stop_engine_inner(&mut self, win: &MainWindow, keep_vmic: bool, preserve_error: bool) {
        if self.demo_mode {
            if self.calib.active {
                self.calib.active = false;
                self.set_active_modal(win, ActiveModal::None);
                self.pending_win.queue_focus(FocusOp::FocusShortcuts);
            }
            if self.coach.active {
                self.finish_coach_session(win);
            }
            self.engine_state = EngineState::Stopped;
            self.mic_meter.reset();
            self.out_meter.reset();
            self.reset_dock_caches();
            self.pitch_graph.live = false;
            self.coach_pitch_graph.live = false;
            let sh = win.global::<ShellState>();
            sh.set_dock_badge_text("idle".into());
            sh.set_dock_badge_live(false);
            sh.set_dock_badge_amber(false);
            sh.set_dock_badge_danger(false);
            sh.set_dock_level_hint("".into());
            sh.set_dock_stats_text("ready".into());
            self.sync_signal_chain_idle();
            self.dirty.set(
                DirtyFlags::STATUS
                    | DirtyFlags::PROFILE
                    | DirtyFlags::COACH
                    | DirtyFlags::CHART_DOCK
                    | DirtyFlags::CHART_PITCH
                    | DirtyFlags::CHART_COACH
                    | DirtyFlags::CHART_CHAIN
                    | DirtyFlags::HUD,
            );
            self.sync_dirty(win);
            self.step_motion_and_gpu(win, false);
            return;
        }
        self.cancel_reconnect(win, false);
        self.pending_wizard_calib = false;
        if self.calib.active {
            self.calib.active = false;
            self.set_active_modal(win, ActiveModal::None);
            self.pending_win.queue_focus(FocusOp::FocusShortcuts);
        }
        if self.lab.recording_active {
            self.cancel_recording(win);
        }
        if self.persona_lib.ref_rec_active {
            self.cancel_self_ref_capture(win);
        }
        if self.coach.active {
            self.finish_coach_session(win);
        }

        self.engine_gen = self.engine_gen.wrapping_add(1);
        if let Some(ref w) = self.worker {
            w.set_latest_gen(self.engine_gen);
        }
        self.was_live = false;
        let host = self.engine.take();
        let fallback_mic = self
            .devices.sources
            .first()
            .map(|d| d.name.as_str())
            .unwrap_or("");
        let restore_target = if !keep_vmic && !self.prev_default_restored {
            let t = self
                .default_mic_guard
                .restore_target(fallback_mic)
                .map(ToString::to_string)
                .unwrap_or_else(|| {
                    let s = self.valid_prev_default_source();
                    if !s.is_empty() {
                        s
                    } else {
                        fallback_mic.to_string()
                    }
                });
            Some(t)
        } else {
            None
        };
        let detach_fallback = if !IS_WIN && !keep_vmic {
            let s = self.valid_prev_default_source();
            if !s.is_empty() {
                s
            } else {
                fallback_mic.to_string()
            }
        } else {
            String::new()
        };

        let stop_dispatched = if let Some(ref w) = self.worker {
            self.engine_busy = host.is_some() || !keep_vmic;
            w.send(WorkerJob::Stop {
                gen: self.engine_gen,
                host: host.clone(),
                keep_vmic,
                restore_default_target: restore_target,
                detach_fallback,
                preserve_error,
            })
        } else {
            false
        };
        if !stop_dispatched {
            if let Some(h) = host {
                h.stop_shared();
            }
            self.aec.close();
            if !keep_vmic {
                self.restore_default_source_if_needed();
                self.vmic.close();
            }
            self.engine_busy = false;
        }

        if !preserve_error || self.engine_state != EngineState::Error {
            self.engine_state = EngineState::Stopped;
            self.devices.last_error_is_vbcable = false;
        }
        self.connected_apps.clear();
        self.pitch_graph.live = false;
        self.coach_pitch_graph.live = false;
        self.eq_canvas.pre_spec = [-80.0; 32];
        self.eq_canvas.post_spec = [-80.0; 32];
        self.last_tel = FullTelemetry::default();
        self.last_spk_sw = 0;
        self.last_vowel_f1 = 0.0;
        self.last_vowel_f2 = 0.0;
        self.waveform.dragging = false;
        self.mic_meter.reset();
        self.out_meter.reset();
        self.last_level_hint.clear();
        let sh = win.global::<ShellState>();
        sh.set_dock_level_hint("".into());
        sh.set_dock_badge_text("idle".into());
        sh.set_dock_badge_live(false);
        sh.set_dock_badge_amber(false);
        sh.set_dock_badge_danger(false);
        sh.set_dock_stats_text("ready".into());
        self.persona_lib.loaded_key = None;
        self.persona_lib.pcnsf_loaded_key = None;
        self.persona_lib.mvc_loaded_key = None;
        self.persona_lib.svc_loaded_key = None;
        self.persona_lib.load_req_at = None;
        self.persona_lib.last_state = 0;
        self.reset_dock_caches();
        self.reset_pcnsf_sub(win);

        self.sync_pitch_hint(win);
        self.sync_signal_chain_idle();
        sh.set_dock_lat_text(SharedString::from(format!(
            "≈ {}",
            self.estimated_idle_latency_str()
        )));
        self.dirty.set(
            DirtyFlags::STATUS
                | DirtyFlags::PROFILE
                | DirtyFlags::RVC
                | DirtyFlags::COACH
                | DirtyFlags::CHART_DOCK
                | DirtyFlags::CHART_PITCH
                | DirtyFlags::CHART_RES
                | DirtyFlags::CHART_STUDIO
                | DirtyFlags::CHART_COACH
                | DirtyFlags::CHART_CHAIN
                | DirtyFlags::HUD
                | DirtyFlags::TRAY
                | DirtyFlags::OPTICAL_SCENE
                | DirtyFlags::STATUS_SNAP,
        );
        self.commit(win);
        self.wake_ui();
    }

    pub fn restart_engine_if_live(&mut self, win: &MainWindow) {
        if self.is_engine_active_or_reconnecting() {
            self.start_engine_inner(win, false, true);
        }
    }

    pub fn begin_hotplug_reconnect(&mut self, win: &MainWindow) {
        if self.quitting || self.demo_mode {
            return;
        }
        self.was_live = false;
        if self.calib.active {
            self.calib.active = false;
            self.set_active_modal(win, ActiveModal::None);
            self.pending_win.queue_focus(FocusOp::FocusShortcuts);
        }
        if self.lab.recording_active {
            self.cancel_recording(win);
        }
        if self.persona_lib.ref_rec_active {
            self.cancel_self_ref_capture(win);
        }
        if let Some(dead_host) = self.engine.take() {
            if let Some(ref w) = self.worker {
                w.send(WorkerJob::DisposeHost {
                    host: dead_host,
                    close_aec: true,
                });
            } else {
                dead_host.stop_shared();
                self.aec.close();
            }
        }
        self.engine_busy = false;
        self.persona_lib.loaded_key = None;
        self.persona_lib.pcnsf_loaded_key = None;
        self.persona_lib.mvc_loaded_key = None;
        self.persona_lib.svc_loaded_key = None;
        self.persona_lib.load_req_at = None;
        self.persona_lib.last_state = 0;
        self.last_tel = FullTelemetry::default();
        self.reset_dock_caches();
        self.reset_pcnsf_sub(win);
        self.mic_meter.reset();
        self.out_meter.reset();
        self.last_level_hint.clear();
        let sh = win.global::<ShellState>();
        sh.set_dock_level_hint("".into());
        sh.set_dock_badge_text("reconnecting".into());
        sh.set_dock_badge_live(false);
        sh.set_dock_badge_amber(true);
        sh.set_dock_badge_danger(false);
        sh.set_dock_stats_text("reconnecting audio…".into());
        self.pitch_graph.live = false;
        self.coach_pitch_graph.live = false;
        self.engine_state = EngineState::Reconnecting;
        if let Some(old_tid) = self.reconnect.toast_id.take() {
            self.dismiss_toast(win, old_tid);
        }
        self.reconnect.begin(Instant::now());
        let tid = self.push_toast_with_action(
            win,
            "Audio device lost — reconnecting (1/3)…",
            ToastTone::Amber,
            8000,
            "Cancel",
            ToastActionKind::CancelReconnect,
        );
        self.reconnect.toast_id = Some(tid);
        self.sync_signal_chain_idle();
        self.dirty.set(
            DirtyFlags::STATUS
                | DirtyFlags::RVC
                | DirtyFlags::COACH
                | DirtyFlags::CHART_DOCK
                | DirtyFlags::HUD
                | DirtyFlags::TRAY
                | DirtyFlags::OPTICAL_SCENE
                | DirtyFlags::STATUS_SNAP,
        );
        self.commit(win);
        self.wake_ui();
    }

    pub fn cancel_reconnect(&mut self, win: &MainWindow, stop_vmic: bool) {
        if !self.reconnect.active {
            return;
        }
        self.reconnect.clear();
        if let Some(tid) = self.reconnect.toast_id.take() {
            self.dismiss_toast(win, tid);
        }
        if stop_vmic {
            self.stop_engine(win, false);
            self.push_toast(win, "Auto-reconnect cancelled", ToastTone::Muted, 2200);
        }
    }

    pub(super) fn handle_worker_result(&mut self, win: &MainWindow, res: WorkerResult) {
        match res {
            WorkerResult::DevicesRefreshed {
                gen,
                sources,
                sinks,
                default_source,
                default_sink,
                vbcable_present,
                vbcable_output_disabled,
                vmic_display,
            } => {
                if gen == self.device_gen {
                    self.apply_refreshed_devices(
                        win,
                        sources,
                        sinks,
                        default_source,
                        default_sink,
                        vbcable_present,
                        vbcable_output_disabled,
                        vmic_display,
                    );
                }
            }
            WorkerResult::RvcFilesCopied {
                count,
                copy_errors,
                last_onnx,
                last_idx,
            } => {
                if !last_onnx.is_empty() {
                    self.pending_win.queue_focus(FocusOp::CancelEditsAndRefocus);
                    self.save_current_persona_profile();
                    self.undo.drop_rvc_entries();
                    self.sync_undo_buttons(win);
                    self.persona_lib.load_error = false;
                    self.cfg.rvc_voice_path = last_onnx.clone();
                    self.restore_persona_profile(&last_onnx);
                }
                if !last_idx.is_empty() {
                    self.cfg.rvc_index_path = last_idx;
                    self.save_current_persona_profile();
                }
                self.refresh_rvc_models(win);
                self.dirty.set(
                    DirtyFlags::PARAMS
                        | DirtyFlags::PROFILE
                        | DirtyFlags::RVC
                        | DirtyFlags::CHART_PITCH
                        | DirtyFlags::OPTICAL_SCENE,
                );
                if !last_onnx.is_empty() {
                    self.push_all_params_to_engine();
                }
                if count > 0 {
                    let msg = if copy_errors > 0 {
                        format!("Imported {count} Persona file(s) ({copy_errors} skipped/failed)")
                    } else {
                        format!("Imported {count} Persona file(s)")
                    };
                    self.push_toast(
                        win,
                        &msg,
                        if copy_errors > 0 { ToastTone::Amber } else { ToastTone::Green },
                        3200,
                    );
                    if self.cfg.rvc_enable && self.engine_state.is_live() {
                        self.ensure_rvc_loaded_or_disarm(win, true);
                    }
                    self.dirty.set(DirtyFlags::CONFIG_SAVE);
                } else {
                    self.push_toast(
                        win,
                        "No valid .onnx / .index / .npy files imported (max 512 MiB)",
                        ToastTone::Amber,
                        3200,
                    );
                }
                self.commit(win);
            }
            WorkerResult::DefaultMicSwitched {
                enable,
                prev_default_saved,
                restored,
                err,
            } => {
                if enable {
                    if let Some(msg) = err {
                        self.push_toast(win, &msg, ToastTone::Amber, 3400);
                    } else {
                        if let Some(prev) = prev_default_saved {
                            self.default_mic_guard.record_original(&prev);
                            self.cfg.prev_default_source = prev;
                            self.mark_dirty();
                            self.flush_save(true);
                        }
                        self.prev_default_restored = false;
                    }
                } else if restored {
                    self.prev_default_restored = true;
                    self.default_mic_guard.clear();
                    if IS_WIN && !self.cfg.prev_default_source.is_empty() {
                        self.cfg.prev_default_source.clear();
                        self.mark_dirty();
                        self.flush_save(true);
                    }
                }
            }
            WorkerResult::ConfigSaveResult { gen, res } => {
                let err_msg = res.err();
                if self.apply_config_save_result_state(gen, err_msg.is_none()) {
                    if let Some(e) = err_msg {
                        self.log_warn(format!("Failed saving config.json: {e}"));
                        self.push_toast(
                            win,
                            &format!("Could not save settings: {e}"),
                            ToastTone::Amber,
                            4500,
                        );
                    }
                }
                if self.config_dirty {
                    self.wake_ui();
                }
            }
            WorkerResult::WavPeaksReady {
                gen,
                wet_peaks,
                dry_peaks,
                duration_s,
            } => {
                if gen != self.lab.wav_peaks_gen {
                    return;
                }
                self.waveform.wet_peaks = wet_peaks;
                self.waveform.dry_peaks = dry_peaks;
                self.waveform.duration_s = duration_s;
                self.dirty.set(DirtyFlags::CHART_WAVE);
                self.sync_dirty(win);
            }
            WorkerResult::Stopped {
                gen,
                preserve_error,
                restored_default,
            } => {
                if !self.apply_stopped_default_mic_restore(gen, restored_default) {
                    return;
                }
                self.engine_busy = false;
                if !preserve_error && self.engine_state != EngineState::Error {
                    self.engine_state = EngineState::Stopped;
                }
                self.dirty.set(
                    DirtyFlags::STATUS
                        | DirtyFlags::HUD
                        | DirtyFlags::TRAY
                        | DirtyFlags::OPTICAL_SCENE
                        | DirtyFlags::STATUS_SNAP,
                );
                self.commit(win);
                self.wake_ui();
            }
            WorkerResult::Started {
                gen,
                res,
                prev_default_saved,
                switched_default_mic,
                used_fallback_mic,
                aec_warn,
                is_reconnect,
                preloaded,
            } => {
                if gen != self.engine_gen || self.quitting {
                    if let Ok(stale_host) = res {
                        if let Some(ref w) = self.worker {
                            w.send(WorkerJob::DisposeHost {
                                host: stale_host,
                                close_aec: false,
                            });
                        } else {
                            stale_host.stop_shared();
                        }
                    }
                    return;
                }
                if res.is_ok() || is_reconnect {
                    if let Some(prev) = prev_default_saved {
                        self.default_mic_guard.record_original(&prev);
                        self.cfg.prev_default_source = prev;
                        self.mark_dirty();
                        self.flush_save(true);
                    }
                    if switched_default_mic {
                        self.prev_default_restored = false;
                    }
                }
                if let Some(w) = aec_warn {
                    self.log_warn(w);
                }
                self.engine_busy = false;
                match res {
                    Ok(host) => {
                        // Reconcile preloaded neural engines against any toggle changes made while starting
                        if preloaded.rvc_key.is_some() && !self.cfg.rvc_enable {
                            host.rvc_unload();
                            self.persona_lib.loaded_key = None;
                        } else {
                            self.persona_lib.loaded_key = preloaded.rvc_key;
                        }
                        if preloaded.pcnsf_key.is_some() && !self.cfg.pcnsf_enable {
                            host.pcnsf_unload();
                            self.persona_lib.pcnsf_loaded_key = None;
                        } else {
                            self.persona_lib.pcnsf_loaded_key = preloaded.pcnsf_key;
                        }
                        if preloaded.mvc_key.is_some() && !self.cfg.meanvc_enable {
                            host.meanvc_unload();
                            self.persona_lib.mvc_loaded_key = None;
                        } else {
                            self.persona_lib.mvc_loaded_key = preloaded.mvc_key;
                        }
                        if preloaded.svc_key.is_some() && !self.cfg.seedvc_enable {
                            host.seedvc_unload();
                            self.persona_lib.svc_loaded_key = None;
                        } else {
                            self.persona_lib.svc_loaded_key = preloaded.svc_key;
                        }
                        let had_preload = self.persona_lib.loaded_key.is_some()
                            || self.persona_lib.mvc_loaded_key.is_some()
                            || self.persona_lib.svc_loaded_key.is_some();
                        self.engine = Some(host);
                        let had_stale_vbcable_flag = clear_vbcable_flags_on_start_ok(&mut self.devices);
                        if had_stale_vbcable_flag {
                            let sys = win.global::<SystemState>();
                            sys.set_vbcable_missing(false);
                            sys.set_vbcable_output_disabled(false);
                            if !self.devices.vbcable_installer.as_ref().is_some_and(|i| i.is_running())
                                && !matches!(
                                    self.devices.vbcable_last_outcome,
                                    Some(
                                        VbCableOutcomeKind::InstalledReady
                                            | VbCableOutcomeKind::Failed
                                            | VbCableOutcomeKind::Cancelled
                                    )
                                )
                            {
                                sys.set_vbcable_status("".into());
                                sys.set_vbcable_progress(0.0);
                            }
                            self.refresh_devices_async(win, false);
                        }
                        self.push_all_params_to_engine();
                        self.last_tel.seq = 0;
                        self.last_spk_sw = 0;
                        self.persona_lib.load_req_at = had_preload.then(Instant::now);
                        self.persona_lib.last_state = 0;
                        self.last_pcnsf_sub_state = -128;
                        self.pitch_graph.live = true;
                        if is_reconnect {
                            self.engine_state = EngineState::Reconnecting;
                            self.reconnect.pending_fallback_mic = used_fallback_mic;
                        } else {
                            self.engine_state = EngineState::Starting;
                        }
                        self.dirty.set(
                            DirtyFlags::STATUS
                                | DirtyFlags::COACH
                                | DirtyFlags::HUD
                                | DirtyFlags::TRAY
                                | DirtyFlags::OPTICAL_SCENE,
                        );
                        self.sync_dirty(win);
                        self.last_status_snap = Instant::now();
                        self.refresh_status_snapshot();
                    }
                    Err(err) => {
                        let vbcable_err_kind = if IS_WIN && err.contains("VB-Cable") {
                            let out_disabled = is_vbcable_output_disabled(false)
                                || err.contains("Output recording device is disabled");
                            let kind = apply_vbcable_error_to_registry(&mut self.devices, out_disabled);
                            let sys = win.global::<SystemState>();
                            sys.set_vbcable_missing(self.devices.vbcable_missing);
                            sys.set_vbcable_output_disabled(self.devices.vbcable_output_disabled);
                            if out_disabled
                                && !self.devices.vbcable_installer.as_ref().is_some_and(|i| i.is_running())
                                && !matches!(
                                    self.devices.vbcable_last_outcome,
                                    Some(VbCableOutcomeKind::Failed | VbCableOutcomeKind::Cancelled)
                                )
                            {
                                sys.set_vbcable_status(
                                    "VB-Cable is installed, but 'CABLE Output' is disabled in Windows Sound settings — enable it under Recording devices.".into(),
                                );
                                sys.set_vbcable_progress(0.0);
                            }
                            Some(kind)
                        } else {
                            self.devices.last_error_is_vbcable = false;
                            None
                        };
                        if is_reconnect {
                            if let Some(att) = self.reconnect.schedule_next_attempt(Instant::now()) {
                                if let Some(old_tid) = self.reconnect.toast_id.take() {
                                    self.dismiss_toast(win, old_tid);
                                }
                                self.engine_state = EngineState::Reconnecting;
                                let tid = self.push_toast_with_action(
                                    win,
                                    &format!("Audio device lost — reconnecting ({att}/3)…"),
                                    ToastTone::Amber,
                                    8000,
                                    "Cancel",
                                    ToastActionKind::CancelReconnect,
                                );
                                self.reconnect.toast_id = Some(tid);
                                self.dirty.set(
                                    DirtyFlags::STATUS
                                        | DirtyFlags::HUD
                                        | DirtyFlags::TRAY
                                        | DirtyFlags::OPTICAL_SCENE
                                        | DirtyFlags::STATUS_SNAP,
                                );
                                self.commit(win);
                                self.wake_ui();
                                return;
                            }
                        }
                        self.cancel_reconnect(win, false);
                        self.pending_wizard_calib = false;
                        self.engine_state = EngineState::Error;
                        self.log_warn(format!("Engine start failed: {err}"));
                        if let Some(kind) = vbcable_err_kind {
                            if kind == VbCableStartErrKind::OutputDisabled {
                                self.push_toast_with_action(
                                    win,
                                    "VB-Cable is installed, but 'CABLE Output' is disabled in Windows Sound settings!",
                                    ToastTone::Amber,
                                    7000,
                                    "Check setup…",
                                    ToastActionKind::OpenVirtualMicSetup,
                                );
                            } else {
                                self.push_toast_with_action(
                                    win,
                                    "Windows virtual mic not installed yet — set up VB-Cable in 1 click!",
                                    ToastTone::Amber,
                                    7000,
                                    "Set up…",
                                    ToastActionKind::OpenVirtualMicSetup,
                                );
                            }
                        } else {
                            self.push_toast(
                                win,
                                &if is_reconnect {
                                    "Could not reconnect audio device — check Microphone in System"
                                        .to_string()
                                } else {
                                    format!("Start failed: {err}")
                                },
                                ToastTone::Red,
                                4500,
                            );
                        }
                        self.dirty.set(DirtyFlags::OPTICAL_SCENE);
                        self.stop_engine_inner(win, false, true);
                    }
                }
            }
        }
    }

    pub fn valid_prev_default_source(&self) -> String {
        if !self.cfg.prev_default_source.is_empty()
            && !is_own_virtual_mic(&self.cfg.prev_default_source)
        {
            self.cfg.prev_default_source.clone()
        } else {
            String::new()
        }
    }

    pub fn sync_worker_saved_default(&self, next: Option<String>) {
        if let Some(ref w) = self.worker {
            w.send(WorkerJob::SyncSavedDefault(next));
        }
    }

    pub fn restore_default_source_if_needed(&mut self) {
        if self.prev_default_restored {
            return;
        }
        if any_default_capture_is_virtual() {
            let fallback = self.valid_prev_default_source();
            let target = self
                .default_mic_guard
                .restore_target(&fallback)
                .map(ToString::to_string)
                .unwrap_or_default();
            if target.is_empty() || restore_default_capture_target(&target).is_err() {
                if let Some(fb) = list_devices_for(DeviceFlow::Capture, true)
                    .into_iter()
                    .find(|d| {
                        d.name != target
                            && !is_own_virtual_mic(&d.name)
                            && !d.name.ends_with(".monitor")
                    })
                    .map(|d| d.name)
                {
                    let _ = restore_default_capture_target(&fb);
                }
            }
        }
        self.prev_default_restored = true;
        self.default_mic_guard.clear();
        self.sync_worker_saved_default(None);
        if IS_WIN && !self.cfg.prev_default_source.is_empty() {
            self.cfg.prev_default_source.clear();
            self.mark_dirty();
            self.flush_save(true);
        }
    }

    pub fn send_param(&self, key: &str, val: f64) {
        if let Some(ref host) = self.engine {
            host.set_param(key, val);
        }
    }

    pub fn push_all_params_to_engine(&self) {
        if let Some(ref host) = self.engine {
            let spec_enable = self.cfg.last_workspace == 1;
            let pairs = self.cfg.engine_param_pairs(self.bypass, self.muted, spec_enable);
            host.set_params_batch(&pairs);
        }
    }

    // ========================================================================
    // Parameters, Inline Text Editing, Presets & Undo/Redo (delegating to core.rs)
    // ========================================================================

    pub fn push_undo(&mut self, entry: UndoEntry, win: &MainWindow) {
        self.undo.push(entry);
        self.sync_undo_buttons(win);
    }

    pub fn push_undo_snapshot(
        &mut self,
        before: ConfigUndoSnap,
        after: ConfigUndoSnap,
        win: &MainWindow,
    ) {
        self.undo.push_snapshot(before, after);
        self.sync_undo_buttons(win);
    }

    /// Single SSOT helper for toggling FlashSR Neural Polish across all UI/IPC/chain triggers.
    /// Mutually exclusive with RVC v2 and PC-NSF-HiFiGAN, while compatible with Pure DSP, MeanVC2, and Seed-VC v2.
    pub fn set_neural_polish(&mut self, win: &MainWindow, on: bool, record_undo: bool) {
        let before = record_undo.then(|| ConfigUndoSnap::capture(&self.cfg));
        self.cfg.neural_polish = on;
        if on {
            let had_rvc = self.cfg.rvc_enable;
            self.disarm_other_neural_engines(true, false, false, true, false);
            self.reset_pcnsf_sub(win);
            if had_rvc {
                self.send_param("target_hz", self.cfg.effective_engine_target_hz());
            }
            self.np_warned = false;
            win.global::<StudioState>().set_neural_polish_sub(
                "Hybrid DSP + neural 48 kHz upper air (+24–30 ms latency).".into(),
            );
        }
        if let Some(b) = before {
            let after = ConfigUndoSnap::capture(&self.cfg);
            self.push_undo_snapshot(b, after, win);
        }
        if self.calib.active {
            win.global::<ModalState>()
                .set_cal_warn_text(SharedString::from(self.calib_warning_text()));
        }
        self.send_param("neural_polish", if on { 1.0 } else { 0.0 });
        self.dirty.set(
            DirtyFlags::PARAMS
                | DirtyFlags::RVC
                | DirtyFlags::COACH
                | DirtyFlags::CHART_CHAIN
                | DirtyFlags::CHART_STUDIO
                | DirtyFlags::CHART_PITCH
                | DirtyFlags::HUD
                | DirtyFlags::OPTICAL_SCENE
                | DirtyFlags::STATUS_SNAP
                | DirtyFlags::CONFIG_SAVE,
        );
    }

    pub fn on_param_changed(&mut self, win: &MainWindow, key: &str, raw_val: f64, record_undo: bool) {
        let Some(eff) = apply_param_change(
            &mut self.cfg,
            &mut self.undo,
            key,
            raw_val,
            record_undo,
            Instant::now(),
        ) else {
            return;
        };
        if record_undo {
            self.dirty.set(DirtyFlags::UNDO_BUTTONS);
        }
        self.send_param(eff.engine_key, eff.engine_val);
        if eff.sync_eq {
            self.sync_eq_from_cfg();
        }
        if eff.sync_chain {
            self.sync_signal_chain_idle();
        }
        if eff.cleared_custom_preset {
            self.set_custom_preset_sel(win, -1);
        }
        self.dirty.set(eff.dirty_bits | DirtyFlags::OPTICAL_SCENE | DirtyFlags::CONFIG_SAVE);
        self.commit(win);
    }

    pub fn on_param_reset(&mut self, win: &MainWindow, key: &str) {
        let p = preset_by_name(self.cfg.voice_mode, &self.cfg.preset);
        let def = p
            .values
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| *v)
            .unwrap_or_else(|| crate::config::AppConfig::default().get_param(key));
        self.on_param_changed(win, key, def, true);
    }

    pub fn on_param_text_submitted(&mut self, win: &MainWindow, key: &str, text: &str) {
        if let Some(val) = parse_param_text(key, text) {
            self.on_param_changed(win, key, val, true);
        } else {
            self.dirty.set(DirtyFlags::PARAMS);
            self.commit(win);
        }
    }

    pub fn apply_preset(&mut self, win: &MainWindow, name: &str) {
        self.pending_win.queue_focus(FocusOp::CancelEditsAndRefocus);
        apply_builtin_preset(&mut self.cfg, &mut self.undo, name);
        self.push_all_params_to_engine();
        self.set_custom_preset_sel(win, -1);
        self.dirty.set(
            DirtyFlags::PARAMS
                | DirtyFlags::PRESETS
                | DirtyFlags::PROFILE
                | DirtyFlags::CHART_PITCH
                | DirtyFlags::CHART_STUDIO
                | DirtyFlags::HUD
                | DirtyFlags::TRAY
                | DirtyFlags::UNDO_BUTTONS
                | DirtyFlags::OPTICAL_SCENE
                | DirtyFlags::STATUS_SNAP
                | DirtyFlags::CONFIG_SAVE,
        );
        self.commit(win);
    }

    pub fn switch_voice_mode(&mut self, win: &MainWindow, new_mode: i32) {
        let target = VoiceMode::from_i32(new_mode);
        if !switch_voice_mode_core(&mut self.cfg, &mut self.undo, &mut self.coach, target) {
            return;
        }
        self.pending_win.queue_focus(FocusOp::CancelEditsAndRefocus);
        if !self.coach.active {
            let (lo, hi, _) = self.coach.band();
            self.coach_pitch_graph.target_band = Some((lo, hi));
        }
        self.sync_undo_buttons(win);
        self.push_all_params_to_engine();
        if self.calib.active {
            win.global::<ModalState>()
                .set_cal_warn_text(SharedString::from(self.calib_warning_text()));
        }
        self.set_custom_preset_sel(win, -1);
        self.apply_theme(win);
        self.dirty.set(DirtyFlags::ALL);
        self.sync_dirty(win);
        self.last_status_snap = Instant::now();
        self.refresh_status_snapshot();
        self.mark_dirty();
    }

    pub fn undo(&mut self, win: &MainWindow) {
        let Some(applied) = self.undo.undo(&mut self.cfg) else {
            return;
        };
        self.finish_undo_redo_sync(win, applied);
    }

    pub fn redo(&mut self, win: &MainWindow) {
        let Some(applied) = self.undo.redo(&mut self.cfg) else {
            return;
        };
        self.finish_undo_redo_sync(win, applied);
    }

    fn finish_undo_redo_sync(&mut self, win: &MainWindow, applied: UndoApplied) {
        match applied {
            UndoApplied::SingleParam { key, engine_val } => {
                self.send_param(&key, engine_val);
            }
            UndoApplied::RvcParam {
                key,
                engine_key,
                engine_val,
            } => {
                self.send_param(engine_key, engine_val);
                if key.starts_with("rvc_") {
                    self.save_current_persona_profile();
                }
            }
            UndoApplied::FullSnapshot {
                persona_changed,
                rvc_enable_changed,
            } => {
                self.push_all_params_to_engine();
                if persona_changed {
                    self.save_current_persona_profile();
                }
                if rvc_enable_changed {
                    self.persona_lib.load_error = false;
                    if !self.cfg.rvc_enable && self.persona_lib.loaded_key.take().is_some() {
                        if let Some(ref host) = self.engine {
                            host.rvc_unload();
                        }
                    }
                    if !self.cfg.meanvc_enable && self.persona_lib.mvc_loaded_key.take().is_some() {
                        if let Some(ref host) = self.engine {
                            host.meanvc_unload();
                        }
                    }
                    if !self.cfg.seedvc_enable && self.persona_lib.svc_loaded_key.take().is_some() {
                        if let Some(ref host) = self.engine {
                            host.seedvc_unload();
                        }
                    }
                    if !self.cfg.pcnsf_enable && self.persona_lib.pcnsf_loaded_key.take().is_some() {
                        if let Some(ref host) = self.engine {
                            host.pcnsf_unload();
                        }
                    }
                    if !self.cfg.pcnsf_enable {
                        self.reset_pcnsf_sub(win);
                    }
                    if self.cfg.rvc_enable {
                        self.ensure_rvc_loaded_or_disarm(win, false);
                    }
                    if self.cfg.meanvc_enable {
                        self.ensure_meanvc_loaded_or_disarm(win, false);
                    }
                    if self.cfg.seedvc_enable {
                        self.ensure_seedvc_loaded_or_disarm(win, false);
                    }
                    if self.cfg.pcnsf_enable {
                        self.ensure_pcnsf_loaded_or_disarm(win, false);
                    }
                }
            }
        }
        self.sync_undo_buttons(win);
        self.set_custom_preset_sel(win, -1);
        if self.calib.active {
            win.global::<ModalState>()
                .set_cal_warn_text(SharedString::from(self.calib_warning_text()));
        }
        self.sync_eq_from_cfg();
        self.sync_signal_chain_idle();
        self.dirty.set(
            DirtyFlags::PARAMS
                | DirtyFlags::PRESETS
                | DirtyFlags::PROFILE
                | DirtyFlags::RVC
                | DirtyFlags::COACH
                | DirtyFlags::CHART_PITCH
                | DirtyFlags::CHART_STUDIO
                | DirtyFlags::CHART_DOCK
                | DirtyFlags::CHART_CHAIN
                | DirtyFlags::HUD
                | DirtyFlags::TRAY
                | DirtyFlags::UNDO_BUTTONS
                | DirtyFlags::OPTICAL_SCENE
                | DirtyFlags::STATUS_SNAP
                | DirtyFlags::CONFIG_SAVE,
        );
        self.commit(win);
    }

    // ========================================================================
    // Idle-Gated 60 Hz UI Tick, Single-Shot Housekeeping & Telemetry Processor
    // ========================================================================

    /// Executes slow housekeeping tasks (toast expiry, debounced config save, save-error
    /// toast, and hotplug reconnect retry) without needing the 60 Hz tick timer to run.
    pub fn run_housekeeping(&mut self, win: &MainWindow) {
        let now = Instant::now();
        self.expire_toasts(win, now);
        self.flush_save(false);
        if let Some(msg) = self.pending_save_err_toast.take() {
            if !self.quitting {
                self.push_toast(win, &msg, ToastTone::Amber, 4500);
            }
        }
        if !self.engine_busy && self.reconnect.is_retry_due(now) {
            self.reconnect.next_at = None;
            self.start_engine_inner(win, true, false);
        }
    }

    pub fn tick(&mut self, win: &MainWindow) {
        #[cfg(unix)]
        if super::integration_hub::SIG_STOP_REQUESTED.swap(false, Ordering::SeqCst) {
            self.shutdown(win);
            self.pending_win.quit_loop = true;
            return;
        }

        let now = Instant::now();
        self.run_housekeeping(win);

        // Recording countdown (update UI only when displayed whole second changes)
        if self.lab.recording_active {
            if let Some(end) = self.lab.recording_end {
                if now >= end {
                    self.last_rec_rem_s = u64::MAX;
                    self.finish_recording(win);
                } else {
                    let rem = end.saturating_duration_since(now).as_secs() + 1;
                    if rem != self.last_rec_rem_s {
                        self.last_rec_rem_s = rem;
                        win.global::<LabState>()
                            .set_rec_btn_text(SharedString::from(format!("Stop ({rem} s)")));
                    }
                }
            }
        } else {
            self.last_rec_rem_s = u64::MAX;
        }
        if self.persona_lib.ref_rec_active {
            if let Some(end) = self.persona_lib.ref_rec_end {
                if now >= end {
                    self.last_ref_rec_rem_s = u64::MAX;
                    self.finish_self_ref_capture(win);
                } else {
                    let rem = end.saturating_duration_since(now).as_secs() + 1;
                    if rem != self.last_ref_rec_rem_s {
                        self.last_ref_rec_rem_s = rem;
                        win.global::<PersonaState>()
                            .set_ref_rec_btn_text(SharedString::from(format!("Stop & Save ({rem} s)")));
                    }
                }
            }
        } else {
            self.last_ref_rec_rem_s = u64::MAX;
        }

        if self.hud_clickthrough_dirty {
            self.apply_hud_clickthrough();
        }

        // Sample playback progress
        if self.player.is_playing() {
            if let Some(frac) = self.player.progress_frac() {
                if !self.waveform.dragging {
                    self.waveform.playhead = frac;
                }
                let dry = self.player.playing_dry();
                self.waveform.playing_original = dry;
                self.set_lab_playing(win, !dry, dry);
                if self.cfg.last_workspace == 4 {
                    self.dirty.set(DirtyFlags::CHART_WAVE);
                }
            }
        } else if self.lab.playing_wet || self.lab.playing_dry {
            self.set_lab_playing(win, false, false);
            if !self.waveform.dragging {
                self.waveform.playhead = 0.0;
            }
            if self.cfg.last_workspace == 4 {
                self.dirty.set(DirtyFlags::CHART_WAVE);
            }
        }

        // Calibration quiet phase timer
        if self.calib.active && self.calib.phase == 0 {
            let elapsed = self.calib.quiet_started.elapsed().as_secs_f32();
            let ms = win.global::<ModalState>();
            ms.set_cal_quiet_prog((elapsed / 2.0).clamp(0.0, 1.0));
            if elapsed >= 2.0 {
                self.calib.phase = 1;
                ms.set_cal_show_quiet(false);
                ms.set_cal_phase_title(
                    "Phase 2 of 2 — Read the sentence aloud at your natural volume".into(),
                );
                ms.set_cal_summary(SharedString::from(format!(
                    "Room noise floor: {:.0} dBFS {}",
                    self.calib.noise_db,
                    if self.calib.noise_db > -55.0 {
                        "(noisy room — GTCRN Neural Denoiser recommended)"
                    } else {
                        "(clean room!)"
                    }
                )));
            }
        }

        if self.coach.active {
            let sec = self.coach.t0.elapsed().as_secs();
            if sec != self.last_coach_sec {
                self.last_coach_sec = sec;
                win.global::<CoachState>()
                    .set_duration_text(SharedString::from(format!(
                        "{:02}:{:02}",
                        sec / 60,
                        sec % 60
                    )));
            }
        } else {
            self.last_coach_sec = u64::MAX;
        }

        // Demo mode animation OR real C11 engine telemetry
        if self.demo_mode {
            if self.engine_state.is_live()
                && self.window_visible
                && !self.window_occluded
                && !self.window_minimized
            {
                self.step_demo_telemetry(win);
                self.step_motion_and_gpu(win, false);
            } else {
                self.sync_dirty(win);
                self.step_motion_and_gpu(win, false);
            }
            return;
        }

        let mut got_telemetry = false;
        let mut pending_events = Vec::new();
        let mut polled_tel = FullTelemetry {
            seq: self.last_tel.seq,
            ..Default::default()
        };
        if let Some(ref host) = self.engine {
            pending_events = host.drain_events();
            if host.poll_telemetry(&mut polled_tel) {
                got_telemetry = true;
            }
        }

        for ev in pending_events {
            match ev {
                EngineEvent::Ready(_) => {
                    self.engine_state = EngineState::Live;
                    self.was_live = true;
                    if let Some(ref w) = self.worker {
                        if self.cfg.set_default_mic {
                            w.send(WorkerJob::SwitchDefaultMic {
                                enable: true,
                                restore_target: None,
                                force_check: false,
                            });
                        } else if !IS_WIN || !self.prev_default_restored {
                            let target = self.valid_prev_default_source();
                            w.send(WorkerJob::SwitchDefaultMic {
                                enable: false,
                                restore_target: (!target.is_empty()).then_some(target),
                                force_check: !IS_WIN,
                            });
                        }
                    } else {
                        let cur = default_device_fresh_for(DeviceFlow::Capture);
                        if self.cfg.set_default_mic {
                            let switched = if !is_own_virtual_mic(&cur) {
                                if !cur.is_empty() {
                                    self.default_mic_guard.record_original(&cur);
                                    self.cfg.prev_default_source = cur;
                                    self.mark_dirty();
                                    self.flush_save(true);
                                }
                                let target = active_virtual_mic_target();
                                !target.is_empty() && set_default_source(&target).is_ok()
                            } else {
                                true
                            };
                            if switched {
                                self.prev_default_restored = false;
                                let saved = self.valid_prev_default_source();
                                self.sync_worker_saved_default(Some(saved));
                            }
                        } else if (!IS_WIN || !self.prev_default_restored)
                            && any_default_capture_is_virtual()
                        {
                            self.prev_default_restored = false;
                            self.restore_default_source_if_needed();
                        }
                    }
                    if self.reconnect.active {
                        if let Some(tid) = self.reconnect.toast_id.take() {
                            self.dismiss_toast(win, tid);
                        }
                        let fb = self.reconnect.pending_fallback_mic.take();
                        self.reconnect.clear();
                        if let Some((fb_name, fb_desc)) = fb {
                            self.cfg.input_device = fb_name;
                            self.mark_dirty();
                            self.refresh_devices_async(win, false);
                            self.push_toast(
                                win,
                                &format!("Reconnected using fallback mic: {fb_desc}"),
                                ToastTone::Green,
                                4000,
                            );
                        } else {
                            self.push_toast(
                                win,
                                "Audio stream reconnected!",
                                ToastTone::Green,
                                2800,
                            );
                        }
                    }
                    self.sync_signal_chain_idle();
                    self.dirty.set(
                        DirtyFlags::STATUS
                            | DirtyFlags::COACH
                            | DirtyFlags::RVC
                            | DirtyFlags::HUD
                            | DirtyFlags::TRAY,
                    );
                    if self.cfg.rvc_enable {
                        self.ensure_rvc_loaded_or_disarm(win, false);
                    }
                    if self.cfg.meanvc_enable {
                        self.ensure_meanvc_loaded_or_disarm(win, false);
                    }
                    if self.cfg.seedvc_enable {
                        self.ensure_seedvc_loaded_or_disarm(win, false);
                    }
                    if self.cfg.pcnsf_enable {
                        self.ensure_pcnsf_loaded_or_disarm(win, false);
                    }
                    if self.pending_wizard_calib {
                        self.pending_wizard_calib = false;
                        self.open_calibration(win);
                    }
                    self.last_status_snap = Instant::now();
                    self.refresh_status_snapshot();
                }
                EngineEvent::Error(msg) => {
                    self.log_warn(format!("Engine error: {msg}"));
                    if !self.reconnect.active && !self.was_live {
                        self.push_toast(win, &msg, ToastTone::Red, 4500);
                        self.engine_state = EngineState::Error;
                        self.dirty.set(
                            DirtyFlags::STATUS
                                | DirtyFlags::COACH
                                | DirtyFlags::HUD
                                | DirtyFlags::TRAY,
                        );
                        self.last_status_snap = Instant::now();
                        self.refresh_status_snapshot();
                    }
                }
                EngineEvent::Warn(msg) => {
                    self.log_warn(msg.clone());
                    self.push_toast(win, &msg, ToastTone::Amber, 3500);
                }
                EngineEvent::Exited(rc) => {
                    if rc != 0 && !self.quitting && (self.was_live || self.reconnect.active) {
                        if self.reconnect.active {
                            if let Some(dead_host) = self.engine.take() {
                                if let Some(ref w) = self.worker {
                                    w.send(WorkerJob::DisposeHost {
                                        host: dead_host,
                                        close_aec: true,
                                    });
                                } else {
                                    dead_host.stop_shared();
                                    self.aec.close();
                                }
                            }
                            if let Some(att) = self.reconnect.schedule_next_attempt(Instant::now()) {
                                if let Some(old_tid) = self.reconnect.toast_id.take() {
                                    self.dismiss_toast(win, old_tid);
                                }
                                self.engine_state = EngineState::Reconnecting;
                                let tid = self.push_toast_with_action(
                                    win,
                                    &format!("Audio device lost — reconnecting ({att}/3)…"),
                                    ToastTone::Amber,
                                    8000,
                                    "Cancel",
                                    ToastActionKind::CancelReconnect,
                                );
                                self.reconnect.toast_id = Some(tid);
                                self.pitch_graph.live = false;
                                self.coach_pitch_graph.live = false;
                                self.sync_signal_chain_idle();
                                self.dirty.set(
                                    DirtyFlags::STATUS
                                        | DirtyFlags::COACH
                                        | DirtyFlags::CHART_PITCH
                                        | DirtyFlags::HUD
                                        | DirtyFlags::TRAY
                                        | DirtyFlags::OPTICAL_SCENE
                                        | DirtyFlags::STATUS_SNAP,
                                );
                                self.commit(win);
                                self.wake_ui();
                            } else {
                                self.cancel_reconnect(win, false);
                                self.engine_state = EngineState::Error;
                                self.push_toast(
                                    win,
                                    "Could not reconnect audio device — check Microphone in System",
                                    ToastTone::Red,
                                    5500,
                                );
                                self.stop_engine_inner(win, false, true);
                            }
                        } else {
                            self.log_warn(format!(
                                "Engine exited unexpectedly (code {rc}) — starting hotplug auto-reconnect"
                            ));
                            self.begin_hotplug_reconnect(win);
                        }
                    } else if rc != 0 {
                        self.engine_state = EngineState::Error;
                        self.stop_engine_inner(win, false, true);
                    } else {
                        self.stop_engine(win, false);
                    }
                    return;
                }
            }
        }

        if got_telemetry {
            self.apply_telemetry(win, polled_tel);
        }

        if !self.engine_state.is_active_anim() {
            let mic_d = self.mic_meter.decay_idle();
            let out_d = self.out_meter.decay_idle();
            if mic_d || out_d {
                self.dirty.set(DirtyFlags::CHART_DOCK);
            }
        }

        // Event-driven Linux PipeWire/PulseAudio graph guard (zero pactl forks!)
        if !IS_WIN && self.engine_state.is_live() {
            let cur_seq = linux_graph_event_seq();
            let graph_due = !self.pw_graph_ever_probed
                || (cur_seq > 0
                    && cur_seq != self.last_pw_graph_seq
                    && self.last_pw_guard.elapsed() >= Duration::from_millis(300))
                || (cur_seq == 0 && self.last_pw_guard.elapsed() >= Duration::from_millis(2500));
            if graph_due
                && self
                    .graph_probe_busy
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
                    .is_ok()
            {
                self.pw_graph_ever_probed = true;
                self.last_pw_graph_seq = cur_seq;
                self.last_pw_guard = now;
                let busy = self.graph_probe_busy.clone();
                let shutting_down = self.shutting_down.clone();
                let fallback_sink = self.selected_mon_name();
                let real_mic = self.selected_mic_name();
                let aec_active = self.aec.active();
                let pid = std::process::id();
                let tx = self.ui_tx.clone();
                let wake = self.ui_wake.clone();
                thread::spawn(move || {
                    if shutting_down.load(Ordering::Acquire) {
                        busy.store(false, Ordering::Release);
                        return;
                    }
                    let info = inspect_virtual_graph(Some(pid));
                    if !shutting_down.load(Ordering::Acquire) {
                        if !info.stray_writers.is_empty() && !fallback_sink.is_empty() {
                            let _ = evacuate_stray_sink_writers(&fallback_sink);
                        }
                        if info.self_capture && !real_mic.is_empty() {
                            let _ = ensure_no_feedback(&real_mic, aec_active);
                        }
                        if info.aec_bad_mon {
                            let _ = crate::audio_sys::ensure_aec_monitor_target(&fallback_sink);
                        }
                    }
                    busy.store(false, Ordering::Release);
                    if !shutting_down.load(Ordering::Acquire) {
                        let _ = tx.send(UiEvent::GraphProbeDone(info));
                        wake();
                    }
                });
            }
        }

        self.sync_dirty(win);
        self.step_motion_and_gpu(win, false);
    }

    pub fn apply_telemetry(&mut self, win: &MainWindow, tel: FullTelemetry) {
        self.last_tel = tel;
        self.mic_meter.update(tel.in_db, tel.in_pk_db);
        if self.muted {
            self.out_meter.reset();
        } else {
            self.out_meter.update(tel.out_db, tel.out_pk_db);
        }

        // Speaker-switch toast (`tel.spk_sw` increment)
        if tel.spk_sw > self.last_spk_sw {
            if self.last_spk_sw >= 0 && !self.calib.active && self.cfg.auto_formant {
                self.push_toast(win, "New voice detected – adapting…", ToastTone::Accent, 2600);
            }
            self.last_spk_sw = tel.spk_sw;
        }

        // Persist learned voice profile periodically
        if !self.calib.active {
            if tel.f0_est_hz > 50.0
                && tel.pready != 0
                && (self.cfg.f0_est - tel.f0_est_hz).abs() > 1.5
            {
                self.cfg.f0_est = tel.f0_est_hz;
                self.mark_dirty();
            }
            if tel.timbre_est > 400.0
                && tel.vbins >= 2
                && (self.cfg.timbre_est - tel.timbre_est).abs() > 15.0
            {
                self.cfg.timbre_est = tel.timbre_est;
                self.mark_dirty();
            }
            if tel.tprog >= 0.65 && tel.h12_ema.is_finite() && tel.h12_ema != 0.0 {
                let diff = self
                    .cfg
                    .h12_est
                    .map(|prev| (prev - tel.h12_ema).abs())
                    .unwrap_or(99.0);
                if diff > 0.5 {
                    self.cfg.h12_est = Some(tel.h12_ema);
                    self.mark_dirty();
                }
            }
            if tel.prof_conf > 0.0 && (self.cfg.profile_conf - tel.prof_conf).abs() > 0.03 {
                self.cfg.profile_conf = tel.prof_conf;
                self.mark_dirty();
            }
        }

        // FlashSR / PC-NSF availability & loading status (cached to avoid 60 Hz Slint string updates)
        if tel.np_state == 3 && self.cfg.pcnsf_enable {
            if self.last_pcnsf_sub_state != 3 {
                self.last_pcnsf_sub_state = 3;
                win.global::<StudioState>().set_pcnsf_sub(
                    "Loading PC-NSF-HiFiGAN 44.1 kHz ONNX session…".into(),
                );
            }
        } else if tel.np_state == 2 && self.cfg.pcnsf_enable {
            if self.last_pcnsf_sub_state != 2 {
                self.last_pcnsf_sub_state = 2;
                win.global::<StudioState>().set_pcnsf_sub(
                    "44.1 kHz neural source-filter LIVE — zero TD-PSOLA buzz while keeping your own voice.".into(),
                );
            }
        } else if tel.np_state == -1 && self.cfg.pcnsf_enable {
            self.cfg.pcnsf_enable = false;
            self.persona_lib.pcnsf_loaded_key = None;
            self.last_pcnsf_sub_state = -1;
            if let Some(ref host) = self.engine {
                host.pcnsf_unload();
            }
            self.send_param("pcnsf_enable", 0.0);
            let stu = win.global::<StudioState>();
            stu.set_pcnsf_enable(false);
            stu.set_pcnsf_sub(
                "PC-NSF-HiFiGAN load failed — check ONNX Runtime / re-verify 55 MB model.".into(),
            );
            win.global::<ShellState>()
                .set_engine_mode(self.cfg.engine_mode().as_i32());
            self.log_warn(
                "PC-NSF-HiFiGAN 44.1 kHz failed to initialize — reverted to Pure DSP".into(),
            );
            self.push_toast(
                win,
                "PC-NSF-HiFiGAN failed to load — reverted to Pure DSP",
                ToastTone::Amber,
                4200,
            );
            if self.calib.active {
                win.global::<ModalState>()
                    .set_cal_warn_text(SharedString::from(self.calib_warning_text()));
            }
            self.dirty.set(
                DirtyFlags::PARAMS
                    | DirtyFlags::RVC
                    | DirtyFlags::COACH
                    | DirtyFlags::HUD
                    | DirtyFlags::CHART_PITCH
                    | DirtyFlags::CHART_CHAIN
                    | DirtyFlags::CHART_STUDIO
                    | DirtyFlags::OPTICAL_SCENE
                    | DirtyFlags::STATUS_SNAP
                    | DirtyFlags::TRAY
                    | DirtyFlags::CONFIG_SAVE,
            );
        } else if tel.np_state == -1 && self.cfg.neural_polish && !self.np_warned {
            self.np_warned = true;
            self.log_warn(
                "Neural Polish (FlashSR) failed to initialize — check ONNX Runtime / model file"
                    .into(),
            );
            win.global::<StudioState>().set_neural_polish_sub(
                "FlashSR ONNX unavailable — check ONNX Runtime / model file".into(),
            );
            let msg = if self.cfg.seedvc_enable || self.cfg.meanvc_enable {
                "FlashSR 48 kHz Air unavailable — continuing without neural air"
            } else {
                "FlashSR neural polish unavailable — running Pure DSP"
            };
            self.push_toast(win, msg, ToastTone::Amber, 4000);
        }

        let f_in = tel.f0_hz;
        let f_out = self.effective_output_f0(&tel);
        self.pitch_graph.backend_badge = if tel.rvc_state == 1 {
            if tel.rvc_sr == 22050 {
                "Seed-VC v2".into()
            } else if tel.rvc_sr == 16000 {
                "MeanVC2".into()
            } else {
                "RVC v2".into()
            }
        } else if tel.np_state == 2 {
            "PC-NSF 44k".into()
        } else if tel.backend == 0 {
            "TRUE-ENV CEP".into()
        } else {
            "HNM-PSOLA".into()
        };
        self.pitch_graph.add(f_in, f_out);

        if tel.spec_valid != 0 {
            self.eq_canvas.pre_spec = tel.spec_pre;
            self.eq_canvas.post_spec = tel.spec_post;
        }
        let mut vowel_added = false;
        if tel.f1_hz > 100.0 && tel.f2_hz > 400.0 {
            let changed = (tel.f1_hz - self.last_vowel_f1).abs() > 0.5
                || (tel.f2_hz - self.last_vowel_f2).abs() > 0.5;
            if f_in > 45.0 || changed {
                self.last_vowel_f1 = tel.f1_hz;
                self.last_vowel_f2 = tel.f2_hz;
                self.vowel_space.add(tel.f1_hz, tel.f2_hz);
                self.coach_vowel_space.add(tel.f1_hz, tel.f2_hz);
                vowel_added = true;
            }
        }

        self.coach_pitch_graph.live = true;
        self.coach_pitch_graph.add(f_in, f_in);
        if self.coach.active && f_in > 45.0 {
            self.coach.record_sample(f_in, tel.timbre_est);
            let co = win.global::<CoachState>();
            if let Some(pct) = self.coach.in_zone_pct() {
                co.set_score_text(SharedString::from(format!("In target zone: {pct:.0}%")));
            }
            if let Some(avg_f0) = self.coach.avg_pitch_hz() {
                co.set_avg_f0_text(SharedString::from(format!("Avg pitch: {avg_f0:.0} Hz")));
            }
            if let Some(avg_vtl) = self.coach.avg_vtl_hz() {
                co.set_avg_vtl_text(SharedString::from(format!("Resonance: {avg_vtl:.0} Hz")));
            } else if tel.f2_hz > 400.0 {
                co.set_avg_vtl_text(SharedString::from(format!(
                    "Resonance (F2): {:.0} Hz",
                    tel.f2_hz
                )));
            }
        }

        // Calibration modal live updates
        if self.calib.active {
            self.calib.noise_db = tel.noise_db;
            if !self.calib.relearn_seen
                && (tel.relearn_epoch > self.calib.awaiting_relearn_epoch
                    || self.calib.opened_at.elapsed() >= Duration::from_millis(600))
            {
                self.calib.relearn_seen = true;
            }
            if self.calib.relearn_seen {
                let ms = win.global::<ModalState>();
                ms.set_cal_pitch_prog(tel.pprog as f32);
                ms.set_cal_pitch_pct(SharedString::from(format!("{:.0}%", tel.pprog * 100.0)));
                ms.set_cal_vbins(tel.vbins);
                if tel.f0_est_hz > 0.0 {
                    self.calib.f0 = tel.f0_est_hz;
                }
                if tel.timbre_est > 0.0 {
                    self.calib.vtl = tel.timbre_est;
                }
                self.calib.h12 = tel.h12_ema;
                self.calib.conf = tel.prof_conf;
                if self.calib.phase == 1
                    && tel.pprog >= 0.99
                    && tel.vbins >= 4
                    && self.calib.f0 > 0.0
                    && self.calib.vtl > 0.0
                {
                    self.calib.phase = 2;
                    let ox = win.get_orb_center_x();
                    let oy = win.get_orb_center_y();
                    self.motion.trigger_gold_milestone([ox, oy]);
                    ms.set_cal_phase_title("Calibration Locked — Voice Profile Ready!".into());
                    ms.set_cal_summary(SharedString::from(format!(
                        "Learned baseline: {:.0} Hz pitch · {:.0} Hz vocal-tract resonance · {:+.1} dB weight · room floor {:.0} dBFS.",
                        self.calib.f0, self.calib.vtl, self.calib.h12, self.calib.noise_db
                    )));
                }
            }
            self.dirty.set(DirtyFlags::CHART_CALIB);
        }

        // Auto-disarm Persona / Zero-Shot engine on load failure (-1)
        let state_changed = tel.rvc_state != self.persona_lib.last_state;
        if state_changed {
            self.persona_lib.last_state = tel.rvc_state;
        }
        if matches!(tel.rvc_state, 1..=3) {
            self.persona_lib.load_req_at = None;
        }
        let any_p = self.cfg.any_persona_enabled();
        let repeated_fast_fail = tel.rvc_state == -1
            && any_p
            && self
                .persona_lib
                .load_req_at
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(250));
        if (state_changed && tel.rvc_state == -1 && any_p) || repeated_fast_fail {
            self.persona_lib.load_error = true;
            self.persona_lib.load_req_at = None;
            self.cfg.rvc_enable = false;
            self.cfg.meanvc_enable = false;
            self.cfg.seedvc_enable = false;
            let per = win.global::<PersonaState>();
            per.set_rvc_enable(false);
            per.set_meanvc_enable(false);
            per.set_seedvc_enable(false);
            per.set_any_persona_enable(false);
            self.persona_lib.loaded_key = None;
            self.persona_lib.mvc_loaded_key = None;
            self.persona_lib.svc_loaded_key = None;
            if let Some(ref host) = self.engine {
                host.rvc_unload();
                host.meanvc_unload();
                host.seedvc_unload();
            }
            self.send_param("rvc_enable", 0.0);
            self.send_param("meanvc_enable", 0.0);
            self.send_param("seedvc_enable", 0.0);
            self.send_param("target_hz", self.cfg.effective_engine_target_hz());
            if self.calib.active {
                win.global::<ModalState>()
                    .set_cal_warn_text(SharedString::from(self.calib_warning_text()));
            }
            self.mark_dirty();
            self.push_toast(
                win,
                "Neural Persona model failed to load — automatically reverted to Pure DSP",
                ToastTone::Red,
                4500,
            );
            self.dirty.set(
                DirtyFlags::PARAMS
                    | DirtyFlags::RVC
                    | DirtyFlags::COACH
                    | DirtyFlags::HUD
                    | DirtyFlags::CHART_PITCH
                    | DirtyFlags::CHART_CHAIN
                    | DirtyFlags::CHART_STUDIO
                    | DirtyFlags::OPTICAL_SCENE
                    | DirtyFlags::STATUS_SNAP
                    | DirtyFlags::TRAY,
            );
        } else if state_changed {
            if tel.rvc_state == 1 {
                self.persona_lib.load_error = false;
            }
            self.dirty.set(DirtyFlags::RVC);
        }

        // Dock badge + Gain Advisor (`level_hint`) + hide inactive `GR` (cached to avoid 60 Hz Slint churn!)
        let (badge_txt, b_live, b_amb, b_red) = if self.muted {
            ("● muted", false, false, true)
        } else if self.bypass {
            ("● bypass", false, true, false)
        } else if tel.gate_gain > 0.2 {
            ("● voice", true, false, false)
        } else {
            ("○ silence", false, false, false)
        };
        let sh = win.global::<ShellState>();
        if badge_txt != self.last_dock_badge {
            self.last_dock_badge = badge_txt;
            sh.set_dock_badge_text(badge_txt.into());
            sh.set_dock_badge_live(b_live);
            sh.set_dock_badge_amber(b_amb);
            sh.set_dock_badge_danger(b_red);
        }

        let hint = if !self.muted && (tel.in_pk_db > -0.8 || tel.comp_gr_db < -8.0) {
            "Hitting limiter – lower Mic gain"
        } else if !self.muted && tel.gate_gain > 0.2 && tel.in_db < -42.0 {
            "Mic quiet – raise Mic gain"
        } else {
            ""
        };
        if hint != self.last_level_hint {
            self.last_level_hint = hint.to_string();
            sh.set_dock_level_hint(SharedString::from(hint));
        }

        let has_gr = tel.comp_gr_db < -0.3;
        let stats_sig = (
            tel.noise_db.round() as i32,
            (tel.lvl_gain_db * 10.0).round() as i32,
            if has_gr { (tel.comp_gr_db * 10.0).round() as i32 } else { i32::MIN },
        );
        if self.last_dock_stats_sig != Some(stats_sig) {
            self.last_dock_stats_sig = Some(stats_sig);
            let stats_str = if has_gr {
                format!(
                    "noise {:.0} dB · lvl {:+.1} dB · GR {:.1} dB",
                    tel.noise_db, tel.lvl_gain_db, tel.comp_gr_db
                )
            } else {
                format!("noise {:.0} dB · lvl {:+.1} dB", tel.noise_db, tel.lvl_gain_db)
            };
            if stats_str != self.last_dock_stats {
                self.last_dock_stats = stats_str;
                sh.set_dock_stats_text(SharedString::from(self.last_dock_stats.as_str()));
            }
        }
        let lat_ms_i = tel.lat_ms.round() as i32;
        if lat_ms_i != self.last_dock_lat_ms {
            self.last_dock_lat_ms = lat_ms_i;
            sh.set_dock_lat_text(SharedString::from(format!("≈ {lat_ms_i} ms")));
        }

        self.sync_signal_chain_idle();
        self.dirty.set(DirtyFlags::CHART_DOCK | DirtyFlags::HUD);
        match self.cfg.last_workspace {
            0 => self.dirty.set(DirtyFlags::PROFILE | DirtyFlags::CHART_PITCH),
            1 => {
                if tel.spec_valid != 0 {
                    self.dirty.set(DirtyFlags::CHART_STUDIO_EQ);
                }
                let trail_tick = !self.vowel_space.trail.is_empty()
                    && self.last_vowel_dirty_at.elapsed() >= Duration::from_millis(50);
                if vowel_added || trail_tick {
                    self.last_vowel_dirty_at = Instant::now();
                    self.dirty.set(DirtyFlags::CHART_STUDIO_VOWEL);
                }
                let w_active = tel.h12_ema.is_finite() && tel.h12_ema != 0.0;
                let w_sig = ((tel.h12_ema * 20.0).round() as i32 as u32 as u64)
                    | (((tel.h1_boost_db * 20.0).round() as i32 as u32 as u64) << 32)
                    ^ (w_active as u64);
                if w_sig != self.last_studio_weight_sig {
                    self.last_studio_weight_sig = w_sig;
                    self.dirty.set(DirtyFlags::CHART_STUDIO_WEIGHT);
                }
            }
            3 => {
                self.dirty.set(DirtyFlags::CHART_COACH_PITCH);
                let trail_tick = !self.coach_vowel_space.trail.is_empty()
                    && self.last_vowel_dirty_at.elapsed() >= Duration::from_millis(50);
                if vowel_added || trail_tick {
                    self.last_vowel_dirty_at = Instant::now();
                    self.dirty.set(DirtyFlags::CHART_COACH_VOWEL);
                }
                let w_active = tel.h12_ema.is_finite() && tel.h12_ema != 0.0;
                let w_sig =
                    ((tel.h12_ema * 20.0).round() as i32 as u32 as u64) ^ ((w_active as u64) << 40);
                if w_sig != self.last_coach_weight_sig {
                    self.last_coach_weight_sig = w_sig;
                    self.dirty.set(DirtyFlags::CHART_COACH_WEIGHT);
                }
            }
            _ => {}
        }
        // Throttle 60 Hz JSON status snapshot allocation to 10 Hz for WS/IPC clients
        if self.last_status_snap.elapsed() >= Duration::from_millis(100) {
            self.last_status_snap = Instant::now();
            self.refresh_status_snapshot();
        }
    }

    pub(crate) fn apply_stopped_default_mic_restore(
        &mut self,
        gen: u64,
        restored_default: bool,
    ) -> bool {
        if gen != self.engine_gen {
            return false;
        }
        if restored_default {
            self.prev_default_restored = true;
            self.default_mic_guard.clear();
            if IS_WIN && !self.cfg.prev_default_source.is_empty() {
                self.cfg.prev_default_source.clear();
                self.mark_dirty();
                self.flush_save(true);
            }
        }
        true
    }

    pub(crate) fn apply_config_save_result_state(&mut self, gen: u64, ok: bool) -> bool {
        if gen != self.save_gen {
            return false;
        }
        if ok {
            self.save_err_warned = false;
            self.save_retry_on_force = false;
            false
        } else {
            self.config_dirty = true;
            self.save_retry_on_force = true;
            self.last_save = Instant::now();
            if !self.save_err_warned {
                self.save_err_warned = true;
                true
            } else {
                false
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VbCableStartErrKind {
    Missing,
    OutputDisabled,
}

/// Clears stale Windows VB-Cable missing/disabled flags after a live engine start succeeds.
/// Returns `true` if either banner flag had been set.
pub(crate) fn clear_vbcable_flags_on_start_ok(
    devices: &mut super::state::DeviceRegistry,
) -> bool {
    devices.last_error_is_vbcable = false;
    let had_flag = devices.vbcable_missing || devices.vbcable_output_disabled;
    devices.vbcable_missing = false;
    devices.vbcable_output_disabled = false;
    had_flag
}

/// Updates `DeviceRegistry` VB-Cable flags on a Windows VB-Cable start/reconnect failure,
/// enforcing the `vbcable_missing` XOR `vbcable_output_disabled` invariant.
pub(crate) fn apply_vbcable_error_to_registry(
    devices: &mut super::state::DeviceRegistry,
    output_disabled: bool,
) -> VbCableStartErrKind {
    devices.last_error_is_vbcable = true;
    if output_disabled {
        devices.vbcable_missing = false;
        devices.vbcable_output_disabled = true;
        VbCableStartErrKind::OutputDisabled
    } else {
        devices.vbcable_missing = true;
        devices.vbcable_output_disabled = false;
        VbCableStartErrKind::Missing
    }
}

#[cfg(test)]
mod vbcable_state_tests {
    use super::*;
    use crate::app::optical::compute_route_shield;
    use crate::app::state::DeviceRegistry;

    #[test]
    fn start_ok_clears_stale_disabled_and_missing_flags_for_emerald_shield() {
        let mut dev = DeviceRegistry {
            vbcable_output_disabled: true,
            last_error_is_vbcable: true,
            ..Default::default()
        };
        assert!(clear_vbcable_flags_on_start_ok(&mut dev));
        assert!(!dev.vbcable_missing);
        assert!(!dev.vbcable_output_disabled);
        assert!(!dev.last_error_is_vbcable);
        assert_eq!(
            compute_route_shield(
                dev.vbcable_missing,
                dev.vbcable_output_disabled,
                EngineState::Live,
                dev.last_error_is_vbcable,
                None,
                true,
            ),
            ("Virtual Mic Live".to_string(), "emerald")
        );
    }

    #[test]
    fn vbcable_error_helper_maintains_missing_xor_disabled_on_start_and_reconnect() {
        let mut dev = DeviceRegistry {
            vbcable_missing: true,
            ..Default::default()
        };
        assert_eq!(
            apply_vbcable_error_to_registry(&mut dev, true),
            VbCableStartErrKind::OutputDisabled
        );
        assert!(!dev.vbcable_missing);
        assert!(dev.vbcable_output_disabled);
        assert!(dev.last_error_is_vbcable);

        assert_eq!(
            apply_vbcable_error_to_registry(&mut dev, false),
            VbCableStartErrKind::Missing
        );
        assert!(dev.vbcable_missing);
        assert!(!dev.vbcable_output_disabled);
        assert!(dev.last_error_is_vbcable);
    }

    #[test]
    fn stale_stopped_gen_is_ignored_and_save_err_rearms_dirty() {
        use std::sync::mpsc;
        use std::sync::Arc;
        use crate::audio_sys::{EchoCancel, VirtualMic};
        use crate::app::CliArgs;
        use crate::config::{AppConfig, AppPaths};

        let tmp = std::env::temp_dir().join(format!(
            "n3k0-coord-state-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let paths = AppPaths::with_override_dir(&tmp);
        let (tx, _rx) = mpsc::channel();
        let mut ctrl = crate::app::state::StudioController::new(
            paths,
            AppConfig::default(),
            &CliArgs::default(),
            None,
            tx,
            None,
            Arc::new(VirtualMic::new()),
            Arc::new(EchoCancel::new()),
        );
        // 1. Stale Stopped(gen=1) when engine_gen==2 must leave default-mic state untouched
        ctrl.engine_gen = 2;
        ctrl.prev_default_restored = false;
        ctrl.default_mic_guard.record_original("real_usb_mic");
        ctrl.cfg.prev_default_source = "real_usb_mic".into();
        assert!(!ctrl.apply_stopped_default_mic_restore(1, true));
        assert!(!ctrl.prev_default_restored);
        assert_eq!(ctrl.default_mic_guard.restore_target(""), Some("real_usb_mic"));
        assert_eq!(ctrl.cfg.prev_default_source, "real_usb_mic");

        // Matching Stopped(gen=2) clears guard and marks restored
        assert!(ctrl.apply_stopped_default_mic_restore(2, true));
        assert!(ctrl.prev_default_restored);
        assert_eq!(ctrl.default_mic_guard.restore_target(""), None);

        // 2. Matching ConfigSaveResult::Err must re-arm config_dirty so housekeeping retries
        ctrl.save_gen = 7;
        ctrl.config_dirty = false;
        ctrl.save_retry_on_force = false;
        ctrl.save_err_warned = false;
        assert!(ctrl.apply_config_save_result_state(7, false));
        assert!(ctrl.config_dirty, "failed async save must re-arm config_dirty");
        assert!(ctrl.save_retry_on_force);
        // Second failure suppresses duplicate toast while keeping config_dirty armed
        assert!(!ctrl.apply_config_save_result_state(7, false));
        assert!(ctrl.config_dirty);
        // Stale gen error does not touch current state
        ctrl.config_dirty = false;
        assert!(!ctrl.apply_config_save_result_state(6, false));
        assert!(!ctrl.config_dirty);
        // Matching Ok clears warning & retry flags
        assert!(!ctrl.apply_config_save_result_state(7, true));
        assert!(!ctrl.save_err_warned);
        assert!(!ctrl.save_retry_on_force);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
