// SPDX-License-Identifier: GPL-3.0-or-later
//! Android JNI `PlatformEvent` dispatcher (insets, lifecycle, routing swaps, downloads,
//! headphones, thermal guard, Quick Tile / Floating Orb actions, and SAF file picks).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, ModelRc, VecModel};

use crate::codecs::{decode_audio_to_48k_mono, write_wav_16bit_48k_mono};
use crate::config::{import_full_profile, sanitize, HostLocalConfig};
use crate::domain::rvc::{find_sibling_index, is_contentvec_filename};
use crate::engine_ffi::{process_offline_f32, sample_stop, OfflineProcessRequest, ParamId};
use crate::jni_bridge::{self, PlatformEvent};
use crate::{
    MobileLab, MobileOptical, MobilePersona, MobileRouting, MobileShell, MobileTargetApp,
    MobileWindow,
};

use super::state::{MobileCtrl, OfflineJobSpec, OFFLINE_DONE_FLAG};

impl MobileCtrl {
    pub(crate) fn handle_platform_event(
        &mut self,
        win: &MobileWindow,
        _ctrl_rc: &Rc<RefCell<MobileCtrl>>,
        ev: PlatformEvent,
    ) {
        match ev {
            PlatformEvent::SafeInsets {
                top_dp,
                bottom_dp,
                left_dp,
                right_dp,
                ime_dp,
            } => {
                let sh = win.global::<MobileShell>();
                sh.set_inset_top(top_dp.max(0.0));
                sh.set_inset_bottom(bottom_dp.max(0.0));
                sh.set_inset_left(left_dp.max(0.0));
                sh.set_inset_right(right_dp.max(0.0));
                sh.set_ime_bottom(ime_dp.max(0.0));
            }
            PlatformEvent::AppPaused(paused) => {
                self.paused = paused;
                if paused {
                    win.global::<MobileShell>().set_slider_dragging(false);
                    self.eq_chart.drag_idx = -1;
                    let opt = win.global::<MobileOptical>();
                    opt.set_core_image(Image::default());
                    opt.set_ribbon_image(Image::default());
                    opt.set_sky_image(Image::default());
                    self.bound_gl_epoch = 0;
                    self.bound_sky_tex_id = 0;
                    self.last_sw_scene_fp = 0;
                    self.last_gpu_scene_fp = 0;
                    if let Ok(mut g) = self.gpu_shared.lock() {
                        g.bound_sky_tex_id = 0;
                    }
                    self.send_param(ParamId::Spectrum, 0.0);
                    self.flush_cfg_if_due(true);
                } else {
                    self.last_motion_at = Instant::now();
                    self.last_chart_ms = Instant::now() - Duration::from_secs(1);
                    if self.active_tab == 1 {
                        self.send_param(ParamId::Spectrum, 1.0);
                    }
                    jni_bridge::probe_routing();
                    self.rebind_gpu_textures_if_needed(win);
                    win.window().request_redraw();
                }
            }
            PlatformEvent::RoutingState(snap) => {
                let was_connected = self.routing.bridge_connected;
                let old_shm = self.routing.shm_fd;
                let old_tier = self.routing.detected_tier;
                let now_connected = snap.bridge_connected;
                let swapped_bridge = now_connected
                    && (!was_connected || snap.shm_fd != old_shm || snap.detected_tier != old_tier);
                self.routing = snap;

                let mut reattached = false;
                if now_connected && !self.live && (!was_connected || swapped_bridge) {
                    reattached = self.reattach_preserved_bridge(win);
                }
                if !was_connected && now_connected && !reattached {
                    if win.global::<MobileShell>().get_active_modal() == "routing_wizard" {
                        self.set_active_modal(win, "");
                    }
                    self.show_toast(
                        win,
                        "ok",
                        "Virtual Mic Bridge connected! Discord & apps will use N3K0.",
                    );
                }
                if !reattached && swapped_bridge && self.live {
                    self.restart_live_preserving_coach(win);
                } else if was_connected && !now_connected && self.live {
                    self.stop_live(win);
                    self.show_toast(
                        win,
                        "warn",
                        "Virtual Mic Bridge disconnected — audio safely restored",
                    );
                }
                self.sync_shell(win);
            }
            PlatformEvent::BaseDownloadProgress {
                running,
                progress,
                status,
            } => {
                let pe = win.global::<MobilePersona>();
                pe.set_downloading_base(running);
                pe.set_download_prog(progress);
                if !status.is_empty() {
                    pe.set_status_detail(status.into());
                }
                if !running {
                    self.sync_persona_ui(win);
                }
            }
            PlatformEvent::CaptureSilenced(silenced) => {
                self.standalone_silenced = silenced;
                if !self.paused {
                    win.global::<MobileShell>().set_capture_silenced(silenced);
                }
            }
            PlatformEvent::TargetAppsJson(json) => {
                if let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(&json) {
                    let rows: Vec<MobileTargetApp> = items
                        .into_iter()
                        .map(|v| MobileTargetApp {
                            package_name: v["pkg"].as_str().unwrap_or("").into(),
                            label: v["label"].as_str().unwrap_or("").into(),
                            selected: v["selected"].as_bool().unwrap_or(false),
                            installed: v["installed"].as_bool().unwrap_or(false),
                        })
                        .collect();
                    win.global::<MobileRouting>()
                        .set_target_apps(ModelRc::new(VecModel::from(rows)));
                }
            }
            PlatformEvent::SelfTestResult { ok, msg } => {
                let rt = win.global::<MobileRouting>();
                rt.set_self_test_running(false);
                rt.set_self_test_result(msg.clone().into());
                rt.set_self_test_kind(if ok { "ok" } else { "err" }.into());
                self.show_toast(win, if ok { "ok" } else { "err" }, &msg);
            }
            PlatformEvent::HeadphonesChanged(connected) => {
                self.headphones_connected = connected;
                if !connected && self.monitor_on {
                    self.monitor_on = false;
                    super::state::update_recreated_state(|st| st.monitor_on = false);
                    self.send_param(ParamId::MonEnable, 0.0);
                    self.show_toast(
                        win,
                        "info",
                        "Headphones unplugged — Monitor muted to prevent speaker feedback",
                    );
                }
                self.sync_shell(win);
            }
            PlatformEvent::ThermalLevel(level) => {
                if level >= 2 && !self.thermal_stepped_down {
                    self.thermal_stepped_down = true;
                    self.send_param(ParamId::RvcEnable, 0.0);
                    self.send_param(ParamId::NeuralPolish, 0.0);
                    self.mark_charts_dirty();
                    self.sync_shell(win);
                    self.sync_foreground_notification();
                    self.show_toast(
                        win,
                        "warn",
                        "Thermal protection: stepped down to Pure DSP to keep voice smooth",
                    );
                } else if level == 0 && self.thermal_stepped_down {
                    self.thermal_stepped_down = false;
                    self.push_all_params_to_engine();
                    if self.live && self.cfg.rvc_enable && !self.cfg.rvc_voice_path.is_empty() {
                        self.load_rvc_into_transport();
                    }
                    self.mark_charts_dirty();
                    self.sync_shell(win);
                    self.sync_foreground_notification();
                }
            }
            PlatformEvent::ExternalAction(act) => match act.as_str() {
                "toggle_live" => {
                    if self.live {
                        self.stop_live(win);
                    } else {
                        self.start_live(win);
                    }
                }
                "toggle_bypass" => {
                    self.bypassed = !self.bypassed;
                    self.coach_forced_bypass = false;
                    self.send_param(ParamId::Bypass, if self.effective_bypass() { 1.0 } else { 0.0 });
                    self.sync_shell(win);
                    self.sync_foreground_notification();
                }
                "toggle_mute" => {
                    self.muted = !self.muted;
                    self.send_param(ParamId::Mute, if self.effective_mute() { 1.0 } else { 0.0 });
                    self.sync_shell(win);
                    self.sync_foreground_notification();
                }
                "stop" => self.stop_live(win),
                s if s.starts_with("preset:") => {
                    self.apply_preset(win, &s["preset:".len()..]);
                }
                _ => {}
            },
            PlatformEvent::FilePicked { kind, path } => {
                if path.is_empty() {
                    return;
                }
                match kind.as_str() {
                    "onnx" => {
                        if is_contentvec_filename(Path::new(&path)) {
                            self.sync_persona_ui(win);
                            self.show_toast(win, "ok", "ContentVec v2 base encoder installed!");
                            if self.cfg.rvc_enable
                                && !self.thermal_stepped_down
                                && !self.cfg.rvc_voice_path.is_empty()
                            {
                                self.load_rvc_into_transport();
                            }
                            return;
                        }
                        let sibling_idx = find_sibling_index(Path::new(&path));
                        self.cfg.rvc_voice_path = path;
                        self.cfg.rvc_index_path = sibling_idx
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        if self.resolve_contentvec_path().is_none() {
                            self.cfg.rvc_enable = false;
                            self.cfg.pcnsf_enable = false;
                            self.cfg.meanvc_enable = false;
                            self.cfg.seedvc_enable = false;
                            if let Some(ref tr) = self.transport {
                                tr.rvc_unload();
                            }
                            self.sync_pitch_chart_target();
                            self.mark_cfg_dirty();
                            self.sync_shell(win);
                            self.show_toast(
                                win,
                                "warn",
                                "Voice imported — tap Download ContentVec v2 to activate Persona Mode",
                            );
                            return;
                        }
                        // Enforce FlashSR <-> Persona mutual exclusion & clear desktop-only neural flags
                        self.cfg.neural_polish = false;
                        self.cfg.pcnsf_enable = false;
                        self.cfg.meanvc_enable = false;
                        self.cfg.seedvc_enable = false;
                        self.cfg.rvc_enable = true;
                        self.sync_pitch_chart_target();
                        if let Some(ref tr) = self.transport {
                            tr.set_param_id(ParamId::NeuralPolish, 0.0);
                            tr.set_param_id(
                                ParamId::RvcEnable,
                                if !self.thermal_stepped_down { 1.0 } else { 0.0 },
                            );
                            tr.set_param_id(ParamId::TargetHz, self.cfg.effective_engine_target_hz());
                        }
                        if !self.thermal_stepped_down {
                            self.load_rvc_into_transport();
                        }
                        self.mark_cfg_dirty();
                        self.sync_shell(win);
                        self.sync_foreground_notification();
                        self.show_toast(
                            win,
                            if self.thermal_stepped_down { "warn" } else { "ok" },
                            if self.thermal_stepped_down {
                                "Persona saved — paused while thermal protection is active"
                            } else {
                                "Loaded Persona voice model"
                            },
                        );
                    }
                    "index" => {
                        self.cfg.rvc_index_path = path;
                        if self.cfg.rvc_enable
                            && !self.thermal_stepped_down
                            && !self.cfg.rvc_voice_path.is_empty()
                        {
                            self.load_rvc_into_transport();
                        }
                        self.mark_cfg_dirty();
                        self.sync_shell(win);
                        self.show_toast(win, "ok", "Attached FAISS .index file");
                    }
                    "profile_import" => {
                        if let Some(val) = import_full_profile(&PathBuf::from(&path)) {
                            let local = HostLocalConfig::capture(&self.cfg);
                            self.cfg = sanitize(Some(&val));
                            local.restore_into(&mut self.cfg);
                            self.cfg.rvc_enable = false;
                            self.cfg.pcnsf_enable = false;
                            self.cfg.meanvc_enable = false;
                            self.cfg.seedvc_enable = false;
                            if let Some(ref tr) = self.transport {
                                tr.rvc_unload();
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
                            self.show_toast(win, "ok", "Imported .n3k0profile backup");
                        } else {
                            self.show_toast(win, "err", "Invalid or unreadable .n3k0profile file");
                        }
                    }
                    "offline_audio" => self.start_offline_audio_job(win, PathBuf::from(&path)),
                    _ => {}
                }
            }
            PlatformEvent::RecordPermission(granted) => {
                if granted && self.pending_live_after_perm {
                    self.pending_live_after_perm = false;
                    self.start_live(win);
                } else if !granted {
                    self.pending_live_after_perm = false;
                    self.show_toast(
                        win,
                        "err",
                        "Microphone permission is required for live voice processing",
                    );
                }
            }
            PlatformEvent::Toast { kind, text } => {
                self.show_toast(win, &kind, &text);
            }
        }
    }

    fn start_offline_audio_job(&mut self, win: &MobileWindow, src: PathBuf) {
        if self.offline_busy {
            self.show_toast(win, "info", "Offline audio transform already in progress");
            return;
        }
        if self.lab_recording {
            self.show_toast(win, "warn", "Stop active Test Lab recording before offline transform");
            return;
        }
        if self.cfg.rvc_enable {
            let has_vec = self.resolve_contentvec_path().is_some();
            let voice_ok = !self.cfg.rvc_voice_path.is_empty()
                && Path::new(&self.cfg.rvc_voice_path).is_file();
            if let Err(msg) = super::engine::validate_persona_activation(
                has_vec,
                &self.cfg.rvc_voice_path,
                voice_ok,
            ) {
                self.show_toast(win, "warn", msg);
                return;
            }
        }
        sample_stop();
        self.lab_playing_wet = false;
        self.lab_playing_dry = false;
        self.pause_live_output_for_preview(false);
        self.offline_busy = true;
        let lb = win.global::<MobileLab>();
        lb.set_playing_wet(false);
        lb.set_playing_dry(false);
        lb.set_offline_busy(true);
        lb.set_offline_status("Decoding & transforming audio…".into());

        let out_path = self.paths.record_dir.join("n3k0_transformed.wav");
        let offline_params = self.cfg.engine_param_pairs(false, false, false);
        let vec_str = self.contentvec_path_string();
        let (rvc_voice, rvc_voice2, rvc_vec, rvc_index) = super::engine::resolve_rvc_paths_for_run(
            self.cfg.rvc_enable,
            &self.cfg.rvc_voice_path,
            &self.cfg.rvc_voice2_path,
            &vec_str,
            &self.cfg.rvc_index_path,
        );
        let req_cfg = OfflineJobSpec {
            src,
            out_path,
            low_latency: self.cfg.low_latency,
            f0_init: self.cfg.f0_est,
            timbre_init: self.cfg.timbre_est,
            h12_init: self.cfg.h12_est,
            conf_init: self.cfg.profile_conf,
            params: offline_params,
            rvc_voice,
            rvc_voice2,
            rvc_vec,
            rvc_index,
        };

        let weak_win = win.as_weak();
        let busy_flag = OFFLINE_DONE_FLAG.get_or_init(|| std::sync::atomic::AtomicBool::new(false));
        busy_flag.store(false, Ordering::Release);

        std::thread::spawn(move || {
            let result: Result<PathBuf, String> = (|| {
                let pcm = decode_audio_to_48k_mono(&req_cfg.src)?;
                let req = OfflineProcessRequest {
                    input_f32: pcm,
                    low_latency: req_cfg.low_latency,
                    f0_init: req_cfg.f0_init,
                    timbre_init: req_cfg.timbre_init,
                    h12_init: req_cfg.h12_init,
                    conf_init: req_cfg.conf_init,
                    params: req_cfg.params,
                    rvc_voice: req_cfg.rvc_voice,
                    rvc_voice2: req_cfg.rvc_voice2,
                    rvc_vec: req_cfg.rvc_vec,
                    rvc_fcpe: String::new(),
                    rvc_index: req_cfg.rvc_index,
                    ..Default::default()
                };
                let (wet, _) = process_offline_f32(&req)?;
                write_wav_16bit_48k_mono(&req_cfg.out_path, &wet)
                    .map_err(|e| format!("Failed to save transformed WAV: {e}"))?;
                Ok(req_cfg.out_path)
            })();

            busy_flag.store(true, Ordering::Release);
            let _ = weak_win.upgrade_in_event_loop(move |w| {
                let lb = w.global::<MobileLab>();
                lb.set_offline_busy(false);
                match result {
                    Ok(saved) => {
                        lb.set_offline_status("Saved & ready to share!".into());
                        jni_bridge::share_file(&saved.to_string_lossy(), "audio/wav");
                        let sh = w.global::<MobileShell>();
                        sh.set_toast_kind("ok".into());
                        sh.set_toast_text("Offline voice transform ready!".into());
                        sh.set_toast_visible(true);
                    }
                    Err(err) => {
                        lb.set_offline_status(err.clone().into());
                        let sh = w.global::<MobileShell>();
                        sh.set_toast_kind("err".into());
                        sh.set_toast_text(err.into());
                        sh.set_toast_visible(true);
                    }
                }
                w.global::<MobileShell>().invoke_internal_wake();
            });
        });
    }
}
