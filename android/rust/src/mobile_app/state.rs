// SPDX-License-Identifier: GPL-3.0-or-later
//! Mobile studio controller state, lock-free BackMirror, and off-thread config saver.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use slint::ComponentHandle;

use crate::charts::{
    EqCanvasState, PitchGraphState, SignalChainState, VowelSpaceState, WaveformState,
};
use crate::config::{
    load_config, next_save_config_gen, save_config, save_config_with_gen, AppConfig, AppPaths,
    MODE_MASC, PITCH_AUTO, PITCH_OFF, RVC_VEC_FILENAME,
};
use crate::domain::coach::{COACH_BANDS, PASSAGES};
use crate::domain::rvc::is_contentvec_filename;
use crate::engine_ffi::{set_asset_dir, set_ort_lib_hint, FullTelemetry, ParamId};
use crate::engine_transport::EngineTransport;
use crate::gpu_renderer::GpuSharedState;
use crate::jni_bridge::{self, RoutingStateSnapshot};
use crate::motion::MotionEngine;
use crate::theme::{ensure_custom_accent_contrast, parse_hex, resolve_optical_palette, ThemePalette};
use crate::{MobileShell, MobileWindow};

pub(crate) const CALIB_DEFAULT_PROMPT: &str =
    "Read naturally for 8 seconds so N3K0 learns your natural pitch and resonance.";

pub(crate) static OFFLINE_DONE_FLAG: OnceLock<AtomicBool> = OnceLock::new();

/// Process-scoped UI/session snapshot preserved across Android Activity recreation
/// (orientation changes / OS background reclamation) so Focus Mode, Teleprompter,
/// Voice Coach passage index, and live Monitor state survive seamlessly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RecreatedMobileState {
    pub focus_mode: bool,
    pub teleprompter: bool,
    pub coach_passage: usize,
    pub monitor_on: bool,
}

static RECREATED_MOBILE_STATE: OnceLock<Mutex<RecreatedMobileState>> = OnceLock::new();

fn recreated_state_lock() -> &'static Mutex<RecreatedMobileState> {
    RECREATED_MOBILE_STATE.get_or_init(|| Mutex::new(RecreatedMobileState::default()))
}

