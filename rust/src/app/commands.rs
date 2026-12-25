//! Core controller commands: async engine lifecycle & hotplug auto-reconnect,
//! parameter updates & undo/redo, Persona/Coach/Test Lab actions, IPC/HTTP/OSC routing,
//! idle-gated 30 Hz tick, telemetry application, drag-and-drop, and clean shutdown.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use serde_json::{json, Map, Value};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, LogicalSize, ModelRc, PhysicalPosition, SharedString, VecModel};

use crate::audio_sys::{
    active_virtual_mic_target, any_default_capture_is_virtual, decode_audio_to_48k_mono,
    default_device, default_device_fresh, detach_virtual_clients, ensure_no_feedback,
    evacuate_stray_sink_writers, extract_wav_peaks, find_paired_dry, find_vbcable_sink,
    inspect_virtual_graph, is_own_virtual_mic, linux_graph_event_seq, list_devices,
    restore_default_capture_target, set_default_source, virtual_mic_display_name,
    write_wav_16bit_48k_mono,
};
use crate::charts::hex_to_hsv;
use crate::config::{
    export_full_profile, import_full_profile, parse_param_text, preset_by_name, presets_for,
    sanitize, virtual_mic_desc, CoachSession, PersonaProfile, DENOISE_GTCRN, IS_WIN,
    MAX_WINDOW_HEIGHT, MAX_WINDOW_WIDTH, MIN_FULL_WIDTH, MIN_WINDOW_HEIGHT, MODE_FEM, MODE_MASC,
    PITCH_AUTO, PRESET_KEYS, RVC_FCPE_FILENAME, RVC_VEC_FILENAME, VERSION,
};
use crate::engine_ffi::{
    process_offline_f32_cancellable, EngineEvent, FullTelemetry, OfflineProcessRequest,
};
use crate::integrations::{
    build_diagnostics_report, valid_base_file, GlobalHotkeyManager, HotkeyAction, LocalApiServer,
    LocalIpcServer, OscArg, SystemTrayController, TrayAction, TrayState, VrchatOscListener,
};
use crate::theme::parse_hex;
use crate::win_audio::{VbCableInstaller, VbCableOutcomeKind};

use super::engine_worker::{StartSpec, WorkerJob, WorkerResult};
use super::state::{
    CalibState, DirtyFlags, ReconnectState, StudioController, ToastActionKind, ToastTone, UiEvent,
    UndoEntry, COACH_BANDS, EP_NAMES,
};
use super::{MainWindow, PersonaCardRow};

