//! N3K0 Voice Changer v4.0 — Native Rust + Slint Studio Application Controller.

slint::include_modules!();

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use serde_json::{json, Value};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, LogicalSize, ModelRc, PhysicalPosition, PhysicalSize, SharedString, VecModel};

#[cfg(unix)]
static SIG_STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn handle_unix_signal(_sig: libc::c_int) {
    SIG_STOP_REQUESTED.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
fn install_unix_signal_handlers() {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_unix_signal as *const () as usize;
        libc::sigemptyset(&mut sa.sa_mask);
        sa.sa_flags = libc::SA_RESTART;
        let _ = libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
        let _ = libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
    }
}

#[cfg(not(unix))]
fn install_unix_signal_handlers() {}

use crate::audio_sys::{
    decode_audio_to_48k_mono, default_device, detach_virtual_clients, ensure_no_feedback,
    evacuate_stray_sink_writers, extract_wav_peaks, find_paired_dry, find_vbcable_sink,
    inspect_virtual_graph, is_own_virtual_mic, list_devices, open_folder_in_os, set_default_source,
    virtual_mic_display_name, write_wav_16bit_48k_mono, AudioDevice, EchoCancel, SamplePlayer,
    VirtualMic,
};
use crate::charts::{
    render_level_meter, render_logo, render_power_button, render_resonance_bar,
    render_vocal_weight, EqCanvasState, PitchGraphState, SignalChainState, VowelSpaceState,
    WaveformState, EQ_BANDS,
};
use crate::config::{
    decode_share_code, encode_share_code, export_full_profile, format_param, import_full_profile,
    load_config, pitch_word, preset_by_name, presets_for, sanitize, save_config,
    timbre_word, virtual_mic, virtual_mic_desc, virtual_sink, AppConfig, AppPaths, CoachSession,
    PersonaProfile, APP_NAME, DENOISE_BARK, DENOISE_GTCRN, IS_WIN, MODE_FEM, MODE_MASC,
    PITCH_AUTO, PITCH_FIXED, PITCH_OFF, PRESET_KEYS, RVC_FCPE_FILENAME, RVC_VEC_FILENAME, VERSION,
};
use crate::engine_ffi::{
    process_offline_f32, EngineEvent, EngineHost, FullTelemetry, HostStartConfig,
    OfflineProcessRequest,
};
use crate::integrations::{
    build_diagnostics_report, check_github_updates, send_ipc_command, valid_base_file,
    BaseModelDownloader, GlobalHotkeyManager, HotkeyAction, InstanceLock, LocalApiServer,
    LocalIpcServer, OscArg, SystemTrayController, TrayAction, TrayState, VrchatOscListener,
};
use crate::theme::{parse_hex, resolve_palette, Rgba, ThemePalette, THEME_CHOICES};

#[derive(Debug, Clone, Copy)]
enum ToastTone {
    Text,
    Muted,
    Green,
    Amber,
    Red,
    Accent,
    Pink,
}

const PASSAGES: &[(&str, &str)] = &[
    (
        "Rainbow Passage (Classic)",
        "When the sunlight strikes raindrops in the air, they act as a prism and form a rainbow. \
         The rainbow is a division of white light into many beautiful colors. These take the shape \
         of a long round arch, with its path high above, and its two ends apparently beyond the horizon.",
    ),
    (
        "Harvard Sentences (Balanced Vowels)",
        "The birch canoe slid on the smooth planks. Glue the sheet to the dark blue background. \
         It is easy to tell the depth of a well. These days a chicken leg is a rare dish. \
         Rice is often served in round bowls. The juice of lemons makes fine punch.",
    ),
    (
        "Everyday Conversational",
        "Hey everyone! Thanks for hanging out tonight — let me grab my headphones real quick and \
         see how clear my voice sounds. Notice how bright front vowels like 'see' and 'say' feel \
         lighter and more forward compared to deeper back vowels like 'moon' and 'call'.",
    ),
];

const COACH_BANDS: [(f64, f64, &str); 3] = [
    (175.0, 235.0, "Feminine target"),
    (145.0, 185.0, "Androgynous target"),
    (90.0, 135.0, "Masculine target"),
];

const EP_NAMES: [&str; 8] = [
    "CPU",
    "DirectML GPU",
    "CUDA GPU",
    "ROCm GPU",
    "MIGraphX GPU",
    "WebGPU",
    "CoreML",
    "OpenVINO",
];

// ============================================================================
// CLI Arguments
// ============================================================================

#[derive(Debug, Clone, Default)]
pub struct CliArgs {
    pub demo: bool,
    pub screenshot: Option<PathBuf>,
    pub workspace: Option<i32>,
    pub mode: Option<i32>,
    pub theme: Option<String>,
    pub compact: bool,
    pub modal: Option<String>,
    pub size: Option<(u32, u32)>,
    pub delay_ms: u64,
    pub ctl_cmd: Option<String>,
}