pub(crate) fn snapshot_recreated_state() -> RecreatedMobileState {
    recreated_state_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub(crate) fn update_recreated_state(f: impl FnOnce(&mut RecreatedMobileState)) {
    let mut g = recreated_state_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    f(&mut g);
}

pub(crate) fn clear_recreated_state() {
    let mut g = recreated_state_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *g = RecreatedMobileState::default();
}

/// Lock-free atomic mirror of UI navigation state read directly by Android's Main thread
/// inside `nativeOnBackPressed` (zero blocking, zero AB-BA deadlock!).
pub(crate) struct BackMirror {
    has_modal: AtomicBool,
    focus_mode: AtomicBool,
    active_tab: AtomicI32,
}

impl BackMirror {
    pub(crate) fn new() -> Self {
        Self {
            has_modal: AtomicBool::new(false),
            focus_mode: AtomicBool::new(false),
            active_tab: AtomicI32::new(0),
        }
    }

    pub(crate) fn set_modal(&self, active: bool) {
        self.has_modal.store(active, Ordering::Release);
    }

    pub(crate) fn set_focus(&self, active: bool) {
        self.focus_mode.store(active, Ordering::Release);
    }

    pub(crate) fn set_tab(&self, tab: i32) {
        self.active_tab.store(tab, Ordering::Release);
    }

    pub(crate) fn will_consume_back(&self) -> bool {
        self.has_modal.load(Ordering::Acquire)
            || self.focus_mode.load(Ordering::Acquire)
            || self.active_tab.load(Ordering::Acquire) != 0
    }
}

pub(crate) fn rgbf_contrasted(hex: &str, dark: bool, fallback: [f32; 3]) -> [f32; 3] {
    parse_hex(hex)
        .map(|c| {
            let adj = ensure_custom_accent_contrast(c, !dark);
            [
                adj.r as f32 / 255.0,
                adj.g as f32 / 255.0,
                adj.b as f32 / 255.0,
            ]
        })
        .unwrap_or(fallback)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimerRate {
    Stopped,
    BgLive,
    Active,
}

pub(crate) struct OfflineJobSpec {
    pub(crate) src: PathBuf,
    pub(crate) out_path: PathBuf,
    pub(crate) low_latency: bool,
    pub(crate) f0_init: f64,
    pub(crate) timbre_init: f64,
    pub(crate) h12_init: Option<f64>,
    pub(crate) conf_init: f64,
    pub(crate) params: Vec<(String, f64)>,
    pub(crate) rvc_voice: String,
    pub(crate) rvc_voice2: String,
    pub(crate) rvc_vec: String,
    pub(crate) rvc_index: String,
}

pub(crate) struct MobileCtrl {
    pub(crate) paths: AppPaths,
    pub(crate) cfg: AppConfig,
    pub(crate) palette: ThemePalette,
    pub(crate) gpu_shared: Arc<Mutex<GpuSharedState>>,
    pub(crate) motion: MotionEngine,
    pub(crate) bound_gl_epoch: u64,
    pub(crate) bound_sky_tex_id: u32,
    pub(crate) last_sw_scene_fp: u64,
    pub(crate) last_gpu_scene_fp: u64,
    pub(crate) back_mirror: Arc<BackMirror>,

    pub(crate) transport: Option<Box<dyn EngineTransport>>,
    pub(crate) live: bool,
    pub(crate) bypassed: bool,
    pub(crate) muted: bool,
    pub(crate) monitor_on: bool,
    pub(crate) headphones_connected: bool,
    pub(crate) standalone_silenced: bool,
    pub(crate) bt_sco_active: bool,
    pub(crate) thermal_stepped_down: bool,
    pub(crate) last_tel: FullTelemetry,
    pub(crate) last_save: Instant,
    pub(crate) cfg_dirty: bool,
    pub(crate) save_tx: Option<mpsc::Sender<(AppPaths, AppConfig, u64)>>,
    pub(crate) save_handle: Option<std::thread::JoinHandle<()>>,
    pub(crate) active_tab: i32,
    pub(crate) rvc_load_req_at: Option<Instant>,

    pub(crate) routing: RoutingStateSnapshot,
    pub(crate) pending_live_after_perm: bool,

    // Charts
    pub(crate) pitch_chart: PitchGraphState,
    pub(crate) eq_chart: EqCanvasState,
    pub(crate) vowel_chart: VowelSpaceState,
    pub(crate) chain_chart: SignalChainState,
    pub(crate) wave_chart: WaveformState,
    pub(crate) coach_chart: PitchGraphState,
    pub(crate) last_chart_ms: Instant,
    pub(crate) charts_dirty: bool,
    pub(crate) last_chart_layout: (i32, i32, u32, u32, u32, u32),

    // Coach
    pub(crate) coach_active: bool,
    pub(crate) coach_goal: usize,
    pub(crate) coach_auto_bypass: bool,
    pub(crate) coach_forced_bypass: bool,
    pub(crate) coach_passage: usize,
    pub(crate) coach_start: Option<Instant>,
    pub(crate) coach_last_tel_at: Option<Instant>,
    pub(crate) coach_voiced: u32,
    pub(crate) coach_in_zone: u32,
    pub(crate) coach_f0_sum: f64,
    pub(crate) coach_streak_s: f32,
    pub(crate) coach_best_streak_s: f32,

    // Calibration
    pub(crate) calib_phase: i32,
    pub(crate) calib_start: Option<Instant>,
    pub(crate) calib_f0_sum: f64,
    pub(crate) calib_f0_n: u32,
    pub(crate) calib_vtl_sum: f64,
    pub(crate) calib_vtl_n: u32,
    pub(crate) calib_f0_res: f64,
    pub(crate) calib_vtl_res: f64,
    pub(crate) calib_h12_res: Option<f64>,
    pub(crate) calib_prev_f0: f64,
    pub(crate) calib_prev_vtl: f64,
    pub(crate) calib_prev_h12: Option<f64>,
    pub(crate) calib_prev_conf: f64,
    pub(crate) calib_started_relearn: bool,

    // Test Lab
    pub(crate) lab_recording: bool,
    pub(crate) lab_wet_path: PathBuf,
    pub(crate) lab_dry_path: PathBuf,
    pub(crate) lab_playing_wet: bool,
    pub(crate) lab_playing_dry: bool,
    pub(crate) lab_muted_live_for_preview: bool,
    pub(crate) lab_has_take: bool,
    pub(crate) offline_busy: bool,

    // Toast & lifecycle
    pub(crate) toast_until: Option<Instant>,
    pub(crate) paused: bool,
    pub(crate) last_motion_at: Instant,
    pub(crate) last_sw_draw_at: Instant,
    pub(crate) timer_rate: TimerRate,
}

impl MobileCtrl {
    pub(crate) fn new(back_mirror: Arc<BackMirror>) -> Self {
        let data_dir = {
            let d = jni_bridge::get_data_dir();
            if d.is_empty() {
                #[cfg(test)]
                {
                    static TEST_DIR_SEQ: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(1);
                    let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
                    std::env::temp_dir().join(format!(
                        "n3k0-android-test-{}-{seq}",
                        std::process::id()
                    ))
                }
                #[cfg(not(test))]
                {
                    PathBuf::from("/data/local/tmp/n3k0")
                }
            } else {
                PathBuf::from(d)
            }
        };
        let paths = AppPaths::with_override_dir(&data_dir);
        let _ = std::fs::create_dir_all(&paths.config_dir);
        let _ = std::fs::create_dir_all(&paths.record_dir);
        let _ = std::fs::create_dir_all(&paths.rvc_models_dir);
        let _ = std::fs::create_dir_all(&paths.rvc_voices_dir);

        let asset_dir = jni_bridge::get_asset_dir();
        if !asset_dir.is_empty() {
            set_asset_dir(&asset_dir);
        }
        let ort_lib = jni_bridge::get_ort_lib_path();
        if !ort_lib.is_empty() {
            set_ort_lib_hint(&ort_lib);
        }

        let first_launch = !paths.config_path.exists();
        let mut cfg = load_config(&paths);
        if first_launch {
            cfg.low_latency = true;
            cfg.mon_gain = -8.0;
        }

        let palette = resolve_optical_palette(
            &cfg.surface_theme,
            &cfg.energy_spectrum,
            cfg.high_contrast,
            cfg.voice_mode,
            &cfg.custom_accent_fem,
            &cfg.custom_accent_masc,
        );

        let headphones = jni_bridge::is_headphones_connected();
        #[cfg(target_os = "android")]
        crate::engine_ffi::android_set_monitor_allowed(headphones);

        let mut motion = MotionEngine::new();
        motion.snap_dark_mode(!palette.is_light);
        motion.snap_voice_mode(cfg.voice_mode == MODE_MASC);
        motion.scene.high_contrast = cfg.high_contrast;
        motion.scene.is_oled = cfg.surface_theme == "oled";

        let gpu_shared = Arc::new(Mutex::new(GpuSharedState {
            core_fbo_size: 384,
            sky_desired_size: (760, 220),
            ..Default::default()
        }));

        let mut eq_chart = EqCanvasState::default();
        eq_chart.gains = [cfg.body, cfg.eq_pres, cfg.eq_sib, cfg.eq_air];

        let mut pitch_chart = PitchGraphState::default();
        pitch_chart.span_s = cfg.pitch_window_s.clamp(5, 30) as f64;
        pitch_chart.singing_grid = !cfg.rvc_enable && cfg.pitch_mode == PITCH_OFF;
        pitch_chart.target_hz = if cfg.rvc_enable {
            cfg.rvc_auto_pitch.then_some(cfg.rvc_target_hz)
        } else {
            (cfg.pitch_mode == PITCH_AUTO).then_some(cfg.target_hz)
        };

        let init_coach_goal = cfg
            .coach_goal
            .map(|g| (g as usize).min(COACH_BANDS.len() - 1))
            .unwrap_or_else(|| super::engine::coach_goal_for_voice_mode(cfg.voice_mode));
        let init_coach_auto_bypass = cfg.coach_auto_bypass;
        let mut coach_chart = PitchGraphState::default();
        coach_chart.backend_badge = "COACH".into();
        coach_chart.target_hz = None;
        coach_chart.target_band = Some((
            COACH_BANDS[init_coach_goal].0,
            COACH_BANDS[init_coach_goal].1,
        ));

        let lab_wet_path = paths.record_dir.join("mobile_take_wet.wav");
        let lab_dry_path = paths.record_dir.join("mobile_take_dry.wav");

        // Off-thread serialized config saver with monotonic generation ordering keeps fsync
        // completely off the 60 Hz UI thread and guarantees stale snapshots never overwrite newer sync saves!
        let (save_tx_raw, save_rx) = mpsc::channel::<(AppPaths, AppConfig, u64)>();
        let save_handle = std::thread::Builder::new()
            .name("n3k0-cfg-save".into())
            .spawn(move || {
                while let Ok(mut latest) = save_rx.recv() {
                    // Coalesce back-to-back saves to only persist the freshest snapshot
                    while let Ok(newer) = save_rx.try_recv() {
                        latest = newer;
                    }
                    let _ = save_config_with_gen(&latest.0, &latest.1, Some(latest.2));
                }
            })
            .ok();
        let save_tx = save_handle.is_some().then_some(save_tx_raw);

        Self {
            paths,
            cfg,
            palette,
            gpu_shared,
            motion,
            bound_gl_epoch: 0,
            bound_sky_tex_id: 0,
            last_sw_scene_fp: 0,
            last_gpu_scene_fp: 0,
            back_mirror,
            transport: None,
            live: false,
            bypassed: false,
            muted: false,
            monitor_on: false,
            headphones_connected: headphones,
            standalone_silenced: false,
            bt_sco_active: false,
            thermal_stepped_down: false,
            last_tel: FullTelemetry::default(),
            last_save: Instant::now(),
            cfg_dirty: false,
            save_tx,
            save_handle,
            active_tab: 0,
            rvc_load_req_at: None,
            routing: RoutingStateSnapshot {
                detected_tier: 0,
                shizuku_installed: false,
                shizuku_running: false,
                shizuku_authorized: false,
                wireless_paired: false,
                write_secure_granted: false,
                bridge_connected: false,
                shm_fd: -1,
                boot_auto_start: true,
                all_apps_mode: false,
                target_apps_summary: "Discord, WhatsApp, Telegram".into(),
                wizard_step: 0,
                wizard_status: "Ready to pair over local Wireless Debugging (no PC required)".into(),
                oem_hint: String::new(),
                floating_orb_enabled: false,
                overlay_granted: false,
                battery_unrestricted: false,
                call_hal_probed: false,
                call_hal_supported: false,
                call_hal_summary: "Run hardware probe to test this phone's cellular Audio HAL".into(),
                call_mode_enabled: false,
                pairing_busy: false,
            },
            pending_live_after_perm: false,
            pitch_chart,
            eq_chart,
            vowel_chart: VowelSpaceState::default(),
            chain_chart: SignalChainState::default(),
            wave_chart: WaveformState::default(),
            coach_chart,
            last_chart_ms: Instant::now() - Duration::from_secs(1),
            charts_dirty: true,
            last_chart_layout: (-1, -1, 0, 0, 0, 0),
            coach_active: false,
            coach_goal: init_coach_goal,
            coach_auto_bypass: init_coach_auto_bypass,
            coach_forced_bypass: false,
            coach_passage: snapshot_recreated_state().coach_passage % PASSAGES.len(),
            coach_start: None,
            coach_last_tel_at: None,
            coach_voiced: 0,
            coach_in_zone: 0,
            coach_f0_sum: 0.0,
            coach_streak_s: 0.0,
            coach_best_streak_s: 0.0,
            calib_phase: 0,
            calib_start: None,
            calib_f0_sum: 0.0,
            calib_f0_n: 0,
            calib_vtl_sum: 0.0,
            calib_vtl_n: 0,
            calib_f0_res: 0.0,
            calib_vtl_res: 0.0,
            calib_h12_res: None,
            calib_prev_f0: 0.0,
            calib_prev_vtl: 0.0,
            calib_prev_h12: None,
            calib_prev_conf: 0.0,
            calib_started_relearn: false,
            lab_recording: false,
            lab_wet_path,
            lab_dry_path,
            lab_playing_wet: false,
            lab_playing_dry: false,
            lab_muted_live_for_preview: false,
            lab_has_take: false,
            offline_busy: false,
            toast_until: None,
            paused: false,
            last_motion_at: Instant::now(),
            last_sw_draw_at: Instant::now() - Duration::from_secs(1),
            timer_rate: TimerRate::Stopped,
        }
    }

    pub(crate) fn resolve_contentvec_path(&self) -> Option<PathBuf> {
        let std_vec = self.paths.rvc_models_dir.join(RVC_VEC_FILENAME);
        if std_vec.is_file() {
            return Some(std_vec);
        }
        let alt_vec = self.paths.rvc_models_dir.join("contentvec.onnx");
        if alt_vec.is_file() {
            return Some(alt_vec);
        }
        if let Ok(rd) = std::fs::read_dir(&self.paths.rvc_models_dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_file() && is_contentvec_filename(&p) {
                    return Some(p);
                }
            }
        }
        None
    }

    pub(crate) fn gpu_atmosphere_should_be_active(&self, active_gpu: bool) -> bool {
        active_gpu
            && !self.motion.scene.high_contrast
            && !self.motion.scene.is_oled
            && self.motion.scene.effects_tier >= 1
    }

    pub(crate) fn contentvec_path_string(&self) -> String {
        self.resolve_contentvec_path()
            .unwrap_or_else(|| self.paths.rvc_models_dir.join(RVC_VEC_FILENAME))
            .to_string_lossy()
            .into_owned()
    }

    pub(crate) fn show_toast(&mut self, win: &MobileWindow, kind: &str, text: &str) {
        let sh = win.global::<MobileShell>();
        sh.set_toast_kind(kind.into());
        sh.set_toast_text(text.into());
        sh.set_toast_visible(true);
        self.toast_until = Some(Instant::now() + Duration::from_secs(4));
    }

    pub(crate) fn mark_cfg_dirty(&mut self) {
        self.cfg_dirty = true;
    }

    pub(crate) fn mark_charts_dirty(&mut self) {
        self.charts_dirty = true;
    }

    pub(crate) fn sync_pitch_chart_target(&mut self) {
        self.pitch_chart.singing_grid = !self.cfg.rvc_enable && self.cfg.pitch_mode == PITCH_OFF;
        self.pitch_chart.target_hz = if self.cfg.rvc_enable {
            self.cfg.rvc_auto_pitch.then_some(self.cfg.rvc_target_hz)
        } else {
            (self.cfg.pitch_mode == PITCH_AUTO).then_some(self.cfg.target_hz)
        };
        self.charts_dirty = true;
    }

    pub(crate) fn sync_coach_goal_for_voice_mode(&mut self) {
        self.coach_goal = super::engine::coach_goal_for_voice_mode(self.cfg.voice_mode);
        self.cfg.coach_goal = Some(self.coach_goal as i32);
        let (lo, hi, _) = COACH_BANDS[self.coach_goal];
        self.coach_chart.target_band = Some((lo, hi));
        self.charts_dirty = true;
    }

    pub(crate) fn flush_cfg_if_due(&mut self, sync_force: bool) {
        if !self.cfg_dirty {
            return;
        }
        if sync_force {
            let _ = save_config(&self.paths, &self.cfg);
            self.cfg_dirty = false;
            self.last_save = Instant::now();
        } else if self.last_save.elapsed() >= Duration::from_millis(600) {
            if let Some(ref tx) = self.save_tx {
                let gen = next_save_config_gen();
                let _ = tx.send((self.paths.clone(), self.cfg.clone(), gen));
            } else {
                let _ = save_config(&self.paths, &self.cfg);
            }
            self.cfg_dirty = false;
            self.last_save = Instant::now();
        }
    }

    pub(crate) fn shutdown_cfg_saver(&mut self) {
        self.save_tx.take();
        if let Some(h) = self.save_handle.take() {
            let _ = h.join();
        }
    }

    pub(crate) fn set_active_modal(&mut self, win: &MobileWindow, modal: &str) {
        let sh = win.global::<MobileShell>();
        let prev = sh.get_active_modal();
        if prev.as_str() == "routing_wizard" && modal != "routing_wizard" {
            jni_bridge::stop_wireless_wizard();
        }
        self.back_mirror.set_modal(!modal.is_empty());
        sh.set_slider_dragging(false);
        self.eq_chart.drag_idx = -1;
        sh.set_active_modal(modal.into());
    }

    pub(crate) fn set_focus_mode(&mut self, win: &MobileWindow, focus: bool) {
        self.back_mirror.set_focus(focus);
        self.motion.set_focus_mode(focus);
        let sh = win.global::<MobileShell>();
        sh.set_slider_dragging(false);
        self.eq_chart.drag_idx = -1;
        sh.set_focus_mode(focus);
        update_recreated_state(|st| {
            st.focus_mode = focus;
            st.teleprompter = sh.get_coach_focus_teleprompter();
        });
        win.window().request_redraw();
    }

    pub(crate) fn restore_recreated_ui_state(&mut self, win: &MobileWindow) {
        let snap = snapshot_recreated_state();
        self.coach_passage = snap.coach_passage % PASSAGES.len();
        let sh = win.global::<MobileShell>();
        sh.set_coach_focus_teleprompter(snap.teleprompter);
        if snap.focus_mode {
            self.set_focus_mode(win, true);
        }
    }

    pub(crate) fn save_recreated_ui_state(&self, win: &MobileWindow) {
        let sh = win.global::<MobileShell>();
        let focus = sh.get_focus_mode();
        let tele = sh.get_coach_focus_teleprompter();
        let passage = self.coach_passage;
        let mon = self.monitor_on;
        update_recreated_state(|st| {
            st.focus_mode = focus;
            st.teleprompter = tele;
            st.coach_passage = passage;
            st.monitor_on = mon;
        });
    }

    pub(crate) fn set_active_tab(&mut self, win: &MobileWindow, idx: i32) {
        if self.active_tab == 3 && idx != 3 && self.coach_active {
            // Leaving Voice Coach tab cleanly finishes the practice session & releases Auto A/B Bypass!
            self.finish_coach_session(win);
        }
        self.active_tab = idx;
        self.back_mirror.set_tab(idx);
        let sh = win.global::<MobileShell>();
        sh.set_slider_dragging(false);
        self.eq_chart.drag_idx = -1;
        sh.set_active_tab(idx);
        self.last_chart_ms = Instant::now() - Duration::from_secs(1);
        self.charts_dirty = true;
        let spec_on = idx == 1 && !self.paused;
        self.send_param(ParamId::Spectrum, if spec_on { 1.0 } else { 0.0 });
    }

    pub(crate) fn effective_bypass(&self) -> bool {
        self.bypassed || (self.coach_active && self.coach_forced_bypass)
    }

    pub(crate) fn effective_mute(&self) -> bool {
        self.muted || self.lab_muted_live_for_preview
    }

    pub(crate) fn desired_timer_rate(&self) -> TimerRate {
        let is_paused = self.paused || jni_bridge::is_app_paused();
        if !is_paused {
            TimerRate::Active
        } else if self.live {
            TimerRate::BgLive
        } else {
            TimerRate::Stopped
        }
    }
}