#[cfg(unix)]
pub static SIG_STOP_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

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
            win.set_sys_mic_names(ModelRc::new(VecModel::from(mics)));
            win.set_sys_mon_names(ModelRc::new(VecModel::from(mons)));
            win.set_sys_mic_idx(0);
            win.set_sys_mon_idx(0);
            win.set_wiz_mic_idx(0);
            self.vbcable_missing = false;
            win.set_vbcable_missing(false);
            return;
        }
        let sources = list_devices("sources", force);
        let sinks = list_devices("sinks", force);
        let def_src = default_device("sources");
        let def_sink = default_device("sinks");
        let vbcable_present = !IS_WIN || !find_vbcable_sink(false).is_empty();
        let vmic_display = virtual_mic_display_name(false);
        self.apply_refreshed_devices(
            win,
            sources,
            sinks,
            def_src,
            def_sink,
            vbcable_present,
            vmic_display,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_refreshed_devices(
        &mut self,
        win: &MainWindow,
        sources: Vec<crate::audio_sys::AudioDevice>,
        sinks: Vec<crate::audio_sys::AudioDevice>,
        default_source: String,
        default_sink: String,
        vbcable_present: bool,
        vmic_display: String,
    ) {
        let prev_selected_mic = {
            let cur_idx = win.get_sys_mic_idx();
            (cur_idx >= 0 && (cur_idx as usize) < self.sources.len())
                .then(|| self.sources[cur_idx as usize].name.clone())
        };
        let prev_wiz_mic = if win.get_active_modal().as_str() == "wizard" {
            let widx = win.get_wiz_mic_idx();
            (widx >= 0 && (widx as usize) < self.sources.len())
                .then(|| self.sources[widx as usize].name.clone())
        } else {
            None
        };
        self.sources = sources;
        self.sinks = sinks;

        let mic_labels: Vec<SharedString> = self
            .sources
            .iter()
            .map(|d| SharedString::from(d.desc.as_str()))
            .collect();
        let mon_labels: Vec<SharedString> = self
            .sinks
            .iter()
            .map(|d| SharedString::from(d.desc.as_str()))
            .collect();
        win.set_sys_mic_names(ModelRc::new(VecModel::from(mic_labels)));
        win.set_sys_mon_names(ModelRc::new(VecModel::from(mon_labels)));

        // When `set_default_mic` is live and `cfg.input_device` is empty, `default_source` points
        // at our virtual mic (filtered out of `self.sources`) — resolve from `prev_default_source`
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
            .sources
            .iter()
            .position(|d| d.name == want_src)
            .unwrap_or(0) as i32;
        win.set_sys_mic_idx(mic_idx);
        let wiz_idx = prev_wiz_mic
            .and_then(|nm| self.sources.iter().position(|d| d.name == nm).map(|i| i as i32))
            .unwrap_or(mic_idx);
        win.set_wiz_mic_idx(wiz_idx);

        let want_sink = if self.cfg.monitor_device.is_empty() {
            default_sink
        } else {
            self.cfg.monitor_device.clone()
        };
        let mon_idx = self
            .sinks
            .iter()
            .position(|d| d.name == want_sink)
            .unwrap_or(0) as i32;
        win.set_sys_mon_idx(mon_idx);

        if vbcable_present {
            self.vbcable_needs_reboot = false;
            if self.vbcable_last_outcome != Some(VbCableOutcomeKind::InstalledReady)
                && !self.vbcable_installer.as_ref().is_some_and(|i| i.is_running())
            {
                win.set_vbcable_status("".into());
                win.set_vbcable_progress(0.0);
            }
        }
        self.vmic_display = vmic_display.clone();
        self.vbcable_missing = IS_WIN && !self.demo_mode && !vbcable_present;
        win.set_vbcable_missing(self.vbcable_missing);
        win.set_vmic_name(SharedString::from(vmic_display.as_str()));
        if IS_WIN
            && win.get_active_modal().as_str() == "wizard"
            && !self.vbcable_installer.as_ref().is_some_and(|i| i.is_running())
        {
            self.apply_wizard_vmic_ui(win, vbcable_present, &vmic_display);
        }
    }

    pub fn selected_mic_name(&self, win: &MainWindow) -> String {
        let idx = win.get_sys_mic_idx();
        if idx >= 0 && (idx as usize) < self.sources.len() {
            self.sources[idx as usize].name.clone()
        } else {
            self.cfg.input_device.clone()
        }
    }

    pub fn selected_mon_name(&self, win: &MainWindow) -> String {
        let idx = win.get_sys_mon_idx();
        if idx >= 0 && (idx as usize) < self.sinks.len() {
            self.sinks[idx as usize].name.clone()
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
            self.engine_state = "live".into();
            self.dirty.set(DirtyFlags::STATUS | DirtyFlags::CHART_POWER | DirtyFlags::CHART_CHAIN | DirtyFlags::HUD);
            self.sync_signal_chain_idle();
            self.sync_dirty(win);
            if self.pending_wizard_calib {
                self.pending_wizard_calib = false;
                self.open_calibration(win);
            }
            return;
        }
        if !is_reconnect && self.vbcable_installer.as_ref().is_some_and(|i| i.is_running()) {
            self.pending_wizard_calib = false;
            self.push_toast(
                win,
                "VB-Cable installation is still in progress — please wait for it to finish",
                ToastTone::Amber,
                3600,
            );
            return;
        }
        if !is_restart && !is_reconnect && (self.engine.is_some() || self.engine_state == "starting") {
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
            "reconnecting".into()
        } else {
            "starting".into()
        };
        self.np_warned = false;
        self.aec_bad_mon_warned = false;
        win.set_neural_polish_sub("Hybrid DSP + neural 48 kHz upper air (+40 ms latency).".into());

        if is_restart && self.recording_active {
            self.cancel_recording(win);
        }
        let existing_host = if is_restart { self.engine.take() } else { None };
        let spec_enable = self.cfg.last_workspace == 1;
        let spec = StartSpec {
            gen: self.engine_gen,
            paths: self.paths.clone(),
            real_mic: self.selected_mic_name(win),
            mon_dev: self.selected_mon_name(win),
            low_latency: self.cfg.low_latency,
            echo_cancel: self.cfg.echo_cancel,
            set_default_mic: self.cfg.set_default_mic,
            prev_default_source: self.cfg.prev_default_source.clone(),
            f0_init: self.cfg.f0_est,
            timbre_init: self.cfg.timbre_est,
            h12_init: self.cfg.h12_est,
            conf_init: self.cfg.profile_conf,
            params: self.cfg.engine_param_pairs(self.bypass, self.muted, spec_enable),
            is_reconnect,
            existing_host,
            keep_vmic_on_restart: is_restart || was_reconnecting,
        };

        if is_restart {
            self.mic_meter.reset();
            self.out_meter.reset();
            self.last_level_hint.clear();
            self.last_tel.seq = 0;
            self.last_tel.rvc_state = 0;
            self.last_spk_sw = 0;
            self.rvc_last_state = 0;
            win.set_dock_level_hint("".into());
            win.set_dock_badge_text("starting".into());
            win.set_dock_badge_live(false);
            win.set_dock_badge_amber(true);
            win.set_dock_badge_danger(false);
            win.set_dock_stats_text("starting audio…".into());
        }
        self.pw_graph_ever_probed = false;
        let dispatched = self
            .worker
            .as_ref()
            .is_some_and(|w| w.send(WorkerJob::Start(Box::new(spec))));
        self.wake_ui();
        if !dispatched {
            self.engine_busy = false;
            self.engine_state = "error".into();
            self.log_warn("Background audio lifecycle worker is unavailable.".into());
            win.set_dock_stats_text("audio worker unavailable".into());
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
                | DirtyFlags::CHART_POWER
                | DirtyFlags::CHART_DOCK
                | DirtyFlags::HUD
                | DirtyFlags::TRAY,
        );
        self.sync_dirty(win);
        self.refresh_status_snapshot();
    }

    pub fn stop_engine(&mut self, win: &MainWindow, keep_vmic: bool) {
        self.stop_engine_inner(win, keep_vmic, false);
    }

    pub fn stop_engine_inner(&mut self, win: &MainWindow, keep_vmic: bool, preserve_error: bool) {
        if self.demo_mode {
            self.engine_state = "stopped".into();
            self.sync_signal_chain_idle();
            self.dirty.set(DirtyFlags::STATUS | DirtyFlags::CHART_POWER | DirtyFlags::CHART_CHAIN | DirtyFlags::HUD);
            self.sync_dirty(win);
            return;
        }
        self.cancel_reconnect(win, false);
        self.pending_wizard_calib = false;
        if self.calib.active {
            self.calib.active = false;
            win.set_active_modal("".into());
            win.invoke_focus_shortcuts();
        }
        if self.recording_active {
            self.cancel_recording(win);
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
        let restore_target = if !keep_vmic && !self.prev_default_restored {
            let t = if !self.cfg.prev_default_source.is_empty()
                && !is_own_virtual_mic(&self.cfg.prev_default_source)
            {
                self.cfg.prev_default_source.clone()
            } else {
                self.sources
                    .first()
                    .map(|d| d.name.clone())
                    .unwrap_or_default()
            };
            Some(t)
        } else {
            None
        };
        let detach_fallback = if !IS_WIN && !keep_vmic {
            if !self.cfg.prev_default_source.is_empty()
                && !is_own_virtual_mic(&self.cfg.prev_default_source)
            {
                self.cfg.prev_default_source.clone()
            } else {
                self.sources
                    .first()
                    .map(|d| d.name.clone())
                    .unwrap_or_default()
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

        if !preserve_error || self.engine_state != "error" {
            self.engine_state = "stopped".into();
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
        win.set_dock_level_hint("".into());
        win.set_dock_badge_text("idle".into());
        win.set_dock_badge_live(false);
        win.set_dock_badge_amber(false);
        win.set_dock_badge_danger(false);
        win.set_dock_stats_text("ready".into());
        self.rvc_loaded_key = None;
        self.rvc_load_req_at = None;
        self.rvc_last_state = 0;

        self.sync_pitch_hint(win);
        self.sync_signal_chain_idle();
        win.set_dock_lat_text(SharedString::from(format!(
            "≈ {}",
            self.estimated_idle_latency_str()
        )));
        self.dirty.set(
            DirtyFlags::STATUS
                | DirtyFlags::PROFILE
                | DirtyFlags::RVC
                | DirtyFlags::COACH
                | DirtyFlags::CHART_POWER
                | DirtyFlags::CHART_DOCK
                | DirtyFlags::CHART_PITCH
                | DirtyFlags::CHART_RES
                | DirtyFlags::CHART_STUDIO
                | DirtyFlags::CHART_COACH
                | DirtyFlags::CHART_CHAIN
                | DirtyFlags::HUD
                | DirtyFlags::TRAY,
        );
        self.sync_dirty(win);
        self.refresh_status_snapshot();
    }

    pub fn restart_engine_if_live(&mut self, win: &MainWindow) {
        if self.engine.is_some() || self.engine_state == "starting" || self.reconnect.active {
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
            win.set_active_modal("".into());
            win.invoke_focus_shortcuts();
        }
        if self.recording_active {
            self.cancel_recording(win);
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
        self.rvc_loaded_key = None;
        self.rvc_load_req_at = None;
        self.rvc_last_state = 0;
        self.last_tel.rvc_state = 0;
        self.mic_meter.reset();
        self.out_meter.reset();
        self.last_level_hint.clear();
        win.set_dock_level_hint("".into());
        win.set_dock_badge_text("reconnecting".into());
        win.set_dock_badge_live(false);
        win.set_dock_badge_amber(true);
        win.set_dock_badge_danger(false);
        win.set_dock_stats_text("reconnecting audio…".into());
        self.pitch_graph.live = false;
        self.coach_pitch_graph.live = false;
        self.engine_state = "reconnecting".into();
        if let Some(old_tid) = self.reconnect.toast_id.take() {
            self.dismiss_toast(win, old_tid);
        }
        self.reconnect = ReconnectState {
            active: true,
            attempt: 1,
            next_at: Some(Instant::now() + Duration::from_secs(2)),
            toast_id: None,
            pending_fallback_mic: None,
        };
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
                | DirtyFlags::CHART_POWER
                | DirtyFlags::CHART_DOCK
                | DirtyFlags::HUD
                | DirtyFlags::TRAY,
        );
        self.sync_dirty(win);
        self.refresh_status_snapshot();
    }

    pub fn cancel_reconnect(&mut self, win: &MainWindow, stop_vmic: bool) {
        if !self.reconnect.active {
            return;
        }
        self.reconnect.active = false;
        self.reconnect.next_at = None;
        self.reconnect.pending_fallback_mic = None;
        if let Some(tid) = self.reconnect.toast_id.take() {
            self.dismiss_toast(win, tid);
        }
        if stop_vmic {
            self.stop_engine(win, false);
            self.push_toast(win, "Auto-reconnect cancelled", ToastTone::Muted, 2200);
        }
    }

    fn handle_worker_result(&mut self, win: &MainWindow, res: WorkerResult) {
        match res {
            WorkerResult::DevicesRefreshed {
                gen,
                sources,
                sinks,
                default_source,
                default_sink,
                vbcable_present,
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
                        vmic_display,
                    );
                }
            }
            WorkerResult::RvcFilesCopied {
                count,
                last_onnx,
                last_idx,
            } => {
                if !last_onnx.is_empty() {
                    win.invoke_cancel_edits_and_refocus();
                    self.save_current_persona_profile();
                    self.rvc_load_error = false;
                    self.cfg.rvc_voice_path = last_onnx.clone();
                    self.restore_persona_profile(&last_onnx);
                }
                if !last_idx.is_empty() {
                    self.cfg.rvc_index_path = last_idx;
                    self.save_current_persona_profile();
                }
                self.refresh_rvc_models(win);
                self.dirty.set(DirtyFlags::PARAMS | DirtyFlags::PROFILE | DirtyFlags::RVC | DirtyFlags::CHART_PITCH);
                self.sync_dirty(win);
                if !last_onnx.is_empty() {
                    self.push_all_params_to_engine();
                }
                if count > 0 {
                    self.push_toast(win, &format!("Imported {count} Persona file(s)"), ToastTone::Green, 2800);
                    if self.cfg.rvc_enable && self.engine_state == "live" {
                        self.ensure_rvc_loaded_or_disarm(win, true);
                    }
                    self.mark_dirty();
                } else {
                    self.push_toast(win, "No valid .onnx / .index / .npy files imported", ToastTone::Amber, 2800);
                }
            }
            WorkerResult::ConfigSaveResult(res) => match res {
                Ok(()) => {
                    self.save_err_warned = false;
                }
                Err(e) => {
                    if !self.save_err_warned {
                        self.save_err_warned = true;
                        self.log_warn(format!("Failed saving config.json: {e}"));
                    }
                }
            },
            WorkerResult::WavPeaksReady {
                gen,
                wet_peaks,
                dry_peaks,
                duration_s,
            } => {
                if gen != self.wav_peaks_gen {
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
                if restored_default {
                    self.prev_default_restored = true;
                    if IS_WIN && !self.cfg.prev_default_source.is_empty() {
                        self.cfg.prev_default_source.clear();
                        self.mark_dirty();
                        self.flush_save(true);
                    }
                }
                if gen != self.engine_gen {
                    return;
                }
                self.engine_busy = false;
                if !preserve_error && self.engine_state != "error" {
                    self.engine_state = "stopped".into();
                }
                self.dirty.set(DirtyFlags::STATUS | DirtyFlags::CHART_POWER | DirtyFlags::HUD | DirtyFlags::TRAY);
                self.sync_dirty(win);
                self.refresh_status_snapshot();
            }
            WorkerResult::Started {
                gen,
                res,
                prev_default_saved,
                switched_default_mic,
                used_fallback_mic,
                aec_warn,
                is_reconnect,
            } => {
                if let Some(prev) = prev_default_saved {
                    self.cfg.prev_default_source = prev;
                    self.mark_dirty();
                    self.flush_save(true);
                }
                if switched_default_mic && (res.is_ok() || is_reconnect) {
                    self.prev_default_restored = false;
                }
                if let Some(w) = aec_warn {
                    self.log_warn(w);
                }
                if gen != self.engine_gen || self.quitting {
                    // Stale start result -> dispose host cleanly WITHOUT touching active engine/AEC/state!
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
                self.engine_busy = false;
                match res {
                    Ok(host) => {
                        self.engine = Some(host);
                        // Re-push live params/mute/bypass/monitor/spectrum in case any were toggled mid-start!
                        self.push_all_params_to_engine();
                        self.last_tel.seq = 0;
                        self.last_spk_sw = 0;
                        self.rvc_loaded_key = None;
                        self.rvc_last_state = 0;
                        self.pitch_graph.live = true;
                        if is_reconnect {
                            // Keep reconnect active until EngineEvent::Ready confirms devices actually opened!
                            self.engine_state = "reconnecting".into();
                            self.reconnect.pending_fallback_mic = used_fallback_mic;
                        } else {
                            self.engine_state = "starting".into();
                        }
                        self.dirty.set(DirtyFlags::STATUS | DirtyFlags::COACH | DirtyFlags::CHART_POWER | DirtyFlags::HUD | DirtyFlags::TRAY);
                        self.sync_dirty(win);
                        self.refresh_status_snapshot();
                    }
                    Err(err) => {
                        if is_reconnect && self.reconnect.active && self.reconnect.attempt < 3 {
                            if let Some(old_tid) = self.reconnect.toast_id.take() {
                                self.dismiss_toast(win, old_tid);
                            }
                            self.reconnect.attempt += 1;
                            self.reconnect.next_at = Some(Instant::now() + Duration::from_secs(2));
                            self.engine_state = "reconnecting".into();
                            let att = self.reconnect.attempt;
                            let tid = self.push_toast_with_action(
                                win,
                                &format!("Audio device lost — reconnecting ({att}/3)…"),
                                ToastTone::Amber,
                                8000,
                                "Cancel",
                                ToastActionKind::CancelReconnect,
                            );
                            self.reconnect.toast_id = Some(tid);
                        } else {
                            self.cancel_reconnect(win, false);
                            self.pending_wizard_calib = false;
                            self.engine_state = "error".into();
                            self.log_warn(format!("Engine start failed: {err}"));
                            if IS_WIN && !is_reconnect && err.contains("VB-Cable") {
                                self.vbcable_missing = true;
                                win.set_vbcable_missing(true);
                                self.push_toast_with_action(
                                    win,
                                    "Windows virtual mic not installed yet — set up VB-Cable in 1 click!",
                                    ToastTone::Amber,
                                    7000,
                                    "Set up…",
                                    ToastActionKind::OpenVirtualMicSetup,
                                );
                            } else {
                                self.push_toast(
                                    win,
                                    &if is_reconnect {
                                        "Could not reconnect audio device — check Microphone in System".to_string()
                                    } else {
                                        format!("Start failed: {err}")
                                    },
                                    ToastTone::Red,
                                    4500,
                                );
                            }
                            // Cleanly reset all live UI/badge/chart/vmic state on any terminal start/restart failure
                            self.stop_engine_inner(win, false, true);
                            return;
                        }
                        self.dirty.set(DirtyFlags::STATUS | DirtyFlags::CHART_POWER | DirtyFlags::HUD | DirtyFlags::TRAY);
                        self.sync_dirty(win);
                        self.refresh_status_snapshot();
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
            let target = if !self.cfg.prev_default_source.is_empty()
                && !is_own_virtual_mic(&self.cfg.prev_default_source)
            {
                self.cfg.prev_default_source.clone()
            } else {
                String::new()
            };
            if target.is_empty() || restore_default_capture_target(&target).is_err() {
                if let Some(fb) = list_devices("sources", true)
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
    // Parameters, Inline Text Editing, Presets & Undo/Redo
    // ========================================================================

    pub fn push_undo(&mut self, entry: UndoEntry, win: &MainWindow) {
        self.undo_stack.truncate(self.undo_pos);
        if let UndoEntry::Param {
            ref key,
            after,
            at,
            ..
        } = entry
        {
            if let Some(UndoEntry::Param {
                key: prev_k,
                after: prev_a,
                at: prev_t,
                ..
            }) = self.undo_stack.last_mut()
            {
                if prev_k == key && at.duration_since(*prev_t) < Duration::from_millis(650) {
                    *prev_a = after;
                    *prev_t = at;
                    win.set_can_undo(self.undo_pos > 0);
                    win.set_can_redo(false);
                    return;
                }
            }
        }
        self.undo_stack.push(entry);
        if self.undo_stack.len() > 80 {
            let d = self.undo_stack.len() - 80;
            self.undo_stack.drain(0..d);
        }
        self.undo_pos = self.undo_stack.len();
        win.set_can_undo(self.undo_pos > 0);
        win.set_can_redo(false);
    }

    pub fn on_param_changed(&mut self, win: &MainWindow, key: &str, raw_val: f64, record_undo: bool) {
        let prev = self.cfg.get_param(key);
        if !self.cfg.set_param(key, raw_val) {
            return;
        }
        let next = self.cfg.get_param(key);
        if (next - prev).abs() < 1e-6 {
            return;
        }
        if record_undo {
            self.push_undo(
                UndoEntry::Param {
                    key: key.to_string(),
                    before: prev,
                    after: next,
                    at: Instant::now(),
                },
                win,
            );
        }
        if key == "target_hz" {
            self.send_param("target_hz", self.cfg.effective_engine_target_hz());
        } else {
            self.send_param(key, next);
        }
        if matches!(key, "body" | "eq_pres" | "eq_sib" | "eq_air") {
            self.sync_eq_from_cfg();
        }
        if key == "denoise" {
            self.sync_signal_chain_idle();
        }
        if key == "gate" {
            self.dirty.set(DirtyFlags::CHART_DOCK);
        }
        if key == "target_hz" {
            self.dirty.set(DirtyFlags::CHART_PITCH);
        }
        if matches!(key, "formant" | "pitch_st") {
            self.dirty.set(DirtyFlags::PROFILE);
        }
        if PRESET_KEYS.contains(&key) {
            win.set_custom_preset_idx(-1);
            win.set_has_custom_selected(false);
        }
        self.dirty.set(DirtyFlags::param_section_for(key));
        self.sync_dirty(win);
        self.mark_dirty();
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
            // Invalid input -> resync formatted display cleanly
            self.dirty.set(DirtyFlags::PARAMS);
            self.sync_dirty(win);
        }
    }

    pub fn apply_preset(&mut self, win: &MainWindow, name: &str) {
        win.invoke_cancel_edits_and_refocus();
        let p = preset_by_name(self.cfg.voice_mode, name);
        let before = self.cfg.preset_param_snapshot();
        let before_preset = self.cfg.preset.clone();
        self.cfg.apply_preset_def(p);
        let after = self.cfg.preset_param_snapshot();
        let after_preset = self.cfg.preset.clone();
        self.push_undo(
            UndoEntry::Snapshot {
                before,
                after,
                before_preset,
                after_preset,
                before_pitch_mode: None,
                after_pitch_mode: None,
                before_auto_formant: None,
                after_auto_formant: None,
            },
            win,
        );
        self.push_all_params_to_engine();
        win.set_custom_preset_idx(-1);
        win.set_has_custom_selected(false);
        self.dirty.set(
            DirtyFlags::PARAMS
                | DirtyFlags::PRESETS
                | DirtyFlags::PROFILE
                | DirtyFlags::CHART_PITCH
                | DirtyFlags::CHART_STUDIO
                | DirtyFlags::HUD
                | DirtyFlags::TRAY,
        );
        self.sync_dirty(win);
        self.refresh_status_snapshot();
        self.mark_dirty();
    }

    pub fn switch_voice_mode(&mut self, win: &MainWindow, new_mode: i32) {
        let target = if new_mode == MODE_MASC { MODE_MASC } else { MODE_FEM };
        if target == self.cfg.voice_mode {
            return;
        }
        win.invoke_cancel_edits_and_refocus();
        let cur_key = self.cfg.voice_mode.to_string();
        let mut snap = Map::new();
        snap.insert("preset".into(), Value::String(self.cfg.preset.clone()));
        snap.insert("pitch_mode".into(), Value::from(self.cfg.pitch_mode));
        snap.insert("auto_formant".into(), Value::Bool(self.cfg.auto_formant));
        snap.insert("auto_cep".into(), Value::Bool(self.cfg.auto_cep));
        for &pk in PRESET_KEYS {
            snap.insert(pk.into(), Value::from(self.cfg.get_param(pk)));
        }
        self.cfg.mode_profiles.insert(cur_key, Value::Object(snap));

        self.cfg.voice_mode = target;
        let next_key = target.to_string();
        if let Some(Value::Object(saved)) = self.cfg.mode_profiles.get(&next_key).cloned() {
            if let Some(pn) = saved.get("preset").and_then(|v| v.as_str()) {
                self.cfg.preset = pn.to_string();
            }
            if let Some(pm) = saved.get("pitch_mode").and_then(|v| v.as_i64()) {
                self.cfg.pitch_mode = (pm as i32).clamp(0, 2);
            }
            if let Some(b) = saved.get("auto_formant").and_then(|v| v.as_bool()) {
                self.cfg.auto_formant = b;
            }
            if let Some(b) = saved.get("auto_cep").and_then(|v| v.as_bool()) {
                self.cfg.auto_cep = b;
            }
            for &pk in PRESET_KEYS {
                if let Some(fv) = saved.get(pk).and_then(|v| v.as_f64()) {
                    self.cfg.set_param(pk, fv);
                }
            }
        } else {
            let def = preset_by_name(target, &self.cfg.preset);
            self.cfg.apply_preset_def(def);
        }

        if !self.coach.active {
            self.coach.goal_idx = if target == MODE_MASC { 2 } else { 0 };
            self.coach_pitch_graph.target_band = Some((
                COACH_BANDS[self.coach.goal_idx].0,
                COACH_BANDS[self.coach.goal_idx].1,
            ));
        }
        self.undo_stack.clear();
        self.undo_pos = 0;
        win.set_can_undo(false);
        win.set_can_redo(false);
        self.push_all_params_to_engine();
        if self.calib.active {
            win.set_cal_warn_text(SharedString::from(self.calib_warning_text()));
        }
        win.set_custom_preset_idx(-1);
        win.set_has_custom_selected(false);
        self.apply_theme(win);
        self.dirty.set(DirtyFlags::ALL);
        self.sync_dirty(win);
        self.refresh_status_snapshot();
        self.mark_dirty();
    }

    pub fn undo(&mut self, win: &MainWindow) {
        if self.undo_pos == 0 {
            return;
        }
        self.undo_pos -= 1;
        let entry = self.undo_stack[self.undo_pos].clone();
        match entry {
            UndoEntry::Param { key, before, .. } => {
                self.cfg.set_param(&key, before);
                if key == "target_hz" {
                    self.send_param("target_hz", self.cfg.effective_engine_target_hz());
                } else {
                    self.send_param(&key, before);
                }
            }
            UndoEntry::Snapshot {
                before,
                before_preset,
                before_pitch_mode,
                before_auto_formant,
                ..
            } => {
                self.cfg.preset = before_preset;
                for (k, v) in before {
                    self.cfg.set_param(&k, v);
                }
                if let Some(pm) = before_pitch_mode {
                    self.cfg.pitch_mode = pm;
                }
                if let Some(af) = before_auto_formant {
                    self.cfg.auto_formant = af;
                }
                self.push_all_params_to_engine();
            }
        }
        win.set_custom_preset_idx(-1);
        win.set_has_custom_selected(false);
        self.dirty.set(
            DirtyFlags::PARAMS
                | DirtyFlags::PRESETS
                | DirtyFlags::PROFILE
                | DirtyFlags::COACH
                | DirtyFlags::CHART_PITCH
                | DirtyFlags::CHART_STUDIO
                | DirtyFlags::CHART_DOCK
                | DirtyFlags::HUD
                | DirtyFlags::TRAY,
        );
        self.sync_dirty(win);
        self.refresh_status_snapshot();
        self.mark_dirty();
    }

    pub fn redo(&mut self, win: &MainWindow) {
        if self.undo_pos >= self.undo_stack.len() {
            return;
        }
        let entry = self.undo_stack[self.undo_pos].clone();
        self.undo_pos += 1;
        match entry {
            UndoEntry::Param { key, after, .. } => {
                self.cfg.set_param(&key, after);
                if key == "target_hz" {
                    self.send_param("target_hz", self.cfg.effective_engine_target_hz());
                } else {
                    self.send_param(&key, after);
                }
            }
            UndoEntry::Snapshot {
                after,
                after_preset,
                after_pitch_mode,
                after_auto_formant,
                ..
            } => {
                self.cfg.preset = after_preset;
                for (k, v) in after {
                    self.cfg.set_param(&k, v);
                }
                if let Some(pm) = after_pitch_mode {
                    self.cfg.pitch_mode = pm;
                }
                if let Some(af) = after_auto_formant {
                    self.cfg.auto_formant = af;
                }
                self.push_all_params_to_engine();
            }
        }
        win.set_custom_preset_idx(-1);
        win.set_has_custom_selected(false);
        self.dirty.set(
            DirtyFlags::PARAMS
                | DirtyFlags::PRESETS
                | DirtyFlags::PROFILE
                | DirtyFlags::COACH
                | DirtyFlags::CHART_PITCH
                | DirtyFlags::CHART_STUDIO
                | DirtyFlags::CHART_DOCK
                | DirtyFlags::HUD
                | DirtyFlags::TRAY,
        );
        self.sync_dirty(win);
        self.refresh_status_snapshot();
        self.mark_dirty();
    }

    // ========================================================================
    // Persona / RVC v2 Management (v3.1 Parity: Separate FCPE, 2-Col Cards, External .onnx)
    // ========================================================================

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

        if self.rvc_downloader.as_ref().is_none_or(|d| !d.is_running()) {
            if has_vec && has_fcpe {
                win.set_rvc_base_text(SharedString::from(if has_swiftf0 {
                    "Base models ready: ContentVec v2 + FCPE + bundled SwiftF0"
                } else {
                    "Base models ready: ContentVec v2 + FCPE"
                }));
                win.set_rvc_base_color(self.pal.green.to_slint());
                win.set_rvc_dl_btn_text("Re-check".into());
                win.set_rvc_dl_running(false);
            } else if has_vec {
                win.set_rvc_base_text(SharedString::from(if has_swiftf0 {
                    "Base models ready: ContentVec v2 + bundled SwiftF0 (optional FCPE available)"
                } else {
                    "Base models ready: ContentVec v2 (optional FCPE available)"
                }));
                win.set_rvc_base_color(self.pal.green.to_slint());
                win.set_rvc_dl_btn_text("Add optional FCPE".into());
                win.set_rvc_dl_running(false);
            } else {
                win.set_rvc_base_text(SharedString::from(if has_swiftf0 {
                    "ContentVec v2 (~378 MB) required once · SwiftF0 neural pitch is already bundled!"
                } else {
                    "ContentVec v2 (~378 MB) required once before enabling Persona Mode"
                }));
                win.set_rvc_base_color(self.pal.amber.to_slint());
                win.set_rvc_dl_btn_text("Download ContentVec".into());
                win.set_rvc_dl_running(false);
            }
        }

        self.rvc_voices.clear();
        if let Ok(rd) = fs::read_dir(&self.paths.rvc_voices_dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("onnx"))
                {
                    self.rvc_voices.push(p);
                }
            }
        }
        self.rvc_voices.sort();

        // Preserve valid external `.onnx` paths outside `rvc_voices_dir`!
        if !self.cfg.rvc_voice_path.is_empty() {
            let cur = PathBuf::from(&self.cfg.rvc_voice_path);
            if cur.is_file() {
                if !self
                    .rvc_voices
                    .iter()
                    .any(|p| p.to_string_lossy() == self.cfg.rvc_voice_path)
                {
                    self.rvc_voices.push(cur);
                }
            } else {
                self.cfg.rvc_voice_path.clear();
                self.mark_dirty();
            }
        }

        let names: Vec<SharedString> = self
            .rvc_voices
            .iter()
            .map(|p| SharedString::from(p.file_stem().and_then(|s| s.to_str()).unwrap_or("voice")))
            .collect();
        win.set_rvc_voice_names(ModelRc::new(VecModel::from(names)));

        // Build 2-column PersonaCardRow grid with `{mb:.0} MB · +index` metadata!
        let card_meta = |p: &Path| -> (String, String) {
            let nm = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("voice")
                .to_string();
            let mb = fs::metadata(p).map(|m| m.len() as f64 / (1024.0 * 1024.0)).unwrap_or(0.0);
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
        while i < self.rvc_voices.len() {
            let (ln, lm) = card_meta(&self.rvc_voices[i]);
            let (has_r, rn, rm) = if i + 1 < self.rvc_voices.len() {
                let (n, m) = card_meta(&self.rvc_voices[i + 1]);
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
        win.set_rvc_voice_card_rows(ModelRc::new(VecModel::from(rows)));

        // If base models or selected voice vanished, safely disarm Persona
        if self.cfg.rvc_enable
            && (!has_vec
                || self.cfg.rvc_voice_path.is_empty()
                || !Path::new(&self.cfg.rvc_voice_path).is_file())
        {
            self.cfg.rvc_enable = false;
            self.rvc_loaded_key = None;
            self.rvc_load_req_at = None;
            win.set_rvc_enable(false);
            win.set_engine_mode(if self.cfg.neural_polish { 1 } else { 0 });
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
                    | DirtyFlags::CHART_PITCH,
            );
            self.refresh_status_snapshot();
            self.mark_dirty();
        }

        let vidx = self
            .rvc_voices
            .iter()
            .position(|p| p.to_string_lossy() == self.cfg.rvc_voice_path)
            .map(|i| i as i32)
            .unwrap_or(if self.rvc_voices.is_empty() { -1 } else { 0 });
        if vidx >= 0 && self.cfg.rvc_voice_path.is_empty() {
            self.cfg.rvc_voice_path = self.rvc_voices[vidx as usize].to_string_lossy().into_owned();
        }
        win.set_rvc_voice_idx(vidx);

        self.rvc_voice2_paths = self
            .rvc_voices
            .iter()
            .filter(|p| p.to_string_lossy() != self.cfg.rvc_voice_path)
            .cloned()
            .collect();
        let mut v2_names = vec![SharedString::from("None (single Persona)")];
        v2_names.extend(self.rvc_voice2_paths.iter().map(|p| {
            SharedString::from(p.file_stem().and_then(|s| s.to_str()).unwrap_or("voice"))
        }));
        win.set_rvc_voice2_names(ModelRc::new(VecModel::from(v2_names)));

        if !self.cfg.rvc_voice2_path.is_empty()
            && (self.cfg.rvc_voice2_path == self.cfg.rvc_voice_path
                || !Path::new(&self.cfg.rvc_voice2_path).is_file())
        {
            self.cfg.rvc_voice2_path.clear();
            self.cfg.rvc_morph = 0.0;
            win.set_rvc_morph_val(0.0);
            win.set_rvc_morph_txt("0%".into());
            self.send_param("rvc_morph", 0.0);
            self.mark_dirty();
        }

        let v2idx = if self.cfg.rvc_voice2_path.is_empty() {
            0
        } else {
            self.rvc_voice2_paths
                .iter()
                .position(|p| p.to_string_lossy() == self.cfg.rvc_voice2_path)
                .map(|i| (i + 1) as i32)
                .unwrap_or(0)
        };
        win.set_rvc_voice2_idx(v2idx);
        win.set_rvc_has_voice2(v2idx > 0);

        if !self.cfg.rvc_index_path.is_empty() && !Path::new(&self.cfg.rvc_index_path).is_file() {
            self.cfg.rvc_index_path.clear();
            self.mark_dirty();
        }
        let idx_lbl = if self.cfg.rvc_index_path.is_empty() {
            "None (optional)".to_string()
        } else {
            let p = Path::new(&self.cfg.rvc_index_path);
            let nm = p.file_name().and_then(|n| n.to_str()).unwrap_or("index");
            let kind = match p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
                "index" => " (FAISS)",
                "npy" => " (NumPy)",
                _ => "",
            };
            format!("{nm}{kind}")
        };
        win.set_rvc_index_label(SharedString::from(idx_lbl));
        self.sync_rvc_status_ui(win);
    }

    pub fn sync_rvc_status_ui(&self, win: &MainWindow) {
        let p = &self.pal;
        let live = self.engine_state == "live";
        let loaded_in_mem = live && (self.last_tel.rvc_state == 1 || self.last_tel.rvc_state == 2);
        if self.rvc_load_error {
            win.set_rvc_status_text("Status: load failed — reverted to Pure DSP".into());
            win.set_rvc_status_color(p.red.to_slint());
            win.set_rvc_show_unload(loaded_in_mem);
            return;
        }
        if !live || !self.cfg.rvc_enable {
            if loaded_in_mem {
                win.set_rvc_status_text("Status: standby in memory (using Pure DSP)".into());
                win.set_rvc_status_color(p.muted.to_slint());
                win.set_rvc_show_unload(true);
            } else {
                win.set_rvc_status_text("Status: inactive (using Pure DSP)".into());
                win.set_rvc_status_color(p.faint.to_slint());
                win.set_rvc_show_unload(false);
            }
            return;
        }
        let ep_name = EP_NAMES
            .get(self.last_tel.rvc_ep as usize)
            .copied()
            .unwrap_or("CPU");
        match self.last_tel.rvc_state {
            3 => {
                win.set_rvc_status_text("Status: loading Persona ONNX session…".into());
                win.set_rvc_status_color(p.amber.to_slint());
                win.set_rvc_show_unload(false);
            }
            1 => {
                let rt = self.last_tel.rvc_ms <= self.cfg.rvc_chunk_ms as f64;
                win.set_rvc_status_text(SharedString::from(format!(
                    "Status: LIVE on {ep_name} ({:.1} ms / {} ms — {})",
                    self.last_tel.rvc_ms,
                    self.cfg.rvc_chunk_ms,
                    if rt { "real-time" } else { "tight — try larger chunk" }
                )));
                win.set_rvc_status_color(if rt { p.green.to_slint() } else { p.amber.to_slint() });
                win.set_rvc_show_unload(true);
            }
            2 => {
                win.set_rvc_status_text("Status: loaded (waiting for audio)".into());
                win.set_rvc_status_color(p.muted.to_slint());
                win.set_rvc_show_unload(true);
            }
            -1 => {
                win.set_rvc_status_text("Status: load failed — reverted to Pure DSP".into());
                win.set_rvc_status_color(p.red.to_slint());
                win.set_rvc_show_unload(false);
            }
            _ => {
                win.set_rvc_status_text("Status: armed (starts with engine)".into());
                win.set_rvc_status_color(p.muted.to_slint());
                win.set_rvc_show_unload(false);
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
        let name = vp.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if let Some(prof) = self.cfg.persona_profiles.get(name).cloned() {
            if let Some(v) = prof.rvc_pitch_st { self.cfg.rvc_pitch_st = v; }
            if let Some(v) = prof.rvc_auto_pitch { self.cfg.rvc_auto_pitch = v; }
            if let Some(v) = prof.rvc_target_hz { self.cfg.rvc_target_hz = v; }
            if let Some(v) = prof.rvc_protect { self.cfg.rvc_protect = v; }
            if let Some(v) = prof.rvc_index_rate { self.cfg.rvc_index_rate = v; }
            if let Some(v) = prof.rvc_rms_mix { self.cfg.rvc_rms_mix = v; }
            if let Some(v) = prof.rvc_index_path {
                self.cfg.rvc_index_path = if !v.is_empty() && Path::new(&v).is_file() {
                    v
                } else {
                    String::new()
                };
            }
            if let Some(v) = prof.rvc_sid { self.cfg.rvc_sid = v; }
        } else {
            let mut auto_idx = String::new();
            if let (Some(parent), Some(stem)) = (vp.parent(), vp.file_stem().and_then(|s| s.to_str())) {
                for ext in ["index", "npy"] {
                    let cand = parent.join(format!("{stem}.{ext}"));
                    if cand.is_file() {
                        auto_idx = cand.to_string_lossy().into_owned();
                        break;
                    }
                }
            }
            self.cfg.rvc_index_path = auto_idx;
        }
    }

    pub fn request_rvc_load_if_ready(&mut self, win: &MainWindow, force: bool) -> bool {
        let (vec, fcpe) = self.rvc_base_paths();
        if !valid_base_file(&vec) {
            self.push_toast(win, "Download ContentVec v2 base model first", ToastTone::Amber, 3200);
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
        if !force && self.rvc_loaded_key.as_deref() == Some(key.as_str()) {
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
            self.rvc_loaded_key = Some(key);
            self.rvc_load_req_at = Some(Instant::now());
        }
        true
    }

    pub fn ensure_rvc_loaded_or_disarm(&mut self, win: &MainWindow, force: bool) {
        if self.cfg.rvc_enable && !self.request_rvc_load_if_ready(win, force) {
            self.cfg.rvc_enable = false;
            self.rvc_loaded_key = None;
            self.rvc_load_req_at = None;
            win.set_rvc_enable(false);
            self.send_param("rvc_enable", 0.0);
            self.send_param("target_hz", self.cfg.effective_engine_target_hz());
            self.dirty.set(
                DirtyFlags::PARAMS | DirtyFlags::RVC | DirtyFlags::COACH | DirtyFlags::HUD | DirtyFlags::CHART_PITCH,
            );
            self.sync_dirty(win);
            self.refresh_status_snapshot();
            self.mark_dirty();
        }
    }

    pub fn set_rvc_enabled(&mut self, win: &MainWindow, want: bool) -> bool {
        self.rvc_load_error = false;
        if want {
            let (vec, _) = self.rvc_base_paths();
            if !valid_base_file(&vec)
                || self.cfg.rvc_voice_path.is_empty()
                || !Path::new(&self.cfg.rvc_voice_path).is_file()
            {
                let was_enabled = self.cfg.rvc_enable;
                self.cfg.rvc_enable = false;
                win.set_rvc_enable(false);
                self.push_toast(
                    win,
                    "Install ContentVec v2 + import an .onnx Persona voice first",
                    ToastTone::Amber,
                    3400,
                );
                if was_enabled {
                    self.rvc_loaded_key = None;
                    self.rvc_load_req_at = None;
                    self.send_param("rvc_enable", 0.0);
                    self.send_param("target_hz", self.cfg.effective_engine_target_hz());
                    self.dirty.set(
                        DirtyFlags::PARAMS
                            | DirtyFlags::RVC
                            | DirtyFlags::COACH
                            | DirtyFlags::HUD
                            | DirtyFlags::CHART_PITCH
                            | DirtyFlags::CHART_CHAIN,
                    );
                    self.sync_dirty(win);
                    self.refresh_status_snapshot();
                    self.mark_dirty();
                } else {
                    self.dirty.set(DirtyFlags::PARAMS | DirtyFlags::RVC);
                    self.sync_dirty(win);
                }
                return false;
            }
            self.cfg.rvc_enable = true;
            self.send_param("rvc_enable", 1.0);
            self.send_param("target_hz", self.cfg.effective_engine_target_hz());
            self.request_rvc_load_if_ready(win, false);
        } else {
            self.cfg.rvc_enable = false;
            self.send_param("rvc_enable", 0.0);
            self.send_param("target_hz", self.cfg.effective_engine_target_hz());
        }
        if self.calib.active {
            win.set_cal_warn_text(SharedString::from(self.calib_warning_text()));
        }
        self.dirty.set(
            DirtyFlags::PARAMS
                | DirtyFlags::PROFILE
                | DirtyFlags::RVC
                | DirtyFlags::COACH
                | DirtyFlags::HUD
                | DirtyFlags::CHART_PITCH
                | DirtyFlags::CHART_CHAIN,
        );
        self.sync_dirty(win);
        self.refresh_status_snapshot();
        self.mark_dirty();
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
            self.push_toast(win, "Importing Persona voice file(s)…", ToastTone::Accent, 2400);
        }
    }

    // ========================================================================
    // Coach Session Management
    // ========================================================================

    pub fn sync_coach_notice(&self, win: &MainWindow) {
        let mut msgs = Vec::new();
        let mut show_start = false;
        match self.engine_state.as_str() {
            "live" => {
                if self.cfg.rvc_enable {
                    msgs.push("Persona mode is active — enable Auto A/B bypass to hear your natural voice.".to_string());
                }
                if !self.connected_apps.is_empty() && self.coach.active && self.coach.forced_bypass {
                    let first: Vec<&str> = self.connected_apps.iter().take(2).map(|s| s.as_str()).collect();
                    msgs.push(format!(
                        "Auto A/B bypass is active while {} is listening to the virtual mic.",
                        first.join(", ")
                    ));
                }
            }
            "starting" => {
                msgs.push("Engine is starting — live pitch & resonance coaching will begin momentarily…".to_string());
            }
            "reconnecting" => {
                msgs.push("Reconnecting audio device — coaching will resume once audio returns…".to_string());
            }
            _ => {
                msgs.push("Engine is stopped — start it to see live pitch & resonance coaching.".to_string());
                show_start = true;
            }
        }
        win.set_coach_notice_text(SharedString::from(msgs.join(" ")));
        win.set_coach_show_start(show_start);
    }

    pub fn sync_coach_history_ui(&self, win: &MainWindow) {
        if self.cfg.coach_history.is_empty() {
            win.set_coach_history_text(
                "Complete a practice session to track your pitch & resonance progress.".into(),
            );
            return;
        }
        let lines: Vec<String> = self
            .cfg
            .coach_history
            .iter()
            .rev()
            .take(5)
            .map(|h| {
                format!(
                    "• {}  {}: {:.0}% in zone · {:.0} Hz",
                    h.date, h.goal, h.in_zone_pct, h.avg_f0
                )
            })
            .collect();
        win.set_coach_history_text(SharedString::from(lines.join("\n")));
    }

    pub fn toggle_coach_session(&mut self, win: &MainWindow) {
        if self.coach.active {
            self.finish_coach_session(win);
        } else {
            if self.engine_state != "live" {
                self.push_toast(
                    win,
                    "Press Start first to begin a Voice Coach session",
                    ToastTone::Amber,
                    2800,
                );
                return;
            }
            self.coach.active = true;
            self.coach.t0 = Instant::now();
            self.coach.voiced_ticks = 0;
            self.coach.in_zone_ticks = 0;
            self.coach.f0_sum = 0.0;
            self.coach.vtl_sum = 0.0;
            self.coach.vtl_n = 0;
            self.coach_pitch_graph.clear();
            self.coach_vowel_space.clear();
            self.last_vowel_f1 = 0.0;
            self.last_vowel_f2 = 0.0;
            self.coach_pitch_graph.live = true;
            win.set_coach_score_text("In target zone: —".into());
            win.set_coach_avg_f0_text("Avg pitch: —".into());
            win.set_coach_avg_vtl_text("Resonance: —".into());
            win.set_coach_duration_text("00:00".into());

            if self.coach.auto_bypass && !self.bypass {
                self.coach.forced_bypass = true;
                self.set_bypass(win, true, false);
            } else {
                self.coach.forced_bypass = false;
            }
            win.set_coach_active(true);
            self.sync_coach_notice(win);
            self.dirty.set(DirtyFlags::CHART_COACH);
            self.sync_dirty(win);
        }
    }

    pub fn finish_coach_session(&mut self, win: &MainWindow) {
        self.coach.active = false;
        self.coach_pitch_graph.live = false;
        win.set_coach_active(false);
        if self.coach.forced_bypass {
            self.coach.forced_bypass = false;
            self.set_bypass(win, false, false);
        }
        if self.coach.voiced_ticks >= 5 {
            let pct = 100.0 * (self.coach.in_zone_ticks as f64) / (self.coach.voiced_ticks.max(1) as f64);
            let avg_f0 = self.coach.f0_sum / (self.coach.voiced_ticks.max(1) as f64);
            let avg_vtl = if self.coach.vtl_n > 0 {
                self.coach.vtl_sum / (self.coach.vtl_n as f64)
            } else {
                0.0
            };
            self.cfg.coach_history.push(CoachSession {
                date: Local::now().format("%Y-%m-%d %H:%M").to_string(),
                goal: COACH_BANDS[self.coach.goal_idx].2.to_string(),
                in_zone_pct: (pct * 10.0).round() / 10.0,
                avg_f0: (avg_f0 * 10.0).round() / 10.0,
                avg_vtl: avg_vtl.round(),
                seconds: self.coach.t0.elapsed().as_secs() as u32,
            });
            if self.cfg.coach_history.len() > 25 {
                let n = self.cfg.coach_history.len() - 25;
                self.cfg.coach_history.drain(0..n);
            }
            self.sync_coach_history_ui(win);
            self.mark_dirty();
        }
        self.sync_coach_notice(win);
    }

    // ========================================================================
    // Test Lab (Recording, Monitor-Targeted Playback, Take Bank & Offline Render)
    // ========================================================================

    pub fn refresh_takes(&mut self, win: &MainWindow) {
        if self.demo_mode {
            return;
        }
        self.takes.clear();
        if let Ok(rd) = fs::read_dir(&self.paths.record_dir) {
            let mut dated: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_file() {
                    continue;
                }
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if !name.ends_with(".wav") || name.ends_with("-original.wav") {
                    continue;
                }
                if let Ok(m) = ent.metadata().and_then(|m| m.modified()) {
                    dated.push((m, p));
                }
            }
            dated.sort_by_key(|a| std::cmp::Reverse(a.0));
            for (_, p) in dated.into_iter().take(20) {
                let dry = find_paired_dry(&p);
                self.takes.push((p, dry));
            }
        }
        let labels: Vec<SharedString> = self
            .takes
            .iter()
            .map(|(w, d)| {
                let nm = w.file_name().and_then(|n| n.to_str()).unwrap_or("take.wav");
                SharedString::from(if d.is_some() {
                    format!("{nm} [A/B ready]")
                } else {
                    nm.to_string()
                })
            })
            .collect();
        win.set_lab_take_labels(ModelRc::new(VecModel::from(labels)));
        let sel = win.get_lab_selected_take_idx();
        let valid = sel >= 0 && (sel as usize) < self.takes.len();
        if !valid {
            win.set_lab_selected_take_idx(-1);
        }
        win.set_lab_has_selected_take(valid);
    }

    pub fn load_take_into_waveform(&mut self, win: &MainWindow, wet: Option<PathBuf>, dry: Option<PathBuf>) {
        self.last_wet = wet.clone();
        self.last_dry = dry.clone();
        self.wav_peaks_gen = self.wav_peaks_gen.wrapping_add(1);
        let gen = self.wav_peaks_gen;
        self.waveform.playhead = 0.0;
        self.waveform.playing_original = false;
        self.waveform.dragging = false;
        self.player.invalidate_cache();
        win.set_lab_can_play_wet(self.last_wet.as_ref().is_some_and(|p| p.exists()));
        win.set_lab_can_play_dry(self.last_dry.as_ref().is_some_and(|p| p.exists()));
        win.set_lab_can_audition(self.last_dry.as_ref().is_some_and(|p| p.exists()));
        if let Some(ref w) = self.worker {
            if w.send(WorkerJob::ExtractWavPeaks { gen, wet, dry }) {
                self.dirty.set(DirtyFlags::CHART_WAVE);
                self.sync_dirty(win);
                return;
            }
        }
        let (wp, wd) = self
            .last_wet
            .as_deref()
            .map(|p| extract_wav_peaks(p, 120))
            .unwrap_or_default();
        let (dp, dd) = self
            .last_dry
            .as_deref()
            .map(|p| extract_wav_peaks(p, 120))
            .unwrap_or_default();
        self.waveform.wet_peaks = wp;
        self.waveform.dry_peaks = dp;
        self.waveform.duration_s = wd.max(dd);
        self.dirty.set(DirtyFlags::CHART_WAVE);
        self.sync_dirty(win);
    }

    pub fn play_take_clip(&mut self, win: &MainWindow, path: &Path, start_frac: f64, dry: bool) {
        let mon_dev = self.selected_mon_name(win);
        let gain_lin = 10.0_f32.powf(self.cfg.mon_gain as f32 / 20.0).clamp(0.05, 2.0);
        let dur = self.waveform.duration_s;
        self.waveform.playing_original = dry;
        self.waveform.playhead = start_frac.clamp(0.0, 1.0);
        if let Err(e) = self
            .player
            .play_on_device(path, dur, start_frac, dry, &mon_dev, gain_lin)
        {
            self.push_toast(win, &format!("Playback failed: {e}"), ToastTone::Amber, 3000);
        } else {
            win.set_lab_playing_wet(!dry);
            win.set_lab_playing_dry(dry);
            self.dirty.set(DirtyFlags::CHART_WAVE);
            self.sync_dirty(win);
            self.wake_ui();
        }
    }

    pub fn toggle_recording(&mut self, win: &MainWindow) {
        if self.recording_active {
            self.finish_recording(win);
            return;
        }
        if self.engine.is_none() || self.engine_state != "live" {
            self.push_toast(
                win,
                "Start the voice changer first to record a test take",
                ToastTone::Amber,
                3000,
            );
            return;
        }
        self.player.stop();
        let _ = fs::create_dir_all(&self.paths.record_dir);
        let stamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
        let wet = self.paths.record_dir.join(format!("test-{stamp}.wav"));
        let dry = self.paths.record_dir.join(format!("test-{stamp}-original.wav"));
        if let Some(ref host) = self.engine {
            host.record_start(&wet.to_string_lossy(), &dry.to_string_lossy());
        }
        self.recording_active = true;
        self.recording_wet = Some(wet);
        self.recording_dry = Some(dry);
        self.recording_end = Some(Instant::now() + Duration::from_secs(self.cfg.record_seconds as u64));
        win.set_lab_is_recording(true);
        win.set_lab_rec_btn_text(SharedString::from(format!("Stop ({} s)", self.cfg.record_seconds)));
        win.set_lab_status_text("Recording Original + Changed simultaneously…".into());
    }

    pub fn finish_recording(&mut self, win: &MainWindow) {
        if !self.recording_active {
            return;
        }
        if let Some(ref host) = self.engine {
            host.record_stop();
        }
        self.recording_active = false;
        self.recording_end = None;
        self.waveform.dragging = false;
        win.set_lab_is_recording(false);
        win.set_lab_rec_btn_text(SharedString::from(format!("Record {} s", self.cfg.record_seconds)));
        let wet = self.recording_wet.take();
        let dry = self.recording_dry.take();
        self.load_take_into_waveform(win, wet.clone(), dry);
        self.refresh_takes(win);
        if self.takes.first().is_some_and(|(w, _)| Some(w) == self.last_wet.as_ref()) {
            win.set_lab_selected_take_idx(0);
            win.set_lab_has_selected_take(true);
        }
        if let Some(w) = wet {
            win.set_lab_status_text(SharedString::from(format!("Saved take: {}", w.display())));
            // v3.1 parity: auto-play Changed clip immediately after recording finishes!
            if w.exists() {
                self.play_take_clip(win, &w, 0.0, false);
            }
        }
    }

    pub fn cancel_recording(&mut self, win: &MainWindow) {
        if !self.recording_active {
            return;
        }
        if let Some(ref host) = self.engine {
            host.record_stop();
        }
        self.recording_active = false;
        self.recording_end = None;
        self.waveform.dragging = false;
        win.set_lab_is_recording(false);
        win.set_lab_rec_btn_text(SharedString::from(format!("Record {} s", self.cfg.record_seconds)));
        let wet = self.recording_wet.take();
        let dry = self.recording_dry.take();
        for p in [wet, dry].into_iter().flatten() {
            let _ = fs::remove_file(&p);
        }
        win.set_lab_status_text("".into());
    }

    pub fn build_offline_request(&self, samples: Vec<f32>) -> OfflineProcessRequest {
        let mut rvc_voice = String::new();
        let mut rvc_voice2 = String::new();
        let mut rvc_vec = String::new();
        let mut rvc_fcpe = String::new();
        let mut rvc_index = String::new();
        if self.cfg.rvc_enable && !self.cfg.rvc_voice_path.is_empty() {
            let (vec, fcpe) = self.rvc_base_paths();
            if valid_base_file(&vec) && Path::new(&self.cfg.rvc_voice_path).is_file() {
                rvc_voice = self.cfg.rvc_voice_path.clone();
                rvc_voice2 = self.cfg.rvc_voice2_path.clone();
                rvc_vec = vec.to_string_lossy().into_owned();
                if valid_base_file(&fcpe) {
                    rvc_fcpe = fcpe.to_string_lossy().into_owned();
                }
                rvc_index = self.cfg.rvc_index_path.clone();
            }
        }
        OfflineProcessRequest {
            input_f32: samples,
            low_latency: self.cfg.low_latency,
            f0_init: self.cfg.f0_est,
            timbre_init: self.cfg.timbre_est,
            h12_init: self.cfg.h12_est,
            conf_init: self.cfg.profile_conf,
            params: self.cfg.engine_param_pairs(false, false, false),
            rvc_voice,
            rvc_voice2,
            rvc_vec,
            rvc_fcpe,
            rvc_index,
        }
    }

    pub fn start_audition_job(&mut self, win: &MainWindow) {
        if self.lab_busy || self.recording_active {
            return;
        }
        let Some(dry_path) = self.last_dry.clone().filter(|p| p.exists()) else {
            self.push_toast(
                win,
                "Record a test take first so there is an original clip to audition",
                ToastTone::Amber,
                3000,
            );
            return;
        };
        self.player.stop();
        self.lab_busy = true;
        self.offline_cancel.store(0, Ordering::Release);
        win.set_lab_busy_processing(true);
        win.set_lab_status_text("Re-processing dry take with your current settings…".into());

        let rec_dir = self.paths.record_dir.clone();
        let req_template = self.build_offline_request(Vec::new());
        let cancel = self.offline_cancel.clone();
        let tx = self.ui_tx.clone();
        let wake = self.ui_wake.clone();
        self.wake_ui();
        thread::spawn(move || {
            let job = (|| -> Result<PathBuf, String> {
                let samples = decode_audio_to_48k_mono(&dry_path)?;
                let mut req = req_template;
                req.input_f32 = samples;
                let (out, _) = process_offline_f32_cancellable(&req, &cancel)?;
                let stem = dry_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("take")
                    .trim_end_matches("-original")
                    .trim_start_matches("test-");
                let ts = Local::now().format("%H%M%S-%3f").to_string();
                let out_path = rec_dir.join(format!("audition-{stem}-{ts}.wav"));
                write_wav_16bit_48k_mono(&out_path, &out).map_err(|e| e.to_string())?;
                Ok(out_path)
            })();
            match job {
                Ok(wet_out) => {
                    let _ = tx.send(UiEvent::OfflineAuditionDone { wet_out, dry_path });
                }
                Err(err) => {
                    let _ = tx.send(UiEvent::OfflineFailed(err));
                }
            }
            wake();
        });
    }

    pub fn start_offline_file_job(&mut self, win: &MainWindow, src_path: PathBuf) {
        if self.lab_busy || self.recording_active {
            return;
        }
        self.player.stop();
        self.lab_busy = true;
        self.offline_cancel.store(0, Ordering::Release);
        win.set_lab_busy_processing(true);
        win.set_lab_status_text(SharedString::from(format!(
            "Processing {} offline…",
            src_path.file_name().and_then(|n| n.to_str()).unwrap_or("clip")
        )));

        let rec_dir = self.paths.record_dir.clone();
        let req_template = self.build_offline_request(Vec::new());
        let cancel = self.offline_cancel.clone();
        let tx = self.ui_tx.clone();
        let wake = self.ui_wake.clone();
        self.wake_ui();
        thread::spawn(move || {
            let job = (|| -> Result<(PathBuf, PathBuf), String> {
                let _ = fs::create_dir_all(&rec_dir);
                let samples = decode_audio_to_48k_mono(&src_path)?;
                let mut req = req_template;
                req.input_f32 = samples.clone();
                let (out, _) = process_offline_f32_cancellable(&req, &cancel)?;
                let stamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
                let dry_out = rec_dir.join(format!("clip-{stamp}-original.wav"));
                let wet_out = rec_dir.join(format!("clip-{stamp}.wav"));
                write_wav_16bit_48k_mono(&dry_out, &samples).map_err(|e| e.to_string())?;
                if let Err(e) = write_wav_16bit_48k_mono(&wet_out, &out) {
                    let _ = fs::remove_file(&dry_out);
                    return Err(e.to_string());
                }
                Ok((wet_out, dry_out))
            })();
            match job {
                Ok((wet, dry)) => {
                    let _ = tx.send(UiEvent::OfflineFileDone { wet, dry });
                }
                Err(err) => {
                    let _ = tx.send(UiEvent::OfflineFailed(err));
                }
            }
            wake();
        });
    }

    // ========================================================================
    // Drag-and-Drop File Routing (Persona & Test Lab)
    // ========================================================================

    pub fn handle_dropped_file(&mut self, win: &MainWindow, path: PathBuf) {
        win.set_drop_hover(false);
        if self.demo_mode || !path.is_file() {
            return;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match ext.as_str() {
            "onnx" | "index" | "npy" => {
                if self.cfg.last_workspace != 2 {
                    self.switch_workspace(win, 2);
                }
                self.enqueue_rvc_file_import(win, vec![path]);
            }
            "wav" | "mp3" | "flac" | "ogg" | "oga" | "m4a" | "aac" => {
                if self.cfg.last_workspace != 4 {
                    self.switch_workspace(win, 4);
                }
                self.start_offline_file_job(win, path);
            }
            "n3k0profile" => {
                self.import_backup_file(win, &path);
            }
            "json" => {
                self.import_preset_json_file(win, &path);
            }
            _ => {
                self.push_toast(
                    win,
                    "Drop .onnx/.index/.npy (Persona) or .wav/.mp3/.flac/.ogg/.m4a (Test Lab)",
                    ToastTone::Muted,
                    3200,
                );
            }
        }
    }

    // ========================================================================
    // Toggles: Bypass / Mute / Monitor / Workspace / Compact / Simple / HUD
    // ========================================================================

    pub fn set_bypass(&mut self, win: &MainWindow, on: bool, external: bool) {
        self.bypass = on;
        self.send_param("bypass", if on { 1.0 } else { 0.0 });
        if external && self.coach.forced_bypass {
            self.coach.forced_bypass = false;
        }
        win.set_bypassed(on);
        self.sync_signal_chain_idle();
        self.dirty.set(DirtyFlags::STATUS | DirtyFlags::COACH | DirtyFlags::HUD | DirtyFlags::TRAY);
        self.sync_dirty(win);
        self.refresh_status_snapshot();
    }

    pub fn set_mute(&mut self, win: &MainWindow, on: bool) {
        self.muted = on;
        self.send_param("mute", if on { 1.0 } else { 0.0 });
        win.set_muted(on);
        if on {
            self.out_meter.reset();
        }
        self.sync_signal_chain_idle();
        self.dirty.set(DirtyFlags::STATUS | DirtyFlags::CHART_DOCK | DirtyFlags::HUD | DirtyFlags::TRAY);
        self.sync_dirty(win);
        self.refresh_status_snapshot();
    }

    pub fn set_monitor(&mut self, win: &MainWindow, on: bool) {
        self.cfg.mon_enable = on;
        self.send_param("mon_enable", if on { 1.0 } else { 0.0 });
        win.set_monitor_on(on);
        self.dirty.set(DirtyFlags::HUD | DirtyFlags::TRAY);
        self.sync_dirty(win);
        self.refresh_status_snapshot();
        self.mark_dirty();
    }

    pub fn switch_workspace(&mut self, win: &MainWindow, idx: i32) {
        win.invoke_focus_shortcuts();
        let w = idx.clamp(0, 5);
        if (w == 1 || w == 3) && self.cfg.simple_mode {
            self.cfg.simple_mode = false;
            win.set_simple_mode(false);
        }
        if w != 0 && self.cfg.compact_mode {
            self.toggle_compact(win);
        }
        if self.cfg.last_workspace == 3 && w != 3 && self.coach.active {
            self.finish_coach_session(win);
        }
        self.cfg.last_workspace = w;
        win.set_active_workspace(w);
        self.send_param("spectrum", if w == 1 { 1.0 } else { 0.0 });
        if w == 2 {
            self.refresh_rvc_models(win);
        } else if w == 4 {
            self.refresh_takes(win);
        } else if w == 5 {
            self.refresh_devices_async(win, false);
        }
        self.dirty.set(DirtyFlags::ALL_CHARTS);
        self.sync_dirty(win);
        self.mark_dirty();
    }

    pub fn toggle_compact(&mut self, win: &MainWindow) {
        win.invoke_focus_shortcuts();
        self.cfg.compact_mode = !self.cfg.compact_mode;
        win.set_compact_mode(self.cfg.compact_mode);
        let sf = win.window().scale_factor().max(1.0);
        let sz = win.window().size();
        let cur_w_log = (sz.width as f32 / sf).round();
        let cur_h_log = (sz.height as f32 / sf)
            .round()
            .clamp(MIN_WINDOW_HEIGHT as f32, MAX_WINDOW_HEIGHT as f32);
        if self.cfg.compact_mode {
            if self.coach.active {
                self.finish_coach_session(win);
            }
            if self.cfg.last_workspace != 0 {
                self.cfg.last_workspace = 0;
                win.set_active_workspace(0);
                self.send_param("spectrum", 0.0);
            }
            if cur_w_log > 600.0 {
                self.cfg.full_width =
                    cur_w_log.clamp(MIN_FULL_WIDTH as f32, MAX_WINDOW_WIDTH as f32) as i32;
                self.cfg.window_w = self.cfg.full_width;
            }
            win.window().with_winit_window(|w| {
                if w.is_maximized() {
                    w.set_maximized(false);
                }
            });
            self.cfg.window_maximized = false;
            win.window().set_size(LogicalSize::new(450.0, cur_h_log));
        } else {
            let target_w = self.cfg.full_width.clamp(MIN_FULL_WIDTH, MAX_WINDOW_WIDTH) as f32;
            win.window().set_size(LogicalSize::new(target_w, cur_h_log));
        }
        self.dirty.set(DirtyFlags::ALL_CHARTS);
        self.sync_dirty(win);
        self.mark_dirty();
    }

    pub fn toggle_simple(&mut self, win: &MainWindow) {
        self.cfg.simple_mode = !self.cfg.simple_mode;
        win.set_simple_mode(self.cfg.simple_mode);
        if self.cfg.simple_mode && (self.cfg.last_workspace == 1 || self.cfg.last_workspace == 3) {
            self.switch_workspace(win, 0);
        }
        self.mark_dirty();
    }

    pub fn apply_hud_clickthrough(&mut self) {
        let Some(ref hud) = self.hud_win else {
            self.hud_clickthrough_dirty = false;
            return;
        };
        let want_ct = self.cfg.hud_clickthrough;
        let applied = hud
            .window()
            .with_winit_window(|w| {
                let _ = w.set_cursor_hittest(!want_ct);
            })
            .is_some();
        self.hud_clickthrough_dirty = !applied;
    }

    pub fn toggle_hud(&mut self, win: &MainWindow) {
        if self.quitting {
            return;
        }
        if self.hud_is_open() {
            self.pending_win.create_hud = false;
            if let Some(hud) = self.hud_win.take() {
                self.pending_win.queue_hide_hud(hud);
            }
            self.hud_clickthrough_dirty = false;
            self.cfg.hud_visible = false;
            win.set_hud_visible(false);
            self.dirty.set(DirtyFlags::TRAY);
            self.sync_dirty(win);
            self.mark_dirty();
            return;
        }
        self.pending_win.queue_create_hud();
        self.hud_clickthrough_dirty = self.cfg.hud_clickthrough;
        self.cfg.hud_visible = true;
        win.set_hud_visible(true);
        self.dirty.set(DirtyFlags::TRAY);
        self.sync_dirty(win);
        self.mark_dirty();
    }

    // ========================================================================
    // Calibration & Setup Wizard Helpers
    // ========================================================================

    pub fn calib_warning_text(&self) -> String {
        let mut parts = Vec::new();
        let pitch_paused = self.cfg.pitch_mode != PITCH_AUTO
            && !(self.cfg.rvc_enable && self.cfg.rvc_auto_pitch);
        if pitch_paused {
            parts.push("Pitch learning paused — switch back to Auto · speech to finish calibration.");
        }
        if !self.cfg.auto_formant {
            parts.push("Timbre learning paused — enable 'Adapt to my voice' to learn vowel clusters.");
        }
        parts.join(" ")
    }

    pub fn open_calibration(&mut self, win: &MainWindow) {
        if self.engine_state != "live" && !self.demo_mode {
            self.push_toast(
                win,
                "Start the voice changer first to calibrate your voice",
                ToastTone::Amber,
                3200,
            );
            return;
        }
        let prev_f0 = if self.calib.active { self.calib.prev_f0 } else { self.cfg.f0_est };
        let prev_timbre = if self.calib.active { self.calib.prev_timbre } else { self.cfg.timbre_est };
        let prev_h12 = if self.calib.active { self.calib.prev_h12 } else { self.cfg.h12_est };
        let prev_conf = if self.calib.active { self.calib.prev_conf } else { self.cfg.profile_conf };
        let cur_epoch = self.last_tel.relearn_epoch;

        if let Some(ref host) = self.engine {
            host.relearn();
        }
        self.calib = CalibState {
            active: true,
            phase: 0,
            quiet_started: Instant::now(),
            opened_at: Instant::now(),
            awaiting_relearn_epoch: cur_epoch,
            relearn_seen: self.demo_mode,
            noise_db: self.last_tel.noise_db,
            prev_f0,
            prev_timbre,
            prev_h12,
            prev_conf,
            ..Default::default()
        };
        win.set_cal_phase_title("Phase 1 of 2 — Room Noise Floor Check (stay quiet for 2 seconds…)".into());
        win.set_cal_show_quiet(true);
        win.set_cal_quiet_prog(0.0);
        win.set_cal_warn_text(SharedString::from(self.calib_warning_text()));
        win.set_cal_pitch_prog(0.0);
        win.set_cal_pitch_pct("0%".into());
        win.set_cal_vbins(0);
        win.set_cal_summary(
            "Measuring ambient room floor… then read the sentence above in your normal speaking voice.".into(),
        );
        win.set_active_modal("calib".into());
        win.invoke_focus_shortcuts();
        self.dirty.set(DirtyFlags::CHART_CALIB);
        self.sync_dirty(win);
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
                .unwrap_or_else(|| win.get_sys_mic_idx())
        } else {
            win.get_sys_mic_idx()
        };
        win.set_wiz_mic_idx(cur_mic_idx);
        self.refresh_devices_async(win, true);
        self.wiz_room_touched = false;
        win.set_wiz_step(step.clamp(0, 3));
        // 3-state room choice: 0=Quiet(off), 1=Noisy(GTCRN), -1=Bark DSP active
        let rc = if self.cfg.denoise < 0.02 {
            0
        } else if self.cfg.denoise_mode == DENOISE_GTCRN {
            1
        } else {
            -1
        };
        win.set_wiz_room_choice(rc);
        self.refresh_wizard_vmic(win);
        win.set_active_modal("wizard".into());
        win.invoke_focus_shortcuts();
    }

    fn apply_wizard_vmic_ui(&self, win: &MainWindow, present: bool, vm: &str) {
        if IS_WIN {
            if present {
                win.set_wiz_vmic_title(SharedString::from(format!(
                    "Virtual audio cable detected: {vm}"
                )));
                win.set_wiz_vmic_color(self.pal.green.to_slint());
                win.set_wiz_vmic_desc(
                    "Windows virtual routing is ready out of the box. You can also toggle 'Make it the system default mic while live' in System.".into(),
                );
            } else if self.vbcable_needs_reboot {
                win.set_wiz_vmic_title(
                    "VB-Cable installed — restart Windows once to finalize".into(),
                );
                win.set_wiz_vmic_color(self.pal.amber.to_slint());
                win.set_wiz_vmic_desc(
                    "VB-Cable finished installing. Restart Windows once so Discord, VRChat, and N3K0 can see CABLE Input / Output, or click Re-check if you already restarted.".into(),
                );
            } else {
                win.set_wiz_vmic_title("Virtual audio cable not found yet".into());
                win.set_wiz_vmic_color(self.pal.amber.to_slint());
                win.set_wiz_vmic_desc(
                    "Click 'Install VB-Cable (1-Click)' below to download the official verified VB-Cable driver from vb-audio.com and launch its installer. N3K0 automatically preserves your current Windows default speakers.".into(),
                );
            }
        } else {
            win.set_wiz_vmic_title(SharedString::from(format!(
                "PipeWire virtual microphone ready: {vm}"
            )));
            win.set_wiz_vmic_color(self.pal.green.to_slint());
            win.set_wiz_vmic_desc(
                "On Linux (PipeWire), N3K0 creates its virtual microphone automatically the moment you go Live and safely detaches apps like VRChat before closing.".into(),
            );
        }
    }

    pub fn refresh_wizard_vmic(&mut self, win: &MainWindow) {
        if IS_WIN {
            if self.vbcable_installer.as_ref().is_some_and(|i| i.is_running()) {
                win.set_wiz_vmic_title("Installing VB-Cable…".into());
                win.set_wiz_vmic_color(self.pal.accent_hi.to_slint());
                win.set_wiz_vmic_desc(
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
                    win.set_vbcable_status("".into());
                    win.set_vbcable_progress(0.0);
                }
            }
            self.vbcable_missing = !self.demo_mode && !present;
            win.set_vbcable_missing(self.vbcable_missing);
            win.set_vmic_name(SharedString::from(vm.as_str()));
            self.apply_wizard_vmic_ui(win, present, &vm);
        } else {
            let vm = virtual_mic_desc();
            self.vmic_display = vm.clone();
            self.vbcable_missing = false;
            win.set_vbcable_missing(false);
            win.set_vmic_name(SharedString::from(vm.as_str()));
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
        win.set_vbcable_busy(true);
        win.set_vbcable_progress(0.05);
        win.set_vbcable_status("Preparing official VB-Cable download…".into());
        if win.get_active_modal().as_str() == "wizard" {
            win.set_wiz_vmic_title("Installing VB-Cable…".into());
            win.set_wiz_vmic_color(self.pal.accent_hi.to_slint());
            win.set_wiz_vmic_desc(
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
    // Preset Share / JSON / Backup Import Helpers (with pitch_mode & auto_formant!)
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
        let before = self.cfg.preset_param_snapshot();
        let bp = self.cfg.preset.clone();
        let bpm = self.cfg.pitch_mode;
        let baf = self.cfg.auto_formant;

        for (k, v) in pmap {
            // Strict allowlist to voice-shaping PRESET_KEYS (never hardware gain / monitor / gate!)
            if PRESET_KEYS.contains(&k.as_str()) {
                if let Some(fv) = v.as_f64() {
                    self.cfg.set_param(k, fv);
                }
            }
        }
        let mut changed_pm = None;
        if let Some(pm) = val.get("pitch_mode").and_then(|v| v.as_i64()) {
            if (0..=2).contains(&pm) {
                self.cfg.pitch_mode = pm as i32;
                changed_pm = Some(self.cfg.pitch_mode);
            }
        }
        let mut changed_af = None;
        if let Some(af) = val.get("auto_formant").and_then(|v| v.as_bool()) {
            self.cfg.auto_formant = af;
            changed_af = Some(af);
        }

        let after = self.cfg.preset_param_snapshot();
        let ap = self.cfg.preset.clone();
        self.push_undo(
            UndoEntry::Snapshot {
                before,
                after,
                before_preset: bp,
                after_preset: ap,
                before_pitch_mode: changed_pm.map(|_| bpm),
                after_pitch_mode: changed_pm,
                before_auto_formant: changed_af.map(|_| baf),
                after_auto_formant: changed_af,
            },
            win,
        );
        self.push_all_params_to_engine();
        if self.calib.active {
            win.set_cal_warn_text(SharedString::from(self.calib_warning_text()));
        }
        win.set_custom_preset_idx(-1);
        win.set_has_custom_selected(false);
        self.dirty.set(DirtyFlags::ALL);
        self.sync_dirty(win);
        self.mark_dirty();
        true
    }

    pub fn import_preset_json_file(&mut self, win: &MainWindow, src: &Path) {
        let size_ok = fs::metadata(src)
            .map(|m| m.is_file() && m.len() <= 256 * 1024)
            .unwrap_or(false);
        if !size_ok {
            self.push_toast(
                win,
                "Preset JSON file is missing or exceeds 256 KiB limit",
                ToastTone::Red,
                3200,
            );
            return;
        }
        if let Ok(txt) = fs::read_to_string(src) {
            if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                win.invoke_cancel_edits_and_refocus();
                if self.apply_imported_preset_payload(win, &val) {
                    if win.get_active_modal().as_str() == "share" {
                        win.set_active_modal("".into());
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
        win.invoke_cancel_edits_and_refocus();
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

        self.undo_stack.clear();
        self.undo_pos = 0;
        win.set_custom_preset_idx(-1);
        win.set_has_custom_selected(false);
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
            if let Some(ref hud) = self.hud_win {
                hud.window()
                    .set_position(PhysicalPosition::new(clamped.0, clamped.1));
            }
            self.apply_hud_clickthrough();
        }

        if matches!(self.engine_state.as_str(), "live" | "reconnecting")
            && self.cfg.set_default_mic != prev_def_mic
        {
            if self.cfg.set_default_mic && self.engine_state == "live" {
                let target = active_virtual_mic_target();
                if !target.is_empty() {
                    let cur = default_device_fresh("sources");
                    if !cur.is_empty() && !is_own_virtual_mic(&cur) {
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
            if win.get_active_modal().as_str() == "calib" {
                win.set_active_modal("".into());
                win.invoke_focus_shortcuts();
            }
        }
        self.dirty.set(DirtyFlags::ALL);
        self.sync_dirty(win);
        let active_or_booting =
            self.engine.is_some() || self.engine_state == "starting" || self.reconnect.active;
        if active_or_booting
            && (self.cfg.low_latency != prev_ll || self.cfg.echo_cancel != prev_aec)
        {
            self.restart_engine_if_live(win);
        } else {
            self.push_all_params_to_engine();
            if self.cfg.rvc_enable && self.engine_state == "live" {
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

    // ========================================================================
    // Unified Control Command Router (IPC / HTTP / OSC / CLI)
    // ========================================================================

    pub fn handle_control_cmd(&mut self, win: &MainWindow, raw: &str) -> (bool, String) {
        if self.quitting {
            return (false, "shutting down".into());
        }
        let parts: Vec<&str> = raw.split_whitespace().collect();
        if parts.is_empty() {
            return (false, "empty command".into());
        }
        let cmd = parts[0].to_ascii_lowercase();
        let arg = parts.get(1).copied().unwrap_or("");
        let arg_l = arg.to_ascii_lowercase();

        let parse_toggle = |cur: bool| -> bool {
            if arg_l.is_empty() || arg_l == "toggle" {
                !cur
            } else {
                matches!(arg_l.as_str(), "1" | "on" | "true" | "show")
            }
        };

        let res = match cmd.as_str() {
            "focus" => {
                self.pending_win.queue_show_main();
                self.window_visible = true;
                self.dirty.set(DirtyFlags::ALL_CHARTS);
                (true, String::new())
            }
            "toggle" => {
                if self.engine.is_some()
                    || self.engine_state == "starting"
                    || self.reconnect.active
                    || (self.demo_mode && self.engine_state == "live")
                {
                    self.stop_engine(win, false);
                } else {
                    self.start_engine(win);
                }
                (true, String::new())
            }
            "start" => {
                self.start_engine(win);
                (true, String::new())
            }
            "stop" => {
                self.stop_engine(win, false);
                (true, String::new())
            }
            "bypass" => {
                let want = parse_toggle(self.bypass);
                self.set_bypass(win, want, true);
                (true, String::new())
            }
            "monitor" => {
                let want = parse_toggle(self.cfg.mon_enable);
                self.set_monitor(win, want);
                (true, String::new())
            }
            "mute" => {
                let want = parse_toggle(self.muted);
                self.set_mute(win, want);
                (true, String::new())
            }
            "flashsr" => {
                let want = parse_toggle(self.cfg.neural_polish);
                self.cfg.neural_polish = want;
                if want {
                    self.np_warned = false;
                    win.set_neural_polish_sub("Hybrid DSP + neural 48 kHz upper air (+40 ms latency).".into());
                }
                self.send_param("neural_polish", if want { 1.0 } else { 0.0 });
                self.dirty.set(DirtyFlags::PARAMS | DirtyFlags::CHART_CHAIN | DirtyFlags::CHART_STUDIO | DirtyFlags::HUD);
                self.sync_dirty(win);
                self.mark_dirty();
                (true, String::new())
            }
            "mode" => {
                let target = match arg_l.as_str() {
                    "fem" | "feminine" | "0" | "0.0" | "false" => MODE_FEM,
                    "masc" | "masculine" | "1" | "1.0" | "true" => MODE_MASC,
                    _ => if self.cfg.voice_mode == MODE_FEM { MODE_MASC } else { MODE_FEM },
                };
                self.switch_voice_mode(win, target);
                (true, String::new())
            }
            "preset" => {
                if parts.len() < 2 {
                    return (false, "missing preset name".into());
                }
                let pname = parts[1..].join(" ");
                let pl = pname.to_ascii_lowercase();
                if let Some(def) = presets_for(self.cfg.voice_mode)
                    .iter()
                    .find(|p| p.name.to_ascii_lowercase() == pl)
                {
                    self.apply_preset(win, def.name);
                    (true, String::new())
                } else {
                    let mkey = self.cfg.voice_mode.to_string();
                    let found = self.cfg.custom_presets.get(&mkey).and_then(|m| {
                        m.iter()
                            .find(|(k, _)| k.to_ascii_lowercase() == pl)
                            .map(|(k, v)| (k.clone(), v.clone()))
                    });
                    if let Some((k, vals)) = found {
                        win.invoke_cancel_edits_and_refocus();
                        let before = self.cfg.preset_param_snapshot();
                        let bp = self.cfg.preset.clone();
                        for (pk, pv) in vals {
                            self.cfg.set_param(&pk, pv);
                        }
                        let after = self.cfg.preset_param_snapshot();
                        let ap = self.cfg.preset.clone();
                        self.push_undo(
                            UndoEntry::Snapshot {
                                before,
                                after,
                                before_preset: bp,
                                after_preset: ap,
                                before_pitch_mode: None,
                                after_pitch_mode: None,
                                before_auto_formant: None,
                                after_auto_formant: None,
                            },
                            win,
                        );
                        self.push_all_params_to_engine();
                        self.sync_custom_presets_ui(win);
                        if let Some(pos) = self.custom_names_cache.iter().position(|n| n == &k) {
                            win.set_custom_preset_idx(pos as i32);
                            win.set_has_custom_selected(true);
                        } else {
                            win.set_custom_preset_idx(-1);
                            win.set_has_custom_selected(false);
                        }
                        self.dirty.set(DirtyFlags::PARAMS | DirtyFlags::PROFILE | DirtyFlags::ALL_CHARTS | DirtyFlags::HUD);
                        self.sync_dirty(win);
                        self.mark_dirty();
                        (true, String::new())
                    } else {
                        (false, format!("unknown preset: {pname}"))
                    }
                }
            }
            "persona" => {
                let want = parse_toggle(self.cfg.rvc_enable);
                let ok = self.set_rvc_enabled(win, want);
                if ok || !want {
                    (true, String::new())
                } else {
                    (false, "persona model not ready".into())
                }
            }
            "hud" => {
                let open = self.hud_is_open();
                let want = parse_toggle(open);
                if want != open {
                    self.toggle_hud(win);
                }
                (true, String::new())
            }
            "workspace" => {
                if let Ok(widx) = arg.parse::<i32>() {
                    if (0..=5).contains(&widx) {
                        if (widx == 1 || widx == 3) && self.cfg.simple_mode {
                            self.cfg.simple_mode = false;
                            win.set_simple_mode(false);
                        }
                        self.switch_workspace(win, widx);
                        (true, String::new())
                    } else {
                        (false, format!("workspace out of range: {widx}"))
                    }
                } else {
                    (false, format!("invalid workspace: {arg}"))
                }
            }
            _ => (false, format!("unknown command: {cmd}")),
        };
        self.refresh_status_snapshot();
        res
    }

    pub fn handle_osc_event(&mut self, win: &MainWindow, addr: &str, args: &[OscArg]) {
        if self.quitting {
            return;
        }
        match addr {
            "/n3k0/preset" => {
                if let Some(OscArg::Str(s)) = args.first() {
                    let _ = self.handle_control_cmd(win, &format!("preset {s}"));
                }
            }
            "/n3k0/bypass" => {
                let val = args.first().map(|a| a.as_bool(!self.bypass)).unwrap_or(!self.bypass);
                self.set_bypass(win, val, true);
            }
            "/n3k0/mute" => {
                let val = args.first().map(|a| a.as_bool(!self.muted)).unwrap_or(!self.muted);
                self.set_mute(win, val);
            }
            "/n3k0/monitor" => {
                let val = args
                    .first()
                    .map(|a| a.as_bool(!self.cfg.mon_enable))
                    .unwrap_or(!self.cfg.mon_enable);
                self.set_monitor(win, val);
            }
            "/n3k0/persona" => {
                let val = args
                    .first()
                    .map(|a| a.as_bool(!self.cfg.rvc_enable))
                    .unwrap_or(!self.cfg.rvc_enable);
                let _ = self.set_rvc_enabled(win, val);
            }
            "/n3k0/toggle" => {
                if args.first().is_none_or(|a| a.as_bool(true)) {
                    let _ = self.handle_control_cmd(win, "toggle");
                }
            }
            "/n3k0/mode" => {
                if let Some(a) = args.first() {
                    let _ = self.handle_control_cmd(win, &format!("mode {}", a.as_str_owned()));
                }
            }
            "/avatar/change" => {
                if let Some(OscArg::Str(av_id)) = args.first() {
                    if let Some(mapped) = self.cfg.app_profiles.get(av_id).cloned() {
                        let _ = self.handle_control_cmd(win, &format!("preset {mapped}"));
                    }
                }
            }
            _ => {}
        }
    }

    // ========================================================================
    // Drain Typed `UiEvent` Channel (Zero Global `UI_CTRL`!)
    // ========================================================================

    pub fn process_ui_event(&mut self, win: &MainWindow, ev: UiEvent) {
        if self.quitting && !matches!(ev, UiEvent::Worker(_)) {
            return;
        }
        match ev {
            UiEvent::Worker(res) => self.handle_worker_result(win, res),
            UiEvent::ControlCmd { cmd, reply } => {
                let res = self.handle_control_cmd(win, &cmd);
                let _ = reply.send(res);
            }
            UiEvent::Osc { addr, args } => self.handle_osc_event(win, &addr, &args),
            UiEvent::Tray(action) => match action {
                TrayAction::ToggleShow => {
                    if self.window_visible {
                        self.pending_win.queue_hide_main();
                        self.window_visible = false;
                    } else {
                        self.pending_win.queue_show_main();
                        self.window_visible = true;
                        self.dirty.set(DirtyFlags::ALL_CHARTS);
                    }
                }
                TrayAction::ToggleLive => {
                    let _ = self.handle_control_cmd(win, "toggle");
                }
                TrayAction::ToggleBypass => {
                    let n = !self.bypass;
                    self.set_bypass(win, n, true);
                }
                TrayAction::ToggleMute => {
                    let n = !self.muted;
                    self.set_mute(win, n);
                }
                TrayAction::ToggleMonitor => {
                    let n = !self.cfg.mon_enable;
                    self.set_monitor(win, n);
                }
                TrayAction::Preset(p) => self.apply_preset(win, p),
                TrayAction::ToggleMode => {
                    let nm = if self.cfg.voice_mode == MODE_FEM { MODE_MASC } else { MODE_FEM };
                    self.switch_voice_mode(win, nm);
                }
                TrayAction::ToggleHud => self.toggle_hud(win),
                TrayAction::Quit => {
                    self.shutdown(win);
                    self.pending_win.quit_loop = true;
                }
            },
            UiEvent::Hotkey(act) => match act {
                HotkeyAction::ToggleLive => { let _ = self.handle_control_cmd(win, "toggle"); }
                HotkeyAction::ToggleBypass => { let n = !self.bypass; self.set_bypass(win, n, true); }
                HotkeyAction::ToggleMonitor => { let n = !self.cfg.mon_enable; self.set_monitor(win, n); }
                HotkeyAction::PresetLight => self.apply_preset(win, "Light"),
                HotkeyAction::PresetMedium => self.apply_preset(win, "Medium"),
                HotkeyAction::PresetStrong => self.apply_preset(win, "Strong"),
                HotkeyAction::ToggleMode => {
                    let nm = if self.cfg.voice_mode == MODE_FEM { MODE_MASC } else { MODE_FEM };
                    self.switch_voice_mode(win, nm);
                }
                HotkeyAction::ToggleMute => { let n = !self.muted; self.set_mute(win, n); }
                HotkeyAction::TogglePersona => {
                    let n = !self.cfg.rvc_enable;
                    let _ = self.set_rvc_enabled(win, n);
                }
            },
            UiEvent::RvcDlProgress { dl_gen, pct, msg } => {
                if self.rvc_dl_gen == dl_gen {
                    win.set_rvc_dl_progress(pct as f32 / 100.0);
                    win.set_rvc_base_text(SharedString::from(msg));
                }
            }
            UiEvent::RvcDlDone { dl_gen, ok, msg } => {
                if self.rvc_dl_gen == dl_gen {
                    self.rvc_downloader = None;
                    self.refresh_rvc_models(win);
                    self.push_toast(
                        win,
                        &msg,
                        if ok { ToastTone::Green } else { ToastTone::Amber },
                        3800,
                    );
                }
            }
            UiEvent::VbCableSetupProgress {
                setup_gen,
                pct,
                msg,
            } => {
                if self.vbcable_setup_gen == setup_gen {
                    win.set_vbcable_progress(pct as f32 / 100.0);
                    win.set_vbcable_status(SharedString::from(msg));
                }
            }
            UiEvent::VbCableSetupDone { setup_gen, outcome } => {
                if self.vbcable_setup_gen == setup_gen {
                    self.vbcable_installer = None;
                    self.vbcable_last_outcome = Some(outcome.kind);
                    win.set_vbcable_busy(false);
                    win.set_vbcable_progress(match outcome.kind {
                        VbCableOutcomeKind::InstalledReady
                        | VbCableOutcomeKind::InstalledNeedsReboot => 1.0,
                        _ => 0.0,
                    });
                    win.set_vbcable_status(SharedString::from(outcome.message.as_str()));
                    match outcome.kind {
                        VbCableOutcomeKind::InstalledReady => {
                            self.vbcable_needs_reboot = false;
                            self.vbcable_missing = false;
                            win.set_vbcable_missing(false);
                            if self.engine.is_none() && self.engine_state == "error" {
                                self.engine_state = "stopped".into();
                                self.dirty.set(
                                    DirtyFlags::STATUS
                                        | DirtyFlags::CHART_POWER
                                        | DirtyFlags::HUD
                                        | DirtyFlags::TRAY,
                                );
                                self.sync_dirty(win);
                                self.refresh_status_snapshot();
                            }
                            self.refresh_wizard_vmic(win);
                            self.refresh_devices_async(win, true);
                            self.push_toast(win, &outcome.message, ToastTone::Green, 6000);
                        }
                        VbCableOutcomeKind::InstalledNeedsReboot => {
                            self.vbcable_needs_reboot = true;
                            self.refresh_wizard_vmic(win);
                            self.refresh_devices_async(win, true);
                            self.push_toast(win, &outcome.message, ToastTone::Amber, 7500);
                        }
                        VbCableOutcomeKind::Cancelled => {
                            self.refresh_wizard_vmic(win);
                            self.push_toast(win, &outcome.message, ToastTone::Muted, 3500);
                        }
                        VbCableOutcomeKind::Failed => {
                            self.log_warn(format!("VB-Cable setup failed: {}", outcome.message));
                            self.refresh_wizard_vmic(win);
                            self.push_toast(win, &outcome.message, ToastTone::Red, 6500);
                        }
                    }
                }
            }
            UiEvent::UpdateCheckDone(res) => {
                self.update_check_in_flight
                    .store(false, std::sync::atomic::Ordering::Release);
                match res {
                Ok(upd) if upd.is_newer => {
                    win.set_update_text(SharedString::from(format!(
                        "Update available: v{} (installed v{VERSION})",
                        upd.latest_tag
                    )));
                    win.set_update_url(SharedString::from(upd.html_url));
                    win.set_version_label(SharedString::from(format!("↑ v{}", upd.latest_tag)));
                    self.push_toast(
                        win,
                        &format!("New version v{} available on GitHub Releases!", upd.latest_tag),
                        ToastTone::Green,
                        5000,
                    );
                }
                Ok(_) => {
                    win.set_update_text(SharedString::from(format!("Up to date (v{VERSION})")));
                    self.push_toast(win, &format!("You are on the latest version (v{VERSION})"), ToastTone::Text, 2500);
                }
                Err(_) => {
                    win.set_update_text(SharedString::from(format!(
                        "Installed: v{VERSION} (could not check — offline or rate-limited)"
                    )));
                    self.push_toast(win, "Could not check GitHub for updates", ToastTone::Amber, 3000);
                }
                }
            }
            UiEvent::OfflineAuditionDone { wet_out, dry_path } => {
                self.lab_busy = false;
                win.set_lab_busy_processing(false);
                if self.recording_active {
                    return;
                }
                self.load_take_into_waveform(win, Some(wet_out.clone()), Some(dry_path));
                self.refresh_takes(win);
                if self.takes.first().is_some_and(|(tw, _)| Some(tw) == self.last_wet.as_ref()) {
                    win.set_lab_selected_take_idx(0);
                    win.set_lab_has_selected_take(true);
                }
                win.set_lab_status_text(SharedString::from(format!(
                    "Audition ready: {}",
                    wet_out.file_name().and_then(|n| n.to_str()).unwrap_or("")
                )));
                self.play_take_clip(win, &wet_out, 0.0, false);
            }
            UiEvent::OfflineFileDone { wet, dry } => {
                self.lab_busy = false;
                win.set_lab_busy_processing(false);
                if self.recording_active {
                    return;
                }
                self.load_take_into_waveform(win, Some(wet.clone()), Some(dry));
                self.refresh_takes(win);
                if self.takes.first().is_some_and(|(tw, _)| Some(tw) == self.last_wet.as_ref()) {
                    win.set_lab_selected_take_idx(0);
                    win.set_lab_has_selected_take(true);
                }
                win.set_lab_status_text(SharedString::from(format!(
                    "Offline render complete: {}",
                    wet.file_name().and_then(|n| n.to_str()).unwrap_or("")
                )));
                self.push_toast(
                    win,
                    "Offline file processed — playing Changed clip!",
                    ToastTone::Green,
                    3000,
                );
                // v3.1 parity: auto-play Changed clip on completion!
                self.play_take_clip(win, &wet, 0.0, false);
            }
            UiEvent::OfflineFailed(err) => {
                self.lab_busy = false;
                win.set_lab_busy_processing(false);
                if err == "cancelled" || err == "Offline DSP cancelled" {
                    win.set_lab_status_text("".into());
                } else {
                    win.set_lab_status_text(SharedString::from(format!("Processing failed: {err}")));
                    self.push_toast(win, &format!("Offline processing failed: {err}"), ToastTone::Red, 4500);
                }
            }
            UiEvent::AsyncImportRvc(files) => self.enqueue_rvc_file_import(win, files),
            UiEvent::AsyncPickIndex(p) => {
                self.cfg.rvc_index_path = p.to_string_lossy().into_owned();
                self.save_current_persona_profile();
                self.refresh_rvc_models(win);
                if self.cfg.rvc_enable && self.engine_state == "live" {
                    self.ensure_rvc_loaded_or_disarm(win, true);
                }
                self.mark_dirty();
            }
            UiEvent::AsyncPickOfflineAudio(p) => self.start_offline_file_job(win, p),
            UiEvent::AsyncSaveDiag(dst) => {
                match fs::write(&dst, win.get_diag_report().as_str()) {
                    Ok(()) => { self.push_toast(win, "Saved diagnostics report", ToastTone::Green, 2400); }
                    Err(e) => { self.push_toast(win, &format!("Could not save: {e}"), ToastTone::Red, 3200); }
                }
            }
            UiEvent::AsyncExportPresetJson(dst) => {
                let payload = self.build_preset_share_payload();
                match serde_json::to_string_pretty(&payload)
                    .map_err(|e| e.to_string())
                    .and_then(|txt| fs::write(&dst, txt).map_err(|e| e.to_string()))
                {
                    Ok(()) => {
                        if win.get_active_modal().as_str() == "share" {
                            win.set_active_modal("".into());
                            win.invoke_focus_shortcuts();
                        }
                        self.push_toast(win, "Exported preset JSON", ToastTone::Green, 2500);
                    }
                    Err(e) => {
                        self.push_toast(win, &format!("Could not export preset: {e}"), ToastTone::Red, 3500);
                    }
                }
            }
            UiEvent::AsyncImportPresetJson(src) => self.import_preset_json_file(win, &src),
            UiEvent::AsyncExportBackup(dst) => {
                match export_full_profile(&dst, &self.cfg) {
                    Ok(()) => { self.push_toast(win, "Exported full .n3k0profile backup", ToastTone::Green, 2800); }
                    Err(e) => { self.push_toast(win, &format!("Backup failed: {e}"), ToastTone::Red, 3500); }
                }
            }
            UiEvent::AsyncImportBackup(src) => self.import_backup_file(win, &src),
            UiEvent::FileDropped(path) => self.handle_dropped_file(win, path),
            UiEvent::FileHover(hovered) => win.set_drop_hover(hovered),
            UiEvent::WindowOccluded(occ) => {
                self.window_occluded = occ;
                if !occ {
                    self.dirty.set(DirtyFlags::ALL_CHARTS);
                    self.sync_dirty(win);
                }
            }
            UiEvent::WindowResized => {
                self.capture_window_geometry(win);
                self.dirty.set(DirtyFlags::ALL_CHARTS);
                self.sync_dirty(win);
            }
            UiEvent::WindowMoved => {
                self.capture_window_geometry(win);
            }
            UiEvent::GraphProbeDone(info) => {
                if self.quitting || self.engine_state != "live" {
                    return;
                }
                if info.connected_apps != self.connected_apps {
                    self.connected_apps = info.connected_apps;
                    self.sync_signal_chain_idle();
                    self.dirty.set(DirtyFlags::STATUS | DirtyFlags::COACH);
                    self.sync_dirty(win);
                    self.refresh_status_snapshot();
                }
                if info.duplicate_n3k0 {
                    self.log_warn(
                        "Detected duplicate N3K0 virtual mic nodes in PipeWire graph".into(),
                    );
                }
                if info.aec_bad_mon && !self.aec_bad_mon_warned {
                    self.aec_bad_mon_warned = true;
                    let msg = "AEC monitor reference routed to virtual sink — check System -> Hear myself on";
                    self.log_warn(msg.into());
                    self.push_toast(win, msg, ToastTone::Amber, 4500);
                }
            }
        }
    }

    pub fn capture_window_geometry(&mut self, win: &MainWindow) {
        if self.demo_mode || self.quitting || !self.window_visible {
            return;
        }
        let sf = win.window().scale_factor().max(1.0);
        let sz = win.window().size();
        let lw = (sz.width as f32 / sf).round() as i32;
        let lh = (sz.height as f32 / sf).round() as i32;
        let mut changed = false;
        let mut is_max = false;
        let mut is_min = false;
        let mut pos_opt = None;
        win.window().with_winit_window(|w| {
            is_max = w.is_maximized();
            is_min = w.is_minimized().unwrap_or(false);
            if let Ok(p) = w.outer_position() {
                pos_opt = Some((p.x, p.y));
            }
        });
        if is_min {
            return;
        }
        if self.cfg.window_maximized != is_max {
            self.cfg.window_maximized = is_max;
            changed = true;
        }
        if !is_max
            && !self.cfg.compact_mode
            && lw >= MIN_FULL_WIDTH
            && lh >= MIN_WINDOW_HEIGHT
        {
            let clamped_w = lw.clamp(MIN_FULL_WIDTH, MAX_WINDOW_WIDTH);
            let clamped_h = lh.clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_HEIGHT);
            if self.cfg.window_w != clamped_w {
                self.cfg.window_w = clamped_w;
                self.cfg.full_width = clamped_w;
                changed = true;
            }
            if self.cfg.window_h != clamped_h {
                self.cfg.window_h = clamped_h;
                changed = true;
            }
        }
        if !is_max {
            if let Some((px, py)) = pos_opt {
                if self.cfg.window_x != Some(px) || self.cfg.window_y != Some(py) {
                    self.cfg.window_x = Some(px);
                    self.cfg.window_y = Some(py);
                    changed = true;
                }
            }
        }
        if changed {
            self.mark_dirty();
        }
    }

    // ========================================================================
    // Idle-Gated 30 Hz UI Tick & Telemetry Processor
    // ========================================================================

    pub fn tick(&mut self, win: &MainWindow) {
        #[cfg(unix)]
        if SIG_STOP_REQUESTED.swap(false, Ordering::SeqCst) {
            self.shutdown(win);
            self.pending_win.quit_loop = true;
            return;
        }

        let now = Instant::now();
        self.expire_toasts(win, now);
        self.flush_save(false);

        // Hotplug Auto-Reconnect timer
        if self.reconnect.active && !self.engine_busy {
            if let Some(next_at) = self.reconnect.next_at {
                if now >= next_at {
                    self.reconnect.next_at = None;
                    self.start_engine_inner(win, true, false);
                }
            }
        }

        // Recording countdown
        if self.recording_active {
            if let Some(end) = self.recording_end {
                if now >= end {
                    self.finish_recording(win);
                } else {
                    let rem = end.saturating_duration_since(now).as_secs() + 1;
                    win.set_lab_rec_btn_text(SharedString::from(format!("Stop ({rem} s)")));
                }
            }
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
                self.waveform.playing_original = self.player.playing_dry();
                win.set_lab_playing_wet(!self.player.playing_dry());
                win.set_lab_playing_dry(self.player.playing_dry());
                if self.cfg.last_workspace == 4 {
                    self.dirty.set(DirtyFlags::CHART_WAVE);
                }
            }
        } else if win.get_lab_playing_wet() || win.get_lab_playing_dry() {
            win.set_lab_playing_wet(false);
            win.set_lab_playing_dry(false);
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
            win.set_cal_quiet_prog((elapsed / 2.0).clamp(0.0, 1.0));
            if elapsed >= 2.0 {
                self.calib.phase = 1;
                win.set_cal_show_quiet(false);
                win.set_cal_phase_title(
                    "Phase 2 of 2 — Read the sentence aloud at your natural volume".into(),
                );
                win.set_cal_summary(SharedString::from(format!(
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
            win.set_coach_duration_text(SharedString::from(format!("{:02}:{:02}", sec / 60, sec % 60)));
        }

        // Demo mode animation OR real C11 engine telemetry
        if self.demo_mode {
            if self.engine_state == "live" && self.window_visible && !self.window_occluded {
                self.step_demo_telemetry(win);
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
                    self.engine_state = "live".into();
                    self.was_live = true;
                    {
                        let cur = default_device_fresh("sources");
                        if self.cfg.set_default_mic {
                            let switched = if !is_own_virtual_mic(&cur) {
                                if !cur.is_empty() {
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
                        self.reconnect.active = false;
                        self.reconnect.next_at = None;
                        if let Some((fb_name, fb_desc)) = self.reconnect.pending_fallback_mic.take() {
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
                            self.push_toast(win, "Audio stream reconnected!", ToastTone::Green, 2800);
                        }
                    }
                    self.sync_signal_chain_idle();
                    self.dirty.set(
                        DirtyFlags::STATUS
                            | DirtyFlags::COACH
                            | DirtyFlags::RVC
                            | DirtyFlags::CHART_POWER
                            | DirtyFlags::HUD
                            | DirtyFlags::TRAY,
                    );
                    if self.cfg.rvc_enable {
                        self.ensure_rvc_loaded_or_disarm(win, false);
                    }
                    if self.pending_wizard_calib {
                        self.pending_wizard_calib = false;
                        self.open_calibration(win);
                    }
                    self.refresh_status_snapshot();
                }
                EngineEvent::Error(msg) => {
                    self.log_warn(format!("Engine error: {msg}"));
                    // During hotplug reconnect (or right before live disconnect Exited), keep was_live intact!
                    if !self.reconnect.active && !self.was_live {
                        self.push_toast(win, &msg, ToastTone::Red, 4500);
                        self.engine_state = "error".into();
                        self.dirty.set(DirtyFlags::STATUS | DirtyFlags::COACH | DirtyFlags::CHART_POWER | DirtyFlags::TRAY);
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
                            if self.reconnect.attempt < 3 {
                                if let Some(old_tid) = self.reconnect.toast_id.take() {
                                    self.dismiss_toast(win, old_tid);
                                }
                                self.reconnect.attempt += 1;
                                self.reconnect.next_at = Some(Instant::now() + Duration::from_secs(2));
                                self.engine_state = "reconnecting".into();
                                let att = self.reconnect.attempt;
                                let tid = self.push_toast_with_action(
                                    win,
                                    &format!("Audio device lost — reconnecting ({att}/3)…"),
                                    ToastTone::Amber,
                                    8000,
                                    "Cancel",
                                    ToastActionKind::CancelReconnect,
                                );
                                self.reconnect.toast_id = Some(tid);
                                self.dirty.set(DirtyFlags::STATUS | DirtyFlags::COACH | DirtyFlags::CHART_POWER | DirtyFlags::HUD | DirtyFlags::TRAY);
                                self.sync_dirty(win);
                                self.refresh_status_snapshot();
                            } else {
                                self.cancel_reconnect(win, false);
                                self.engine_state = "error".into();
                                self.push_toast(
                                    win,
                                    "Could not reconnect audio device — check Microphone in System",
                                    ToastTone::Red,
                                    5500,
                                );
                                self.stop_engine_inner(win, false, true);
                            }
                        } else {
                            self.log_warn(format!("Engine exited unexpectedly (code {rc}) — starting hotplug auto-reconnect"));
                            self.begin_hotplug_reconnect(win);
                        }
                    } else if rc != 0 {
                        self.engine_state = "error".into();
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

        // Advance power-button phase ONLY while live / starting / reconnecting!
        let active_anim = matches!(self.engine_state.as_str(), "live" | "starting" | "reconnecting");
        if active_anim {
            if !self.cfg.reduced_motion {
                self.power_phase = (self.power_phase + 0.015) % 1.0;
                self.dirty.set(DirtyFlags::CHART_POWER);
            }
            if self.engine_state == "live" {
                let target_lvl = if self.muted {
                    0.0
                } else {
                    ((self.out_meter.rms_db + 65.0) / 55.0).clamp(0.0, 1.0) as f32
                };
                self.power_level = self.power_level * 0.72 + target_lvl * 0.28;
                if self.power_level > 0.01 {
                    self.dirty.set(DirtyFlags::CHART_POWER);
                }
            } else {
                self.power_level = 0.0;
            }
        } else {
            // Stopped / error: decay meters smoothly to rest, then hit ZERO CPU/GPU work!
            if self.mic_meter.decay_idle() || self.out_meter.decay_idle() {
                self.dirty.set(DirtyFlags::CHART_DOCK);
            }
        }

        // Event-driven Linux PipeWire/PulseAudio graph guard (zero pactl forks, zero work when unchanged!)
        if !IS_WIN && self.engine_state == "live" {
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
                let fallback_sink = self.selected_mon_name(win);
                let real_mic = self.selected_mic_name(win);
                let aec_active = self.aec.active();
                let pid = std::process::id();
                let tx = self.ui_tx.clone();
                let wake = self.ui_wake.clone();
                thread::spawn(move || {
                    let info = inspect_virtual_graph(Some(pid));
                    if !info.stray_writers.is_empty() && !fallback_sink.is_empty() {
                        let _ = evacuate_stray_sink_writers(&fallback_sink);
                    }
                    if info.self_capture && !real_mic.is_empty() {
                        let _ = ensure_no_feedback(&real_mic, aec_active);
                    }
                    busy.store(false, Ordering::Release);
                    let _ = tx.send(UiEvent::GraphProbeDone(info));
                    wake();
                });
            }
        }

        // Idle-gated chart & UI flush: does NOTHING when stopped & clean!
        self.sync_dirty(win);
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

        // Persist learned voice profile periodically (including `h12_est` when tprog >= 0.65!)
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
            if tel.prof_conf > 0.0 {
                self.cfg.profile_conf = tel.prof_conf;
            }
        }

        // FlashSR availability warning
        if tel.np_state == -1 && self.cfg.neural_polish && !self.np_warned {
            self.np_warned = true;
            self.log_warn("Neural Polish (FlashSR) failed to initialize — check ONNX Runtime / model file".into());
            win.set_neural_polish_sub("FlashSR ONNX unavailable — check ONNX Runtime / model file".into());
            self.push_toast(
                win,
                "FlashSR neural polish unavailable — running Pure DSP",
                ToastTone::Amber,
                4000,
            );
        }

        let f_in = tel.f0_hz;
        let f_out = self.effective_output_f0(&tel);
        self.pitch_graph.backend_badge = if tel.rvc_state == 1 {
            "RVC v2".into()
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
        if tel.f1_hz > 100.0 && tel.f2_hz > 400.0 {
            let changed = (tel.f1_hz - self.last_vowel_f1).abs() > 0.5
                || (tel.f2_hz - self.last_vowel_f2).abs() > 0.5;
            if f_in > 45.0 || changed {
                self.last_vowel_f1 = tel.f1_hz;
                self.last_vowel_f2 = tel.f2_hz;
                self.vowel_space.add(tel.f1_hz, tel.f2_hz);
                self.coach_vowel_space.add(tel.f1_hz, tel.f2_hz);
            }
        }

        self.coach_pitch_graph.live = true;
        self.coach_pitch_graph.add(f_in, f_in);
        if self.coach.active && f_in > 45.0 {
            self.coach.voiced_ticks += 1;
            self.coach.f0_sum += f_in;
            let (lo, hi, _) = COACH_BANDS[self.coach.goal_idx];
            if f_in >= lo && f_in <= hi {
                self.coach.in_zone_ticks += 1;
            }
            if tel.timbre_est > 0.0 {
                self.coach.vtl_sum += tel.timbre_est;
                self.coach.vtl_n += 1;
            }
            let pct = 100.0 * (self.coach.in_zone_ticks as f64) / (self.coach.voiced_ticks as f64);
            win.set_coach_score_text(SharedString::from(format!("In target zone: {pct:.0}%")));
            win.set_coach_avg_f0_text(SharedString::from(format!(
                "Avg pitch: {:.0} Hz",
                self.coach.f0_sum / (self.coach.voiced_ticks as f64)
            )));
            if self.coach.vtl_n > 0 {
                win.set_coach_avg_vtl_text(SharedString::from(format!(
                    "Resonance: {:.0} Hz",
                    self.coach.vtl_sum / (self.coach.vtl_n as f64)
                )));
            } else if tel.f2_hz > 400.0 {
                win.set_coach_avg_vtl_text(SharedString::from(format!(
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
                win.set_cal_pitch_prog(tel.pprog as f32);
                win.set_cal_pitch_pct(SharedString::from(format!("{:.0}%", tel.pprog * 100.0)));
                win.set_cal_vbins(tel.vbins);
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
                    win.set_cal_phase_title("Calibration Locked — Voice Profile Ready!".into());
                    win.set_cal_summary(SharedString::from(format!(
                        "Learned baseline: {:.0} Hz pitch · {:.0} Hz vocal-tract resonance · {:+.1} dB weight · room floor {:.0} dBFS.",
                        self.calib.f0, self.calib.vtl, self.calib.h12, self.calib.noise_db
                    )));
                }
            }
            self.dirty.set(DirtyFlags::CHART_CALIB);
        }

        // Auto-disarm Persona on load failure (-1)
        let state_changed = tel.rvc_state != self.rvc_last_state;
        if state_changed {
            self.rvc_last_state = tel.rvc_state;
        }
        if matches!(tel.rvc_state, 1..=3) {
            self.rvc_load_req_at = None;
        }
        let repeated_fast_fail = tel.rvc_state == -1
            && self.cfg.rvc_enable
            && self
                .rvc_load_req_at
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(250));
        if (state_changed && tel.rvc_state == -1 && self.cfg.rvc_enable) || repeated_fast_fail {
            self.rvc_load_error = true;
            self.rvc_load_req_at = None;
            self.cfg.rvc_enable = false;
            win.set_rvc_enable(false);
            self.rvc_loaded_key = None;
            self.send_param("rvc_enable", 0.0);
            self.send_param("target_hz", self.cfg.effective_engine_target_hz());
            self.mark_dirty();
            self.push_toast(
                win,
                "Persona model failed to load — automatically reverted to Pure DSP",
                ToastTone::Red,
                4500,
            );
            self.dirty.set(
                DirtyFlags::PARAMS
                    | DirtyFlags::RVC
                    | DirtyFlags::COACH
                    | DirtyFlags::HUD
                    | DirtyFlags::CHART_PITCH,
            );
        } else if state_changed {
            if tel.rvc_state == 1 {
                self.rvc_load_error = false;
            }
            self.dirty.set(DirtyFlags::RVC);
        }

        // Dock badge + Gain Advisor (`level_hint`) + hide inactive `GR`!
        let (badge_txt, b_live, b_amb, b_red) = if self.muted {
            ("● muted", false, false, true)
        } else if self.bypass {
            ("● bypass", false, true, false)
        } else if tel.gate_gain > 0.2 {
            ("● voice", true, false, false)
        } else {
            ("○ silence", false, false, false)
        };
        win.set_dock_badge_text(badge_txt.into());
        win.set_dock_badge_live(b_live);
        win.set_dock_badge_amber(b_amb);
        win.set_dock_badge_danger(b_red);

        let hint = if !self.muted && (tel.in_pk_db > -0.8 || tel.comp_gr_db < -8.0) {
            "Hitting limiter – lower Mic gain"
        } else if !self.muted && tel.gate_gain > 0.2 && tel.in_db < -42.0 {
            "Mic quiet – raise Mic gain"
        } else {
            ""
        };
        if hint != self.last_level_hint {
            self.last_level_hint = hint.to_string();
            win.set_dock_level_hint(SharedString::from(hint));
        }

        let stats_str = if tel.comp_gr_db < -0.3 {
            format!(
                "noise {:.0} dB · lvl {:+.1} dB · GR {:.1} dB",
                tel.noise_db, tel.lvl_gain_db, tel.comp_gr_db
            )
        } else {
            format!("noise {:.0} dB · lvl {:+.1} dB", tel.noise_db, tel.lvl_gain_db)
        };
        win.set_dock_stats_text(SharedString::from(stats_str));
        win.set_dock_lat_text(SharedString::from(format!("≈ {:.0} ms", tel.lat_ms)));

        self.sync_signal_chain_idle();
        self.dirty.set(DirtyFlags::PROFILE | DirtyFlags::CHART_DOCK | DirtyFlags::HUD);
        match self.cfg.last_workspace {
            0 => self.dirty.set(DirtyFlags::CHART_PITCH),
            1 => self.dirty.set(DirtyFlags::CHART_STUDIO),
            3 => self.dirty.set(DirtyFlags::CHART_COACH),
            _ => {}
        }
        self.refresh_status_snapshot();
    }

    // ========================================================================
    // Ecosystem Integrations Startup / Shutdown (Channel-Driven, Zero UI_CTRL)
    // ========================================================================

    pub fn start_integrations(&mut self, win: &MainWindow) {
        if self.demo_mode {
            return;
        }
        let status_snap = self.status_snap.clone();
        let status_provider: crate::integrations::StatusProvider = Arc::new(move || {
            status_snap
                .lock()
                .map(|g| g.clone())
                .unwrap_or_else(|_| json!({ "version": VERSION, "live": false }))
        });

        let tx_cmd = self.ui_tx.clone();
        let wake_cmd = self.ui_wake.clone();
        let shutting_down = self.shutting_down.clone();
        let cmd_dispatcher: crate::integrations::CommandDispatcher = Arc::new(move |cmd: String| {
            if shutting_down.load(Ordering::Acquire) {
                return (false, "shutting down".into());
            }
            let (reply_tx, reply_rx) = mpsc::sync_channel::<(bool, String)>(1);
            if tx_cmd
                .send(UiEvent::ControlCmd {
                    cmd,
                    reply: reply_tx,
                })
                .is_err()
            {
                return (false, "controller unavailable".into());
            }
            wake_cmd();
            reply_rx
                .recv_timeout(Duration::from_millis(800))
                .unwrap_or((false, "timeout".into()))
        });

        if let Ok(ipc) = LocalIpcServer::start(status_provider.clone(), cmd_dispatcher.clone()) {
            self.ipc_server = Some(ipc);
        }

        self.api_server = Some(LocalApiServer::new(status_provider, cmd_dispatcher));
        if self.cfg.ws_enable {
            let port = self.cfg.ws_port;
            self.toggle_api(win, true, port);
        }

        let tx_osc = self.ui_tx.clone();
        let wake_osc = self.ui_wake.clone();
        let osc_cb: crate::integrations::OscCallback = Arc::new(move |addr, args| {
            let _ = tx_osc.send(UiEvent::Osc { addr, args });
            wake_osc();
        });
        self.osc_listener = Some(VrchatOscListener::new(osc_cb));
        if self.cfg.osc_enable {
            let port = self.cfg.osc_port;
            self.toggle_osc(win, true, port);
        }

        if self.cfg.tray {
            self.start_tray();
        }
        if self.cfg.global_hotkeys {
            self.start_hotkeys();
            if self.hotkeys.is_none() {
                self.cfg.global_hotkeys = false;
                win.set_global_hotkeys(false);
            }
        }
        self.refresh_status_snapshot();
    }

    pub fn toggle_api(&mut self, win: &MainWindow, on: bool, port: u16) {
        self.cfg.ws_enable = on;
        self.cfg.ws_port = port;
        if let Some(ref mut api) = self.api_server {
            if on {
                if api.start(port) {
                    let bound = api.port();
                    self.cfg.ws_port = bound;
                    win.set_api_port(bound as i32);
                    self.refresh_status_snapshot();
                    self.push_toast(
                        win,
                        &format!("Local HTTP API & OBS Overlay active on 127.0.0.1:{bound}"),
                        ToastTone::Green,
                        3000,
                    );
                } else if api.port() > 0 {
                    let keep = api.port();
                    self.cfg.ws_enable = true;
                    self.cfg.ws_port = keep;
                    win.set_api_port(keep as i32);
                    self.push_toast(
                        win,
                        &format!("Port {port} busy — keeping active port {keep}"),
                        ToastTone::Amber,
                        3500,
                    );
                } else {
                    self.cfg.ws_enable = false;
                    win.set_api_enable(false);
                    self.push_toast(win, &format!("Could not bind port {port}"), ToastTone::Amber, 3500);
                }
            } else {
                api.stop();
            }
        }
        self.mark_dirty();
    }

    pub fn toggle_osc(&mut self, win: &MainWindow, on: bool, port: u16) {
        self.cfg.osc_enable = on;
        self.cfg.osc_port = port;
        if let Some(ref mut osc) = self.osc_listener {
            if on {
                if osc.start(port) {
                    let bound = osc.port();
                    self.cfg.osc_port = bound;
                    win.set_osc_port(bound as i32);
                    self.push_toast(
                        win,
                        &format!("VRChat OSC listening on UDP 127.0.0.1:{bound}"),
                        ToastTone::Green,
                        3000,
                    );
                } else if osc.port() > 0 {
                    let keep = osc.port();
                    self.cfg.osc_enable = true;
                    self.cfg.osc_port = keep;
                    win.set_osc_port(keep as i32);
                    self.push_toast(
                        win,
                        &format!("OSC port {port} busy — keeping active port {keep}"),
                        ToastTone::Amber,
                        3500,
                    );
                } else {
                    self.cfg.osc_enable = false;
                    win.set_osc_enable(false);
                    self.push_toast(win, &format!("Could not bind OSC UDP port {port}"), ToastTone::Amber, 3500);
                }
            } else {
                osc.stop();
            }
        }
        self.mark_dirty();
    }

    pub fn start_tray(&mut self) {
        if self.tray.is_some() || self.demo_mode {
            return;
        }
        let tx = self.ui_tx.clone();
        let wake = self.ui_wake.clone();
        let cb = Arc::new(move |action: TrayAction| {
            let _ = tx.send(UiEvent::Tray(action));
            wake();
        });
        let init = TrayState {
            live: self.engine_state == "live",
            bypass: self.bypass,
            muted: self.muted,
            monitor: self.cfg.mon_enable,
            masc: self.cfg.voice_mode == MODE_MASC,
            hud_visible: self.hud_is_open(),
            preset: self.cfg.preset.clone(),
            error: self.engine_state == "error",
        };
        if let Ok(tr) = SystemTrayController::start(init, cb) {
            self.tray = Some(tr);
        }
    }

    pub fn start_hotkeys(&mut self) {
        if self.hotkeys.is_some() || self.demo_mode {
            return;
        }
        let tx = self.ui_tx.clone();
        let wake = self.ui_wake.clone();
        let cb = Arc::new(move |act: HotkeyAction| {
            let _ = tx.send(UiEvent::Hotkey(act));
            wake();
        });
        // Honors custom user `cfg.hotkeys` bindings!
        self.hotkeys = GlobalHotkeyManager::start_with_bindings(&self.cfg.hotkeys, cb);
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
        win.set_accent_modal_title(SharedString::from(if mode == MODE_MASC {
            "Pick Masculine Custom Accent"
        } else {
            "Pick Feminine Custom Accent"
        }));
        win.set_accent_hex_input(SharedString::from(hex.as_str()));
        if let Some(col) = parse_hex(&hex) {
            win.set_accent_preview_color(col.to_slint());
        }
        win.set_active_modal("accent".into());
        win.invoke_focus_shortcuts();
        self.dirty.set(DirtyFlags::CHART_ACCENT);
        self.sync_dirty(win);
    }

    pub fn open_diagnostics(&mut self, win: &MainWindow) {
        self.flush_save(true);
        let rep = build_diagnostics_report(
            &self.paths,
            &self.cfg,
            &self.engine_state,
            &self.last_tel,
            &self.connected_apps,
            &self.warnings_log,
        );
        win.set_diag_report(SharedString::from(rep));
        win.set_diag_copied(false);
        win.set_active_modal("diag".into());
        win.invoke_focus_shortcuts();
    }

    pub fn shutdown(&mut self, win: &MainWindow) {
        if self.quitting {
            return;
        }
        self.capture_window_geometry(win);
        self.quitting = true;
        self.shutting_down.store(true, Ordering::Release);
        // Cancel in-flight HTTP downloads AND any background offline audition render immediately!
        self.offline_cancel.store(1, Ordering::Release);
        if let Some(ref dl) = self.rvc_downloader {
            dl.cancel();
        }
        if let Some(ref vb) = self.vbcable_installer {
            vb.cancel();
        }
        self.player.stop();
        self.cancel_reconnect(win, false);
        if self.recording_active {
            self.cancel_recording(win);
        }
        if self.coach.active {
            self.finish_coach_session(win);
        }

        // Synchronous deterministic teardown on app quit so VRChat/PipeWire detach finishes before exit
        if let Some(host) = self.engine.take() {
            host.stop_shared();
        }
        if let Some(w) = self.worker.take() {
            w.shutdown();
        }
        self.aec.close();
        self.restore_default_source_if_needed();
        if !IS_WIN {
            let fallback = if !self.cfg.prev_default_source.is_empty()
                && !is_own_virtual_mic(&self.cfg.prev_default_source)
            {
                self.cfg.prev_default_source.clone()
            } else {
                self.sources
                    .first()
                    .map(|d| d.name.clone())
                    .unwrap_or_default()
            };
            if detach_virtual_clients(&fallback) > 0 {
                thread::sleep(Duration::from_millis(200));
            }
        }
        self.vmic.close();

        if let Some(mut h) = self.hotkeys.take() {
            h.stop();
        }
        if let Some(mut tr) = self.tray.take() {
            tr.stop();
        }
        if let Some(mut osc) = self.osc_listener.take() {
            osc.stop();
        }
        if let Some(mut api) = self.api_server.take() {
            api.stop();
        }
        if let Some(mut ipc) = self.ipc_server.take() {
            ipc.stop();
        }
        self.pending_win.create_hud = false;
        if let Some(hud) = self.hud_win.take() {
            self.pending_win.queue_hide_hud(hud);
        }
        self.hud_clickthrough_dirty = false;
        self.flush_save(true);
        // Join active background installer/downloader threads so Windows VB-Cable
        // default-speaker hijack recovery and `.onnx.part` cleanup finish before exit.
        if let Some(mut dl) = self.rvc_downloader.take() {
            dl.join();
        }
        if let Some(mut vb) = self.vbcable_installer.take() {
            vb.join();
        }
    }
}