pub fn parse_cli_args() -> CliArgs {
    let mut out = CliArgs {
        delay_ms: 400,
        ..Default::default()
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--demo" => out.demo = true,
            "--compact" => out.compact = true,
            "--screenshot" => {
                if let Some(v) = args.get(i + 1) {
                    out.screenshot = Some(PathBuf::from(v));
                    i += 1;
                }
            }
            "--workspace" | "--tab" => {
                if let Some(v) = args.get(i + 1) {
                    if let Ok(n) = v.parse::<i32>() {
                        out.workspace = Some(n.clamp(0, 5));
                    }
                    i += 1;
                }
            }
            "--mode" => {
                if let Some(v) = args.get(i + 1) {
                    let l = v.to_ascii_lowercase();
                    out.mode = Some(if l.starts_with("m") || l == "1" {
                        MODE_MASC
                    } else {
                        MODE_FEM
                    });
                    i += 1;
                }
            }
            "--theme" => {
                if let Some(v) = args.get(i + 1) {
                    out.theme = Some(v.clone());
                    i += 1;
                }
            }
            "--modal" => {
                if let Some(v) = args.get(i + 1) {
                    out.modal = Some(v.clone());
                    i += 1;
                }
            }
            "--size" => {
                if let Some(v) = args.get(i + 1) {
                    let parts: Vec<&str> = v.split(['x', 'X']).collect();
                    if parts.len() == 2 {
                        if let (Ok(w), Ok(h)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>()) {
                            out.size = Some((w.clamp(420, 3840), h.clamp(560, 2160)));
                        }
                    }
                    i += 1;
                }
            }
            "--delay" => {
                if let Some(v) = args.get(i + 1) {
                    if let Ok(ms) = v.parse::<u64>() {
                        out.delay_ms = ms;
                    }
                    i += 1;
                }
            }
            "--ctl" if i + 1 < args.len() => {
                out.ctl_cmd = Some(args[i + 1..].join(" "));
                break;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

// ============================================================================
// Undo / Redo Model
// ============================================================================

#[derive(Debug, Clone)]
enum UndoEntry {
    Param {
        key: String,
        before: f64,
        after: f64,
        at: Instant,
    },
    Snapshot {
        before: BTreeMap<String, f64>,
        after: BTreeMap<String, f64>,
        before_preset: String,
        after_preset: String,
    },
}

// ============================================================================
// Coach & Calibration Runtime Sub-states
// ============================================================================

struct CoachState {
    active: bool,
    forced_bypass: bool,
    goal_idx: usize,
    passage_idx: usize,
    auto_bypass: bool,
    t0: Instant,
    voiced_ticks: u32,
    in_zone_ticks: u32,
    f0_sum: f64,
    vtl_sum: f64,
    vtl_n: u32,
}

impl Default for CoachState {
    fn default() -> Self {
        Self {
            active: false,
            forced_bypass: false,
            goal_idx: 0,
            passage_idx: 0,
            auto_bypass: true,
            t0: Instant::now(),
            voiced_ticks: 0,
            in_zone_ticks: 0,
            f0_sum: 0.0,
            vtl_sum: 0.0,
            vtl_n: 0,
        }
    }
}

struct CalibState {
    active: bool,
    phase: u8, // 0=quiet 2s, 1=reading, 2=locked
    quiet_started: Instant,
    opened_at: Instant,
    awaiting_relearn_epoch: i32,
    relearn_seen: bool,
    noise_db: f64,
    f0: f64,
    vtl: f64,
    h12: f64,
    conf: f64,
    prev_f0: f64,
    prev_timbre: f64,
    prev_h12: Option<f64>,
    prev_conf: f64,
}

impl Default for CalibState {
    fn default() -> Self {
        Self {
            active: false,
            phase: 0,
            quiet_started: Instant::now(),
            opened_at: Instant::now(),
            awaiting_relearn_epoch: 0,
            relearn_seen: false,
            noise_db: -70.0,
            f0: 0.0,
            vtl: 0.0,
            h12: 0.0,
            conf: 0.0,
            prev_f0: 0.0,
            prev_timbre: 0.0,
            prev_h12: None,
            prev_conf: 0.0,
        }
    }
}

// Deferred Slint window lifecycle / visibility / loop-exit ops that MUST run outside
// `RefCell<StudioController>` borrows because `MiniHudWindow::new()`, `Window::show()`,
// and `Window::hide()` can synchronously flush Slint `ChangeTracker` callbacks.
#[derive(Default)]
struct PendingWindowOps {
    show_main: bool,
    hide_main: bool,
    create_hud: bool,
    hide_hud: Option<MiniHudWindow>,
    quit_loop: bool,
}

impl PendingWindowOps {
    fn queue_show_main(&mut self) {
        self.show_main = true;
        self.hide_main = false;
    }

    fn queue_hide_main(&mut self) {
        self.hide_main = true;
        self.show_main = false;
    }

    fn queue_create_hud(&mut self) {
        self.create_hud = true;
    }

    fn queue_hide_hud(&mut self, hud: MiniHudWindow) {
        self.create_hud = false;
        self.hide_hud = Some(hud);
    }

    fn flush(self, win: &MainWindow, ctrl: &Rc<RefCell<StudioController>>) {
        if let Some(old_hud) = self.hide_hud {
            let _ = old_hud.hide();
        }
        if self.hide_main {
            let _ = win.hide();
        }
        if self.show_main {
            let _ = win.show();
        }
        if self.create_hud {
            let should_create = {
                let s = ctrl.borrow();
                !s.quitting && s.cfg.hud_visible && s.hud_win.is_none()
            };
            if should_create {
                match MiniHudWindow::new() {
                    Ok(hud) => {
                        let main_w = win.as_weak();
                        let c1 = ctrl.clone();
                        hud.on_toggle_mute(move || {
                            if let Some(w) = main_w.upgrade() {
                                let mut s = c1.borrow_mut();
                                let next = !s.muted;
                                s.set_mute(&w, next);
                            }
                        });
                        let main_w = win.as_weak();
                        let c2 = ctrl.clone();
                        hud.on_toggle_bypass(move || {
                            if let Some(w) = main_w.upgrade() {
                                let mut s = c2.borrow_mut();
                                let next = !s.bypass;
                                s.set_bypass(&w, next, true);
                            }
                        });
                        let main_w = win.as_weak();
                        let c3 = ctrl.clone();
                        hud.on_toggle_monitor(move || {
                            if let Some(w) = main_w.upgrade() {
                                let mut s = c3.borrow_mut();
                                let next = !s.cfg.mon_enable;
                                s.set_monitor(&w, next);
                            }
                        });
                        let main_w = win.as_weak();
                        let c4 = ctrl.clone();
                        hud.on_preset_clicked(move |name| {
                            if let Some(w) = main_w.upgrade() {
                                c4.borrow_mut().apply_preset(&w, name.as_str());
                            }
                        });
                        let main_w = win.as_weak();
                        let c5 = ctrl.clone();
                        hud.on_close_hud(move || {
                            if let Some(w) = main_w.upgrade() {
                                let old_hud = {
                                    let mut s = c5.borrow_mut();
                                    let h = s.hud_win.take();
                                    s.pending_win.create_hud = false;
                                    s.hud_clickthrough_dirty = false;
                                    s.cfg.hud_visible = false;
                                    w.set_hud_visible(false);
                                    s.sync_tray();
                                    s.mark_dirty();
                                    h
                                };
                                if let Some(h) = old_hud {
                                    let _ = h.hide();
                                }
                            }
                        });
                        let hud_w = hud.as_weak();
                        let c6 = ctrl.clone();
                        hud.on_drag_delta(move |dx, dy| {
                            if let Some(h) = hud_w.upgrade() {
                                let sf = h.window().scale_factor().max(1.0);
                                let pos = h.window().position();
                                let nx = pos.x + (dx * sf).round() as i32;
                                let ny = pos.y + (dy * sf).round() as i32;
                                h.window().set_position(PhysicalPosition::new(nx, ny));
                                let mut s = c6.borrow_mut();
                                s.hud_pos = (nx, ny);
                                s.cfg.hud_pos = vec![nx, ny];
                                s.mark_dirty();
                            }
                        });
                        let main_w = win.as_weak();
                        let c7 = ctrl.clone();
                        hud.window().on_close_requested(move || {
                            if let Some(w) = main_w.upgrade() {
                                let mut s = c7.borrow_mut();
                                s.hud_win = None;
                                s.pending_win.create_hud = false;
                                s.hud_clickthrough_dirty = false;
                                s.cfg.hud_visible = false;
                                w.set_hud_visible(false);
                                s.sync_tray();
                                s.mark_dirty();
                            }
                            slint::CloseRequestResponse::HideWindow
                        });

                        let show_info = {
                            let mut s = ctrl.borrow_mut();
                            if !s.quitting && s.cfg.hud_visible && s.hud_win.is_none() {
                                hud.window().set_position(PhysicalPosition::new(s.hud_pos.0, s.hud_pos.1));
                                let weak = hud.as_weak();
                                let want_ct = s.cfg.hud_clickthrough;
                                s.hud_win = Some(hud);
                                s.hud_clickthrough_dirty = want_ct;
                                s.apply_theme(win);
                                s.sync_hud();
                                s.sync_tray();
                                Some((weak, want_ct))
                            } else {
                                None
                            }
                        };
                        if let Some((hud_weak, want_ct)) = show_info {
                            if let Some(h) = hud_weak.upgrade() {
                                let _ = h.show();
                                if want_ct {
                                    let _ = h.window().with_winit_window(|w| {
                                        let _ = w.set_cursor_hittest(false);
                                    });
                                }
                            }
                        }
                    }
                    Err(_) => {
                        let mut s = ctrl.borrow_mut();
                        s.cfg.hud_visible = false;
                        s.hud_clickthrough_dirty = false;
                        win.set_hud_visible(false);
                        s.sync_tray();
                        s.mark_dirty();
                    }
                }
            }
        }
        if self.quit_loop {
            let _ = slint::quit_event_loop();
        }
    }
}

// ============================================================================
// Central Reactive Controller State
// ============================================================================

pub struct StudioController {
    paths: AppPaths,
    cfg: AppConfig,
    pal: ThemePalette,
    demo_mode: bool,
    demo_tick: u64,
    quitting: bool,
    window_visible: bool,
    config_dirty: bool,
    last_save: Instant,

    // Live audio & engine
    engine_state: String,
    engine: Option<EngineHost>,
    vmic: VirtualMic,
    aec: EchoCancel,
    player: SamplePlayer,
    bypass: bool,
    muted: bool,
    sources: Vec<AudioDevice>,
    sinks: Vec<AudioDevice>,
    connected_apps: Vec<String>,
    warnings_log: Vec<String>,
    last_tel: FullTelemetry,
    last_graph_check: Instant,
    graph_probe_busy: Arc<AtomicBool>,
    aec_bad_mon_warned: bool,
    np_warned: bool,
    pending_wizard_calib: bool,
    wiz_room_touched: bool,
    prev_default_restored: bool,

    // Animation & clipping
    power_phase: f32,
    power_level: f32,
    clip_in_until: Option<Instant>,
    clip_out_until: Option<Instant>,
    toast_until: Option<Instant>,

    // Charts
    pitch_graph: PitchGraphState,
    coach_pitch_graph: PitchGraphState,
    eq_canvas: EqCanvasState,
    vowel_space: VowelSpaceState,
    coach_vowel_space: VowelSpaceState,
    signal_chain: SignalChainState,
    waveform: WaveformState,
    eq_drag_start_val: Option<(String, f64)>,

    // Undo / Redo
    undo_stack: Vec<UndoEntry>,
    undo_pos: usize,

    // Persona
    rvc_voices: Vec<PathBuf>,
    rvc_voice2_paths: Vec<PathBuf>,
    rvc_downloader: Option<BaseModelDownloader>,
    rvc_dl_gen: u64,
    rvc_loaded_key: Option<String>,
    rvc_load_req_at: Option<Instant>,
    rvc_last_state: i32,
    rvc_load_error: bool,

    // Coach & Calibration
    coach: CoachState,
    calib: CalibState,

    // Test Lab
    recording_active: bool,
    recording_end: Option<Instant>,
    recording_wet: Option<PathBuf>,
    recording_dry: Option<PathBuf>,
    last_wet: Option<PathBuf>,
    last_dry: Option<PathBuf>,
    takes: Vec<(PathBuf, Option<PathBuf>)>,
    lab_busy: bool,

    // Accent picker staging
    accent_edit_mode: i32,
    accent_staged_hex: String,

    // Custom preset list cache
    custom_names_cache: Vec<String>,

    // Integrations
    status_snap: Arc<Mutex<Value>>,
    ipc_server: Option<LocalIpcServer>,
    api_server: Option<LocalApiServer>,
    osc_listener: Option<VrchatOscListener>,
    tray: Option<SystemTrayController>,
    hotkeys: Option<GlobalHotkeyManager>,
    _instance_lock: Option<InstanceLock>,

    // Mini-HUD window
    hud_win: Option<MiniHudWindow>,
    hud_pos: (i32, i32),
    hud_clickthrough_dirty: bool,
    pending_win: PendingWindowOps,
}

impl StudioController {
    fn new(
        paths: AppPaths,
        mut cfg: AppConfig,
        cli: &CliArgs,
        instance_lock: Option<InstanceLock>,
    ) -> Self {
        if let Some(m) = cli.mode {
            cfg.voice_mode = m;
            if !cli.demo {
                let p = preset_by_name(m, &cfg.preset);
                cfg.apply_preset_def(p);
            }
        }
        if let Some(ref th) = cli.theme {
            cfg.theme_name = th.clone();
        }
        if cli.compact {
            cfg.compact_mode = true;
        }
        if let Some(w) = cli.workspace {
            cfg.last_workspace = w;
            if matches!(w, 1 | 3) {
                cfg.simple_mode = false;
            }
        } else if cfg.simple_mode && matches!(cfg.last_workspace, 1 | 3) {
            cfg.last_workspace = 0;
        }
        if cli.demo {
            let m = cfg.voice_mode;
            let p = preset_by_name(m, "Medium");
            cfg.preset = "Medium".into();
            cfg.apply_preset_def(p);
            cfg.pitch_mode = PITCH_AUTO;
            cfg.auto_formant = true;
            cfg.denoise = 0.0;
            cfg.neural_polish = false;
            cfg.rvc_enable = false;
        }

        // Ensure N3K0_ORT_LIB points at bundled/local ORT if present so dev runs find it automatically.
        if std::env::var_os("N3K0_ORT_LIB").is_none() {
            let cand = if IS_WIN {
                paths.root_dir.join("onnxruntime.dll")
            } else {
                paths.root_dir.join("ort/libonnxruntime.so.1")
            };
            if cand.exists() {
                std::env::set_var("N3K0_ORT_LIB", &cand);
            }
        }

        let pal = resolve_palette(
            &cfg.theme_name,
            cfg.voice_mode,
            &cfg.custom_accent_fem,
            &cfg.custom_accent_masc,
        );

        let coach = CoachState {
            goal_idx: if cfg.voice_mode == MODE_MASC { 2 } else { 0 },
            ..Default::default()
        };

        let coach_pitch = PitchGraphState {
            backend_badge: "COACH".into(),
            target_hz: None,
            target_band: Some((COACH_BANDS[coach.goal_idx].0, COACH_BANDS[coach.goal_idx].1)),
            ..Default::default()
        };

        let hud_pos = if cfg.hud_pos.len() == 2 {
            (cfg.hud_pos[0], cfg.hud_pos[1])
        } else {
            (40, 40)
        };

        let mut st = Self {
            paths,
            cfg,
            pal,
            demo_mode: cli.demo,
            demo_tick: 0,
            quitting: false,
            window_visible: true,
            config_dirty: false,
            last_save: Instant::now(),
            engine_state: if cli.demo { "live".into() } else { "stopped".into() },
            engine: None,
            vmic: VirtualMic::new(),
            aec: EchoCancel::new(),
            player: SamplePlayer::new(),
            bypass: false,
            muted: false,
            sources: Vec::new(),
            sinks: Vec::new(),
            connected_apps: if cli.demo {
                vec!["Discord".into(), "OBS Studio".into()]
            } else {
                Vec::new()
            },
            warnings_log: Vec::new(),
            last_tel: FullTelemetry::default(),
            last_graph_check: Instant::now(),
            graph_probe_busy: Arc::new(AtomicBool::new(false)),
            aec_bad_mon_warned: false,
            np_warned: false,
            pending_wizard_calib: false,
            wiz_room_touched: false,
            prev_default_restored: false,
            power_phase: 0.0,
            power_level: 0.0,
            clip_in_until: None,
            clip_out_until: None,
            toast_until: None,
            pitch_graph: PitchGraphState::default(),
            coach_pitch_graph: coach_pitch,
            eq_canvas: EqCanvasState::default(),
            vowel_space: VowelSpaceState::default(),
            coach_vowel_space: VowelSpaceState::default(),
            signal_chain: SignalChainState::default(),
            waveform: WaveformState::default(),
            eq_drag_start_val: None,
            undo_stack: Vec::new(),
            undo_pos: 0,
            rvc_voices: Vec::new(),
            rvc_voice2_paths: Vec::new(),
            rvc_downloader: None,
            rvc_dl_gen: 0,
            rvc_loaded_key: None,
            rvc_load_req_at: None,
            rvc_last_state: 0,
            rvc_load_error: false,
            coach,
            calib: CalibState::default(),
            recording_active: false,
            recording_end: None,
            recording_wet: None,
            recording_dry: None,
            last_wet: None,
            last_dry: None,
            takes: Vec::new(),
            lab_busy: false,
            accent_edit_mode: MODE_FEM,
            accent_staged_hex: "#8b5cf6".into(),
            custom_names_cache: Vec::new(),
            status_snap: Arc::new(Mutex::new(json!({ "version": VERSION, "state": "stopped", "live": false }))),
            ipc_server: None,
            api_server: None,
            osc_listener: None,
            tray: None,
            hotkeys: None,
            _instance_lock: instance_lock,
            hud_win: None,
            hud_pos,
            hud_clickthrough_dirty: false,
            pending_win: PendingWindowOps::default(),
        };
        st.sync_eq_from_cfg();
        st
    }

    // ------------------------------------------------------------------------
    // Theme Application
    // ------------------------------------------------------------------------

    fn apply_theme(&mut self, win: &MainWindow) {
        self.pal = resolve_palette(
            &self.cfg.theme_name,
            self.cfg.voice_mode,
            &self.cfg.custom_accent_fem,
            &self.cfg.custom_accent_masc,
        );
        let p = &self.pal;
        let t = win.global::<Theme>();
        t.set_bg(p.bg_top.to_slint());
        t.set_bg_alt(p.bg_bottom.to_slint());
        t.set_rail_bg(p.rail_bg.to_slint());
        t.set_card(p.card_bg.to_slint());
        t.set_card_2(p.surface.to_slint());
        t.set_modal_bg(p.popup.to_slint());
        t.set_input(p.well.to_slint());
        let border_hi = if p.high_contrast {
            p.card_border
        } else if p.is_light {
            Rgba::rgba(15, 23, 42, 96)
        } else {
            p.surface_hi
        };
        t.set_border(p.card_border.to_slint());
        t.set_border_hi(border_hi.to_slint());
        t.set_text(p.text.to_slint());
        t.set_muted(p.muted.to_slint());
        t.set_faint(p.faint.to_slint());
        t.set_accent(p.accent.to_slint());
        t.set_accent_hi(p.accent_hi.to_slint());
        t.set_accent_lo(p.accent.with_alpha_f(if p.is_light { 0.14 } else { 0.24 }).to_slint());
        t.set_pink(p.accent2.to_slint());
        t.set_pink_hi(p.accent2_hi.to_slint());
        t.set_on_accent(p.on_accent.to_slint());
        t.set_green(p.green.to_slint());
        t.set_amber(p.amber.to_slint());
        t.set_red(p.red.to_slint());
        t.set_cyan(p.input_col.to_slint());
        t.set_notice_bg(if p.is_light {
            Rgba::rgb(254, 243, 199).to_slint()
        } else {
            Rgba::rgb(38, 27, 18).to_slint()
        });
        t.set_notice_border(p.amber.with_alpha_f(0.55).to_slint());
        t.set_badge_bg(p.surface.to_slint());
        t.set_live_badge_bg(p.green.with_alpha_f(if p.is_light { 0.16 } else { 0.18 }).to_slint());
        let (danger_bg, danger_fg, amber_bg, amber_fg) = if p.is_light {
            (
                Rgba::rgb(254, 226, 226).to_slint(),
                Rgba::rgb(153, 27, 27).to_slint(),
                Rgba::rgb(254, 243, 199).to_slint(),
                Rgba::rgb(146, 64, 14).to_slint(),
            )
        } else {
            (
                Rgba::rgb(58, 21, 30).to_slint(),
                Rgba::rgb(254, 202, 202).to_slint(),
                Rgba::rgb(53, 36, 16).to_slint(),
                Rgba::rgb(253, 230, 138).to_slint(),
            )
        };
        t.set_danger_bg(danger_bg);
        t.set_danger_fg(danger_fg);
        t.set_amber_bg(amber_bg);
        t.set_amber_fg(amber_fg);
        t.set_is_light(p.is_light);
        t.set_reduced_motion(self.cfg.reduced_motion);

        win.set_logo_img(render_logo(68, p));
        win.set_pitch_in_color(p.input_col.to_slint());
        win.set_pitch_out_color(p.accent2_hi.to_slint());
        if let Some(c) = parse_hex(&self.cfg.custom_accent_fem) {
            win.set_fem_accent_swatch(c.to_slint());
        }
        if let Some(c) = parse_hex(&self.cfg.custom_accent_masc) {
            win.set_masc_accent_swatch(c.to_slint());
        }
        self.render_all_charts(win);
        if let Some(ref hud) = self.hud_win {
            let ht = hud.global::<Theme>();
            ht.set_card(p.popup.to_slint());
            ht.set_card_2(p.surface.to_slint());
            ht.set_border(p.card_border.to_slint());
            ht.set_border_hi(border_hi.to_slint());
            ht.set_input(p.well.to_slint());
            ht.set_text(p.text.to_slint());
            ht.set_muted(p.muted.to_slint());
            ht.set_accent(p.accent.to_slint());
            ht.set_accent_hi(p.accent_hi.to_slint());
            ht.set_pink(p.accent2.to_slint());
            ht.set_on_accent(p.on_accent.to_slint());
            ht.set_green(p.green.to_slint());
            ht.set_amber(p.amber.to_slint());
            ht.set_red(p.red.to_slint());
            ht.set_danger_bg(danger_bg);
            ht.set_danger_fg(danger_fg);
            ht.set_amber_bg(amber_bg);
            ht.set_amber_fg(amber_fg);
            ht.set_is_light(p.is_light);
        }
    }

    // ------------------------------------------------------------------------
    // Sync Full State -> Slint Window Properties
    // ------------------------------------------------------------------------

    fn sync_ui(&mut self, win: &MainWindow) {
        let masc = self.cfg.voice_mode == MODE_MASC;
        win.set_is_windows(IS_WIN);
        win.set_app_subtitle(SharedString::from(if masc {
            "Masculine voice studio"
        } else {
            "Feminine voice studio"
        }));
        win.set_voice_mode(self.cfg.voice_mode);
        let eng_mode = if self.cfg.rvc_enable {
            2
        } else if self.cfg.neural_polish {
            1
        } else {
            0
        };
        win.set_engine_mode(eng_mode);
        win.set_monitor_on(self.cfg.mon_enable);
        win.set_bypassed(self.bypass);
        win.set_muted(self.muted);
        win.set_hud_visible(self.hud_is_open());
        win.set_compact_mode(self.cfg.compact_mode);
        win.set_simple_mode(self.cfg.simple_mode);
        win.set_active_workspace(self.cfg.last_workspace);

        // Preset cards
        let defs = presets_for(self.cfg.voice_mode);
        win.set_light_desc(SharedString::from(defs[0].desc));
        win.set_medium_desc(SharedString::from(defs[1].desc));
        win.set_strong_desc(SharedString::from(defs[2].desc));
        win.set_preset_name(SharedString::from(self.cfg.preset.as_str()));
        win.set_preset_modified(self.cfg.is_preset_modified());
        self.sync_custom_presets_ui(win);

        // Stage controls
        win.set_pitch_mode(self.cfg.pitch_mode);
        win.set_formant_val(self.cfg.formant as f32);
        win.set_formant_txt(SharedString::from(format_param("formant", self.cfg.formant)));
        win.set_target_hz_val(self.cfg.target_hz as f32);
        win.set_target_hz_txt(SharedString::from(format_param("target_hz", self.cfg.target_hz)));
        win.set_pitch_st_val(self.cfg.pitch_st as f32);
        win.set_pitch_st_txt(SharedString::from(format_param("pitch_st", self.cfg.pitch_st)));
        win.set_adapt_enabled(self.cfg.auto_formant);
        self.sync_pitch_hint(win);
        self.sync_stage_denoise(win);

        // Studio sliders & flags
        win.set_body_val(self.cfg.body as f32);
        win.set_body_txt(SharedString::from(format_param("body", self.cfg.body)));
        win.set_eq_pres_val(self.cfg.eq_pres as f32);
        win.set_eq_pres_txt(SharedString::from(format_param("eq_pres", self.cfg.eq_pres)));
        win.set_eq_sib_val(self.cfg.eq_sib as f32);
        win.set_eq_sib_txt(SharedString::from(format_param("eq_sib", self.cfg.eq_sib)));
        win.set_eq_air_val(self.cfg.eq_air as f32);
        win.set_eq_air_txt(SharedString::from(format_param("eq_air", self.cfg.eq_air)));
        win.set_intonation_val(self.cfg.intonation as f32);
        win.set_intonation_txt(SharedString::from(format_param("intonation", self.cfg.intonation)));
        win.set_warp_val(self.cfg.warp as f32);
        win.set_warp_txt(SharedString::from(format_param("warp", self.cfg.warp)));
        win.set_warp_label(SharedString::from(if masc {
            "Masculine resonance shape"
        } else {
            "Female resonance shape"
        }));
        win.set_light_val(self.cfg.light as f32);
        win.set_light_txt(SharedString::from(format_param("light", self.cfg.light)));
        win.set_light_label(SharedString::from(if masc {
            "Fuller chest weight"
        } else {
            "Lighter voice weight"
        }));
        win.set_breath_val(self.cfg.breath as f32);
        win.set_breath_txt(SharedString::from(format_param("breath", self.cfg.breath)));
        win.set_fric_val(self.cfg.fric as f32);
        win.set_fric_txt(SharedString::from(format_param("fric", self.cfg.fric)));
        win.set_max_st_val(self.cfg.max_st as f32);
        win.set_max_st_txt(SharedString::from(format_param("max_st", self.cfg.max_st)));
        win.set_auto_cep(self.cfg.auto_cep);
        win.set_hnm_val(self.cfg.hnm as f32);
        win.set_hnm_txt(SharedString::from(format_param("hnm", self.cfg.hnm)));

        win.set_denoise_mode(self.cfg.denoise_mode);
        win.set_denoise_val(self.cfg.denoise as f32);
        win.set_denoise_txt(SharedString::from(format_param("denoise", self.cfg.denoise)));
        win.set_neural_polish(self.cfg.neural_polish);
        win.set_auto_gate(self.cfg.auto_gate);
        win.set_gate_val(self.cfg.gate as f32);
        win.set_gate_txt(SharedString::from(format_param("gate", self.cfg.gate)));
        win.set_auto_level(self.cfg.auto_level);
        win.set_comp_val(self.cfg.comp as f32);
        win.set_comp_txt(SharedString::from(format_param("comp", self.cfg.comp)));
        win.set_input_gain_val(self.cfg.input_gain as f32);
        win.set_input_gain_txt(SharedString::from(format_param("input_gain", self.cfg.input_gain)));
        win.set_makeup_val(self.cfg.makeup as f32);
        win.set_makeup_txt(SharedString::from(format_param("makeup", self.cfg.makeup)));
        win.set_wet_val(self.cfg.wet as f32);
        win.set_wet_txt(SharedString::from(format_param("wet", self.cfg.wet)));

        // Persona controls
        win.set_rvc_enable(self.cfg.rvc_enable);
        win.set_rvc_auto_pitch(self.cfg.rvc_auto_pitch);
        win.set_rvc_pitch_st_val(self.cfg.rvc_pitch_st as f32);
        win.set_rvc_pitch_st_txt(SharedString::from(format!("{:+.0} st", self.cfg.rvc_pitch_st)));
        win.set_rvc_target_hz_val(self.cfg.rvc_target_hz as f32);
        win.set_rvc_target_hz_txt(SharedString::from(format!("{:.0} Hz", self.cfg.rvc_target_hz)));
        win.set_rvc_protect_val(self.cfg.rvc_protect as f32);
        win.set_rvc_protect_txt(SharedString::from(format!("{:.2}", self.cfg.rvc_protect)));
        win.set_rvc_index_rate_val(self.cfg.rvc_index_rate as f32);
        win.set_rvc_index_rate_txt(SharedString::from(format!("{:.0}%", self.cfg.rvc_index_rate * 100.0)));
        win.set_rvc_rms_mix_val(self.cfg.rvc_rms_mix as f32);
        win.set_rvc_rms_mix_txt(SharedString::from(format!("{:.0}%", self.cfg.rvc_rms_mix * 100.0)));
        win.set_rvc_morph_val(self.cfg.rvc_morph as f32);
        win.set_rvc_morph_txt(SharedString::from(format!("{:.0}%", self.cfg.rvc_morph * 100.0)));
        win.set_rvc_compute_ep(self.cfg.rvc_ep);
        let chunk_idx = match self.cfg.rvc_chunk_ms {
            80 => 0,
            120 => 1,
            240 => 3,
            _ => 2,
        };
        win.set_rvc_chunk_idx(chunk_idx);
        win.set_rvc_speaker_id(self.cfg.rvc_sid);
        win.set_rvc_has_voice2(!self.cfg.rvc_voice2_path.is_empty());

        // Coach controls
        win.set_coach_goal_idx(self.coach.goal_idx as i32);
        win.set_coach_auto_bypass(self.coach.auto_bypass);
        win.set_coach_active(self.coach.active);
        win.set_coach_passage_idx(self.coach.passage_idx as i32);
        win.set_coach_passage_text(SharedString::from(PASSAGES[self.coach.passage_idx].1));
        self.sync_coach_history_ui(win);
        self.sync_coach_notice(win);

        // Test Lab controls
        win.set_lab_record_seconds(self.cfg.record_seconds);
        if !self.recording_active {
            win.set_lab_rec_btn_text(SharedString::from(format!("Record {} s", self.cfg.record_seconds)));
        }
        win.set_lab_can_play_wet(self.last_wet.as_ref().is_some_and(|p| p.exists()));
        win.set_lab_can_play_dry(self.last_dry.as_ref().is_some_and(|p| p.exists()));
        win.set_lab_can_audition(self.last_dry.as_ref().is_some_and(|p| p.exists()));
        win.set_lab_busy_processing(self.lab_busy);
        if win.get_lab_status_text().is_empty() {
            let loc = if self.demo_mode {
                "~/Music/N3K0 Voice Changer".to_string()
            } else {
                self.paths.record_dir.display().to_string()
            };
            win.set_lab_status_text(SharedString::from(format!(
                "Recordings are saved in {loc}"
            )));
        }

        // System controls
        win.set_mon_gain_val(self.cfg.mon_gain as f32);
        win.set_mon_gain_txt(SharedString::from(format_param("mon_gain", self.cfg.mon_gain)));
        win.set_low_latency(self.cfg.low_latency);
        win.set_echo_cancel(self.cfg.echo_cancel);
        win.set_set_default_mic(self.cfg.set_default_mic);
        let theme_labels: Vec<SharedString> = THEME_CHOICES.iter().map(|&(_, l)| SharedString::from(l)).collect();
        win.set_sys_theme_labels(ModelRc::new(VecModel::from(theme_labels)));
        let tidx = THEME_CHOICES
            .iter()
            .position(|&(id, _)| id == self.cfg.theme_name)
            .unwrap_or(0) as i32;
        win.set_sys_theme_idx(tidx);
        win.set_reduced_motion(self.cfg.reduced_motion);
        win.set_hud_opacity_val(self.cfg.hud_opacity as f32);
        win.set_hud_opacity_txt(SharedString::from(format!("{:.0}%", self.cfg.hud_opacity * 100.0)));
        win.set_hud_clickthrough(self.cfg.hud_clickthrough);
        win.set_autostart(self.cfg.autostart);
        win.set_tray_enable(self.cfg.tray);
        win.set_close_to_tray(self.cfg.close_to_tray);
        win.set_global_hotkeys(self.cfg.global_hotkeys);
        win.set_osc_enable(self.cfg.osc_enable);
        win.set_osc_port(self.cfg.osc_port as i32);
        win.set_api_enable(self.cfg.ws_enable);
        win.set_api_port(self.cfg.ws_port as i32);

        win.set_can_undo(self.undo_pos > 0);
        win.set_can_redo(self.undo_pos < self.undo_stack.len());

        self.sync_status_hero(win);
        self.sync_eq_from_cfg();
        self.sync_signal_chain_idle();
        self.sync_profile_display(win);
        self.refresh_status_snapshot();
    }

    fn sync_pitch_hint(&mut self, win: &MainWindow) {
        let hint = match self.cfg.pitch_mode {
            PITCH_AUTO => format!(
                "Average pitch moves to ≈{:.0} Hz (up to ±{:.1} st); natural intonation kept.",
                self.cfg.target_hz, self.cfg.max_st
            ),
            PITCH_FIXED => format!(
                "Pitch is always shifted by {:+.1} semitones.",
                self.cfg.pitch_st
            ),
            _ => "Pitch stays untouched — pure timbre & formant shaping (ideal for singing).".to_string(),
        };
        win.set_pitch_hint(SharedString::from(hint));
        self.pitch_graph.target_hz = if self.cfg.pitch_mode == PITCH_AUTO {
            Some(self.cfg.target_hz)
        } else {
            None
        };
        self.pitch_graph.singing_grid = self.cfg.pitch_mode == PITCH_OFF;
    }

    fn sync_stage_denoise(&self, win: &MainWindow) {
        let choice = if self.cfg.denoise < 0.02 {
            0
        } else if self.cfg.denoise_mode == DENOISE_GTCRN {
            2
        } else {
            1
        };
        win.set_stage_denoise_choice(choice);
    }

    fn sync_custom_presets_ui(&mut self, win: &MainWindow) {
        let mkey = self.cfg.voice_mode.to_string();
        let names: Vec<String> = self
            .cfg
            .custom_presets
            .get(&mkey)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        self.custom_names_cache = names.clone();
        let slint_names: Vec<SharedString> = names.iter().map(|s| SharedString::from(s.as_str())).collect();
        win.set_custom_preset_names(ModelRc::new(VecModel::from(slint_names)));
        let idx = win.get_custom_preset_idx();
        if idx < 0 || (idx as usize) >= self.custom_names_cache.len() {
            win.set_custom_preset_idx(-1);
            win.set_has_custom_selected(false);
        } else {
            win.set_has_custom_selected(true);
        }
    }

    fn sync_status_hero(&self, win: &MainWindow) {
        let p = &self.pal;
        let vm_name = if self.demo_mode {
            virtual_mic_desc()
        } else {
            virtual_mic_display_name(false)
        };
        win.set_vmic_name(SharedString::from(vm_name));

        let (title, col, desc) = match self.engine_state.as_str() {
            "live" if self.muted => (
                "Muted",
                p.red.to_slint(),
                "Virtual mic is outputting silence. Click Mute (U) to unmute.",
            ),
            "live" if self.bypass => (
                "Bypassed",
                p.amber.to_slint(),
                "Passing through your original voice cleanly (A/B comparison).",
            ),
            "live" => (
                "Live",
                p.green.to_slint(),
                "Select the virtual mic in Discord, OBS, your browser…",
            ),
            "starting" => ("Starting…", p.amber.to_slint(), "Initializing live audio stream and virtual mic…"),
            "reconnecting" => ("Reconnecting…", p.amber.to_slint(), "Audio device changed — re-linking automatically…"),
            "error" => ("Audio Error", p.red.to_slint(), "Could not start audio stream. Check Microphone in System."),
            _ => ("Ready", p.text.to_slint(), "Press the power button (Space) to go live."),
        };
        win.set_status_title(SharedString::from(title));
        win.set_status_color(col);
        win.set_status_desc(SharedString::from(desc));

        let apps_short = if self.connected_apps.is_empty() {
            String::new()
        } else {
            format!("Connected: {}", self.connected_apps.join(" · "))
        };
        win.set_connected_apps_short(SharedString::from(apps_short));
        win.set_sys_connected_apps_text(SharedString::from(if self.connected_apps.is_empty() {
            if self.engine_state == "live" {
                "Connected apps: ready (select virtual mic in Discord / OBS / VRChat)".to_string()
            } else {
                "Connected apps: waiting for live session…".to_string()
            }
        } else {
            format!("Connected apps: {}", self.connected_apps.join(", "))
        }));
    }

    fn sync_eq_from_cfg(&mut self) {
        self.eq_canvas.gains = [
            self.cfg.body,
            self.cfg.eq_pres,
            self.cfg.eq_sib,
            self.cfg.eq_air,
        ];
        self.eq_canvas.flashsr_on = self.cfg.neural_polish && !self.cfg.rvc_enable;
    }

    fn sync_signal_chain_idle(&mut self) {
        let live = self.engine_state == "live";
        self.signal_chain.bypassed = self.bypass;
        self.signal_chain.muted = self.muted;
        let lat_est = if self.cfg.rvc_enable {
            format!("{} ms", self.cfg.rvc_chunk_ms)
        } else if self.cfg.pitch_mode == PITCH_OFF {
            if self.cfg.low_latency { "16 ms" } else { "24 ms" }.to_string()
        } else if self.cfg.low_latency {
            "70 ms".to_string()
        } else {
            "85 ms".to_string()
        };

        let st = &mut self.signal_chain.stages;
        if st.len() == 8 {
            st[0].active = live;
            st[0].sub = "48kHz".into();

            st[1].active = live && self.cfg.echo_cancel;
            st[1].sub = if self.cfg.echo_cancel { "AEC3" } else { "off" }.into();

            let dn_on = self.cfg.denoise >= 0.02;
            st[2].active = live && dn_on;
            st[2].sub = if !dn_on {
                "off".into()
            } else if self.cfg.denoise_mode == DENOISE_GTCRN {
                "GTCRN".into()
            } else {
                "Bark".into()
            };

            st[3].active = live;
            st[3].label = if self.cfg.rvc_enable {
                "RVC v2".into()
            } else if self.cfg.pitch_mode == PITCH_OFF {
                "RubberBand".into()
            } else {
                "HNM-PSOLA".into()
            };
            st[3].sub = if live && self.last_tel.lat_ms > 1.0 {
                format!("{:.0} ms", self.last_tel.lat_ms)
            } else {
                lat_est
            };

            st[4].active = live && !self.cfg.rvc_enable;
            st[4].sub = if self.cfg.rvc_enable { "bypass" } else { "EQ + SF" }.into();

            st[5].active = live;
            st[5].sub = if !live {
                "ready".into()
            } else if self.last_tel.gate_gain > 0.2 {
                "open".into()
            } else {
                "closed".into()
            };

            let np_on = self.cfg.neural_polish && !self.cfg.rvc_enable;
            st[6].active = live && np_on;
            st[6].sub = if np_on { "48 kHz" } else { "off" }.into();

            st[7].active = live && !self.muted;
            st[7].sub = if self.muted {
                "muted".into()
            } else if !self.connected_apps.is_empty() {
                format!("{} app(s)", self.connected_apps.len())
            } else if live {
                "live".into()
            } else {
                "ready".into()
            };
        }
    }

    fn sync_profile_display(&mut self, win: &MainWindow) {
        let live = self.engine_state == "live";
        let f0_est = if live && self.last_tel.f0_est_hz > 0.0 {
            self.last_tel.f0_est_hz
        } else {
            self.cfg.f0_est
        };
        let tim_est = if live && self.last_tel.timbre_est > 0.0 {
            self.last_tel.timbre_est
        } else {
            self.cfg.timbre_est
        };

        // Pitch profile column
        if self.cfg.pitch_mode != PITCH_AUTO {
            win.set_prof_pitch_val(SharedString::from(if f0_est > 0.0 {
                format!("{f0_est:.0} Hz")
            } else {
                "—".into()
            }));
            win.set_prof_pitch_sub(SharedString::from(if self.cfg.pitch_mode == PITCH_FIXED {
                "paused in Fixed shift".to_string()
            } else {
                "paused in Off · singing".to_string()
            }));
            win.set_prof_pitch_prog(if f0_est > 0.0 { 1.0 } else { 0.0 });
            win.set_prof_pitch_locked(f0_est > 0.0);
        } else if f0_est > 0.0 {
            win.set_prof_pitch_val(SharedString::from(format!("{f0_est:.0} Hz")));
            let pprog = if live { self.last_tel.pprog } else { 1.0 };
            let sub = if pprog >= 0.99 || !live {
                pitch_word(f0_est).to_string()
            } else {
                format!("{} · {:.0}%", pitch_word(f0_est), pprog * 100.0)
            };
            win.set_prof_pitch_sub(SharedString::from(sub));
            win.set_prof_pitch_prog(pprog as f32);
            win.set_prof_pitch_locked(pprog >= 0.99 || !live);
        } else {
            win.set_prof_pitch_val("—".into());
            let pct = if live { (self.last_tel.pprog * 100.0).round() as i32 } else { 0 };
            win.set_prof_pitch_sub(SharedString::from(format!("learning… {pct}%")));
            win.set_prof_pitch_prog(if live { self.last_tel.pprog as f32 } else { 0.0 });
            win.set_prof_pitch_locked(false);
        }

        // Timbre profile column
        if !self.cfg.auto_formant {
            win.set_prof_timbre_val(SharedString::from(if tim_est > 0.0 {
                format!("{tim_est:.0} Hz")
            } else {
                "—".into()
            }));
            win.set_prof_timbre_sub("adapt off (manual timbre)".into());
            win.set_prof_timbre_prog(if tim_est > 0.0 { 1.0 } else { 0.0 });
            win.set_prof_timbre_locked(false);
        } else if tim_est > 0.0 {
            win.set_prof_timbre_val(SharedString::from(format!("{tim_est:.0} Hz")));
            let vb = if live { self.last_tel.vbins } else { 4 };
            let tprog = if live { self.last_tel.tprog.max((vb as f64) / 4.0) } else { 1.0 };
            win.set_prof_timbre_sub(SharedString::from(format!(
                "{} · {}/4 vowels",
                timbre_word(tim_est),
                vb.clamp(0, 4)
            )));
            win.set_prof_timbre_prog(tprog as f32);
            win.set_prof_timbre_locked(vb >= 4 || !live);
        } else {
            win.set_prof_timbre_val("—".into());
            let vb = if live { self.last_tel.vbins.clamp(0, 4) } else { 0 };
            win.set_prof_timbre_sub(SharedString::from(format!("learning… {vb}/4 vowels")));
            win.set_prof_timbre_prog((vb as f32) / 4.0);
            win.set_prof_timbre_locked(false);
        }

        // Applied now column
        if live && self.last_tel.rvc_state == 1 {
            let st = if self.cfg.rvc_auto_pitch {
                if self.last_tel.f0_est_hz > 40.0 {
                    (12.0 * (self.cfg.rvc_target_hz / self.last_tel.f0_est_hz).log2()).clamp(-24.0, 24.0)
                } else {
                    0.0
                }
            } else {
                self.cfg.rvc_pitch_st
            };
            win.set_prof_applied_val(SharedString::from(format!("{st:+.1} st")));
            win.set_prof_applied_sub("Persona RVC v2 · neural timbre".into());
        } else {
            let cur_st = if self.cfg.pitch_mode == PITCH_OFF {
                0.0
            } else if live {
                self.last_tel.cur_st
            } else if self.cfg.pitch_mode == PITCH_FIXED {
                self.cfg.pitch_st
            } else {
                0.0
            };
            let cur_fmt = if live && self.last_tel.formant_cur > 0.2 {
                self.last_tel.formant_cur
            } else {
                self.cfg.formant
            };
            win.set_prof_applied_val(SharedString::from(format!("{cur_st:+.1} st")));
            win.set_prof_applied_sub(SharedString::from(format!(
                "pitch shift · timbre {cur_fmt:.2}×"
            )));
        }
    }

    // ------------------------------------------------------------------------
    // Render All tiny-skia Canvas Images
    // ------------------------------------------------------------------------

    fn render_all_charts(&self, win: &MainWindow) {
        let p = &self.pal;
        win.set_power_img(render_power_button(
            176,
            &self.engine_state,
            self.power_phase,
            self.power_level,
            false,
            self.cfg.reduced_motion,
            p,
        ));

        let ws = self.cfg.last_workspace;
        // Always update bottom dock meters
        let now = Instant::now();
        let in_clip = self.clip_in_until.is_some_and(|t| t > now);
        let out_clip = self.clip_out_until.is_some_and(|t| t > now);
        let live = self.engine_state == "live";
        let in_db = if live { self.last_tel.in_db } else { -90.0 };
        let in_pk = if live { self.last_tel.in_pk_db } else { -90.0 };
        let out_db = if live && !self.muted { self.last_tel.out_db } else { -90.0 };
        let out_pk = if live && !self.muted { self.last_tel.out_pk_db } else { -90.0 };
        let gate_mark = if live {
            Some(self.last_tel.gthr_db)
        } else {
            Some(self.cfg.gate)
        };

        let meter_w = if self.cfg.compact_mode { 100 } else { 170 };
        win.set_dock_mic_meter_img(render_level_meter(
            meter_w,
            14,
            in_db,
            in_pk,
            in_clip,
            gate_mark,
            false,
            p.input_col,
            p.input_hi,
            p,
        ));
        win.set_dock_out_meter_img(render_level_meter(
            170,
            14,
            out_db,
            out_pk,
            out_clip,
            None,
            false,
            p.accent,
            p.accent2,
            p,
        ));
        win.set_dock_mic_db(SharedString::from(if in_db > -85.0 {
            format!("{in_db:.0} dB")
        } else {
            "—".into()
        }));
        win.set_dock_out_db(SharedString::from(if out_db > -85.0 {
            format!("{out_db:.0} dB")
        } else {
            "—".into()
        }));

        let sf = win.window().scale_factor().max(1.0);
        let win_sz = win.window().size();
        let lw = ((win_sz.width as f32) / sf).round().max(440.0) as u32;
        let lh = ((win_sz.height as f32) / sf).round().max(620.0) as u32;
        let ws_w = lw.saturating_sub(96).max(320);
        let ws_h = lh.saturating_sub(118).max(460);

        if ws == 0 || self.cfg.compact_mode {
            let right_w = ws_w.saturating_sub(446).max(320);
            let pitch_h = ws_h.saturating_sub(412).max(165);
            win.set_pitch_graph_img(self.pitch_graph.render(right_w, pitch_h, p));
            let tim = if live && self.last_tel.timbre_est > 0.0 {
                self.last_tel.timbre_est
            } else {
                self.cfg.timbre_est
            };
            win.set_resonance_bar_img(render_resonance_bar(
                right_w,
                30,
                tim,
                self.last_tel.f1_hz,
                self.last_tel.f2_hz,
                p,
            ));
            win.set_signal_chain_img(self.signal_chain.render(right_w, 54, p));
        }
        if ws == 1 {
            let avail = ws_w.saturating_sub(10);
            let eq_w = ((avail * 13) / 22).saturating_sub(26).max(280);
            let vw_w = (avail - (avail * 13) / 22).saturating_sub(26).max(220);
            let top_h = ((ws_h * 4) / 9).saturating_sub(58).max(175);
            win.set_eq_canvas_img(self.eq_canvas.render(eq_w, top_h, p));
            win.set_vowel_space_img(self.vowel_space.render(vw_w, top_h.saturating_sub(42).max(135), p));
            win.set_vocal_weight_img(render_vocal_weight(
                vw_w,
                44,
                self.last_tel.h12_ema,
                self.last_tel.h1_boost_db,
                live && self.last_tel.h12_ema != 0.0,
                true,
                p,
            ));
        }
        if ws == 3 {
            let avail = ws_w.saturating_sub(10);
            let cp_w = ((avail * 13) / 22).saturating_sub(26).max(280);
            let cv_w = (avail - (avail * 13) / 22).saturating_sub(26).max(220);
            let vis_h = ws_h.saturating_sub(360).max(170);
            win.set_coach_pitch_img(self.coach_pitch_graph.render(cp_w, vis_h, p));
            win.set_coach_vowel_img(self.coach_vowel_space.render(cv_w, vis_h.saturating_sub(42).max(130), p));
            win.set_coach_weight_img(render_vocal_weight(
                cv_w,
                44,
                self.last_tel.h12_ema,
                0.0,
                live && self.last_tel.h12_ema != 0.0,
                false,
                p,
            ));
        }
        if ws == 4 {
            let wave_w = ws_w.saturating_sub(28).max(320);
            win.set_lab_waveform_img(self.waveform.render(wave_w, 118, p));
        }
        if self.calib.active {
            win.set_cal_meter_img(render_level_meter(
                520,
                22,
                in_db,
                in_pk,
                in_clip,
                None,
                false,
                p.input_col,
                p.input_hi,
                p,
            ));
        }
    }

    // ------------------------------------------------------------------------
    // Toast Helper
    // ------------------------------------------------------------------------

    fn show_toast(&mut self, win: &MainWindow, msg: &str, tone: ToastTone, ms: u64) {
        let col = match tone {
            ToastTone::Text => self.pal.text,
            ToastTone::Muted => self.pal.muted,
            ToastTone::Green => self.pal.green,
            ToastTone::Amber => self.pal.amber,
            ToastTone::Red => self.pal.red,
            ToastTone::Accent => self.pal.accent_hi,
            ToastTone::Pink => self.pal.accent2_hi,
        };
        win.set_toast_text(SharedString::from(msg));
        win.set_toast_color(col.to_slint());
        win.set_toast_visible(true);
        self.toast_until = Some(Instant::now() + Duration::from_millis(ms));
    }

    fn log_warn(&mut self, msg: String) {
        self.warnings_log.push(msg);
        if self.warnings_log.len() > 60 {
            let drain = self.warnings_log.len() - 60;
            self.warnings_log.drain(0..drain);
        }
    }

    fn mark_dirty(&mut self) {
        self.config_dirty = true;
    }

    fn flush_save(&mut self, force: bool) {
        if self.demo_mode || !self.config_dirty {
            return;
        }
        if force || self.last_save.elapsed() >= Duration::from_millis(600) {
            let _ = save_config(&self.paths, &self.cfg);
            self.config_dirty = false;
            self.last_save = Instant::now();
        }
    }

    // ------------------------------------------------------------------------
    // Status Snapshot (Thread-Safe for HTTP /status & IPC)
    // ------------------------------------------------------------------------

    fn effective_output_f0(&self, tel: &FullTelemetry) -> f64 {
        if tel.f0_hz <= 0.0 || !tel.f0_hz.is_finite() {
            return 0.0;
        }
        if self.bypass {
            return tel.f0_hz;
        }
        if tel.rvc_state == 1 {
            let st = if self.cfg.rvc_auto_pitch {
                if tel.f0_est_hz > 40.0 {
                    (12.0 * (self.cfg.rvc_target_hz / tel.f0_est_hz).log2()).clamp(-24.0, 24.0)
                } else {
                    0.0
                }
            } else {
                self.cfg.rvc_pitch_st
            };
            return tel.f0_hz * 2.0_f64.powf(st / 12.0);
        }
        if self.cfg.pitch_mode == PITCH_OFF {
            return tel.f0_hz;
        }
        let total_st = tel.cur_st + tel.contour_st;
        tel.f0_hz * 2.0_f64.powf(total_st / 12.0)
    }

    fn build_status_value(&self) -> Value {
        let live = self.engine_state == "live";
        let f0_in = if live { self.last_tel.f0_hz } else { 0.0 };
        let f0_out = if live {
            self.effective_output_f0(&self.last_tel)
        } else {
            0.0
        };
        json!({
            "version": VERSION,
            "state": self.engine_state,
            "live": live,
            "mode": if self.cfg.voice_mode == MODE_MASC { "Masculine" } else { "Feminine" },
            "preset": self.cfg.preset,
            "bypass": self.bypass,
            "muted": self.muted,
            "monitor": self.cfg.mon_enable,
            "flashsr": self.cfg.neural_polish && !self.cfg.rvc_enable,
            "persona": self.cfg.rvc_enable,
            "f0_in": f0_in,
            "f0_out": f0_out,
            "lat_ms": if live { self.last_tel.lat_ms } else { 0.0 },
            "connected_apps": self.connected_apps,
        })
    }

    fn refresh_status_snapshot(&self) {
        if let Ok(mut g) = self.status_snap.lock() {
            *g = self.build_status_value();
        }
    }

    fn sync_tray(&mut self) {
        let hud_open = self.hud_is_open();
        if let Some(ref mut tr) = self.tray {
            tr.update(TrayState {
                live: self.engine_state == "live",
                bypass: self.bypass,
                muted: self.muted,
                monitor: self.cfg.mon_enable,
                masc: self.cfg.voice_mode == MODE_MASC,
                hud_visible: hud_open,
                preset: self.cfg.preset.clone(),
                error: self.engine_state == "error",
            });
        }
    }

    fn sync_hud(&self) {
        let Some(ref hud) = self.hud_win else { return; };
        let live = self.engine_state == "live";
        let mode_s = if self.cfg.voice_mode == MODE_MASC { "Masculine" } else { "Feminine" };
        let tag = if self.cfg.rvc_enable {
            " · Persona"
        } else if self.cfg.neural_polish {
            " · Hybrid"
        } else {
            ""
        };
        hud.set_hud_opacity(self.cfg.hud_opacity as f32);
        hud.set_title_text(SharedString::from(format!("{mode_s} · {}{tag}", self.cfg.preset)));
        hud.set_preset_name(SharedString::from(self.cfg.preset.as_str()));
        hud.set_muted(self.muted);
        hud.set_bypassed(self.bypass);
        hud.set_monitor_on(self.cfg.mon_enable);

        let p = &self.pal;
        let dot = if self.muted || self.engine_state == "error" {
            p.red.to_slint()
        } else if self.bypass || self.engine_state == "starting" || self.engine_state == "reconnecting" {
            p.amber.to_slint()
        } else if live {
            p.green.to_slint()
        } else {
            p.faint.to_slint()
        };
        hud.set_dot_color(dot);

        let f0_out = if live {
            self.effective_output_f0(&self.last_tel)
        } else {
            0.0
        };
        let sub = if self.muted {
            "Muted".to_string()
        } else if self.engine_state == "starting" {
            "Starting…".to_string()
        } else if self.engine_state == "reconnecting" {
            "Reconnecting…".to_string()
        } else if self.engine_state == "error" {
            "Engine error".to_string()
        } else if live && self.bypass {
            "Bypassed (original voice)".to_string()
        } else if live {
            let hz_s = if f0_out > 0.0 {
                format!("{f0_out:.0} Hz")
            } else {
                "silent".to_string()
            };
            format!("{hz_s} · {:.0} ms", self.last_tel.lat_ms)
        } else {
            "Stopped".to_string()
        };
        hud.set_sub_text(SharedString::from(sub));

        let out_frac = if live && !self.muted {
            ((self.last_tel.out_db + 70.0) / 70.0).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        hud.set_out_level_frac(out_frac);
    }

    // ------------------------------------------------------------------------
    // Device Enumeration (Safe / Never Touches Devices in --demo)
    // ------------------------------------------------------------------------

    fn refresh_devices(&mut self, win: &MainWindow, force: bool) {
        if self.demo_mode {
            let mics = vec![SharedString::from("Studio USB Microphone")];
            let mons = vec![SharedString::from("Studio Headphones")];
            win.set_sys_mic_names(ModelRc::new(VecModel::from(mics)));
            win.set_sys_mon_names(ModelRc::new(VecModel::from(mons)));
            win.set_sys_mic_idx(0);
            win.set_sys_mon_idx(0);
            win.set_wiz_mic_idx(0);
            return;
        }
        self.sources = list_devices("sources", force);
        self.sinks = list_devices("sinks", force);

        let mic_labels: Vec<SharedString> = self.sources.iter().map(|d| SharedString::from(d.desc.as_str())).collect();
        let mon_labels: Vec<SharedString> = self.sinks.iter().map(|d| SharedString::from(d.desc.as_str())).collect();
        win.set_sys_mic_names(ModelRc::new(VecModel::from(mic_labels)));
        win.set_sys_mon_names(ModelRc::new(VecModel::from(mon_labels)));

        let def_src = if self.cfg.input_device.is_empty() {
            default_device("sources")
        } else {
            self.cfg.input_device.clone()
        };
        let mic_idx = self
            .sources
            .iter()
            .position(|d| d.name == def_src)
            .unwrap_or(0) as i32;
        win.set_sys_mic_idx(mic_idx);
        win.set_wiz_mic_idx(mic_idx);

        let def_sink = if self.cfg.monitor_device.is_empty() {
            default_device("sinks")
        } else {
            self.cfg.monitor_device.clone()
        };
        let mon_idx = self
            .sinks
            .iter()
            .position(|d| d.name == def_sink)
            .unwrap_or(0) as i32;
        win.set_sys_mon_idx(mon_idx);
    }

    fn selected_mic_name(&self, win: &MainWindow) -> String {
        let idx = win.get_sys_mic_idx();
        if idx >= 0 && (idx as usize) < self.sources.len() {
            self.sources[idx as usize].name.clone()
        } else {
            self.cfg.input_device.clone()
        }
    }

    fn selected_mon_name(&self, win: &MainWindow) -> String {
        let idx = win.get_sys_mon_idx();
        if idx >= 0 && (idx as usize) < self.sinks.len() {
            self.sinks[idx as usize].name.clone()
        } else {
            self.cfg.monitor_device.clone()
        }
    }

    // ------------------------------------------------------------------------
    // Engine Lifecycle (In-Process C11 Host + PipeWire / WASAPI Virtual Mic)
    // ------------------------------------------------------------------------

    fn start_engine(&mut self, win: &MainWindow) {
        if self.quitting {
            return;
        }
        if self.demo_mode {
            self.engine_state = "live".into();
            self.sync_status_hero(win);
            self.sync_signal_chain_idle();
            self.sync_hud();
            return;
        }
        if self.engine.is_some() {
            return;
        }
        self.engine_state = "starting".into();
        self.sync_status_hero(win);
        self.sync_hud();

        // Ensure virtual mic & optional echo cancellation
        if IS_WIN {
            let sink = find_vbcable_sink(true);
            if sink.is_empty() {
                self.pending_wizard_calib = false;
                self.engine_state = "error".into();
                self.sync_status_hero(win);
                self.sync_tray();
                self.sync_hud();
                self.show_toast(
                    win,
                    "VB-Cable / virtual audio driver not found — open Setup Wizard to install",
                    ToastTone::Amber,
                    4500,
                );
                return;
            }
        } else if !self.vmic.ensure() {
            self.pending_wizard_calib = false;
            self.engine_state = "error".into();
            self.sync_status_hero(win);
            self.sync_tray();
            self.sync_hud();
            self.show_toast(
                win,
                "Could not create PipeWire virtual mic — check that PipeWire / pactl is running",
                ToastTone::Red,
                4500,
            );
            return;
        }

        let mut real_mic = self.selected_mic_name(win);
        if real_mic.is_empty() || is_own_virtual_mic(&real_mic) {
            real_mic = default_device("sources");
            if is_own_virtual_mic(&real_mic) {
                if let Some(first) = self.sources.first() {
                    real_mic = first.name.clone();
                }
            }
        }
        let mon_dev = self.selected_mon_name(win);

        // Optional Linux PipeWire WebRTC AEC3
        let mut cap_dev = real_mic.clone();
        if self.cfg.echo_cancel {
            if IS_WIN {
                self.aec.set_win_active(true);
            } else if self.aec.ensure(&self.paths, &real_mic, &mon_dev) {
                cap_dev = crate::config::echo_mic();
            } else {
                self.log_warn("PipeWire WebRTC AEC3 module unavailable; running without echo cancel".into());
            }
        }

        // Optional set system default mic (Linux only) — save real default to disk FIRST!
        if !IS_WIN && self.cfg.set_default_mic {
            let cur_def = default_device("sources");
            if !cur_def.is_empty() && !is_own_virtual_mic(&cur_def) {
                self.cfg.prev_default_source = cur_def;
                self.mark_dirty();
                self.flush_save(true);
            }
            let _ = set_default_source(&virtual_mic());
            self.prev_default_restored = false;
        }

        let out_dev = if IS_WIN {
            find_vbcable_sink(false)
        } else {
            virtual_sink()
        };

        self.np_warned = false;
        self.aec_bad_mon_warned = false;
        win.set_neural_polish_sub("Hybrid DSP + neural 48 kHz upper air (+40 ms latency).".into());

        let spec_enable = self.cfg.last_workspace == 1;
        let start_cfg = HostStartConfig {
            in_dev: cap_dev,
            out_dev,
            mon_dev,
            low_latency: self.cfg.low_latency,
            echo_cancel: (IS_WIN && self.cfg.echo_cancel) || (!IS_WIN && self.aec.active()),
            f0_init: self.cfg.f0_est,
            timbre_init: self.cfg.timbre_est,
            h12_init: self.cfg.h12_est,
            conf_init: self.cfg.profile_conf,
            rvc_voice: String::new(),
            rvc_voice2: String::new(),
            rvc_vec: String::new(),
            rvc_fcpe: String::new(),
            rvc_index: String::new(),
            params: self.cfg.engine_param_pairs(self.bypass, self.muted, spec_enable),
        };

        match EngineHost::start(&start_cfg) {
            Ok(host) => {
                self.engine = Some(host);
                self.engine_state = "starting".into();
                self.rvc_loaded_key = None;
                self.rvc_last_state = 0;
                self.pitch_graph.live = true;
                self.sync_status_hero(win);
                self.sync_tray();
                self.sync_hud();
                self.refresh_status_snapshot();
            }
            Err(err) => {
                self.pending_wizard_calib = false;
                self.engine_state = "error".into();
                self.log_warn(format!("Engine start failed: {err}"));
                self.sync_status_hero(win);
                self.sync_tray();
                self.sync_hud();
                self.show_toast(win, &format!("Start failed: {err}"), ToastTone::Red, 4500);
                self.restore_default_source_if_needed();
                self.aec.close();
                self.vmic.close();
            }
        }
    }

    fn stop_engine(&mut self, win: &MainWindow, keep_vmic: bool) {
        self.stop_engine_inner(win, keep_vmic, false);
    }

    fn stop_engine_inner(&mut self, win: &MainWindow, keep_vmic: bool, preserve_error: bool) {
        if self.demo_mode {
            self.engine_state = "stopped".into();
            self.sync_status_hero(win);
            self.sync_signal_chain_idle();
            self.sync_hud();
            return;
        }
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
        if let Some(host) = self.engine.take() {
            host.stop();
        }
        self.aec.close();
        if !keep_vmic {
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
                if !fallback.is_empty() && detach_virtual_clients(&fallback) > 0 {
                    // Allow apps (e.g. VRChat / Steam games) to cleanly re-bind before node teardown
                    thread::sleep(Duration::from_millis(200));
                }
            }
            self.vmic.close();
        }
        if !preserve_error || self.engine_state != "error" {
            self.engine_state = "stopped".into();
        }
        self.connected_apps.clear();
        self.pitch_graph.live = false;
        self.coach_pitch_graph.live = false;
        self.waveform.dragging = false;
        self.rvc_loaded_key = None;
        self.rvc_load_req_at = None;
        self.rvc_last_state = 0;
        self.sync_status_hero(win);
        self.sync_signal_chain_idle();
        self.sync_profile_display(win);
        self.sync_rvc_status_ui(win);
        self.sync_coach_notice(win);
        self.sync_tray();
        self.sync_hud();
        self.refresh_status_snapshot();
    }

    fn restart_engine_if_live(&mut self, win: &MainWindow) {
        if self.engine.is_some() {
            self.stop_engine(win, true);
            self.start_engine(win);
        }
    }

    fn restore_default_source_if_needed(&mut self) {
        if IS_WIN || self.prev_default_restored {
            return;
        }
        let cur = default_device("sources");
        if is_own_virtual_mic(&cur) {
            let target = if !self.cfg.prev_default_source.is_empty()
                && !is_own_virtual_mic(&self.cfg.prev_default_source)
            {
                self.cfg.prev_default_source.clone()
            } else {
                self.sources
                    .first()
                    .map(|d| d.name.clone())
                    .unwrap_or_default()
            };
            if !target.is_empty() {
                let _ = set_default_source(&target);
            }
        }
        self.prev_default_restored = true;
    }

    fn send_param(&self, key: &str, val: f64) {
        if let Some(ref host) = self.engine {
            host.set_param(key, val);
        }
    }

    fn push_all_params_to_engine(&self) {
        if let Some(ref host) = self.engine {
            let spec_on = self.cfg.last_workspace == 1;
            let pairs = self.cfg.engine_param_pairs(self.bypass, self.muted, spec_on);
            host.set_params_batch(&pairs);
        }
    }

    // ------------------------------------------------------------------------
    // Parameter, Preset, Voice Mode & Undo/Redo Operations
    // ------------------------------------------------------------------------

    fn push_undo(&mut self, entry: UndoEntry, win: &MainWindow) {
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
                after: prev_after,
                at: prev_at,
                ..
            }) = self.undo_stack.last_mut()
            {
                if prev_k == key && at.duration_since(*prev_at) < Duration::from_millis(500) {
                    *prev_after = after;
                    *prev_at = at;
                    win.set_can_undo(self.undo_pos > 0);
                    win.set_can_redo(false);
                    return;
                }
            }
        }
        self.undo_stack.push(entry);
        if self.undo_stack.len() > 80 {
            self.undo_stack.remove(0);
        }
        self.undo_pos = self.undo_stack.len();
        win.set_can_undo(self.undo_pos > 0);
        win.set_can_redo(false);
    }

    fn on_param_changed(&mut self, win: &MainWindow, key: &str, raw_val: f64, record_undo: bool) {
        let before = self.cfg.get_param(key);
        if !self.cfg.set_param(key, raw_val) {
            return;
        }
        let after = self.cfg.get_param(key);
        if (before - after).abs() < 1e-6 {
            return;
        }
        if record_undo {
            self.push_undo(
                UndoEntry::Param {
                    key: key.to_string(),
                    before,
                    after,
                    at: Instant::now(),
                },
                win,
            );
        }
        if key == "target_hz" {
            self.send_param("target_hz", self.cfg.effective_engine_target_hz());
        } else {
            self.send_param(key, after);
        }
        self.sync_ui(win);
        self.render_all_charts(win);
        self.mark_dirty();
    }

    fn on_param_reset(&mut self, win: &MainWindow, key: &str) {
        let pdef = preset_by_name(self.cfg.voice_mode, &self.cfg.preset);
        let def_val = pdef
            .values
            .iter()
            .find(|&&(k, _)| k == key)
            .map(|&(_, v)| v)
            .unwrap_or_else(|| AppConfig::default().get_param(key));
        self.on_param_changed(win, key, def_val, true);
    }

    fn apply_preset(&mut self, win: &MainWindow, name: &str) {
        let before = self.cfg.preset_param_snapshot();
        let before_p = self.cfg.preset.clone();
        let pdef = preset_by_name(self.cfg.voice_mode, name);
        self.cfg.preset = pdef.name.to_string();
        self.cfg.apply_preset_def(pdef);
        let after = self.cfg.preset_param_snapshot();
        self.push_undo(
            UndoEntry::Snapshot {
                before,
                after,
                before_preset: before_p,
                after_preset: self.cfg.preset.clone(),
            },
            win,
        );
        self.push_all_params_to_engine();
        win.set_custom_preset_idx(-1);
        self.sync_ui(win);
        self.render_all_charts(win);
        self.sync_tray();
        self.sync_hud();
        self.mark_dirty();
    }

    fn switch_voice_mode(&mut self, win: &MainWindow, new_mode: i32) {
        let nm = if new_mode == MODE_MASC { MODE_MASC } else { MODE_FEM };
        if nm == self.cfg.voice_mode {
            return;
        }
        // Save current mode profile
        let old_key = self.cfg.voice_mode.to_string();
        let mut snap = serde_json::Map::new();
        snap.insert("preset".into(), Value::String(self.cfg.preset.clone()));
        snap.insert("pitch_mode".into(), Value::from(self.cfg.pitch_mode));
        snap.insert("auto_formant".into(), Value::Bool(self.cfg.auto_formant));
        snap.insert("auto_cep".into(), Value::Bool(self.cfg.auto_cep));
        for &pk in PRESET_KEYS {
            snap.insert(pk.into(), Value::from(self.cfg.get_param(pk)));
        }
        self.cfg.mode_profiles.insert(old_key, Value::Object(snap));

        self.cfg.voice_mode = nm;
        let new_key = nm.to_string();
        if let Some(Value::Object(mp)) = self.cfg.mode_profiles.get(&new_key).cloned() {
            if let Some(pn) = mp.get("preset").and_then(|v| v.as_str()) {
                self.cfg.preset = pn.to_string();
            }
            if let Some(pm) = mp.get("pitch_mode").and_then(|v| v.as_i64()) {
                self.cfg.pitch_mode = (pm as i32).clamp(0, 2);
            }
            if let Some(b) = mp.get("auto_formant").and_then(|v| v.as_bool()) {
                self.cfg.auto_formant = b;
            }
            if let Some(b) = mp.get("auto_cep").and_then(|v| v.as_bool()) {
                self.cfg.auto_cep = b;
            }
            for &pk in PRESET_KEYS {
                if let Some(fv) = mp.get(pk).and_then(|v| v.as_f64()) {
                    self.cfg.set_param(pk, fv);
                }
            }
        } else {
            let def = preset_by_name(nm, "Medium");
            self.cfg.preset = "Medium".into();
            self.cfg.apply_preset_def(def);
        }

        if !self.coach.active {
            self.coach.goal_idx = if nm == MODE_MASC { 2 } else { 0 };
            self.coach_pitch_graph.target_band =
                Some((COACH_BANDS[self.coach.goal_idx].0, COACH_BANDS[self.coach.goal_idx].1));
        }

        // Clear undo stack so Feminine/Masculine snapshots cannot interleave across modes
        self.undo_stack.clear();
        self.undo_pos = 0;

        self.push_all_params_to_engine();
        win.set_custom_preset_idx(-1);
        self.apply_theme(win);
        self.sync_ui(win);
        self.sync_tray();
        self.sync_hud();
        self.mark_dirty();
    }

    fn undo(&mut self, win: &MainWindow) {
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
                ..
            } => {
                self.cfg.preset = before_preset;
                for (k, v) in before {
                    self.cfg.set_param(&k, v);
                }
                self.push_all_params_to_engine();
            }
        }
        self.sync_ui(win);
        self.render_all_charts(win);
        self.sync_tray();
        self.sync_hud();
        self.mark_dirty();
    }

    fn redo(&mut self, win: &MainWindow) {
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
                ..
            } => {
                self.cfg.preset = after_preset;
                for (k, v) in after {
                    self.cfg.set_param(&k, v);
                }
                self.push_all_params_to_engine();
            }
        }
        self.sync_ui(win);
        self.render_all_charts(win);
        self.sync_tray();
        self.sync_hud();
        self.mark_dirty();
    }

    // ------------------------------------------------------------------------
    // Persona (RVC v2 ONNX) Management
    // ------------------------------------------------------------------------

    fn rvc_base_paths(&self) -> (PathBuf, PathBuf) {
        let vec = self.paths.rvc_models_dir.join(RVC_VEC_FILENAME);
        let fcpe = self.paths.rvc_models_dir.join(RVC_FCPE_FILENAME);
        (vec, fcpe)
    }

    fn refresh_rvc_models(&mut self, win: &MainWindow) {
        let (vec, _fcpe) = self.rvc_base_paths();
        let has_vec = valid_base_file(&vec);
        let has_swiftf0 = self.paths.assets_dir.join("models/swiftf0.onnx").exists();

        if self.rvc_downloader.as_ref().is_none_or(|d| !d.is_running()) {
            if has_vec {
                win.set_rvc_base_text(SharedString::from(if has_swiftf0 {
                    "Base models ready: ContentVec v2 + bundled SwiftF0 neural pitch"
                } else {
                    "Base models ready: ContentVec v2"
                }));
                win.set_rvc_base_color(self.pal.green.to_slint());
                win.set_rvc_dl_btn_text("Verify / Redownload".into());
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

        let names: Vec<SharedString> = self
            .rvc_voices
            .iter()
            .map(|p| {
                SharedString::from(
                    p.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("voice"),
                )
            })
            .collect();
        win.set_rvc_voice_names(ModelRc::new(VecModel::from(names)));

        // If the configured primary voice was deleted from disk or base models missing, disarm Persona safely
        if !self.cfg.rvc_voice_path.is_empty() && !Path::new(&self.cfg.rvc_voice_path).is_file() {
            self.cfg.rvc_voice_path.clear();
            self.mark_dirty();
        }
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
            self.sync_signal_chain_idle();
            self.sync_coach_notice(win);
            self.sync_hud();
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

        // Build Morph Voice B list excluding Primary Voice A (cannot morph a voice with itself)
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
            Path::new(&self.cfg.rvc_index_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("index")
                .to_string()
        };
        win.set_rvc_index_label(SharedString::from(idx_lbl));
        self.sync_rvc_status_ui(win);
    }

    fn sync_rvc_status_ui(&self, win: &MainWindow) {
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

    fn save_current_persona_profile(&mut self) {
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

    fn restore_persona_profile(&mut self, voice_path: &str) {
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
            // Avoid leaking the previous voice's .index file into a newly selected voice;
            // auto-pair a matching sibling <stem>.index / <stem>.npy if present.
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

    fn request_rvc_load_if_ready(&mut self, win: &MainWindow, force: bool) -> bool {
        let (vec, fcpe) = self.rvc_base_paths();
        if !valid_base_file(&vec) {
            self.show_toast(win, "Download ContentVec v2 base model first", ToastTone::Amber, 3200);
            return false;
        }
        let voice = PathBuf::from(&self.cfg.rvc_voice_path);
        if self.cfg.rvc_voice_path.is_empty() || !voice.is_file() {
            self.show_toast(win, "Import and select an RVC v2 .onnx Persona voice first", ToastTone::Amber, 3200);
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

    fn ensure_rvc_loaded_or_disarm(&mut self, win: &MainWindow, force: bool) {
        if self.cfg.rvc_enable && !self.request_rvc_load_if_ready(win, force) {
            self.cfg.rvc_enable = false;
            self.rvc_loaded_key = None;
            self.rvc_load_req_at = None;
            win.set_rvc_enable(false);
            self.send_param("rvc_enable", 0.0);
            self.send_param("target_hz", self.cfg.effective_engine_target_hz());
            self.sync_ui(win);
            self.sync_rvc_status_ui(win);
            self.sync_hud();
            self.mark_dirty();
        }
    }

    fn set_rvc_enabled(&mut self, win: &MainWindow, want: bool) -> bool {
        self.rvc_load_error = false;
        if want {
            let (vec, _) = self.rvc_base_paths();
            if !valid_base_file(&vec) || self.cfg.rvc_voice_path.is_empty() || !Path::new(&self.cfg.rvc_voice_path).is_file() {
                self.cfg.rvc_enable = false;
                win.set_rvc_enable(false);
                self.show_toast(
                    win,
                    "Install ContentVec v2 + import an .onnx Persona voice first",
                    ToastTone::Amber,
                    3400,
                );
                self.sync_ui(win);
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
        self.sync_ui(win);
        self.sync_rvc_status_ui(win);
        self.sync_hud();
        self.mark_dirty();
        true
    }

    // ------------------------------------------------------------------------
    // Coach Session Management
    // ------------------------------------------------------------------------

    fn sync_coach_notice(&self, win: &MainWindow) {
        let mut msgs = Vec::new();
        let mut show_start = false;
        let live = self.engine_state == "live";
        if !live {
            msgs.push("Engine is stopped — start it to see live pitch & resonance coaching.".to_string());
            show_start = true;
        } else {
            if self.cfg.rvc_enable {
                msgs.push("Persona mode is active — enable Auto A/B bypass to hear your natural voice.".to_string());
            }
            if !self.cfg.auto_formant {
                msgs.push("Tip: enable 'Adapt to my voice' on Live Stage to populate the 2D vowel-space plot.".to_string());
            }
            if !self.connected_apps.is_empty() && self.coach.active && self.coach.forced_bypass {
                let first: Vec<&str> = self.connected_apps.iter().take(2).map(|s| s.as_str()).collect();
                msgs.push(format!(
                    "Auto A/B bypass is active while {} is listening to the virtual mic.",
                    first.join(", ")
                ));
            }
        }
        win.set_coach_notice_text(SharedString::from(msgs.join(" ")));
        win.set_coach_show_start(show_start);
    }

    fn sync_coach_history_ui(&self, win: &MainWindow) {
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

    fn toggle_coach_session(&mut self, win: &MainWindow) {
        if self.coach.active {
            self.finish_coach_session(win);
        } else {
            if self.engine_state != "live" {
                self.show_toast(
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
        }
    }

    fn finish_coach_session(&mut self, win: &MainWindow) {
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

    // ------------------------------------------------------------------------
    // Test Lab (Recording, Playback, Take Bank, Re-Audition & Offline File)
    // ------------------------------------------------------------------------

    fn refresh_takes(&mut self, win: &MainWindow) {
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

    fn load_take_into_waveform(&mut self, win: &MainWindow, wet: Option<PathBuf>, dry: Option<PathBuf>) {
        self.last_wet = wet.clone();
        self.last_dry = dry.clone();
        let (wp, wd) = wet
            .as_deref()
            .map(|p| extract_wav_peaks(p, 120))
            .unwrap_or_default();
        let (dp, dd) = dry
            .as_deref()
            .map(|p| extract_wav_peaks(p, 120))
            .unwrap_or_default();
        self.waveform.wet_peaks = wp;
        self.waveform.dry_peaks = dp;
        self.waveform.duration_s = wd.max(dd);
        self.waveform.playhead = 0.0;
        self.waveform.playing_original = false;
        self.waveform.dragging = false;
        win.set_lab_can_play_wet(self.last_wet.as_ref().is_some_and(|p| p.exists()));
        win.set_lab_can_play_dry(self.last_dry.as_ref().is_some_and(|p| p.exists()));
        win.set_lab_can_audition(self.last_dry.as_ref().is_some_and(|p| p.exists()));
        self.render_all_charts(win);
    }

    fn toggle_recording(&mut self, win: &MainWindow) {
        if self.recording_active {
            self.finish_recording(win);
            return;
        }
        if self.engine.is_none() || self.engine_state != "live" {
            self.show_toast(win, "Start the voice changer first to record a test take", ToastTone::Amber, 3000);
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

    fn finish_recording(&mut self, win: &MainWindow) {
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
        // Wait briefly for C engine audio thread to flush WAV headers
        thread::sleep(Duration::from_millis(80));
        self.load_take_into_waveform(win, wet.clone(), dry);
        self.refresh_takes(win);
        if self.takes.first().is_some_and(|(w, _)| Some(w) == self.last_wet.as_ref()) {
            win.set_lab_selected_take_idx(0);
            win.set_lab_has_selected_take(true);
        }
        if let Some(w) = wet {
            win.set_lab_status_text(SharedString::from(format!("Saved take: {}", w.display())));
        }
    }

    fn cancel_recording(&mut self, win: &MainWindow) {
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
        // Delayed best-effort cleanup so Windows audio thread releases file handles cleanly
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            for p in [wet, dry].into_iter().flatten() {
                if fs::remove_file(&p).is_err() {
                    thread::sleep(Duration::from_millis(400));
                    let _ = fs::remove_file(&p);
                }
            }
        });
    }

    fn build_offline_request(&self, samples: Vec<f32>) -> OfflineProcessRequest {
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

    // ------------------------------------------------------------------------
    // Bypass / Mute / Monitor / Compact / Simple / HUD Toggles
    // ------------------------------------------------------------------------

    fn set_bypass(&mut self, win: &MainWindow, on: bool, external: bool) {
        self.bypass = on;
        self.send_param("bypass", if on { 1.0 } else { 0.0 });
        if external && self.coach.forced_bypass {
            self.coach.forced_bypass = false;
        }
        win.set_bypassed(on);
        self.sync_status_hero(win);
        self.sync_signal_chain_idle();
        self.sync_coach_notice(win);
        self.sync_tray();
        self.sync_hud();
        self.refresh_status_snapshot();
    }

    fn set_mute(&mut self, win: &MainWindow, on: bool) {
        self.muted = on;
        self.send_param("mute", if on { 1.0 } else { 0.0 });
        win.set_muted(on);
        self.sync_status_hero(win);
        self.sync_signal_chain_idle();
        self.sync_tray();
        self.sync_hud();
        self.refresh_status_snapshot();
    }

    fn set_monitor(&mut self, win: &MainWindow, on: bool) {
        self.cfg.mon_enable = on;
        self.send_param("mon_enable", if on { 1.0 } else { 0.0 });
        win.set_monitor_on(on);
        self.sync_tray();
        self.sync_hud();
        self.refresh_status_snapshot();
        self.mark_dirty();
    }

    fn switch_workspace(&mut self, win: &MainWindow, idx: i32) {
        // Commit any focused SpinBox draft & return focus to key-scope BEFORE switching away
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
        // Enable 32-band FFT spectrum streaming only when Studio workspace is active
        self.send_param("spectrum", if w == 1 { 1.0 } else { 0.0 });
        if w == 2 {
            self.refresh_rvc_models(win);
        } else if w == 4 {
            self.refresh_takes(win);
        } else if w == 5 {
            self.refresh_devices(win, false);
        }
        self.render_all_charts(win);
        self.mark_dirty();
    }

    fn toggle_compact(&mut self, win: &MainWindow) {
        // Commit any focused SpinBox draft & return focus to key-scope BEFORE toggling layout
        win.invoke_focus_shortcuts();
        self.cfg.compact_mode = !self.cfg.compact_mode;
        win.set_compact_mode(self.cfg.compact_mode);
        let sf = win.window().scale_factor().max(1.0);
        let sz = win.window().size();
        let cur_w_log = (sz.width as f32 / sf).round();
        let cur_h_log = (sz.height as f32 / sf).round().max(680.0);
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
                self.cfg.full_width = cur_w_log.clamp(1140.0, 2560.0) as i32;
            }
            win.window().set_size(LogicalSize::new(450.0, cur_h_log));
        } else {
            let target_w = (self.cfg.full_width.clamp(1140, 2560)) as f32;
            win.window().set_size(LogicalSize::new(target_w, cur_h_log));
        }
        self.render_all_charts(win);
        self.mark_dirty();
    }

    fn toggle_simple(&mut self, win: &MainWindow) {
        self.cfg.simple_mode = !self.cfg.simple_mode;
        win.set_simple_mode(self.cfg.simple_mode);
        if self.cfg.simple_mode && (self.cfg.last_workspace == 1 || self.cfg.last_workspace == 3) {
            self.switch_workspace(win, 0);
        }
        self.mark_dirty();
    }

    fn apply_hud_clickthrough(&mut self) {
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

    fn hud_is_open(&self) -> bool {
        self.hud_win.is_some() || self.pending_win.create_hud
    }

    fn take_pending_win_ops(&mut self) -> PendingWindowOps {
        std::mem::take(&mut self.pending_win)
    }

    fn toggle_hud(&mut self, win: &MainWindow) {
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
            self.sync_tray();
            self.mark_dirty();
            return;
        }
        self.pending_win.queue_create_hud();
        self.hud_clickthrough_dirty = self.cfg.hud_clickthrough;
        self.cfg.hud_visible = true;
        win.set_hud_visible(true);
        self.sync_tray();
        self.mark_dirty();
    }

    // ------------------------------------------------------------------------
    // Unified Control Command Router (IPC / HTTP / OSC / CLI)
    // ------------------------------------------------------------------------

    fn handle_control_cmd(&mut self, win: &MainWindow, raw: &str) -> (bool, String) {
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
                (true, String::new())
            }
            "toggle" => {
                if self.engine.is_some() || (self.demo_mode && self.engine_state == "live") {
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
                self.send_param("neural_polish", if want { 1.0 } else { 0.0 });
                self.sync_ui(win);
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
                    let found = self
                        .cfg
                        .custom_presets
                        .get(&mkey)
                        .and_then(|m| {
                            m.iter()
                                .find(|(k, _)| k.to_ascii_lowercase() == pl)
                                .map(|(k, v)| (k.clone(), v.clone()))
                        });
                    if let Some((k, vals)) = found {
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
                        self.sync_ui(win);
                        self.render_all_charts(win);
                        self.sync_hud();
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

    fn handle_osc_event(&mut self, win: &MainWindow, addr: &str, args: &[OscArg]) {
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

    // ------------------------------------------------------------------------
    // Periodic 30 Hz UI Tick (Telemetry, Charts, Demo Mode, Timers, PipeWire Guard)
    // ------------------------------------------------------------------------

    fn tick(&mut self, win: &MainWindow) {
        #[cfg(unix)]
        if SIG_STOP_REQUESTED.swap(false, Ordering::SeqCst) {
            self.shutdown(win);
            self.pending_win.quit_loop = true;
            return;
        }

        let now = Instant::now();

        // Toast timeout
        if let Some(until) = self.toast_until {
            if now >= until {
                win.set_toast_visible(false);
                self.toast_until = None;
            }
        }

        // Flush debounced config saves
        self.flush_save(false);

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

        // Apply deferred Mini-HUD click-through once winit OS window is realized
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
                    self.render_all_charts(win);
                }
            }
        } else if win.get_lab_playing_wet() || win.get_lab_playing_dry() {
            win.set_lab_playing_wet(false);
            win.set_lab_playing_dry(false);
            if !self.waveform.dragging {
                self.waveform.playhead = 0.0;
            }
            if self.cfg.last_workspace == 4 {
                self.render_all_charts(win);
            }
        }

        // Calibration quiet phase timer
        if self.calib.active && self.calib.phase == 0 {
            let elapsed = self.calib.quiet_started.elapsed().as_secs_f32();
            win.set_cal_quiet_prog((elapsed / 2.0).clamp(0.0, 1.0));
            if elapsed >= 2.0 {
                self.calib.phase = 1;
                win.set_cal_show_quiet(false);
                win.set_cal_phase_title("Phase 2 of 2 — Read the sentence aloud at your natural volume".into());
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

        // Coach session timer display
        if self.coach.active {
            let sec = self.coach.t0.elapsed().as_secs();
            win.set_coach_duration_text(SharedString::from(format!("{:02}:{:02}", sec / 60, sec % 60)));
        }

        // Demo synthetic telemetry OR real C11 engine telemetry
        if self.demo_mode {
            self.step_demo_telemetry(win);
            return;
        }

        // Drain async engine events
        let mut events = Vec::new();
        if let Some(ref host) = self.engine {
            events = host.drain_events();
        }
        for ev in events {
            match ev {
                EngineEvent::Ready { .. } => {
                    self.engine_state = "live".into();
                    self.sync_status_hero(win);
                    self.sync_coach_notice(win);
                    self.sync_tray();
                    self.sync_hud();
                    if self.cfg.rvc_enable {
                        self.ensure_rvc_loaded_or_disarm(win, true);
                    }
                    if self.pending_wizard_calib {
                        self.pending_wizard_calib = false;
                        self.open_calibration(win);
                    }
                }
                EngineEvent::Warn(msg) => {
                    self.log_warn(msg.clone());
                    self.show_toast(win, &msg, ToastTone::Amber, 3500);
                }
                EngineEvent::Error(msg) => {
                    self.pending_wizard_calib = false;
                    self.log_warn(format!("ERROR: {msg}"));
                    self.engine_state = "error".into();
                    self.sync_status_hero(win);
                    self.sync_tray();
                    self.sync_hud();
                    self.show_toast(win, &msg, ToastTone::Red, 4500);
                }
                EngineEvent::Exited(rc) => {
                    if self.engine.is_some() {
                        if rc != 0 {
                            self.log_warn(format!("Engine exited unexpectedly (code {rc})"));
                            self.engine_state = "error".into();
                        }
                        self.stop_engine_inner(win, false, rc != 0);
                    }
                }
            }
        }

        // Poll lock-free seqlock telemetry from in-process C11 engine
        let mut got_tel = false;
        let mut tel = self.last_tel;
        if let Some(ref host) = self.engine {
            got_tel = host.poll_telemetry(&mut tel);
        }
        if got_tel {
            self.last_tel = tel;
            self.apply_telemetry(win, tel);
        }

        // Power ring pulse animation
        if self.engine_state == "live" || self.engine_state == "starting" {
            self.power_phase = (self.power_phase + 0.025) % 1.0;
            let lvl = ((self.last_tel.out_db + 65.0) / 55.0).clamp(0.0, 1.0) as f32;
            self.power_level = self.power_level * 0.78 + lvl * 0.22;
        } else {
            self.power_level *= 0.85;
        }

        // Periodic Linux PipeWire graph guard (offloaded to background worker so 30 Hz UI never stalls!)
        if !IS_WIN
            && self.engine_state == "live"
            && self.last_graph_check.elapsed() >= Duration::from_millis(2500)
            && self
                .graph_probe_busy
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            self.last_graph_check = now;
            let busy = self.graph_probe_busy.clone();
            let fallback_sink = self.selected_mon_name(win);
            let real_mic = self.selected_mic_name(win);
            let aec_active = self.aec.active();
            let pid = std::process::id();
            let ww = win.as_weak();
            thread::spawn(move || {
                let info = inspect_virtual_graph(Some(pid));
                if !info.stray_writers.is_empty() && !fallback_sink.is_empty() {
                    let _ = evacuate_stray_sink_writers(&fallback_sink);
                }
                if !real_mic.is_empty() {
                    let _ = ensure_no_feedback(&real_mic, aec_active);
                }
                busy.store(false, Ordering::Release);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ww.upgrade() {
                        let _ = with_global_controller(|cc| {
                            let mut st = cc.borrow_mut();
                            if st.quitting || st.engine_state != "live" {
                                return;
                            }
                            if info.connected_apps != st.connected_apps {
                                st.connected_apps = info.connected_apps;
                                st.sync_status_hero(&w);
                                st.sync_coach_notice(&w);
                            }
                            if info.duplicate_n3k0 {
                                st.log_warn(
                                    "Detected duplicate N3K0 virtual mic nodes in PipeWire graph"
                                        .into(),
                                );
                            }
                            if info.aec_bad_mon && !st.aec_bad_mon_warned {
                                st.aec_bad_mon_warned = true;
                                st.log_warn(
                                    "AEC monitor reference routed to virtual sink — check System -> Hear myself on"
                                        .into(),
                                );
                                st.show_toast(
                                    &w,
                                    "AEC monitor routed to virtual mic — pick real speakers/headphones in System",
                                    ToastTone::Amber,
                                    4500,
                                );
                            }
                        });
                    }
                });
            });
        }

        self.render_all_charts(win);
        self.sync_hud();
        self.refresh_status_snapshot();
    }

    fn apply_telemetry(&mut self, win: &MainWindow, tel: FullTelemetry) {
        let now = Instant::now();
        if tel.in_pk_db > -0.8 {
            self.clip_in_until = Some(now + Duration::from_millis(900));
        }
        if tel.out_pk_db > -0.8 && !self.muted {
            self.clip_out_until = Some(now + Duration::from_millis(900));
        }

        // Persist learned voice profile periodically when locked (paused while calibrating so Cancel rolls back cleanly)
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
            if tel.prof_conf > 0.0 {
                self.cfg.profile_conf = tel.prof_conf;
            }
        }

        // FlashSR availability warning
        if tel.np_state == -1 && self.cfg.neural_polish && !self.np_warned {
            self.np_warned = true;
            self.log_warn("Neural Polish (FlashSR) failed to initialize — check ONNX Runtime / model file".into());
            win.set_neural_polish_sub("FlashSR ONNX unavailable — check ONNX Runtime / model file".into());
            self.show_toast(
                win,
                "FlashSR neural polish unavailable — running Pure DSP",
                ToastTone::Amber,
                4000,
            );
        }

        // Live Pitch graph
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

        // EQ 32-band spectrum & Vowel Space
        if tel.spec_valid != 0 {
            self.eq_canvas.pre_spec = tel.spec_pre;
            self.eq_canvas.post_spec = tel.spec_post;
        }
        if tel.f1_hz > 100.0 && tel.f2_hz > 400.0 {
            self.vowel_space.add(tel.f1_hz, tel.f2_hz);
            self.coach_vowel_space.add(tel.f1_hz, tel.f2_hz);
        }

        // Coach tracking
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
            }
        }

        // Calibration modal live updates (wait for relearn_epoch advance so pre-relearn lock never auto-completes)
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
        }

        // Auto-disarm Persona on load failure (-1), including consecutive fast failures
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
            self.show_toast(
                win,
                "Persona model failed to load — automatically reverted to Pure DSP",
                ToastTone::Red,
                4500,
            );
            self.sync_ui(win);
            self.sync_rvc_status_ui(win);
        } else if state_changed {
            if tel.rvc_state == 1 {
                self.rvc_load_error = false;
            }
            self.sync_rvc_status_ui(win);
        }

        // Dock telemetry badge & stats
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

        win.set_dock_stats_text(SharedString::from(format!(
            "noise {:.0} dB · lvl {:+.1} dB · GR {:.1} dB",
            tel.noise_db, tel.lvl_gain_db, tel.comp_gr_db
        )));
        win.set_dock_lat_text(SharedString::from(format!("≈ {:.0} ms", tel.lat_ms)));

        self.sync_signal_chain_idle();
        self.sync_profile_display(win);
    }

    /// Generates rich, realistic live curves in `--demo` / `--screenshot` mode (zero device touches!).
    fn seed_demo_data(&mut self, win: &MainWindow) {
        let masc = self.cfg.voice_mode == MODE_MASC;
        let base_in = if masc { 206.0 } else { 112.0 };
        let shift_st = if masc { -9.0 } else { 8.0 };
        let base_vtl = if masc { 1413.0 } else { 1239.0 };
        let now = Instant::now();

        self.pitch_graph.clear();
        self.coach_pitch_graph.clear();
        self.pitch_graph.live = true;
        self.coach_pitch_graph.live = true;
        self.pitch_graph.backend_badge = "HNM-PSOLA".into();

        // Populate 10 seconds of natural phrase-broken pitch contours
        let n = 220;
        for i in 0..n {
            let t_rel = (i as f64 / n as f64) * 10.0;
            let ts = now - Duration::from_secs_f64(10.0 - t_rel);
            let phrase = (t_rel % 2.15) < 1.65;
            if phrase {
                let f_in = base_in
                    + (t_rel * 3.1).sin() * 14.0
                    + (t_rel * 6.7).cos() * 7.5;
                let f_out = f_in * 2.0_f64.powf(shift_st / 12.0);
                self.pitch_graph.points.push_back((ts, f_in, f_out));
                self.coach_pitch_graph.points.push_back((ts, f_in, f_in));
            } else {
                self.pitch_graph.points.push_back((ts, 0.0, 0.0));
                self.coach_pitch_graph.points.push_back((ts, 0.0, 0.0));
            }
        }

        // Vowel space realistic loop
        self.vowel_space.clear();
        self.coach_vowel_space.clear();
        for i in 0..36 {
            let a = (i as f64 / 36.0) * std::f64::consts::TAU;
            let f1 = if masc { 475.0 + 55.0 * a.sin() } else { 575.0 + 65.0 * a.sin() };
            let f2 = if masc { 1582.0 + 180.0 * a.cos() } else { 2002.0 + 210.0 * a.cos() };
            self.vowel_space.add(f1, f2);
            self.coach_vowel_space.add(f1, f2);
        }

        // 32-band voice spectrum
        for b in 0..32 {
            let x = b as f32 / 31.0;
            let env = -22.0 - 38.0 * (x - 0.30).powi(2) + 8.0 * (x * 9.0).sin();
            self.eq_canvas.pre_spec[b] = env.clamp(-78.0, -8.0);
            let tilt = if masc { -4.0 * x + 3.0 * (1.0 - x) } else { 4.5 * x - 2.5 * (1.0 - x) };
            self.eq_canvas.post_spec[b] = (env + tilt).clamp(-78.0, -6.0);
        }

        // Waveform demo peaks for Test Lab
        self.waveform.dry_peaks = (0..120)
            .map(|i| {
                let t = i as f32 / 120.0;
                ((t * 14.0).sin().abs() * (0.35 + 0.50 * (t * 3.2).sin().abs())).clamp(0.05, 0.92)
            })
            .collect();
        self.waveform.wet_peaks = self
            .waveform
            .dry_peaks
            .iter()
            .map(|&v| (v * 0.94 + 0.03).clamp(0.05, 0.95))
            .collect();
        self.waveform.duration_s = 6.4;
        self.waveform.playhead = 0.32;

        // Telemetry snapshot
        self.last_tel = FullTelemetry {
            in_db: -23.0,
            in_pk_db: -14.0,
            out_db: -19.0,
            out_pk_db: -11.0,
            gate_gain: 1.0,
            f0_hz: base_in,
            f0_est_hz: base_in,
            cur_st: shift_st,
            pready: 1,
            pprog: 1.0,
            formant_cur: self.cfg.formant,
            timbre_est: base_vtl,
            tprog: 1.0,
            gthr_db: -55.0,
            noise_db: -63.0,
            lvl_gain_db: if masc { 3.2 } else { 4.5 },
            h1_boost_db: 1.5,
            lat_ms: 85.0,
            backend: 1,
            vbins: 4,
            h12_ema: 10.4,
            prof_conf: 0.95,
            f1_hz: if masc { 475.0 } else { 575.0 },
            f2_hz: if masc { 1582.0 } else { 2002.0 },
            comp_gr_db: -1.8,
            spec_valid: 1,
            spec_pre: self.eq_canvas.pre_spec,
            spec_post: self.eq_canvas.post_spec,
            ..Default::default()
        };

        win.set_dock_badge_text("● voice".into());
        win.set_dock_badge_live(true);
        win.set_dock_stats_text(SharedString::from(format!(
            "noise -63 dB · lvl {:+.1} dB · GR -1.8 dB",
            self.last_tel.lvl_gain_db
        )));
        win.set_dock_lat_text("≈ 85 ms".into());
        self.power_level = 0.62;
        self.sync_ui(win);
        self.render_all_charts(win);
    }

    fn step_demo_telemetry(&mut self, win: &MainWindow) {
        self.demo_tick = self.demo_tick.wrapping_add(1);
        let t = self.demo_tick as f64 * 0.04;
        self.power_phase = (self.power_phase + 0.015) % 1.0;
        let masc = self.cfg.voice_mode == MODE_MASC;
        let base_in = if masc { 206.0 } else { 112.0 };
        let f_in = base_in + (t * 2.5).sin() * 14.0;
        let f_out = f_in * 2.0_f64.powf(self.last_tel.cur_st / 12.0);
        self.pitch_graph.add(f_in, f_out);
        self.coach_pitch_graph.add(f_in, f_in);
        self.last_tel.in_db = -24.0 + (t * 3.0).sin() * 4.0;
        self.last_tel.out_db = -19.0 + (t * 3.0 + 0.4).sin() * 3.5;
        self.render_all_charts(win);
        self.sync_hud();
    }

    // ------------------------------------------------------------------------
    // Calibration & Setup Wizard Helpers
    // ------------------------------------------------------------------------

    fn calib_warning_text(&self) -> String {
        let mut parts = Vec::new();
        if self.cfg.pitch_mode != PITCH_AUTO {
            parts.push("Pitch learning paused — switch back to Auto · speech to finish calibration.");
        }
        if !self.cfg.auto_formant {
            parts.push("Timbre learning paused — enable 'Adapt to my voice' to learn vowel clusters.");
        }
        parts.join(" ")
    }

    fn open_calibration(&mut self, win: &MainWindow) {
        if self.engine_state != "live" && !self.demo_mode {
            self.show_toast(win, "Start the voice changer first to calibrate your voice", ToastTone::Amber, 3200);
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
        win.set_cal_summary("Measuring ambient room floor… then read the sentence above in your normal speaking voice.".into());
        win.set_active_modal("calib".into());
        win.invoke_focus_shortcuts();
    }

    fn open_setup_wizard(&mut self, win: &MainWindow) {
        self.refresh_devices(win, true);
        self.wiz_room_touched = false;
        win.set_wiz_step(0);
        win.set_wiz_noisy_room(self.cfg.denoise > 0.01 && self.cfg.denoise_mode == DENOISE_GTCRN);
        self.refresh_wizard_vmic(win);
        win.set_active_modal("wizard".into());
        win.invoke_focus_shortcuts();
    }

    fn refresh_wizard_vmic(&self, win: &MainWindow) {
        if IS_WIN {
            let sink = find_vbcable_sink(true);
            let vm = virtual_mic_display_name(false);
            win.set_vmic_name(SharedString::from(vm.as_str()));
            if !sink.is_empty() {
                win.set_wiz_vmic_title(SharedString::from(format!("Virtual audio cable detected: {vm}")));
                win.set_wiz_vmic_color(self.pal.green.to_slint());
                win.set_wiz_vmic_desc("Windows virtual routing is ready out of the box.".into());
            } else {
                win.set_wiz_vmic_title("Virtual audio cable not found yet".into());
                win.set_wiz_vmic_color(self.pal.amber.to_slint());
                win.set_wiz_vmic_desc(
                    "Install VB-Cable (free) or Virtual-Audio-Driver so Discord, OBS, and VRChat can receive your transformed voice. Click Re-check right after installing.".into(),
                );
            }
        } else {
            let vm = virtual_mic_desc();
            win.set_vmic_name(SharedString::from(vm.as_str()));
            win.set_wiz_vmic_title(SharedString::from(format!("PipeWire virtual microphone ready: {vm}")));
            win.set_wiz_vmic_color(self.pal.green.to_slint());
            win.set_wiz_vmic_desc(
                "On Linux (PipeWire), N3K0 creates its virtual microphone automatically the moment you go Live and safely detaches apps like VRChat before closing.".into(),
            );
        }
    }

    // ------------------------------------------------------------------------
    // Ecosystem Integrations Startup / Shutdown
    // ------------------------------------------------------------------------

    fn start_integrations(&mut self, win: &MainWindow, ctrl: &Rc<RefCell<Self>>) {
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

        let main_w = win.as_weak();
        let ctrl_ptr = ctrl.clone();
        // Safe synchronous UI dispatch from background IPC/HTTP threads
        // Uses weak handle + mpsc::sync_channel; never blocks UI thread.
        let dispatch_ui = move |cmd: String| -> (bool, String) {
            let (tx, rx) = mpsc::sync_channel::<(bool, String)>(1);
            let w_weak = main_w.clone();
            // Dispatch onto Slint event loop via global thread-safe queue handled in UI loop
            let send_res = slint::invoke_from_event_loop(move || {
                if let Some(w) = w_weak.upgrade() {
                    if cmd.trim_start().to_ascii_lowercase().starts_with("workspace") {
                        w.invoke_commit_and_refocus();
                    }
                    let (res, ops_ctrl) = if let Some(c) = global_controller() {
                        let (r, ops) = {
                            let mut s = c.borrow_mut();
                            let r = s.handle_control_cmd(&w, &cmd);
                            (r, s.take_pending_win_ops())
                        };
                        (r, Some((ops, c)))
                    } else {
                        ((false, "controller unavailable".into()), None)
                    };
                    if let Some((ops, c)) = ops_ctrl {
                        ops.flush(&w, &c);
                    }
                    let _ = tx.send(res);
                } else {
                    let _ = tx.send((false, "window closed".into()));
                }
            });
            if send_res.is_err() {
                return (false, "event loop closed".into());
            }
            rx.recv_timeout(Duration::from_millis(600))
                .unwrap_or((false, "timeout".into()))
        };
        let _ = ctrl_ptr;
        let cmd_dispatcher: crate::integrations::CommandDispatcher = Arc::new(dispatch_ui);

        if let Ok(ipc) = LocalIpcServer::start(status_provider.clone(), cmd_dispatcher.clone()) {
            self.ipc_server = Some(ipc);
        }

        self.api_server = Some(LocalApiServer::new(status_provider, cmd_dispatcher));
        if self.cfg.ws_enable {
            let port = self.cfg.ws_port;
            self.toggle_api(win, true, port);
        }

        let osc_w = win.as_weak();
        let osc_cb: crate::integrations::OscCallback = Arc::new(move |addr, args| {
            let w_weak = osc_w.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = w_weak.upgrade() {
                    if let Some(c) = global_controller() {
                        let ops = {
                            let mut s = c.borrow_mut();
                            s.handle_osc_event(&w, &addr, &args);
                            s.take_pending_win_ops()
                        };
                        ops.flush(&w, &c);
                    }
                }
            });
        });
        self.osc_listener = Some(VrchatOscListener::new(osc_cb));
        if self.cfg.osc_enable {
            let port = self.cfg.osc_port;
            self.toggle_osc(win, true, port);
        }

        if self.cfg.tray {
            self.start_tray(win);
        }
        if self.cfg.global_hotkeys {
            self.start_hotkeys(win);
        }
    }

    fn toggle_api(&mut self, win: &MainWindow, on: bool, port: u16) {
        self.cfg.ws_enable = on;
        self.cfg.ws_port = port;
        if let Some(ref mut api) = self.api_server {
            if on {
                if api.start(port) {
                    let bound = api.port();
                    self.cfg.ws_port = bound;
                    win.set_api_port(bound as i32);
                    self.show_toast(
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
                    self.show_toast(
                        win,
                        &format!("Port {port} busy — keeping active port {keep}"),
                        ToastTone::Amber,
                        3500,
                    );
                } else {
                    self.cfg.ws_enable = false;
                    win.set_api_enable(false);
                    self.show_toast(win, &format!("Could not bind port {port}"), ToastTone::Amber, 3500);
                }
            } else {
                api.stop();
            }
        }
        self.mark_dirty();
    }

    fn toggle_osc(&mut self, win: &MainWindow, on: bool, port: u16) {
        self.cfg.osc_enable = on;
        self.cfg.osc_port = port;
        if let Some(ref mut osc) = self.osc_listener {
            if on {
                if osc.start(port) {
                    let bound = osc.port();
                    self.cfg.osc_port = bound;
                    win.set_osc_port(bound as i32);
                    self.show_toast(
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
                    self.show_toast(
                        win,
                        &format!("OSC port {port} busy — keeping active port {keep}"),
                        ToastTone::Amber,
                        3500,
                    );
                } else {
                    self.cfg.osc_enable = false;
                    win.set_osc_enable(false);
                    self.show_toast(win, &format!("Could not bind OSC UDP port {port}"), ToastTone::Amber, 3500);
                }
            } else {
                osc.stop();
            }
        }
        self.mark_dirty();
    }

    fn start_tray(&mut self, win: &MainWindow) {
        if self.tray.is_some() || self.demo_mode {
            return;
        }
        let w_weak = win.as_weak();
        let cb = Arc::new(move |action: TrayAction| {
            let ww = w_weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = ww.upgrade() {
                    if let Some(c) = global_controller() {
                        let ops = {
                            let mut s = c.borrow_mut();
                            if s.quitting {
                                PendingWindowOps::default()
                            } else {
                                match action {
                                    TrayAction::ToggleShow => {
                                        if s.window_visible {
                                            s.pending_win.queue_hide_main();
                                            s.window_visible = false;
                                        } else {
                                            s.pending_win.queue_show_main();
                                            s.window_visible = true;
                                        }
                                    }
                                    TrayAction::ToggleLive => {
                                        let _ = s.handle_control_cmd(&w, "toggle");
                                    }
                                    TrayAction::ToggleBypass => {
                                        let next = !s.bypass;
                                        s.set_bypass(&w, next, true);
                                    }
                                    TrayAction::ToggleMute => {
                                        let next = !s.muted;
                                        s.set_mute(&w, next);
                                    }
                                    TrayAction::ToggleMonitor => {
                                        let next = !s.cfg.mon_enable;
                                        s.set_monitor(&w, next);
                                    }
                                    TrayAction::Preset(p) => s.apply_preset(&w, p),
                                    TrayAction::ToggleMode => {
                                        let nm = if s.cfg.voice_mode == MODE_FEM { MODE_MASC } else { MODE_FEM };
                                        s.switch_voice_mode(&w, nm);
                                    }
                                    TrayAction::ToggleHud => s.toggle_hud(&w),
                                    TrayAction::Quit => {
                                        s.shutdown(&w);
                                        s.pending_win.quit_loop = true;
                                    }
                                }
                                s.take_pending_win_ops()
                            }
                        };
                        ops.flush(&w, &c);
                    }
                }
            });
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

    fn start_hotkeys(&mut self, win: &MainWindow) {
        if self.hotkeys.is_some() || self.demo_mode {
            return;
        }
        let w_weak = win.as_weak();
        let cb = Arc::new(move |act: HotkeyAction| {
            let ww = w_weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = ww.upgrade() {
                    if let Some(c) = global_controller() {
                        let ops = {
                            let mut s = c.borrow_mut();
                            if s.quitting {
                                PendingWindowOps::default()
                            } else {
                                match act {
                                    HotkeyAction::ToggleLive => { let _ = s.handle_control_cmd(&w, "toggle"); }
                                    HotkeyAction::ToggleBypass => { let n = !s.bypass; s.set_bypass(&w, n, true); }
                                    HotkeyAction::ToggleMonitor => { let n = !s.cfg.mon_enable; s.set_monitor(&w, n); }
                                    HotkeyAction::PresetLight => s.apply_preset(&w, "Light"),
                                    HotkeyAction::PresetMedium => s.apply_preset(&w, "Medium"),
                                    HotkeyAction::PresetStrong => s.apply_preset(&w, "Strong"),
                                    HotkeyAction::ToggleMode => {
                                        let nm = if s.cfg.voice_mode == MODE_FEM { MODE_MASC } else { MODE_FEM };
                                        s.switch_voice_mode(&w, nm);
                                    }
                                    HotkeyAction::ToggleMute => { let n = !s.muted; s.set_mute(&w, n); }
                                    HotkeyAction::TogglePersona => {
                                        let n = !s.cfg.rvc_enable;
                                        let _ = s.set_rvc_enabled(&w, n);
                                    }
                                }
                                s.take_pending_win_ops()
                            }
                        };
                        ops.flush(&w, &c);
                    }
                }
            });
        });
        self.hotkeys = GlobalHotkeyManager::start(cb);
    }

    fn shutdown(&mut self, win: &MainWindow) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        // Cancel any in-flight HTTP download non-blockingly FIRST, then tear down live audio
        // and persist config BEFORE releasing the downloader so slow sockets never block cleanup!
        if let Some(ref dl) = self.rvc_downloader {
            dl.cancel();
        }
        self.player.stop();
        self.stop_engine(win, false);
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
        // Drop downloader handle (calls cancel(); does not block on 20s TCP timeouts)
        drop(self.rvc_downloader.take());
    }
}

// Thread-local controller anchor on the UI thread for `invoke_from_event_loop` callbacks
thread_local! {
    static UI_CTRL: RefCell<Option<Rc<RefCell<StudioController>>>> = const { RefCell::new(None) };
}

fn global_controller() -> Option<Rc<RefCell<StudioController>>> {
    UI_CTRL.with(|slot| slot.borrow().clone())
}

fn with_global_controller<R>(f: impl FnOnce(&Rc<RefCell<StudioController>>) -> R) -> Option<R> {
    UI_CTRL.with(|slot| slot.borrow().as_ref().map(f))
}

// ============================================================================
// Wire All MainWindow Slint Callbacks
// ============================================================================

fn wire_callbacks(win: &MainWindow, ctrl: &Rc<RefCell<StudioController>>) {
    // ---- Power & Top Bar
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_power(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.engine.is_some() || (s.demo_mode && s.engine_state == "live") {
                    s.stop_engine(&win, false);
                } else {
                    s.start_engine(&win);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_engine_mode_selected(move |m| {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let mut s = c.borrow_mut();
                match m {
                    0 => {
                        s.cfg.neural_polish = false;
                        s.send_param("neural_polish", 0.0);
                        let _ = s.set_rvc_enabled(&win, false);
                    }
                    1 => {
                        let _ = s.set_rvc_enabled(&win, false);
                        s.cfg.neural_polish = true;
                        s.send_param("neural_polish", 1.0);
                        s.sync_ui(&win);
                        s.mark_dirty();
                    }
                    2 if !s.set_rvc_enabled(&win, true) => {
                        s.switch_workspace(&win, 2);
                    }
                    _ => {}
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_voice_mode_selected(move |m| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().switch_voice_mode(&win, m);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_monitor(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let next = !s.cfg.mon_enable;
                s.set_monitor(&win, next);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_bypass(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let next = !s.bypass;
                s.set_bypass(&win, next, true);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_mute(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let next = !s.muted;
                s.set_mute(&win, next);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_hud(move || {
            if let Some(win) = w.upgrade() {
                let ops = {
                    let mut s = c.borrow_mut();
                    s.toggle_hud(&win);
                    s.take_pending_win_ops()
                };
                ops.flush(&win, &c);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_compact(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                c.borrow_mut().toggle_compact(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_toggle_simple(move || {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().toggle_simple(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_version_clicked(move || {
            if let Some(win) = w.upgrade() {
                let url = win.get_update_url().to_string();
                if url.starts_with("https://github.com/") {
                    let _ = webbrowser::open(&url);
                } else {
                    win.invoke_commit_and_refocus();
                    c.borrow_mut().switch_workspace(&win, 5);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_switch_workspace(move |idx| {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                c.borrow_mut().switch_workspace(&win, idx);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_undo_clicked(move || {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().undo(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_redo_clicked(move || {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().redo(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_shortcut_key(move |key, ctrl_mod| {
            if let Some(win) = w.upgrade() {
                let k = key.to_ascii_lowercase();
                let mut s = c.borrow_mut();
                if ctrl_mod {
                    match k.as_str() {
                        "z" => s.undo(&win),
                        "y" => s.redo(&win),
                        "1" => s.switch_workspace(&win, 0),
                        "2" if !s.cfg.simple_mode => s.switch_workspace(&win, 1),
                        "3" => s.switch_workspace(&win, 2),
                        "4" if !s.cfg.simple_mode => s.switch_workspace(&win, 3),
                        "5" => s.switch_workspace(&win, 4),
                        "6" => s.switch_workspace(&win, 5),
                        _ => {}
                    }
                } else {
                    match k.as_str() {
                        " " => { let _ = s.handle_control_cmd(&win, "toggle"); }
                        "1" => s.apply_preset(&win, "Light"),
                        "2" => s.apply_preset(&win, "Medium"),
                        "3" => s.apply_preset(&win, "Strong"),
                        "b" => { let n = !s.bypass; s.set_bypass(&win, n, true); }
                        "m" => { let n = !s.cfg.mon_enable; s.set_monitor(&win, n); }
                        "u" => { let n = !s.muted; s.set_mute(&win, n); }
                        "g" => {
                            let nm = if s.cfg.voice_mode == MODE_FEM { MODE_MASC } else { MODE_FEM };
                            s.switch_voice_mode(&win, nm);
                        }
                        "p" => {
                            let n = !s.cfg.rvc_enable;
                            let _ = s.set_rvc_enabled(&win, n);
                        }
                        _ => {}
                    }
                }
            }
        });
    }

    // ---- Stage & Studio Callbacks
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_preset_clicked(move |name| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().apply_preset(&win, name.as_str());
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_custom_preset_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if idx >= 0 && (idx as usize) < s.custom_names_cache.len() {
                    let pname = s.custom_names_cache[idx as usize].clone();
                    let mkey = s.cfg.voice_mode.to_string();
                    if let Some(vals) = s.cfg.custom_presets.get(&mkey).and_then(|m| m.get(&pname)).cloned() {
                        let before = s.cfg.preset_param_snapshot();
                        let bp = s.cfg.preset.clone();
                        for (k, v) in vals {
                            s.cfg.set_param(&k, v);
                        }
                        let after = s.cfg.preset_param_snapshot();
                        let ap = s.cfg.preset.clone();
                        s.push_undo(
                            UndoEntry::Snapshot {
                                before,
                                after,
                                before_preset: bp,
                                after_preset: ap,
                            },
                            &win,
                        );
                        s.push_all_params_to_engine();
                        win.set_has_custom_selected(true);
                        s.sync_ui(&win);
                        s.render_all_charts(&win);
                        s.show_toast(&win, &format!("Loaded custom preset '{pname}'"), ToastTone::Green, 2200);
                        s.mark_dirty();
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_delete_custom_clicked(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let idx = win.get_custom_preset_idx();
                if idx >= 0 && (idx as usize) < s.custom_names_cache.len() {
                    let pname = s.custom_names_cache[idx as usize].clone();
                    let mkey = s.cfg.voice_mode.to_string();
                    if let Some(map) = s.cfg.custom_presets.get_mut(&mkey) {
                        map.remove(&pname);
                    }
                    win.set_custom_preset_idx(-1);
                    s.sync_custom_presets_ui(&win);
                    s.show_toast(&win, &format!("Deleted custom preset '{pname}'"), ToastTone::Muted, 2200);
                    s.mark_dirty();
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_pitch_mode_changed(move |mode| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.pitch_mode = mode.clamp(0, 2);
                s.send_param("pitch_mode", s.cfg.pitch_mode as f64);
                if s.calib.active {
                    win.set_cal_warn_text(SharedString::from(s.calib_warning_text()));
                }
                s.sync_ui(&win);
                s.render_all_charts(&win);
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_param_changed(move |k, v| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().on_param_changed(&win, k.as_str(), v as f64, true);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_param_reset(move |k| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().on_param_reset(&win, k.as_str());
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_stage_denoise_clicked(move |choice| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                match choice {
                    0 => {
                        s.cfg.denoise = 0.0;
                        s.send_param("denoise", 0.0);
                    }
                    1 => {
                        s.cfg.denoise_mode = DENOISE_BARK;
                        if s.cfg.denoise < 0.05 { s.cfg.denoise = 0.55; }
                        s.send_param("denoise_mode", DENOISE_BARK as f64);
                        s.send_param("denoise", s.cfg.denoise);
                    }
                    2 => {
                        s.cfg.denoise_mode = DENOISE_GTCRN;
                        if s.cfg.denoise < 0.05 { s.cfg.denoise = 0.85; }
                        s.send_param("denoise_mode", DENOISE_GTCRN as f64);
                        s.send_param("denoise", s.cfg.denoise);
                    }
                    _ => {}
                }
                s.sync_ui(&win);
                s.render_all_charts(&win);
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_denoise_mode_changed(move |mode| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.denoise_mode = if mode == DENOISE_GTCRN { DENOISE_GTCRN } else { DENOISE_BARK };
                s.send_param("denoise_mode", s.cfg.denoise_mode as f64);
                if s.cfg.denoise_mode == DENOISE_GTCRN && s.cfg.denoise < 0.05 {
                    s.cfg.denoise = 0.85;
                    s.send_param("denoise", 0.85);
                }
                s.sync_ui(&win);
                s.render_all_charts(&win);
                let col = if s.cfg.denoise_mode == DENOISE_GTCRN { ToastTone::Pink } else { ToastTone::Text };
                let msg = if s.cfg.denoise_mode == DENOISE_GTCRN {
                    "GTCRN Neural Studio Denoiser (27 ms)"
                } else {
                    "Bark Pure-DSP Denoiser (5 ms)"
                };
                s.show_toast(&win, msg, col, 2200);
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_flag_toggled(move |key, on| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                match key.as_str() {
                    "auto_formant" => {
                        s.cfg.auto_formant = on;
                        s.send_param("auto_formant", if on { 1.0 } else { 0.0 });
                        if s.calib.active {
                            win.set_cal_warn_text(SharedString::from(s.calib_warning_text()));
                        }
                    }
                    "auto_cep" => {
                        s.cfg.auto_cep = on;
                        s.send_param("auto_cep", if on { 1.0 } else { 0.0 });
                    }
                    "neural_polish" => {
                        s.cfg.neural_polish = on;
                        if on {
                            s.np_warned = false;
                            win.set_neural_polish_sub("Hybrid DSP + neural 48 kHz upper air (+40 ms latency).".into());
                        }
                        s.send_param("neural_polish", if on { 1.0 } else { 0.0 });
                    }
                    "auto_gate" => {
                        s.cfg.auto_gate = on;
                        s.send_param("auto_gate", if on { 1.0 } else { 0.0 });
                    }
                    "auto_level" => {
                        s.cfg.auto_level = on;
                        s.send_param("auto_level", if on { 1.0 } else { 0.0 });
                    }
                    "low_latency" => {
                        s.cfg.low_latency = on;
                        s.restart_engine_if_live(&win);
                    }
                    "echo_cancel" => {
                        s.cfg.echo_cancel = on;
                        s.restart_engine_if_live(&win);
                    }
                    "set_default_mic" => {
                        s.cfg.set_default_mic = on;
                        if !IS_WIN && s.engine_state == "live" {
                            if on {
                                let cur = default_device("sources");
                                if !cur.is_empty() && !is_own_virtual_mic(&cur) {
                                    s.cfg.prev_default_source = cur;
                                    s.mark_dirty();
                                    s.flush_save(true);
                                }
                                let _ = set_default_source(&virtual_mic());
                                s.prev_default_restored = false;
                            } else {
                                s.restore_default_source_if_needed();
                            }
                        }
                    }
                    "reduced_motion" => {
                        s.cfg.reduced_motion = on;
                        s.apply_theme(&win);
                    }
                    "hud_clickthrough" => {
                        s.cfg.hud_clickthrough = on;
                        s.apply_hud_clickthrough();
                    }
                    "autostart" => s.cfg.autostart = on,
                    "tray" => {
                        s.cfg.tray = on;
                        if on {
                            s.start_tray(&win);
                        } else if let Some(mut tr) = s.tray.take() {
                            tr.stop();
                        }
                    }
                    "close_to_tray" => s.cfg.close_to_tray = on,
                    "global_hotkeys" => {
                        if on {
                            s.start_hotkeys(&win);
                            if s.hotkeys.is_some() {
                                s.cfg.global_hotkeys = true;
                            } else {
                                s.cfg.global_hotkeys = false;
                                win.set_global_hotkeys(false);
                                if !IS_WIN {
                                    s.show_toast(
                                        &win,
                                        "On Wayland, bind compositor shortcuts to `n3k0vc-ctl`",
                                        ToastTone::Muted,
                                        3400,
                                    );
                                } else {
                                    s.show_toast(
                                        &win,
                                        "Could not register Windows global hotkeys (shortcut conflict)",
                                        ToastTone::Amber,
                                        3400,
                                    );
                                }
                            }
                        } else {
                            s.cfg.global_hotkeys = false;
                            if let Some(mut hk) = s.hotkeys.take() {
                                hk.stop();
                            }
                        }
                    }
                    _ => {}
                }
                s.sync_ui(&win);
                s.render_all_charts(&win);
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_pitch_window_changed(move |sec| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.pitch_graph.span_s = (sec as f64).clamp(5.0, 30.0);
                win.set_pitch_window_sec(sec);
                s.render_all_charts(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_pitch_graph_drag(move |_x, y, _w, h| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.cfg.pitch_mode == PITCH_AUTO {
                    let hz = s.pitch_graph.y_to_hz(y, h).clamp(85.0, 260.0).round();
                    s.on_param_changed(&win, "target_hz", hz, true);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_calibrate_clicked(move || {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().open_calibration(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_relearn_clicked(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.f0_est = 0.0;
                s.cfg.timbre_est = 0.0;
                s.cfg.h12_est = None;
                s.cfg.profile_conf = 0.0;
                if let Some(ref host) = s.engine {
                    host.relearn();
                }
                s.sync_profile_display(&win);
                s.show_toast(&win, "Reset voice profile — talk normally to relearn", ToastTone::Accent, 2500);
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_signal_chain_click(move |x, y, ww, hh| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if let Some(stage_id) = s.signal_chain.hit_stage(x, y, ww, hh) {
                    match stage_id {
                        "mic" | "aec" | "out" => s.switch_workspace(&win, 5),
                        "denoise" | "studio" | "gate" | "polish" => {
                            if !s.cfg.simple_mode {
                                s.switch_workspace(&win, 1);
                            }
                        }
                        "engine" => {
                            if s.cfg.rvc_enable {
                                s.switch_workspace(&win, 2);
                            } else if !s.cfg.simple_mode {
                                s.switch_workspace(&win, 1);
                            }
                        }
                        _ => {}
                    }
                }
            }
        });
    }

    // ---- Studio Interactive EQ Canvas
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_eq_pointer_down(move |x, y, ww, hh| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let hit = s.eq_canvas.hit_node(x, y, ww, hh);
                s.eq_canvas.drag_idx = hit;
                if hit >= 0 && (hit as usize) < EQ_BANDS.len() {
                    let key = EQ_BANDS[hit as usize].key;
                    let start_v = s.cfg.get_param(key);
                    s.eq_drag_start_val = Some((key.to_string(), start_v));
                }
                s.render_all_charts(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_eq_pointer_move(move |x, y, ww, hh| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let _ = (x, ww);
                let idx = s.eq_canvas.drag_idx;
                if idx >= 0 && (idx as usize) < EQ_BANDS.len() {
                    let spec = &EQ_BANDS[idx as usize];
                    let db = (s.eq_canvas.y_to_db(y, hh).clamp(spec.lo, spec.hi) * 2.0).round() / 2.0;
                    s.on_param_changed(&win, spec.key, db, false);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_eq_pointer_up(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.eq_canvas.drag_idx = -1;
                if let Some((key, before)) = s.eq_drag_start_val.take() {
                    let after = s.cfg.get_param(&key);
                    if (after - before).abs() > 1e-6 {
                        s.push_undo(
                            UndoEntry::Param {
                                key,
                                before,
                                after,
                                at: Instant::now(),
                            },
                            &win,
                        );
                    }
                }
                s.render_all_charts(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_eq_double_click(move |x, y, ww, hh| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let hit = s.eq_canvas.hit_node(x, y, ww, hh);
                if hit >= 0 && (hit as usize) < EQ_BANDS.len() {
                    let key = EQ_BANDS[hit as usize].key;
                    s.on_param_changed(&win, key, 0.0, true);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_reset_to_preset(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let pname = s.cfg.preset.clone();
                s.apply_preset(&win, &pname);
                s.show_toast(&win, &format!("Reset parameters to {pname} preset"), ToastTone::Text, 2000);
            }
        });
    }

    // ---- Persona Callbacks
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_enable_toggled(move |on| {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let _ = c.borrow_mut().set_rvc_enabled(&win, on);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_unload_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let mut s = c.borrow_mut();
                if let Some(ref host) = s.engine {
                    host.rvc_unload();
                }
                s.cfg.rvc_enable = false;
                s.rvc_loaded_key = None;
                s.rvc_load_req_at = None;
                s.rvc_load_error = false;
                s.send_param("rvc_enable", 0.0);
                s.send_param("target_hz", s.cfg.effective_engine_target_hz());
                s.sync_ui(&win);
                s.sync_rvc_status_ui(&win);
                s.show_toast(&win, "Unloaded Persona ONNX sessions from memory", ToastTone::Muted, 2400);
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_import_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let picked = rfd::FileDialog::new()
                    .set_title("Import RVC v2 Persona Voice (.onnx / .index / .npy)")
                    .add_filter("RVC v2 Files", &["onnx", "index", "npy"])
                    .pick_files();
                if let Some(files) = picked {
                    let mut s = c.borrow_mut();
                    let _ = fs::create_dir_all(&s.paths.rvc_voices_dir);
                    let mut count = 0usize;
                    let mut last_onnx = String::new();
                    let mut last_idx = String::new();
                    for src in files {
                        let Some(fname) = src.file_name().and_then(|n| n.to_str()) else { continue; };
                        if fname.contains('|') || fname.contains('\n') || fname.contains('\r') {
                            continue;
                        }
                        let dst = s.paths.rvc_voices_dir.join(fname);
                        let tmp = dst.with_extension("part");
                        let copy_ok = if src == dst {
                            true
                        } else {
                            fs::copy(&src, &tmp).and_then(|_| fs::rename(&tmp, &dst)).is_ok()
                        };
                        if copy_ok {
                            count += 1;
                            let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                            if ext == "onnx" {
                                last_onnx = dst.to_string_lossy().into_owned();
                            } else if ext == "index" || ext == "npy" {
                                last_idx = dst.to_string_lossy().into_owned();
                            }
                        } else {
                            let _ = fs::remove_file(&tmp);
                        }
                    }
                    if !last_onnx.is_empty() {
                        s.save_current_persona_profile();
                        s.rvc_load_error = false;
                        s.cfg.rvc_voice_path = last_onnx.clone();
                        s.restore_persona_profile(&last_onnx);
                    }
                    if !last_idx.is_empty() {
                        s.cfg.rvc_index_path = last_idx;
                        s.save_current_persona_profile();
                    }
                    s.refresh_rvc_models(&win);
                    s.sync_ui(&win);
                    if !last_onnx.is_empty() {
                        s.push_all_params_to_engine();
                    }
                    if count > 0 {
                        s.show_toast(&win, &format!("Imported {count} Persona file(s)"), ToastTone::Green, 2800);
                        if s.cfg.rvc_enable && s.engine_state == "live" {
                            s.ensure_rvc_loaded_or_disarm(&win, true);
                        }
                        s.mark_dirty();
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        win.on_rvc_open_folder_clicked(move || {
            let dir = c.borrow().paths.rvc_voices_dir.clone();
            let _ = fs::create_dir_all(&dir);
            let _ = open_folder_in_os(&dir);
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_refresh_clicked(move || {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().refresh_rvc_models(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_download_clicked(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if let Some(ref dl) = s.rvc_downloader {
                    if dl.is_running() {
                        dl.cancel();
                        win.set_rvc_dl_btn_text("Cancelling…".into());
                        return;
                    }
                }
                let (vec, _) = s.rvc_base_paths();
                let verify_existing = valid_base_file(&vec);
                s.rvc_dl_gen = s.rvc_dl_gen.wrapping_add(1);
                let dl_gen = s.rvc_dl_gen;
                win.set_rvc_dl_running(true);
                win.set_rvc_dl_progress(0.0);
                win.set_rvc_dl_btn_text("Cancel".into());

                let wp = win.as_weak();
                let on_prog = Arc::new(move |pct: u32, msg: String| {
                    let ww = wp.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ww.upgrade() {
                            let _ = with_global_controller(|cc| {
                                if cc.borrow().rvc_dl_gen == dl_gen {
                                    w.set_rvc_dl_progress(pct as f32 / 100.0);
                                    w.set_rvc_base_text(SharedString::from(msg));
                                }
                            });
                        }
                    });
                });
                let wd = win.as_weak();
                let on_done = Arc::new(move |ok: bool, msg: String| {
                    let ww = wd.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ww.upgrade() {
                            let _ = with_global_controller(|cc| {
                                let mut st = cc.borrow_mut();
                                if st.rvc_dl_gen != dl_gen {
                                    return;
                                }
                                st.rvc_downloader = None;
                                st.refresh_rvc_models(&w);
                                let col = if ok { ToastTone::Green } else { ToastTone::Amber };
                                st.show_toast(&w, &msg, col, 3800);
                            });
                        }
                    });
                });
                let dl = BaseModelDownloader::start(s.paths.clone(), verify_existing, on_prog, on_done);
                s.rvc_downloader = Some(dl);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_voice_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let mut s = c.borrow_mut();
                if idx >= 0 && (idx as usize) < s.rvc_voices.len() {
                    s.save_current_persona_profile();
                    s.rvc_load_error = false;
                    let vp = s.rvc_voices[idx as usize].to_string_lossy().into_owned();
                    s.cfg.rvc_voice_path = vp.clone();
                    s.restore_persona_profile(&vp);
                    s.refresh_rvc_models(&win);
                    s.sync_ui(&win);
                    s.push_all_params_to_engine();
                    if s.cfg.rvc_enable && s.engine_state == "live" {
                        s.ensure_rvc_loaded_or_disarm(&win, true);
                    }
                    s.mark_dirty();
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_browse_index_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                if let Some(p) = rfd::FileDialog::new()
                    .set_title("Select Feature Index (.index or .npy)")
                    .add_filter("Feature Index", &["index", "npy"])
                    .pick_file()
                {
                    let mut s = c.borrow_mut();
                    s.cfg.rvc_index_path = p.to_string_lossy().into_owned();
                    s.save_current_persona_profile();
                    s.refresh_rvc_models(&win);
                    if s.cfg.rvc_enable && s.engine_state == "live" {
                        s.ensure_rvc_loaded_or_disarm(&win, true);
                    }
                    s.mark_dirty();
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_clear_index_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let mut s = c.borrow_mut();
                s.cfg.rvc_index_path.clear();
                s.save_current_persona_profile();
                s.refresh_rvc_models(&win);
                if s.cfg.rvc_enable && s.engine_state == "live" {
                    s.ensure_rvc_loaded_or_disarm(&win, true);
                }
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_voice2_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let mut s = c.borrow_mut();
                if idx <= 0 {
                    s.cfg.rvc_voice2_path.clear();
                    s.cfg.rvc_morph = 0.0;
                    s.send_param("rvc_morph", 0.0);
                } else if ((idx - 1) as usize) < s.rvc_voice2_paths.len() {
                    s.cfg.rvc_voice2_path = s.rvc_voice2_paths[(idx - 1) as usize].to_string_lossy().into_owned();
                }
                win.set_rvc_has_voice2(!s.cfg.rvc_voice2_path.is_empty());
                s.sync_ui(&win);
                if s.cfg.rvc_enable && s.engine_state == "live" {
                    s.ensure_rvc_loaded_or_disarm(&win, true);
                }
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_clear_voice2_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let mut s = c.borrow_mut();
                s.cfg.rvc_voice2_path.clear();
                s.cfg.rvc_morph = 0.0;
                win.set_rvc_voice2_idx(0);
                win.set_rvc_has_voice2(false);
                s.send_param("rvc_morph", 0.0);
                s.sync_ui(&win);
                if s.cfg.rvc_enable && s.engine_state == "live" {
                    s.ensure_rvc_loaded_or_disarm(&win, true);
                }
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_auto_pitch_toggled(move |on| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.rvc_auto_pitch = on;
                s.send_param("rvc_auto_pitch", if on { 1.0 } else { 0.0 });
                s.send_param("target_hz", s.cfg.effective_engine_target_hz());
                s.save_current_persona_profile();
                s.sync_ui(&win);
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_param_changed(move |key, val| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let v = val as f64;
                match key.as_str() {
                    "rvc_pitch_st" => {
                        s.cfg.rvc_pitch_st = v.clamp(-24.0, 24.0);
                        s.send_param("rvc_pitch_st", s.cfg.rvc_pitch_st);
                    }
                    "rvc_target_hz" => {
                        s.cfg.rvc_target_hz = v.clamp(80.0, 320.0);
                        s.send_param("target_hz", s.cfg.effective_engine_target_hz());
                    }
                    "rvc_protect" => {
                        s.cfg.rvc_protect = v.clamp(0.0, 0.5);
                        s.send_param("rvc_protect", s.cfg.rvc_protect);
                    }
                    "rvc_index_rate" => {
                        s.cfg.rvc_index_rate = v.clamp(0.0, 1.0);
                        s.send_param("rvc_index_rate", s.cfg.rvc_index_rate);
                    }
                    "rvc_rms_mix" => {
                        s.cfg.rvc_rms_mix = v.clamp(0.0, 1.0);
                        s.send_param("rvc_rms_mix", s.cfg.rvc_rms_mix);
                    }
                    "rvc_morph" => {
                        s.cfg.rvc_morph = v.clamp(0.0, 1.0);
                        s.send_param("rvc_morph", s.cfg.rvc_morph);
                    }
                    _ => return,
                }
                s.save_current_persona_profile();
                s.sync_ui(&win);
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_param_reset(move |key| {
            if let Some(win) = w.upgrade() {
                let def = match key.as_str() {
                    "rvc_pitch_st" => 0.0,
                    "rvc_target_hz" => 185.0,
                    "rvc_protect" => 0.33,
                    "rvc_index_rate" => 0.35,
                    "rvc_rms_mix" => 0.25,
                    "rvc_morph" => 0.0,
                    _ => return,
                };
                let mut s = c.borrow_mut();
                match key.as_str() {
                    "rvc_pitch_st" => {
                        s.cfg.rvc_pitch_st = def;
                        s.send_param("rvc_pitch_st", def);
                    }
                    "rvc_target_hz" => {
                        s.cfg.rvc_target_hz = def;
                        s.send_param("target_hz", s.cfg.effective_engine_target_hz());
                    }
                    "rvc_protect" => {
                        s.cfg.rvc_protect = def;
                        s.send_param("rvc_protect", def);
                    }
                    "rvc_index_rate" => {
                        s.cfg.rvc_index_rate = def;
                        s.send_param("rvc_index_rate", def);
                    }
                    "rvc_rms_mix" => {
                        s.cfg.rvc_rms_mix = def;
                        s.send_param("rvc_rms_mix", def);
                    }
                    "rvc_morph" => {
                        s.cfg.rvc_morph = def;
                        s.send_param("rvc_morph", def);
                    }
                    _ => {}
                }
                s.save_current_persona_profile();
                s.sync_ui(&win);
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_compute_ep_changed(move |ep| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.rvc_ep = ep.clamp(0, 2);
                win.set_rvc_compute_ep(s.cfg.rvc_ep);
                s.send_param("rvc_ep", s.cfg.rvc_ep as f64);
                if s.cfg.rvc_enable && s.engine_state == "live" {
                    s.ensure_rvc_loaded_or_disarm(&win, true);
                }
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_rvc_chunk_changed(move |idx| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let ci = idx.clamp(0, 3);
                let ms = [80, 120, 160, 240][ci as usize];
                s.cfg.rvc_chunk_ms = ms;
                win.set_rvc_chunk_idx(ci);
                s.send_param("rvc_chunk_ms", ms as f64);
                s.sync_signal_chain_idle();
                s.render_all_charts(&win);
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        win.on_rvc_speaker_id_changed(move |sid| {
            let mut s = c.borrow_mut();
            s.cfg.rvc_sid = sid.clamp(0, 63);
            s.send_param("rvc_sid", s.cfg.rvc_sid as f64);
            s.save_current_persona_profile();
            s.mark_dirty();
        });
    }

    // ---- Coach Callbacks
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_coach_goal_changed(move |idx| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let gi = idx.clamp(0, 2) as usize;
                s.coach.goal_idx = gi;
                s.coach_pitch_graph.target_band = Some((COACH_BANDS[gi].0, COACH_BANDS[gi].1));
                s.render_all_charts(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_coach_auto_bypass_toggled(move |on| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.coach.auto_bypass = on;
                if s.coach.active {
                    if on && !s.bypass {
                        s.coach.forced_bypass = true;
                        s.set_bypass(&win, true, false);
                    } else if !on && s.coach.forced_bypass {
                        s.coach.forced_bypass = false;
                        s.set_bypass(&win, false, false);
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_coach_toggle_practice(move || {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().toggle_coach_session(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_coach_passage_changed(move |idx| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let pi = idx.clamp(0, (PASSAGES.len() - 1) as i32) as usize;
                s.coach.passage_idx = pi;
                win.set_coach_passage_text(SharedString::from(PASSAGES[pi].1));
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_coach_clear_history(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.coach_history.clear();
                s.sync_coach_history_ui(&win);
                s.show_toast(&win, "Cleared Voice Coach session history", ToastTone::Muted, 2200);
                s.mark_dirty();
            }
        });
    }

    // ---- Test Lab Callbacks
    {
        let c = ctrl.clone();
        win.on_lab_open_folder_clicked(move || {
            let dir = c.borrow().paths.record_dir.clone();
            let _ = fs::create_dir_all(&dir);
            let _ = open_folder_in_os(&dir);
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_record_clicked(move || {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().toggle_recording(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_record_seconds_changed(move |secs| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.record_seconds = secs.clamp(3, 30);
                if !s.recording_active {
                    win.set_lab_rec_btn_text(SharedString::from(format!("Record {} s", s.cfg.record_seconds)));
                }
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_play_changed_clicked(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.recording_active || s.lab_busy {
                    return;
                }
                if s.player.is_playing() && !s.player.playing_dry() {
                    s.player.stop();
                    win.set_lab_playing_wet(false);
                    return;
                }
                if let Some(p) = s.last_wet.clone() {
                    if s.waveform.playhead >= 0.98 || s.waveform.playing_original {
                        s.waveform.playhead = 0.0;
                    }
                    s.waveform.playing_original = false;
                    let dur = s.waveform.duration_s;
                    let ph = s.waveform.playhead;
                    if let Err(e) = s.player.play(&p, dur, ph, false) {
                        s.show_toast(&win, &format!("Playback failed: {e}"), ToastTone::Amber, 3000);
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_play_original_clicked(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.recording_active || s.lab_busy {
                    return;
                }
                if s.player.is_playing() && s.player.playing_dry() {
                    s.player.stop();
                    win.set_lab_playing_dry(false);
                    return;
                }
                if let Some(p) = s.last_dry.clone() {
                    if s.waveform.playhead >= 0.98 || !s.waveform.playing_original {
                        s.waveform.playhead = 0.0;
                    }
                    s.waveform.playing_original = true;
                    let dur = s.waveform.duration_s;
                    let ph = s.waveform.playhead;
                    if let Err(e) = s.player.play(&p, dur, ph, true) {
                        s.show_toast(&win, &format!("Playback failed: {e}"), ToastTone::Amber, 3000);
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_audition_clicked(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.lab_busy || s.recording_active {
                    return;
                }
                let Some(dry_path) = s.last_dry.clone().filter(|p| p.exists()) else {
                    s.show_toast(&win, "Record a test take first so there is an original clip to audition", ToastTone::Amber, 3000);
                    return;
                };
                s.player.stop();
                s.lab_busy = true;
                win.set_lab_busy_processing(true);
                win.set_lab_status_text("Re-processing dry take with your current settings…".into());

                let rec_dir = s.paths.record_dir.clone();
                let req_template = s.build_offline_request(Vec::new());
                let ww = win.as_weak();
                thread::spawn(move || {
                    let job = (|| -> Result<PathBuf, String> {
                        let samples = decode_audio_to_48k_mono(&dry_path)?;
                        let mut req = req_template;
                        req.input_f32 = samples;
                        let (out, _) = process_offline_f32(&req)?;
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
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ww.upgrade() {
                            let _ = with_global_controller(|cc| {
                                let mut st = cc.borrow_mut();
                                st.lab_busy = false;
                                w.set_lab_busy_processing(false);
                                if st.quitting || st.recording_active {
                                    return;
                                }
                                match job {
                                    Ok(wet_out) => {
                                        st.load_take_into_waveform(&w, Some(wet_out.clone()), Some(dry_path.clone()));
                                        st.refresh_takes(&w);
                                        if st.takes.first().is_some_and(|(tw, _)| Some(tw) == st.last_wet.as_ref()) {
                                            w.set_lab_selected_take_idx(0);
                                            w.set_lab_has_selected_take(true);
                                        }
                                        let dur = st.waveform.duration_s;
                                        let _ = st.player.play(&wet_out, dur, 0.0, false);
                                        w.set_lab_status_text(SharedString::from(format!(
                                            "Audition ready: {}",
                                            wet_out.file_name().and_then(|n| n.to_str()).unwrap_or("")
                                        )));
                                    }
                                    Err(err) => {
                                        st.show_toast(&w, &format!("Audition failed: {err}"), ToastTone::Red, 4000);
                                    }
                                }
                            });
                        }
                    });
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_refresh_takes_clicked(move || {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().refresh_takes(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_take_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.recording_active || s.lab_busy {
                    return;
                }
                if idx >= 0 && (idx as usize) < s.takes.len() {
                    s.player.stop();
                    win.set_lab_playing_wet(false);
                    win.set_lab_playing_dry(false);
                    let (wet, dry) = s.takes[idx as usize].clone();
                    win.set_lab_has_selected_take(true);
                    s.load_take_into_waveform(&win, Some(wet), dry);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_delete_take_clicked(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.recording_active || s.lab_busy {
                    return;
                }
                let idx = win.get_lab_selected_take_idx();
                if idx >= 0 && (idx as usize) < s.takes.len() {
                    s.player.stop();
                    win.set_lab_playing_wet(false);
                    win.set_lab_playing_dry(false);
                    let (wet, dry) = s.takes[idx as usize].clone();
                    let _ = fs::remove_file(&wet);
                    // Only remove paired dry if it belongs exclusively to this take (`<stem>-original.wav`)
                    if let Some(ref d) = dry {
                        let expected_dry_name = wet
                            .file_stem()
                            .and_then(|st| st.to_str())
                            .map(|st| format!("{st}-original.wav"));
                        let owned = expected_dry_name.as_deref()
                            == d.file_name().and_then(|n| n.to_str());
                        let shared = s.takes.iter().enumerate().any(|(i, (_, od))| {
                            i != idx as usize && od.as_ref() == Some(d)
                        });
                        if owned && !shared {
                            let _ = fs::remove_file(d);
                        }
                    }
                    if s.last_wet.as_ref() == Some(&wet) {
                        s.load_take_into_waveform(&win, None, None);
                    }
                    win.set_lab_selected_take_idx(-1);
                    s.refresh_takes(&win);
                    s.show_toast(&win, "Deleted take", ToastTone::Muted, 2000);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_choose_file_clicked(move || {
            if let Some(win) = w.upgrade() {
                if c.borrow().lab_busy || c.borrow().recording_active {
                    return;
                }
                let Some(src_path) = rfd::FileDialog::new()
                    .set_title("Choose Audio File to Process Offline")
                    .add_filter("Audio Files", &["wav", "mp3", "flac", "ogg", "m4a"])
                    .pick_file()
                else {
                    return;
                };
                let mut s = c.borrow_mut();
                if s.lab_busy || s.recording_active {
                    return;
                }
                s.player.stop();
                s.lab_busy = true;
                win.set_lab_busy_processing(true);
                win.set_lab_status_text(SharedString::from(format!(
                    "Processing {} offline…",
                    src_path.file_name().and_then(|n| n.to_str()).unwrap_or("clip")
                )));

                let rec_dir = s.paths.record_dir.clone();
                let req_template = s.build_offline_request(Vec::new());
                let ww = win.as_weak();
                thread::spawn(move || {
                    let job = (|| -> Result<(PathBuf, PathBuf), String> {
                        let _ = fs::create_dir_all(&rec_dir);
                        let samples = decode_audio_to_48k_mono(&src_path)?;
                        let stamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
                        let dry_out = rec_dir.join(format!("clip-{stamp}-original.wav"));
                        let wet_out = rec_dir.join(format!("clip-{stamp}.wav"));
                        write_wav_16bit_48k_mono(&dry_out, &samples).map_err(|e| e.to_string())?;
                        let mut req = req_template;
                        req.input_f32 = samples;
                        let (out, _) = process_offline_f32(&req)?;
                        write_wav_16bit_48k_mono(&wet_out, &out).map_err(|e| e.to_string())?;
                        Ok((wet_out, dry_out))
                    })();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ww.upgrade() {
                            let _ = with_global_controller(|cc| {
                                let mut st = cc.borrow_mut();
                                st.lab_busy = false;
                                w.set_lab_busy_processing(false);
                                if st.quitting || st.recording_active {
                                    return;
                                }
                                match job {
                                    Ok((wet, dry)) => {
                                        st.load_take_into_waveform(&w, Some(wet.clone()), Some(dry));
                                        st.refresh_takes(&w);
                                        if st.takes.first().is_some_and(|(tw, _)| Some(tw) == st.last_wet.as_ref()) {
                                            w.set_lab_selected_take_idx(0);
                                            w.set_lab_has_selected_take(true);
                                        }
                                        w.set_lab_status_text(SharedString::from(format!(
                                            "Offline render complete: {}",
                                            wet.file_name().and_then(|n| n.to_str()).unwrap_or("")
                                        )));
                                        st.show_toast(&w, "Offline file processed — ready for A/B compare!", ToastTone::Green, 3000);
                                    }
                                    Err(err) => {
                                        st.show_toast(&w, &format!("Offline processing failed: {err}"), ToastTone::Red, 4500);
                                    }
                                }
                            });
                        }
                    });
                });
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_waveform_drag(move |frac| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.recording_active || s.lab_busy {
                    return;
                }
                s.waveform.dragging = true;
                s.waveform.playhead = (frac as f64).clamp(0.0, 1.0);
                s.render_all_charts(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_lab_waveform_commit(move |frac| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if !s.waveform.dragging {
                    return;
                }
                s.waveform.dragging = false;
                if s.recording_active || s.lab_busy {
                    return;
                }
                let f = (frac as f64).clamp(0.0, 1.0);
                s.waveform.playhead = f;
                s.render_all_charts(&win);
                if s.player.is_playing() {
                    let dry = s.player.playing_dry();
                    let target = if dry { s.last_dry.clone() } else { s.last_wet.clone() };
                    let dur = s.waveform.duration_s;
                    if let Some(p) = target {
                        let _ = s.player.play(&p, dur, f, dry);
                    }
                }
            }
        });
    }

    // ---- System Callbacks
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_refresh_devices_clicked(move || {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().refresh_devices(&win, true);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_mic_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if idx >= 0 && (idx as usize) < s.sources.len() {
                    let next = s.sources[idx as usize].name.clone();
                    if next != s.cfg.input_device {
                        s.cfg.input_device = next;
                        s.mark_dirty();
                        s.restart_engine_if_live(&win);
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_mon_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if idx >= 0 && (idx as usize) < s.sinks.len() {
                    let next = s.sinks[idx as usize].name.clone();
                    if next != s.cfg.monitor_device {
                        s.cfg.monitor_device = next;
                        s.mark_dirty();
                        s.restart_engine_if_live(&win);
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_theme_selected(move |idx| {
            if let Some(win) = w.upgrade() {
                if let Some(&(tid, _)) = THEME_CHOICES.get(idx.max(0) as usize) {
                    let mut s = c.borrow_mut();
                    s.cfg.theme_name = tid.to_string();
                    s.apply_theme(&win);
                    s.mark_dirty();
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_pick_accent_clicked(move |mode| {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let mut s = c.borrow_mut();
                s.accent_edit_mode = mode;
                let hex = if mode == MODE_MASC {
                    s.cfg.custom_accent_masc.clone()
                } else {
                    s.cfg.custom_accent_fem.clone()
                };
                s.accent_staged_hex = hex.clone();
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
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_hud_opacity_changed(move |v| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.hud_opacity = (v as f64).clamp(0.45, 1.0);
                win.set_hud_opacity_txt(SharedString::from(format!("{:.0}%", s.cfg.hud_opacity * 100.0)));
                s.sync_hud();
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_hud_opacity_reset(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.hud_opacity = 0.92;
                win.set_hud_opacity_val(0.92);
                win.set_hud_opacity_txt("92%".into());
                s.sync_hud();
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_osc_changed(move |on, port| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().toggle_osc(&win, on, port.clamp(1024, 65535) as u16);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_api_changed(move |on, port| {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().toggle_api(&win, on, port.clamp(1024, 65535) as u16);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_copy_obs_url_clicked(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let url = format!("http://127.0.0.1:{}/overlay", s.cfg.ws_port);
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    let _ = cb.set_text(url.clone());
                }
                s.show_toast(&win, &format!("Copied OBS overlay URL: {url}"), ToastTone::Green, 2500);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_open_wizard_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                c.borrow_mut().open_setup_wizard(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_open_diagnostics_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                let mut s = c.borrow_mut();
                s.flush_save(true);
                let rep = build_diagnostics_report(
                    &s.paths,
                    &s.cfg,
                    &s.engine_state,
                    &s.last_tel,
                    &s.connected_apps,
                    &s.warnings_log,
                );
                win.set_diag_report(SharedString::from(rep));
                win.set_diag_copied(false);
                win.set_active_modal("diag".into());
                win.invoke_focus_shortcuts();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_backup_export_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                if let Some(dst) = rfd::FileDialog::new()
                    .set_title("Export Full N3K0 Profile Backup")
                    .set_file_name("n3k0-backup.n3k0profile")
                    .add_filter("N3K0 Profile Backup", &["n3k0profile", "json"])
                    .save_file()
                {
                    let mut s = c.borrow_mut();
                    match export_full_profile(&dst, &s.cfg) {
                        Ok(()) => s.show_toast(&win, "Exported full .n3k0profile backup", ToastTone::Green, 2800),
                        Err(e) => s.show_toast(&win, &format!("Backup failed: {e}"), ToastTone::Red, 3500),
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_backup_import_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.invoke_commit_and_refocus();
                if let Some(src) = rfd::FileDialog::new()
                    .set_title("Restore N3K0 Profile Backup")
                    .add_filter("N3K0 Profile Backup", &["n3k0profile", "json"])
                    .pick_file()
                {
                    let ops = {
                        let mut s = c.borrow_mut();
                        if let Some(val) = import_full_profile(&src) {
                            // Preserve machine-local devices, Persona paths, and current System workspace layout
                            let keep_in = s.cfg.input_device.clone();
                            let keep_mon = s.cfg.monitor_device.clone();
                            let keep_prev = s.cfg.prev_default_source.clone();
                            let keep_v1 = s.cfg.rvc_voice_path.clone();
                            let keep_v2 = s.cfg.rvc_voice2_path.clone();
                            let keep_idx = s.cfg.rvc_index_path.clone();
                            let keep_ws = s.cfg.last_workspace;
                            let keep_compact = s.cfg.compact_mode;
                            let prev_ll = s.cfg.low_latency;
                            let prev_aec = s.cfg.echo_cancel;
                            let prev_def_mic = s.cfg.set_default_mic;

                            s.cfg = sanitize(Some(&val));
                            s.cfg.input_device = keep_in;
                            s.cfg.monitor_device = keep_mon;
                            s.cfg.prev_default_source = keep_prev;
                            s.cfg.rvc_voice_path = keep_v1;
                            s.cfg.rvc_voice2_path = keep_v2;
                            s.cfg.rvc_index_path = keep_idx;
                            s.cfg.last_workspace = keep_ws;
                            s.cfg.compact_mode = keep_compact;
                            if s.cfg.simple_mode && (s.cfg.last_workspace == 1 || s.cfg.last_workspace == 3) {
                                s.cfg.last_workspace = 0;
                            }
                            if s.cfg.hud_pos.len() == 2 {
                                s.hud_pos = (s.cfg.hud_pos[0], s.cfg.hud_pos[1]);
                            }
                            if !s.coach.active {
                                s.coach.goal_idx = if s.cfg.voice_mode == MODE_MASC { 2 } else { 0 };
                                s.coach_pitch_graph.target_band = Some((
                                    COACH_BANDS[s.coach.goal_idx].0,
                                    COACH_BANDS[s.coach.goal_idx].1,
                                ));
                            }

                            s.undo_stack.clear();
                            s.undo_pos = 0;
                            win.set_custom_preset_idx(-1);
                            s.rvc_load_error = false;
                            s.refresh_rvc_models(&win);

                            // Reconcile live background services & window attachments
                            let want_api = s.cfg.ws_enable;
                            let want_api_port = s.cfg.ws_port;
                            s.toggle_api(&win, want_api, want_api_port);
                            let want_osc = s.cfg.osc_enable;
                            let want_osc_port = s.cfg.osc_port;
                            s.toggle_osc(&win, want_osc, want_osc_port);

                            if s.cfg.tray && s.tray.is_none() {
                                s.start_tray(&win);
                            } else if !s.cfg.tray {
                                if let Some(mut tr) = s.tray.take() {
                                    tr.stop();
                                }
                            }

                            if s.cfg.global_hotkeys && s.hotkeys.is_none() {
                                s.start_hotkeys(&win);
                                if s.hotkeys.is_none() {
                                    s.cfg.global_hotkeys = false;
                                }
                            } else if !s.cfg.global_hotkeys {
                                if let Some(mut hk) = s.hotkeys.take() {
                                    hk.stop();
                                }
                            }

                            if s.cfg.hud_visible != s.hud_is_open() {
                                s.toggle_hud(&win);
                            } else if let Some(ref hud) = s.hud_win {
                                hud.window().set_position(PhysicalPosition::new(s.hud_pos.0, s.hud_pos.1));
                                s.apply_hud_clickthrough();
                            }

                            if !IS_WIN && s.engine_state == "live" && s.cfg.set_default_mic != prev_def_mic {
                                if s.cfg.set_default_mic {
                                    let cur = default_device("sources");
                                    if !cur.is_empty() && !is_own_virtual_mic(&cur) {
                                        s.cfg.prev_default_source = cur;
                                        s.mark_dirty();
                                        s.flush_save(true);
                                    }
                                    let _ = set_default_source(&virtual_mic());
                                    s.prev_default_restored = false;
                                } else {
                                    s.restore_default_source_if_needed();
                                }
                            }

                            s.apply_theme(&win);
                            s.sync_ui(&win);
                            if s.engine.is_some()
                                && (s.cfg.low_latency != prev_ll || s.cfg.echo_cancel != prev_aec)
                            {
                                s.restart_engine_if_live(&win);
                            } else {
                                s.push_all_params_to_engine();
                                if s.cfg.rvc_enable && s.engine_state == "live" {
                                    s.ensure_rvc_loaded_or_disarm(&win, true);
                                }
                            }
                            s.sync_tray();
                            s.sync_hud();
                            s.mark_dirty();
                            s.flush_save(true);
                            s.show_toast(&win, "Restored settings & custom presets from backup!", ToastTone::Green, 3000);
                        } else {
                            s.show_toast(&win, "Invalid or corrupt backup file", ToastTone::Red, 3500);
                        }
                        s.take_pending_win_ops()
                    };
                    ops.flush(&win, &c);
                }
            }
        });
    }
    {
        let w = win.as_weak();
        win.on_check_updates_clicked(move || {
            if let Some(win) = w.upgrade() {
                win.set_update_text("Checking GitHub releases…".into());
                let ww = win.as_weak();
                thread::spawn(move || {
                    let res = check_github_updates();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ww.upgrade() {
                            let _ = with_global_controller(|cc| {
                                let mut st = cc.borrow_mut();
                                match res {
                                    Ok(upd) if upd.is_newer => {
                                        w.set_update_text(SharedString::from(format!(
                                            "Update available: v{} (installed v{VERSION})",
                                            upd.latest_tag
                                        )));
                                        w.set_update_url(SharedString::from(upd.html_url));
                                        w.set_version_label(SharedString::from(format!("↑ v{}", upd.latest_tag)));
                                        st.show_toast(
                                            &w,
                                            &format!("New version v{} available on GitHub Releases!", upd.latest_tag),
                                            ToastTone::Green,
                                            5000,
                                        );
                                    }
                                    Ok(_) => {
                                        w.set_update_text(SharedString::from(format!("Up to date (v{VERSION})")));
                                        st.show_toast(&w, &format!("You are on the latest version (v{VERSION})"), ToastTone::Text, 2500);
                                    }
                                    Err(_) => {
                                        w.set_update_text(SharedString::from(format!(
                                            "Installed: v{VERSION} (could not check — offline or rate-limited)"
                                        )));
                                        st.show_toast(&w, "Could not check GitHub for updates", ToastTone::Amber, 3000);
                                    }
                                }
                            });
                        }
                    });
                });
            }
        });
    }
    {
        let w = win.as_weak();
        win.on_open_update_url_clicked(move || {
            if let Some(win) = w.upgrade() {
                let url = win.get_update_url().to_string();
                if url.starts_with("https://github.com/") {
                    let _ = webbrowser::open(&url);
                }
            }
        });
    }

    // ---- Modal Callbacks
    {
        let c = ctrl.clone();
        win.on_wiz_room_choice_changed(move |_noisy| {
            c.borrow_mut().wiz_room_touched = true;
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_wiz_recheck_vmic(move || {
            if let Some(win) = w.upgrade() {
                c.borrow().refresh_wizard_vmic(&win);
            }
        });
    }
    {
        win.on_wiz_download_vbcable(move || {
            let _ = webbrowser::open("https://vb-audio.com/Cable/");
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_wiz_finish(move |launch_calib| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let old_mic = s.cfg.input_device.clone();
                let mic_idx = win.get_wiz_mic_idx();
                if mic_idx >= 0 && (mic_idx as usize) < s.sources.len() {
                    s.cfg.input_device = s.sources[mic_idx as usize].name.clone();
                    win.set_sys_mic_idx(mic_idx);
                }
                let mic_changed = old_mic != s.cfg.input_device;
                if s.wiz_room_touched {
                    if win.get_wiz_noisy_room() {
                        s.cfg.denoise_mode = DENOISE_GTCRN;
                        s.cfg.denoise = 0.85;
                    } else {
                        s.cfg.denoise = 0.0;
                    }
                }
                if launch_calib {
                    s.cfg.auto_formant = true;
                    s.cfg.pitch_mode = PITCH_AUTO;
                }
                s.cfg.first_run_done = true;
                win.set_active_modal("".into());
                win.invoke_focus_shortcuts();
                s.push_all_params_to_engine();
                s.sync_ui(&win);
                s.mark_dirty();
                if mic_changed && s.engine.is_some() {
                    s.restart_engine_if_live(&win);
                    if launch_calib && s.engine.is_some() {
                        s.pending_wizard_calib = true;
                    }
                } else if launch_calib {
                    if s.engine_state != "live" {
                        s.pending_wizard_calib = true;
                        s.start_engine(&win);
                    } else {
                        s.open_calibration(&win);
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_wiz_skip(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.first_run_done = true;
                win.set_active_modal("".into());
                win.invoke_focus_shortcuts();
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_cal_restart(move || {
            if let Some(win) = w.upgrade() {
                c.borrow_mut().open_calibration(&win);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_cal_cancel(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let had_prev = s.calib.prev_f0 > 50.0 || s.calib.prev_timbre > 400.0;
                s.cfg.f0_est = s.calib.prev_f0;
                s.cfg.timbre_est = s.calib.prev_timbre;
                s.cfg.h12_est = s.calib.prev_h12;
                s.cfg.profile_conf = s.calib.prev_conf;
                s.calib.active = false;
                win.set_active_modal("".into());
                win.invoke_focus_shortcuts();
                s.sync_profile_display(&win);
                // Re-seed C engine with the restored baseline if we cancelled mid-live session
                if had_prev && s.engine.is_some() {
                    s.restart_engine_if_live(&win);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_cal_apply(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if s.calib.f0 > 50.0 { s.cfg.f0_est = s.calib.f0; }
                if s.calib.vtl > 400.0 { s.cfg.timbre_est = s.calib.vtl; }
                if s.calib.h12 != 0.0 { s.cfg.h12_est = Some(s.calib.h12); }
                if s.calib.conf > 0.0 { s.cfg.profile_conf = s.calib.conf; }
                s.calib.active = false;
                win.set_active_modal("".into());
                win.invoke_focus_shortcuts();
                s.sync_profile_display(&win);
                s.mark_dirty();
                s.show_toast(&win, "Saved calibrated voice baseline!", ToastTone::Green, 2800);
            }
        });
    }
    {
        let w = win.as_weak();
        win.on_diag_copy(move || {
            if let Some(win) = w.upgrade() {
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    let _ = cb.set_text(win.get_diag_report().to_string());
                }
                win.set_diag_copied(true);
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_diag_save(move || {
            if let Some(win) = w.upgrade() {
                if let Some(dst) = rfd::FileDialog::new()
                    .set_title("Save Sanitized Diagnostics Report")
                    .set_file_name(format!("n3k0-diagnostics-v{VERSION}.txt"))
                    .add_filter("Text Report", &["txt"])
                    .save_file()
                {
                    let mut s = c.borrow_mut();
                    match fs::write(&dst, win.get_diag_report().as_str()) {
                        Ok(()) => s.show_toast(&win, "Saved diagnostics report", ToastTone::Green, 2400),
                        Err(e) => s.show_toast(&win, &format!("Could not save: {e}"), ToastTone::Red, 3200),
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_save_custom_confirm(move |raw_name| {
            if let Some(win) = w.upgrade() {
                let clean: String = raw_name.trim().chars().take(40).collect();
                if clean.is_empty() {
                    return;
                }
                let mut s = c.borrow_mut();
                let mkey = s.cfg.voice_mode.to_string();
                let snap = s.cfg.preset_param_snapshot();
                s.cfg.custom_presets.entry(mkey).or_default().insert(clean.clone(), snap);
                win.set_active_modal("".into());
                win.invoke_focus_shortcuts();
                s.sync_custom_presets_ui(&win);
                if let Some(pos) = s.custom_names_cache.iter().position(|n| n == &clean) {
                    win.set_custom_preset_idx(pos as i32);
                    win.set_has_custom_selected(true);
                }
                s.show_toast(&win, &format!("Saved custom preset '{clean}'"), ToastTone::Green, 2400);
                s.mark_dirty();
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_share_copy_code(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let payload = json!({
                    "name": s.cfg.preset,
                    "voice_mode": s.cfg.voice_mode,
                    "params": s.cfg.preset_param_snapshot(),
                });
                match encode_share_code(&payload) {
                    Ok(code) => {
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            let _ = cb.set_text(code);
                        }
                        s.show_toast(&win, "Copied n3k0://preset/… share code to clipboard!", ToastTone::Green, 2800);
                    }
                    Err(e) => s.show_toast(&win, &format!("Share code failed: {e}"), ToastTone::Red, 3000),
                }
            }
        });
    }
    {
        let w = win.as_weak();
        win.on_share_paste_clipboard(move || {
            if let Some(win) = w.upgrade() {
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    if let Ok(txt) = cb.get_text() {
                        win.set_share_paste_input(SharedString::from(txt.trim()));
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_share_apply_code(move |code| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                if let Some(val) = decode_share_code(code.as_str()) {
                    let Some(Value::Object(pmap)) = val.get("params") else {
                        s.show_toast(&win, "Invalid share code (missing preset parameters)", ToastTone::Amber, 3200);
                        return;
                    };
                    if let Some(vm) = val.get("voice_mode").and_then(|v| v.as_i64()) {
                        s.switch_voice_mode(&win, vm as i32);
                    }
                    let before = s.cfg.preset_param_snapshot();
                    let bp = s.cfg.preset.clone();
                    for (k, v) in pmap {
                        // Allowlist strictly to voice-shaping PRESET_KEYS (never hardware gain / monitor / gate!)
                        if PRESET_KEYS.contains(&k.as_str()) {
                            if let Some(fv) = v.as_f64() {
                                s.cfg.set_param(k, fv);
                            }
                        }
                    }
                    let after = s.cfg.preset_param_snapshot();
                    let ap = s.cfg.preset.clone();
                    s.push_undo(
                        UndoEntry::Snapshot {
                            before,
                            after,
                            before_preset: bp,
                            after_preset: ap,
                        },
                        &win,
                    );
                    s.push_all_params_to_engine();
                    win.set_custom_preset_idx(-1);
                    s.sync_ui(&win);
                    s.render_all_charts(&win);
                    win.set_active_modal("".into());
                    win.invoke_focus_shortcuts();
                    s.show_toast(&win, "Imported preset from share code!", ToastTone::Green, 2800);
                    s.mark_dirty();
                } else {
                    s.show_toast(&win, "Invalid share code (expected n3k0://preset/…)", ToastTone::Amber, 3200);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_share_export_json(move || {
            if let Some(win) = w.upgrade() {
                if let Some(dst) = rfd::FileDialog::new()
                    .set_title("Export Voice Preset JSON")
                    .set_file_name("n3k0-preset.json")
                    .add_filter("JSON Preset", &["json"])
                    .save_file()
                {
                    let mut s = c.borrow_mut();
                    let payload = json!({
                        "name": s.cfg.preset,
                        "voice_mode": s.cfg.voice_mode,
                        "params": s.cfg.preset_param_snapshot(),
                    });
                    match serde_json::to_string_pretty(&payload)
                        .map_err(|e| e.to_string())
                        .and_then(|txt| fs::write(&dst, txt).map_err(|e| e.to_string()))
                    {
                        Ok(()) => {
                            win.set_active_modal("".into());
                            win.invoke_focus_shortcuts();
                            s.show_toast(&win, "Exported preset JSON", ToastTone::Green, 2500);
                        }
                        Err(e) => {
                            s.show_toast(&win, &format!("Could not export preset: {e}"), ToastTone::Red, 3500);
                        }
                    }
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_share_import_json(move || {
            if let Some(win) = w.upgrade() {
                if let Some(src) = rfd::FileDialog::new()
                    .set_title("Import Voice Preset JSON")
                    .add_filter("JSON Preset", &["json"])
                    .pick_file()
                {
                    let mut s = c.borrow_mut();
                    let size_ok = fs::metadata(&src)
                        .map(|m| m.is_file() && m.len() <= 256 * 1024)
                        .unwrap_or(false);
                    if !size_ok {
                        s.show_toast(&win, "Preset JSON file is missing or exceeds 256 KiB limit", ToastTone::Red, 3200);
                        return;
                    }
                    if let Ok(txt) = fs::read_to_string(&src) {
                        if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                            if let Some(Value::Object(pmap)) = val.get("params") {
                                if let Some(vm) = val.get("voice_mode").and_then(|v| v.as_i64()) {
                                    s.switch_voice_mode(&win, vm as i32);
                                }
                                let before = s.cfg.preset_param_snapshot();
                                let bp = s.cfg.preset.clone();
                                for (k, v) in pmap {
                                    if PRESET_KEYS.contains(&k.as_str()) {
                                        if let Some(fv) = v.as_f64() {
                                            s.cfg.set_param(k, fv);
                                        }
                                    }
                                }
                                let after = s.cfg.preset_param_snapshot();
                                let ap = s.cfg.preset.clone();
                                s.push_undo(
                                    UndoEntry::Snapshot {
                                        before,
                                        after,
                                        before_preset: bp,
                                        after_preset: ap,
                                    },
                                    &win,
                                );
                                s.push_all_params_to_engine();
                                win.set_custom_preset_idx(-1);
                                s.sync_ui(&win);
                                s.render_all_charts(&win);
                                win.set_active_modal("".into());
                                win.invoke_focus_shortcuts();
                                s.show_toast(&win, "Imported preset JSON!", ToastTone::Green, 2800);
                                s.mark_dirty();
                                return;
                            }
                        }
                    }
                    s.show_toast(&win, "Could not parse preset JSON", ToastTone::Red, 3000);
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_accent_hex_edited(move |txt| {
            if let Some(win) = w.upgrade() {
                let s_txt = txt.trim().to_string();
                c.borrow_mut().accent_staged_hex = s_txt.clone();
                if let Some(col) = parse_hex(&s_txt) {
                    win.set_accent_preview_color(col.to_slint());
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.on_accent_apply(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let hex = s.accent_staged_hex.trim().to_string();
                let Some(col) = (hex.len() == 7).then(|| parse_hex(&hex)).flatten() else {
                    s.show_toast(&win, "Enter a valid #RRGGBB hex color (e.g. #ec4899)", ToastTone::Amber, 2800);
                    return;
                };
                let normalized = col.to_hex();
                if s.accent_edit_mode == MODE_MASC {
                    s.cfg.custom_accent_masc = normalized;
                } else {
                    s.cfg.custom_accent_fem = normalized;
                }
                s.cfg.theme_name = "custom".into();
                win.set_active_modal("".into());
                win.invoke_focus_shortcuts();
                s.apply_theme(&win);
                s.sync_ui(&win);
                s.mark_dirty();
            }
        });
    }

    // ---- Window Close Behaviour (Minimize to Tray vs Clean Shutdown)
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        win.window().on_close_requested(move || {
            if let Some(win) = w.upgrade() {
                let ops = {
                    let mut s = c.borrow_mut();
                    if !s.quitting && s.cfg.tray && s.cfg.close_to_tray && s.tray.is_some() {
                        s.window_visible = false;
                        return slint::CloseRequestResponse::HideWindow;
                    }
                    s.shutdown(&win);
                    s.pending_win.quit_loop = true;
                    s.take_pending_win_ops()
                };
                ops.flush(&win, &c);
            }
            slint::CloseRequestResponse::HideWindow
        });
    }
}

// ============================================================================
// Headless Offscreen Software Screenshot Renderer (Zero X11/Wayland Needed!)
// ============================================================================

struct HeadlessPlatform {
    window: Rc<slint::platform::software_renderer::MinimalSoftwareWindow>,
}

impl slint::platform::Platform for HeadlessPlatform {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
}

fn save_rgb_png(path: &Path, w: u32, h: u32, pixels: &[slint::Rgb8Pixel]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let file = fs::File::create(path).map_err(|e| format!("create png: {e}"))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(|e| format!("png header: {e}"))?;
    let mut bytes = Vec::with_capacity((w * h * 3) as usize);
    for px in pixels {
        bytes.push(px.r);
        bytes.push(px.g);
        bytes.push(px.b);
    }
    writer
        .write_image_data(&bytes)
        .map_err(|e| format!("png data: {e}"))?;
    Ok(())
}

pub fn render_headless_screenshot(cli: &CliArgs) -> Result<(), String> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};

    let (w, h) = cli.size.unwrap_or(if cli.compact { (450, 720) } else { (1180, 744) });
    let sw_win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(HeadlessPlatform {
        window: sw_win.clone(),
    }))
    .map_err(|e| format!("set headless platform: {e}"))?;

    let paths = AppPaths::resolve();
    let cfg = AppConfig::default();
    let mut demo_cli = cli.clone();
    demo_cli.demo = true;
    let ctrl = Rc::new(RefCell::new(StudioController::new(paths, cfg, &demo_cli, None)));
    let win = MainWindow::new().map_err(|e| format!("create MainWindow: {e}"))?;
    sw_win.set_size(PhysicalSize::new(w, h));
    win.window().set_size(PhysicalSize::new(w, h));

    {
        let mut s = ctrl.borrow_mut();
        s.apply_theme(&win);
        s.refresh_devices(&win, false);
        s.refresh_rvc_models(&win);
        s.refresh_takes(&win);
        s.seed_demo_data(&win);
        if let Some(ref m) = cli.modal {
            match m.as_str() {
                "wizard" => s.open_setup_wizard(&win),
                "calib" => {
                    s.open_calibration(&win);
                    s.calib.phase = 1;
                    win.set_cal_show_quiet(false);
                    win.set_cal_phase_title("Phase 2 of 2 — Read the sentence aloud at your natural volume".into());
                    win.set_cal_pitch_prog(0.76);
                    win.set_cal_pitch_pct("76%".into());
                    win.set_cal_vbins(3);
                }
                "diag" => {
                    let rep = build_diagnostics_report(
                        &s.paths,
                        &s.cfg,
                        &s.engine_state,
                        &s.last_tel,
                        &s.connected_apps,
                        &s.warnings_log,
                    );
                    win.set_diag_report(SharedString::from(rep));
                    win.set_active_modal("diag".into());
                }
                other => win.set_active_modal(SharedString::from(other)),
            }
        }
        s.render_all_charts(&win);
    }

    slint::platform::update_timers_and_animations();
    let mut buf = vec![slint::Rgb8Pixel::new(0, 0, 0); (w * h) as usize];
    sw_win.draw_if_needed(|renderer| {
        renderer.render(&mut buf, w as usize);
    });
    // Re-render charts now that Slint layout has computed exact 1:1 widget pixel sizes!
    ctrl.borrow().render_all_charts(&win);
    sw_win.request_redraw();
    sw_win.draw_if_needed(|renderer| {
        renderer.render(&mut buf, w as usize);
    });

    let out_path = cli
        .screenshot
        .as_deref()
        .unwrap_or_else(|| Path::new("screenshot.png"));
    save_rgb_png(out_path, w, h, &buf)
}

// ============================================================================
// Main Application Entrypoint
// ============================================================================

pub fn run_app(cli: CliArgs) -> Result<(), String> {
    // Direct CLI forwarding (`--ctl status`, etc.)
    if let Some(ref cmd) = cli.ctl_cmd {
        match send_ipc_command(cmd, 1200) {
            Some(resp) if !resp.trim().is_empty() => {
                println!("{resp}");
                if let Ok(v) = serde_json::from_str::<Value>(&resp) {
                    if v.get("ok") == Some(&Value::Bool(false)) {
                        let msg = v
                            .get("error")
                            .and_then(|e| e.as_str())
                            .unwrap_or("command failed");
                        return Err(msg.to_string());
                    }
                }
                return Ok(());
            }
            Some(_) => return Err(format!("{APP_NAME} returned an empty IPC response.")),
            None => return Err(format!("{APP_NAME} is not running.")),
        }
    }

    // Headless zero-display offscreen screenshot mode!
    if cli.screenshot.is_some() {
        return render_headless_screenshot(&cli);
    }

    install_unix_signal_handlers();

    let paths = AppPaths::resolve();

    // Single-instance guard (skipped in --demo mode so demo previews can run alongside live app)
    let instance_lock = if cli.demo {
        None
    } else {
        match InstanceLock::try_acquire(&paths) {
            Ok(Some(lock)) => Some(lock),
            Ok(None) => {
                // Already running — ask existing instance to focus its window and exit cleanly!
                let _ = send_ipc_command("focus", 800);
                return Ok(());
            }
            Err(_) => None,
        }
    };

    let cfg = if cli.demo {
        AppConfig::default()
    } else {
        let loaded = load_config(&paths);
        // Crash recovery: if a prior session left our own virtual mic as the Linux default source, restore it!
        if !IS_WIN
            && !loaded.prev_default_source.is_empty()
            && !is_own_virtual_mic(&loaded.prev_default_source)
            && is_own_virtual_mic(&default_device("sources"))
        {
            let _ = set_default_source(&loaded.prev_default_source);
        }
        loaded
    };

    let ctrl = Rc::new(RefCell::new(StudioController::new(paths, cfg, &cli, instance_lock)));
    UI_CTRL.with(|slot| {
        *slot.borrow_mut() = Some(ctrl.clone());
    });

    let win = MainWindow::new().map_err(|e| format!("create MainWindow: {e}"))?;
    if let Some((w, h)) = cli.size {
        win.window().set_size(LogicalSize::new(w as f32, h as f32));
    } else if ctrl.borrow().cfg.compact_mode {
        win.window().set_size(LogicalSize::new(450.0, 720.0));
    } else {
        let fw = ctrl.borrow().cfg.full_width.clamp(1140, 2560) as f32;
        win.window().set_size(LogicalSize::new(fw, 744.0));
    }

    wire_callbacks(&win, &ctrl);

    let startup_ops = {
        let mut s = ctrl.borrow_mut();
        s.apply_theme(&win);
        s.refresh_devices(&win, false);
        s.refresh_rvc_models(&win);
        s.refresh_takes(&win);
        if s.demo_mode {
            s.seed_demo_data(&win);
        } else {
            s.sync_ui(&win);
            s.start_integrations(&win, &ctrl);
            if s.cfg.hud_visible {
                s.toggle_hud(&win);
            }
            if !s.cfg.first_run_done {
                s.open_setup_wizard(&win);
            } else if s.cfg.autostart {
                s.start_engine(&win);
            }
        }
        s.take_pending_win_ops()
    };

    // 30 Hz UI telemetry & animation timer
    let timer = slint::Timer::default();
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(33),
            move || {
                if let Some(win) = w.upgrade() {
                    let ops = {
                        let mut s = c.borrow_mut();
                        s.tick(&win);
                        s.take_pending_win_ops()
                    };
                    ops.flush(&win, &c);
                }
            },
        );
    }

    win.show().map_err(|e| format!("slint show: {e}"))?;
    startup_ops.flush(&win, &ctrl);
    let run_res = slint::run_event_loop_until_quit().map_err(|e| format!("slint run: {e}"));
    // Guarantee clean shutdown even on abnormal exit
    let shutdown_ops = {
        let mut s = ctrl.borrow_mut();
        s.shutdown(&win);
        s.take_pending_win_ops()
    };
    shutdown_ops.flush(&win, &ctrl);
    UI_CTRL.with(|slot| {
        *slot.borrow_mut() = None;
    });
    run_res
}
