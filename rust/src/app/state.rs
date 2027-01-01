//! Application state, CLI arguments, granular DirtyFlags, multi-item ToastStack,
//! typed `UiEvent` queue (retiring global `UI_CTRL`), and window lifecycle ops.

use std::path::PathBuf;
use std::sync::atomic::AtomicI32;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::audio_sys::{AudioDevice, DefaultMicGuard, EchoCancel, SamplePlayer, VirtualMic};
use crate::charts::{
    EqCanvasState, MeterSmoother, PitchGraphState, SignalChainState, VowelSpaceState,
    WaveformState,
};
use crate::config::{
    AppConfig, AppPaths, MODE_FEM, MODE_MASC, PITCH_AUTO, VERSION,
};
use crate::engine_ffi::{EngineHost, FullTelemetry};
use crate::integrations::{
    BaseModelDownloader, GlobalHotkeyManager, HotkeyAction, InstanceLock, LocalApiServer,
    LocalIpcServer, ModelPackKind, OscArg, SystemTrayController, TrayAction, UpdateCheckResult,
    VrchatOscListener,
};
use crate::theme::{resolve_optical_palette, ThemePalette};
use crate::gpu_renderer::GpuSharedState;
use crate::motion::MotionEngine;
use crate::vbcable::{VbCableInstaller, VbCableOutcomeKind, VbCableSetupOutcome};

pub use super::core::{
    ActiveModal, CalibState, CoachState, ConfigUndoSnap, EngineState, ReconnectState, UndoEntry,
    UndoHistory,
};
use super::engine_worker::{EngineLifecycleWorker, WorkerResult};
use super::{
    LabState, MainWindow, MiniHudWindow, ModalState, ShellState, StageState, SystemState, ToastUi,
};

pub const PASSAGES: &[(&str, &str)] = &[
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

pub const COACH_BANDS: [(f64, f64, &str); 3] = [
    (175.0, 235.0, "Feminine target"),
    (145.0, 185.0, "Androgynous target"),
    (90.0, 135.0, "Masculine target"),
];

pub const EP_NAMES: [&str; 8] = [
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
    pub show_help: bool,
    pub show_version: bool,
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
            "--help" | "-h" => out.show_help = true,
            "--version" | "-V" => out.show_version = true,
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
                    out.mode = Some(if l.starts_with('m') || l == "1" {
                        MODE_MASC
                    } else {
                        MODE_FEM
                    });
                    i += 1;
                }
            }
            "--theme" => {
                if let Some(v) = args.get(i + 1) {
                    let lower = v.to_ascii_lowercase();
                    let norm = match lower.as_str() {
                        "light" => "porcelain".to_string(),
                        "dark" => "obsidian".to_string(),
                        _ => lower,
                    };
                    out.theme = Some(norm);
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
// Granular DirtyFlags (avoids 110-property storms & idle GPU uploads)
// ============================================================================

#[derive(Debug, Clone, Copy, Default)]
pub struct DirtyFlags(pub u64);

impl DirtyFlags {
    pub const PARAMS_STAGE_DSP: u64 = 1 << 0;
    pub const PRESETS: u64 = 1 << 1;
    pub const STATUS: u64 = 1 << 2;
    pub const PROFILE: u64 = 1 << 3;
    pub const RVC: u64 = 1 << 4;
    pub const COACH: u64 = 1 << 5;
    pub const CHART_DOCK: u64 = 1 << 7;
    pub const CHART_PITCH: u64 = 1 << 8;
    pub const CHART_RES: u64 = 1 << 9;
    pub const CHART_CHAIN: u64 = 1 << 10;
    pub const CHART_STUDIO_EQ: u64 = 1 << 11;
    pub const CHART_COACH_PITCH: u64 = 1 << 12;
    pub const CHART_WAVE: u64 = 1 << 13;
    pub const CHART_CALIB: u64 = 1 << 14;
    pub const CHART_ACCENT: u64 = 1 << 15;
    pub const HUD: u64 = 1 << 16;
    pub const TRAY: u64 = 1 << 17;
    pub const CHART_STUDIO_VOWEL: u64 = 1 << 18;
    pub const CHART_STUDIO_WEIGHT: u64 = 1 << 19;
    pub const CHART_COACH_VOWEL: u64 = 1 << 20;
    pub const CHART_COACH_WEIGHT: u64 = 1 << 21;
    pub const PARAMS_STUDIO_TONE: u64 = 1 << 22;
    pub const PARAMS_RVC: u64 = 1 << 23;
    pub const PARAMS_COACH_LAB: u64 = 1 << 24;
    pub const PARAMS_SYSTEM: u64 = 1 << 25;
    pub const PARAMS_SHELL: u64 = 1 << 26;
    /// Post-mutation commit flags consumed exclusively by `StudioController::commit()`
    /// (NEVER inside `sync_dirty()`, preserving fixed-`dt` headless/showcase rendering).
    pub const OPTICAL_SCENE: u64 = 1 << 27;
    pub const OPTICAL_FORCE_REDRAW: u64 = 1 << 28;
    pub const STATUS_SNAP: u64 = 1 << 29;
    pub const UNDO_BUTTONS: u64 = 1 << 30;
    pub const CONFIG_SAVE: u64 = 1 << 31;

    pub const COMMIT_META: u64 = Self::OPTICAL_SCENE
        | Self::OPTICAL_FORCE_REDRAW
        | Self::STATUS_SNAP
        | Self::UNDO_BUTTONS
        | Self::CONFIG_SAVE;

    pub const PARAMS: u64 = Self::PARAMS_SHELL
        | Self::PARAMS_STAGE_DSP
        | Self::PARAMS_STUDIO_TONE
        | Self::PARAMS_RVC
        | Self::PARAMS_COACH_LAB
        | Self::PARAMS_SYSTEM;

    pub const CHART_STUDIO: u64 =
        Self::CHART_STUDIO_EQ | Self::CHART_STUDIO_VOWEL | Self::CHART_STUDIO_WEIGHT;
    pub const CHART_COACH: u64 =
        Self::CHART_COACH_PITCH | Self::CHART_COACH_VOWEL | Self::CHART_COACH_WEIGHT;

    pub const ALL_UI: u64 = Self::PARAMS
        | Self::PRESETS
        | Self::STATUS
        | Self::PROFILE
        | Self::RVC
        | Self::COACH
        | Self::HUD
        | Self::TRAY;

    pub const ALL_CHARTS: u64 = Self::CHART_DOCK
        | Self::CHART_PITCH
        | Self::CHART_RES
        | Self::CHART_CHAIN
        | Self::CHART_STUDIO
        | Self::CHART_COACH
        | Self::CHART_WAVE
        | Self::CHART_CALIB
        | Self::CHART_ACCENT;

    pub const ALL: u64 = Self::ALL_UI | Self::ALL_CHARTS;

    pub fn param_section_for(key: &str) -> u64 {
        match key {
            "body" | "eq_pres" | "eq_sib" | "eq_air" | "intonation" | "warp" | "light"
            | "breath" | "fric" | "max_st" | "hnm" => Self::PARAMS_STUDIO_TONE,
            "mon_gain" => Self::PARAMS_SYSTEM,
            _ => Self::PARAMS_STAGE_DSP,
        }
    }

    pub fn set(&mut self, bits: u64) {
        self.0 |= bits;
    }

    pub fn has(&self, bits: u64) -> bool {
        (self.0 & bits) != 0
    }

    pub fn take(&mut self, bits: u64) -> bool {
        let hit = (self.0 & bits) != 0;
        self.0 &= !bits;
        hit
    }

    pub fn take_mask(&mut self, mask: u64) -> u64 {
        let hit = self.0 & mask;
        self.0 &= !mask;
        hit
    }

    pub fn any_chart(&self) -> bool {
        (self.0 & Self::ALL_CHARTS) != 0
    }
}

// ============================================================================
// Multi-Item Toast Queue (up to 3 stacked toasts with optional action button)
// ============================================================================

#[derive(Debug, Clone, Copy)]
pub enum ToastTone {
    Text,
    Muted,
    Green,
    Amber,
    Red,
    Accent,
    Pink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastActionKind {
    None,
    CancelReconnect,
    OpenVirtualMicSetup,
}

#[derive(Debug, Clone)]
pub struct ToastEntry {
    pub id: i32,
    pub text: String,
    pub tone: ToastTone,
    pub action_label: String,
    pub action: ToastActionKind,
    pub until: Instant,
}

// ============================================================================
// Typed Cross-Thread UiEvent Channel (Replaces Global `thread_local! UI_CTRL`)
// ============================================================================

pub enum UiEvent {
    Worker(WorkerResult),
    ControlCmd {
        cmd: String,
        reply: mpsc::SyncSender<(bool, String)>,
    },
    Osc {
        addr: String,
        args: Vec<OscArg>,
    },
    Tray(TrayAction),
    Hotkey(HotkeyAction),
    RvcDlProgress {
        dl_gen: u64,
        pct: u32,
        msg: String,
    },
    RvcDlDone {
        dl_gen: u64,
        ok: bool,
        msg: String,
    },
    ModelPackDlProgress {
        dl_gen: u64,
        pack: ModelPackKind,
        pct: u32,
        msg: String,
    },
    ModelPackDlDone {
        dl_gen: u64,
        pack: ModelPackKind,
        ok: bool,
        msg: String,
    },
    AsyncPickMeanVcRef {
        slot: i32,
        path: PathBuf,
    },
    AsyncPickSeedVcRef(PathBuf),
    VbCableSetupProgress {
        setup_gen: u64,
        pct: u32,
        msg: String,
    },
    VbCableSetupDone {
        setup_gen: u64,
        outcome: VbCableSetupOutcome,
    },
    UpdateCheckDone(Result<UpdateCheckResult, String>),
    OfflineAuditionDone {
        wet_out: PathBuf,
        dry_path: PathBuf,
    },
    OfflineFileDone {
        wet: PathBuf,
        dry: PathBuf,
    },
    OfflineFailed(String),
    AsyncImportRvc(Vec<PathBuf>),
    AsyncPickIndex(PathBuf),
    AsyncPickOfflineAudio(PathBuf),
    AsyncSaveDiag(PathBuf),
    AsyncExportPresetJson(PathBuf),
    AsyncImportPresetJson(PathBuf),
    AsyncExportBackup(PathBuf),
    AsyncImportBackup(PathBuf),
    FileDropped(PathBuf),
    FileHover(bool),
    WindowOccluded(bool),
    WindowMinimized(bool),
    WindowResized,
    WindowMoved,
    GraphProbeDone(crate::audio_sys::VirtualGraphInfo),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusOp {
    FocusShortcuts,
    CancelEditsAndRefocus,
    CommitAndRefocus,
}

/// Explicit Slint OS-window & focus operations executed OUTSIDE `RefCell<StudioController>` borrows
/// so re-entrant Slint focus/resize callbacks can never panic on active `RefCell` borrows.
#[derive(Default)]
pub struct WindowOps {
    pub show_main: bool,
    pub hide_main: bool,
    pub create_hud: bool,
    pub hide_huds: Vec<MiniHudWindow>,
    pub reposition_hud: Option<(i32, i32)>,
    pub resize_logical: Option<(f32, f32)>,
    pub set_decorations: Option<bool>,
    pub focus: Option<FocusOp>,
    pub quit_loop: bool,
}

impl WindowOps {
    pub fn queue_decorations(&mut self, decorated: bool) {
        self.set_decorations = Some(decorated);
    }
    pub fn queue_show_main(&mut self) {
        self.hide_main = false;
        self.show_main = true;
    }

    pub fn queue_hide_main(&mut self) {
        self.show_main = false;
        self.hide_main = true;
    }

    pub fn queue_create_hud(&mut self) {
        self.create_hud = true;
    }

    pub fn queue_hide_hud(&mut self, hud: MiniHudWindow) {
        self.hide_huds.push(hud);
    }

    pub fn queue_reposition_hud(&mut self, x: i32, y: i32) {
        self.reposition_hud = Some((x, y));
    }

    pub fn queue_focus(&mut self, op: FocusOp) {
        // CancelEditsAndRefocus / CommitAndRefocus supersede plain FocusShortcuts
        match (self.focus, op) {
            (Some(FocusOp::CancelEditsAndRefocus), FocusOp::FocusShortcuts)
            | (Some(FocusOp::CommitAndRefocus), FocusOp::FocusShortcuts) => {}
            _ => self.focus = Some(op),
        }
    }

    pub fn queue_resize_logical(&mut self, w: f32, h: f32) {
        self.resize_logical = Some((w, h));
    }
}

// ============================================================================
// Host Environment Capability Boundary (Consolidates `--demo` Guards)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostEnv {
    Live,
    Demo,
}

impl HostEnv {
    pub const fn is_demo(self) -> bool {
        matches!(self, Self::Demo)
    }

    /// True when host OS I/O (file dialogs, clipboard, browser/folder open, config writes,
    /// background network/integrations, driver installers) is permitted.
    pub const fn allow_host_io(self) -> bool {
        matches!(self, Self::Live)
    }

    /// True when real OS audio devices, virtual mic, AEC, recording, and sample playback are allowed.
    pub const fn allow_audio_io(self) -> bool {
        matches!(self, Self::Live)
    }
}

// ============================================================================
// Cohesive Owned Sub-Structs Clustered Inside `StudioController`
// ============================================================================

pub struct DeviceRegistry {
    pub sources: Vec<AudioDevice>,
    pub sinks: Vec<AudioDevice>,
    pub selected_mic_idx: i32,
    pub selected_mon_idx: i32,
    pub wiz_mic_idx: i32,
    pub wiz_room_choice: i32,
    pub wiz_room_touched: bool,
    pub vmic_display: String,
    pub vbcable_installer: Option<VbCableInstaller>,
    pub vbcable_setup_gen: u64,
    pub vbcable_missing: bool,
    pub vbcable_output_disabled: bool,
    pub last_error_is_vbcable: bool,
    pub vbcable_needs_reboot: bool,
    pub vbcable_last_outcome: Option<VbCableOutcomeKind>,
}

impl Default for DeviceRegistry {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            sinks: Vec::new(),
            selected_mic_idx: 0,
            selected_mon_idx: 0,
            wiz_mic_idx: 0,
            wiz_room_choice: 0,
            wiz_room_touched: false,
            vmic_display: crate::config::virtual_mic_desc(),
            vbcable_installer: None,
            vbcable_setup_gen: 0,
            vbcable_missing: false,
            vbcable_output_disabled: false,
            last_error_is_vbcable: false,
            vbcable_needs_reboot: false,
            vbcable_last_outcome: None,
        }
    }
}

#[derive(Default)]
pub struct PersonaLibrary {
    pub voices: Vec<PathBuf>,
    pub voice2_paths: Vec<PathBuf>,
    pub loaded_key: Option<String>,
    pub pcnsf_loaded_key: Option<String>,
    pub mvc_loaded_key: Option<String>,
    pub svc_loaded_key: Option<String>,
    pub load_req_at: Option<Instant>,
    pub last_state: i32,
    pub load_error: bool,
    pub downloader: Option<BaseModelDownloader>,
    pub dl_gen: u64,
    pub dl_pack: Option<ModelPackKind>,
    pub ref_rec_active: bool,
    pub ref_rec_target_engine: i32,
    pub ref_rec_end: Option<Instant>,
    pub ref_rec_path: Option<PathBuf>,
}

pub struct TestLabState {
    pub takes: Vec<(PathBuf, Option<PathBuf>)>,
    pub last_wet: Option<PathBuf>,
    pub last_dry: Option<PathBuf>,
    pub selected_take_idx: i32,
    pub playing_wet: bool,
    pub playing_dry: bool,
    pub recording_active: bool,
    pub recording_end: Option<Instant>,
    pub recording_wet: Option<PathBuf>,
    pub recording_dry: Option<PathBuf>,
    pub busy: bool,
    pub offline_cancel: Arc<AtomicI32>,
    pub offline_handle: Option<std::thread::JoinHandle<()>>,
    pub wav_peaks_gen: u64,
}

impl Default for TestLabState {
    fn default() -> Self {
        Self {
            takes: Vec::new(),
            last_wet: None,
            last_dry: None,
            selected_take_idx: -1,
            playing_wet: false,
            playing_dry: false,
            recording_active: false,
            recording_end: None,
            recording_wet: None,
            recording_dry: None,
            busy: false,
            offline_cancel: Arc::new(AtomicI32::new(0)),
            offline_handle: None,
            wav_peaks_gen: 0,
        }
    }
}

pub struct AccentPickerState {
    pub edit_mode: i32,
    pub staged_hex: String,
    pub hsv: (f32, f32, f32),
}

impl Default for AccentPickerState {
    fn default() -> Self {
        Self {
            edit_mode: MODE_FEM,
            staged_hex: "#8b5cf6".into(),
            hsv: (258.0, 0.63, 0.96),
        }
    }
}

pub struct OpticalBridge {
    pub bound_gl_epoch: u64,
    pub bound_core_tex: u32,
    pub bound_ribbon_tex: u32,
    pub bound_sky_tex: u32,
    pub last_motion_at: Instant,
    pub last_sw_draw_at: Instant,
    pub subtle_frame_odd: bool,
    pub last_gpu_scene_fp: u64,
    pub last_sky_stars_hash: Option<u64>,
    pub last_sw_core_key: Option<(u64, u32)>,
    pub last_sw_ribbon_key: Option<(u64, u32, u32)>,
    pub last_sw_sky_key: Option<(u64, u32, u32)>,
    pub last_sat_summary: String,
    pub last_pitch_text: String,
    pub last_pitch_key: i32,
    pub last_shift_text: String,
    pub last_shift_sig: (u8, i32, i32),
    pub last_vowel_text: String,
    pub last_shield_label: String,
    pub last_shield_tone: String,
    pub last_streak_text: String,
    pub last_engine_pill: &'static str,
    pub focus_mode: bool,
    pub command_query: String,
    pub live_in_zone_streak_s: f32,
    pub best_in_zone_streak_s: f32,
}

impl Default for OpticalBridge {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            bound_gl_epoch: 0,
            bound_core_tex: 0,
            bound_ribbon_tex: 0,
            bound_sky_tex: 0,
            last_motion_at: now,
            last_sw_draw_at: now - Duration::from_secs(1),
            subtle_frame_odd: false,
            last_gpu_scene_fp: 0,
            last_sky_stars_hash: None,
            last_sw_core_key: None,
            last_sw_ribbon_key: None,
            last_sw_sky_key: None,
            last_sat_summary: String::new(),
            last_pitch_text: String::new(),
            last_pitch_key: i32::MIN,
            last_shift_text: String::new(),
            last_shift_sig: (0, 0, 0),
            last_vowel_text: String::new(),
            last_shield_label: String::new(),
            last_shield_tone: String::new(),
            last_streak_text: String::new(),
            last_engine_pill: "",
            focus_mode: false,
            command_query: String::new(),
            live_in_zone_streak_s: 0.0,
            best_in_zone_streak_s: 0.0,
        }
    }
}

pub struct IntegrationsHub {
    pub status_snap: Arc<Mutex<Value>>,
    pub ipc_server: Option<LocalIpcServer>,
    pub api_server: Option<LocalApiServer>,
    pub osc_listener: Option<VrchatOscListener>,
    pub tray: Option<SystemTrayController>,
    pub hotkeys: Option<GlobalHotkeyManager>,
    pub osc_inflight: Arc<std::sync::atomic::AtomicUsize>,
    pub update_check_in_flight: Arc<std::sync::atomic::AtomicBool>,
    pub update_url: String,
}

impl Default for IntegrationsHub {
    fn default() -> Self {
        Self {
            status_snap: Arc::new(Mutex::new(json!({ "version": VERSION, "live": false }))),
            ipc_server: None,
            api_server: None,
            osc_listener: None,
            tray: None,
            hotkeys: None,
            osc_inflight: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            update_check_in_flight: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            update_url: String::new(),
        }
    }
}

// ============================================================================
// Main StudioController
// ============================================================================

pub struct StudioController {
    pub paths: AppPaths,
    pub cfg: AppConfig,
    pub pal: ThemePalette,
    pub demo_mode: bool,
    pub demo_tick: u64,
    pub quitting: bool,
    pub window_visible: bool,
    pub window_occluded: bool,
    pub window_minimized: bool,
    pub config_dirty: bool,
    pub last_save: Instant,
    pub dirty: DirtyFlags,

    // Event channel & serialized async engine/device worker
    pub ui_tx: mpsc::Sender<UiEvent>,
    pub worker: Option<EngineLifecycleWorker>,
    pub engine_gen: u64,
    pub device_gen: u64,
    pub engine_busy: bool,

    // Audio & C11 engine
    pub engine_state: EngineState,
    pub was_live: bool,
    pub engine: Option<Arc<EngineHost>>,
    pub vmic: Arc<VirtualMic>,
    pub aec: Arc<EchoCancel>,
    pub default_mic_guard: DefaultMicGuard,
    pub player: SamplePlayer,
    pub bypass: bool,
    pub muted: bool,
    pub prev_default_restored: bool,
    pub connected_apps: Vec<String>,
    pub last_tel: FullTelemetry,
    pub np_warned: bool,
    pub aec_bad_mon_warned: bool,
    pub last_spk_sw: i32,
    pub reconnect: ReconnectState,

    // Rust-authoritative UI & Domain Sub-Structs
    pub active_modal: ActiveModal,
    pub custom_preset_idx: i32,
    pub custom_names_cache: Vec<String>,
    pub diag_report: String,
    pub devices: DeviceRegistry,
    pub persona_lib: PersonaLibrary,
    pub lab: TestLabState,
    pub accent_picker: AccentPickerState,
    pub optical: OpticalBridge,
    pub hub: IntegrationsHub,

    // Visualizers & smooth level meters
    pub pitch_graph: PitchGraphState,
    pub last_stage_pitch_px: (u32, u32),
    pub mic_gate_dragging: bool,
    pub eq_canvas: EqCanvasState,
    pub vowel_space: VowelSpaceState,
    pub signal_chain: SignalChainState,
    pub last_chain_sig: u64,
    pub last_res_sig: u64,
    pub coach_pitch_graph: PitchGraphState,
    pub coach_vowel_space: VowelSpaceState,
    pub last_vowel_f1: f64,
    pub last_vowel_f2: f64,
    pub last_vowel_dirty_at: Instant,
    pub last_studio_weight_sig: u64,
    pub last_coach_weight_sig: u64,
    pub waveform: WaveformState,
    pub mic_meter: MeterSmoother,
    pub out_meter: MeterSmoother,
    pub last_level_hint: String,
    pub last_pcnsf_sub_state: i8,
    pub last_dock_badge: &'static str,
    pub last_dock_stats: String,
    pub last_dock_stats_sig: Option<(i32, i32, i32)>,
    pub last_dock_lat_ms: i32,
    pub last_rec_rem_s: u64,
    pub last_ref_rec_rem_s: u64,
    pub last_coach_sec: u64,

    // Undo/Redo & EQ/Gate drag
    pub undo: UndoHistory,
    pub eq_drag_start_val: Option<(String, f64)>,
    pub dock_gate_drag_before: Option<ConfigUndoSnap>,

    // Coach & Calibration
    pub coach: CoachState,
    pub calib: CalibState,
    pub pending_wizard_calib: bool,

    // Multi-item toast queue
    pub toasts: Vec<ToastEntry>,
    pub next_toast_id: i32,
    pub warnings_log: Vec<String>,

    // Periodic guards & async lifecycle flags
    pub last_pw_guard: Instant,
    pub last_status_snap: Instant,
    pub last_sat_text: String,
    pub last_pw_graph_seq: u64,
    pub pw_graph_ever_probed: bool,
    pub graph_probe_busy: Arc<std::sync::atomic::AtomicBool>,
    pub shutting_down: Arc<std::sync::atomic::AtomicBool>,
    pub save_err_warned: bool,
    pub save_retry_on_force: bool,
    pub save_gen: u64,
    pub pending_save_err_toast: Option<String>,
    pub ui_wake: Arc<dyn Fn() + Send + Sync>,

    // Motion, GPU, Mini-HUD & Window Ops
    pub motion: MotionEngine,
    pub gpu_shared: Arc<Mutex<GpuSharedState>>,
    pub hud_win: Option<MiniHudWindow>,
    pub hud_pos: (i32, i32),
    pub hud_clickthrough_dirty: bool,
    pub pending_win: WindowOps,
    pub _instance_lock: Option<InstanceLock>,
}

impl StudioController {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        paths: AppPaths,
        mut cfg: AppConfig,
        cli: &CliArgs,
        instance_lock: Option<InstanceLock>,
        ui_tx: mpsc::Sender<UiEvent>,
        worker: Option<EngineLifecycleWorker>,
        vmic: Arc<VirtualMic>,
        aec: Arc<EchoCancel>,
    ) -> Self {
        if let Some(m) = cli.mode {
            cfg.voice_mode = m;
            if cli.demo {
                let med = crate::config::preset_by_name(m, "Medium");
                cfg.apply_preset_def(med);
            }
        }
        if let Some(ref th) = cli.theme {
            super::optical::sync_optical_from_legacy_theme(&mut cfg, th);
        }
        if let Some(ws) = cli.workspace {
            cfg.last_workspace = ws.clamp(0, 5);
        }
        if cli.compact {
            cfg.compact_mode = true;
            cfg.last_workspace = 0;
        }
        if cli.demo {
            cfg.first_run_done = true;
        }

        // Register bundled ONNX Runtime hint cleanly via mutex-protected C11 API (no env::set_var UB!)
        if std::env::var("N3K0_ORT_LIB").is_err() {
            let cand = if crate::config::IS_WIN {
                paths.root_dir.join("onnxruntime.dll")
            } else {
                paths.root_dir.join("ort/libonnxruntime.so.1")
            };
            if cand.exists() {
                crate::engine_ffi::set_ort_lib_hint(&cand.to_string_lossy());
            }
        }

        let pal = resolve_optical_palette(
            &cfg.surface_theme,
            &cfg.energy_spectrum,
            cfg.high_contrast,
            cfg.voice_mode,
            &cfg.custom_accent_fem,
            &cfg.custom_accent_masc,
        );
        let mut motion = MotionEngine::new();
        motion.snap_dark_mode(cfg.surface_theme != "porcelain");
        motion.snap_voice_mode(cfg.voice_mode == MODE_MASC);
        let (eff_tier, eff_glow) = crate::motion::glow_name_to_tier_scale(
            &cfg.glow_intensity,
            cfg.high_contrast || cfg.reduced_motion,
        );
        motion.scene.high_contrast = cfg.high_contrast;
        motion.scene.is_oled = cfg.surface_theme == "oled";
        motion.scene.effects_tier = eff_tier;
        motion.scene.glow_scale = eff_glow;

        let default_goal = if cfg.voice_mode == MODE_MASC { 2 } else { 0 };
        let coach = CoachState {
            goal_idx: cfg
                .coach_goal
                .map(|g| g.clamp(0, 2) as usize)
                .unwrap_or(default_goal),
            auto_bypass: cfg.coach_auto_bypass,
            ..Default::default()
        };

        let mut pitch_graph = PitchGraphState::default();
        pitch_graph.span_s = (cfg.pitch_window_s as f64).clamp(5.0, 30.0);

        let mut coach_pitch = PitchGraphState::default();
        coach_pitch.backend_badge = "COACH".into();
        coach_pitch.target_hz = None;
        coach_pitch.target_band = Some((COACH_BANDS[coach.goal_idx].0, COACH_BANDS[coach.goal_idx].1));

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
            window_occluded: false,
            window_minimized: false,
            config_dirty: false,
            last_save: Instant::now(),
            dirty: DirtyFlags(DirtyFlags::ALL),
            ui_tx,
            worker,
            engine_gen: 0,
            device_gen: 0,
            engine_busy: false,
            engine_state: if cli.demo {
                EngineState::Live
            } else {
                EngineState::Stopped
            },
            was_live: false,
            engine: None,
            vmic,
            aec,
            default_mic_guard: DefaultMicGuard::default(),
            player: SamplePlayer::new(),
            bypass: false,
            muted: false,
            prev_default_restored: true,
            connected_apps: Vec::new(),
            last_tel: FullTelemetry::default(),
            np_warned: false,
            aec_bad_mon_warned: false,
            last_spk_sw: 0,
            reconnect: ReconnectState::default(),
            active_modal: ActiveModal::None,
            custom_preset_idx: -1,
            custom_names_cache: Vec::new(),
            diag_report: String::new(),
            devices: DeviceRegistry::default(),
            persona_lib: PersonaLibrary::default(),
            lab: TestLabState::default(),
            accent_picker: AccentPickerState::default(),
            optical: OpticalBridge::default(),
            hub: IntegrationsHub::default(),
            pitch_graph,
            last_stage_pitch_px: (0, 0),
            mic_gate_dragging: false,
            eq_canvas: EqCanvasState::default(),
            vowel_space: VowelSpaceState::default(),
            signal_chain: SignalChainState::default(),
            last_chain_sig: 0,
            last_res_sig: 0,
            coach_pitch_graph: coach_pitch,
            coach_vowel_space: VowelSpaceState::default(),
            last_vowel_f1: 0.0,
            last_vowel_f2: 0.0,
            last_vowel_dirty_at: Instant::now() - Duration::from_secs(1),
            last_studio_weight_sig: 0,
            last_coach_weight_sig: 0,
            waveform: WaveformState::default(),
            mic_meter: MeterSmoother::default(),
            out_meter: MeterSmoother::default(),
            last_level_hint: String::new(),
            last_pcnsf_sub_state: -128,
            last_dock_badge: "",
            last_dock_stats: String::new(),
            last_dock_stats_sig: None,
            last_dock_lat_ms: -1,
            last_rec_rem_s: u64::MAX,
            last_ref_rec_rem_s: u64::MAX,
            last_coach_sec: u64::MAX,
            undo: UndoHistory::default(),
            eq_drag_start_val: None,
            dock_gate_drag_before: None,
            coach,
            calib: CalibState::default(),
            pending_wizard_calib: false,
            toasts: Vec::new(),
            next_toast_id: 1,
            warnings_log: Vec::new(),
            last_pw_guard: Instant::now(),
            last_status_snap: Instant::now(),
            last_sat_text: String::new(),
            last_pw_graph_seq: 0,
            pw_graph_ever_probed: false,
            graph_probe_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            save_err_warned: false,
            save_retry_on_force: false,
            save_gen: 0,
            pending_save_err_toast: None,
            ui_wake: Arc::new(|| {}),
            motion,
            gpu_shared: Arc::new(Mutex::new(GpuSharedState::default())),
            hud_win: None,
            hud_pos,
            hud_clickthrough_dirty: false,
            pending_win: WindowOps::default(),
            _instance_lock: instance_lock,
        };
        st.sync_eq_from_cfg();
        st.sync_signal_chain_idle();
        st.pitch_graph.target_hz = if st.cfg.pitch_mode == PITCH_AUTO {
            Some(st.cfg.target_hz)
        } else {
            None
        };
        st
    }

    pub fn push_toast(&mut self, win: &MainWindow, msg: &str, tone: ToastTone, ms: u64) -> i32 {
        self.push_toast_with_action(win, msg, tone, ms, "", ToastActionKind::None)
    }

    pub fn push_toast_with_action(
        &mut self,
        win: &MainWindow,
        msg: &str,
        tone: ToastTone,
        ms: u64,
        action_label: &str,
        action: ToastActionKind,
    ) -> i32 {
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.wrapping_add(1).max(1);
        // Deduplicate identical active action toasts (e.g. reconnect attempt 1 -> 2)
        if action != ToastActionKind::None {
            self.toasts.retain(|t| t.action != action);
        }
        self.toasts.push(ToastEntry {
            id,
            text: msg.to_string(),
            tone,
            action_label: action_label.to_string(),
            action,
            until: Instant::now() + Duration::from_millis(ms),
        });
        if self.toasts.len() > 3 {
            let extra = self.toasts.len() - 3;
            self.toasts.drain(0..extra);
        }
        self.sync_toasts(win);
        (self.ui_wake)();
        id
    }

    pub fn dismiss_toast(&mut self, win: &MainWindow, id: i32) {
        let before = self.toasts.len();
        self.toasts.retain(|t| t.id != id);
        if self.toasts.len() != before {
            self.sync_toasts(win);
        }
    }

    pub fn expire_toasts(&mut self, win: &MainWindow, now: Instant) {
        let before = self.toasts.len();
        self.toasts.retain(|t| now < t.until);
        if self.toasts.len() != before {
            self.sync_toasts(win);
        }
    }

    pub fn sync_toasts(&self, win: &MainWindow) {
        let items: Vec<ToastUi> = self
            .toasts
            .iter()
            .map(|t| {
                let (accent, text_col) = match t.tone {
                    ToastTone::Text => (self.pal.accent_hi, self.pal.text),
                    ToastTone::Muted => (self.pal.muted, self.pal.muted),
                    ToastTone::Green => (self.pal.green, self.pal.green),
                    ToastTone::Amber => (self.pal.amber, self.pal.amber),
                    ToastTone::Red => (self.pal.red, self.pal.red),
                    ToastTone::Accent => (self.pal.accent_hi, self.pal.accent_hi),
                    ToastTone::Pink => (self.pal.accent2_hi, self.pal.accent2_hi),
                };
                ToastUi {
                    id: t.id,
                    text: SharedString::from(t.text.as_str()),
                    accent: accent.to_slint(),
                    text_color: text_col.to_slint(),
                    action_label: SharedString::from(t.action_label.as_str()),
                }
            })
            .collect();
        let sh = win.global::<ShellState>();
        sh.set_toasts(ModelRc::new(VecModel::from(items)));
        sh.set_toasts_rev(sh.get_toasts_rev().wrapping_add(1));
    }

    pub fn log_warn(&mut self, msg: String) {
        self.warnings_log.push(msg);
        if self.warnings_log.len() > 60 {
            let drain = self.warnings_log.len() - 60;
            self.warnings_log.drain(0..drain);
        }
    }

    pub fn mark_dirty(&mut self) {
        if self.demo_mode {
            return;
        }
        self.config_dirty = true;
        (self.ui_wake)();
    }

    pub fn flush_save(&mut self, force: bool) {
        if self.demo_mode || (!self.config_dirty && !(force && self.save_retry_on_force)) {
            return;
        }
        if force || self.last_save.elapsed() >= Duration::from_millis(600) {
            let gen = crate::config::next_save_config_gen();
            self.save_gen = gen;
            if !force {
                if let Some(ref w) = self.worker {
                    if w.send(super::engine_worker::WorkerJob::SaveConfig {
                        gen,
                        paths: Box::new(self.paths.clone()),
                        cfg: Box::new(self.cfg.clone()),
                    }) {
                        self.config_dirty = false;
                        self.last_save = Instant::now();
                        return;
                    }
                }
            }
            match crate::config::save_config_with_gen(&self.paths, &self.cfg, Some(gen)) {
                Ok(()) => {
                    self.config_dirty = false;
                    self.save_err_warned = false;
                    self.save_retry_on_force = false;
                }
                Err(e) => {
                    self.save_retry_on_force = true;
                    if !self.save_err_warned {
                        self.save_err_warned = true;
                        self.log_warn(format!("Failed saving config.json: {e}"));
                        self.pending_save_err_toast = Some(format!("Could not save settings: {e}"));
                    }
                }
            }
            self.last_save = Instant::now();
        }
    }

    pub fn host_env(&self) -> HostEnv {
        if self.demo_mode {
            HostEnv::Demo
        } else {
            HostEnv::Live
        }
    }

    pub fn host_clipboard_set(&self, text: &str) {
        if self.host_env().allow_host_io() {
            if let Ok(mut cb) = arboard::Clipboard::new() {
                let _ = cb.set_text(text.to_string());
            }
        }
    }

    pub fn host_clipboard_get(&self) -> Option<String> {
        if !self.host_env().allow_host_io() {
            return None;
        }
        arboard::Clipboard::new().ok()?.get_text().ok()
    }

    pub fn host_open_url(&self, url: &str) {
        if self.host_env().allow_host_io() {
            let _ = webbrowser::open(url);
        }
    }

    pub fn host_open_folder(&self, dir: &std::path::Path) {
        if self.host_env().allow_host_io() {
            let _ = std::fs::create_dir_all(dir);
            let _ = crate::audio_sys::open_folder_in_os(dir);
        }
    }

    /// Spawns an async host file-picker future on Slint's local executor, sending any
    /// resulting `UiEvent` back to the UI drain hook. Completely inert in `--demo` mode.
    pub fn spawn_host_dialog<F>(&self, fut: F)
    where
        F: std::future::Future<Output = Option<UiEvent>> + 'static,
    {
        if !self.host_env().allow_host_io() {
            return;
        }
        let tx = self.ui_tx.clone();
        let wake = self.ui_wake.clone();
        let _ = slint::spawn_local(async move {
            if let Some(ev) = fut.await {
                let _ = tx.send(ev);
                wake();
            }
        });
    }

    pub fn set_active_modal(&mut self, win: &MainWindow, modal: ActiveModal) {
        if modal != ActiveModal::None && self.optical.focus_mode {
            self.optical.focus_mode = false;
            win.global::<super::OpticalState>().set_focus_mode(false);
            self.motion.set_focus_mode(false);
        }
        self.active_modal = modal;
        win.global::<ShellState>()
            .set_active_modal(SharedString::from(modal.as_str()));
    }

    pub fn set_custom_preset_sel(&mut self, win: &MainWindow, idx: i32) {
        self.custom_preset_idx = idx;
        let st = win.global::<StageState>();
        st.set_custom_preset_idx(idx);
        st.set_has_custom_selected(idx >= 0 && (idx as usize) < self.custom_names_cache.len());
    }

    pub fn set_selected_take_idx(&mut self, win: &MainWindow, idx: i32) {
        self.lab.selected_take_idx = idx;
        let lab = win.global::<LabState>();
        lab.set_selected_take_idx(idx);
        lab.set_has_selected_take(idx >= 0 && (idx as usize) < self.lab.takes.len());
    }

    pub fn set_lab_playing(&mut self, win: &MainWindow, wet: bool, dry: bool) {
        self.lab.playing_wet = wet;
        self.lab.playing_dry = dry;
        let lab = win.global::<LabState>();
        lab.set_playing_wet(wet);
        lab.set_playing_dry(dry);
    }

    pub fn set_diag_report(&mut self, win: &MainWindow, report: String) {
        self.diag_report = report;
        win.global::<ModalState>()
            .set_diag_report(SharedString::from(self.diag_report.as_str()));
    }

    pub fn set_update_url(&mut self, win: &MainWindow, url: String) {
        self.hub.update_url = url;
        win.global::<SystemState>()
            .set_update_url(SharedString::from(self.hub.update_url.as_str()));
    }

    pub fn sync_undo_buttons(&self, win: &MainWindow) {
        let sh = win.global::<ShellState>();
        sh.set_can_undo(self.undo.can_undo());
        sh.set_can_redo(self.undo.can_redo());
    }

    /// True when the audio engine is live, starting, or waiting to reconnect (including demo live).
    pub fn is_engine_active_or_reconnecting(&self) -> bool {
        self.engine.is_some()
            || self.engine_state.is_running_or_pending()
            || self.reconnect.active
    }

    /// Dirty bits that `sync_dirty()` / `commit()` can actually consume right now given visibility,
    /// compact mode, active workspace, and active modal. Unconsumable off-tab chart bits
    /// remain set until the user opens that tab/window without keeping the 60 Hz timer awake!
    pub fn actionable_dirty_mask(&self) -> u64 {
        let mut mask = DirtyFlags::ALL_UI | DirtyFlags::COMMIT_META;
        if self.window_visible && !self.window_occluded && !self.window_minimized {
            mask |= DirtyFlags::CHART_DOCK;
            if !self.cfg.compact_mode {
                match self.cfg.last_workspace {
                    0 => {
                        mask |= DirtyFlags::CHART_PITCH
                            | DirtyFlags::CHART_RES
                            | DirtyFlags::CHART_CHAIN
                    }
                    1 => mask |= DirtyFlags::CHART_STUDIO,
                    3 => mask |= DirtyFlags::CHART_COACH,
                    4 => mask |= DirtyFlags::CHART_WAVE,
                    _ => {}
                }
            }
            if self.calib.active {
                mask |= DirtyFlags::CHART_CALIB;
            }
            if self.active_modal == ActiveModal::Accent {
                mask |= DirtyFlags::CHART_ACCENT;
            }
        }
        mask
    }

    /// Returns `true` ONLY when high-frequency (60 Hz) audio/telemetry/animation polling is
    /// genuinely required. Slow deadlines (600 ms config debounce, 3–8 s toast expiries,
    /// 2 s reconnect backoff) are decoupled into `next_housekeeping_deadline()` so the UI
    /// stays at 0 Hz between them instead of running 37–300 wasted ticks per second!
    pub fn needs_60hz_tick(&mut self) -> bool {
        let visible = self.window_visible && !self.window_occluded && !self.window_minimized;
        let (gpu_active, gl_needs_bind, gl_teardown_pending) = self
            .gpu_shared
            .lock()
            .map(|g| {
                let teardown = g.gl_epoch != self.optical.bound_gl_epoch && !g.active_gpu;
                let needs_bind = g.gl_epoch != self.optical.bound_gl_epoch
                    || (g.active_gpu && g.sky_tex.map(|t| t.0) != Some(self.optical.bound_sky_tex));
                (g.active_gpu, needs_bind, teardown)
            })
            .unwrap_or((false, false, false));
        let engine_needs_tick = self.engine.is_some()
            || matches!(
                self.engine_state,
                EngineState::Live | EngineState::Starting
            );
        gl_teardown_pending
            || engine_needs_tick
            || self.engine_busy
            || self.lab.recording_active
            || self.persona_lib.ref_rec_active
            || self.player.is_playing()
            || self.lab.playing_wet
            || self.lab.playing_dry
            || self.calib.active
            || self.coach.active
            || self.hud_clickthrough_dirty
            || self.pending_save_err_toast.is_some()
            || self.mic_meter.rms_db > -89.0
            || self.mic_meter.peak_hold_db > -89.0
            || self.out_meter.rms_db > -89.0
            || self.out_meter.peak_hold_db > -89.0
            || (visible
                && (gl_needs_bind
                    || self.motion.has_unsettled_springs()
                    || self.motion.has_active_error_agitation()
                    || self.motion.has_active_overlay_fx()
                    || (gpu_active && !self.motion.is_idle_frozen())))
            || (self.dirty.0 & self.actionable_dirty_mask()) != 0
    }

    /// Returns the shortest remaining wait until the next slow housekeeping deadline
    /// (debounced config save, toast expiration, or hotplug reconnect retry).
    pub fn next_housekeeping_deadline(&self, now: Instant) -> Option<Duration> {
        let mut min_wait: Option<Duration> = None;
        let mut consider = |target: Instant| {
            let wait = target
                .saturating_duration_since(now)
                .max(Duration::from_millis(1));
            min_wait = Some(match min_wait {
                Some(prev) => prev.min(wait),
                None => wait,
            });
        };
        if self.config_dirty && !self.demo_mode {
            consider(self.last_save + Duration::from_millis(600));
        }
        for t in &self.toasts {
            consider(t.until);
        }
        if self.reconnect.active && !self.engine_busy {
            if let Some(next_at) = self.reconnect.next_at {
                consider(next_at);
            }
        }
        min_wait
    }

    /// Returns true when no 60 Hz polling AND no slow housekeeping deadlines are pending.
    pub fn is_fully_idle(&mut self) -> bool {
        !self.needs_60hz_tick() && self.next_housekeeping_deadline(Instant::now()).is_none()
    }

    pub fn hud_is_open(&self) -> bool {
        self.hud_win.is_some() || self.pending_win.create_hud
    }

    pub fn take_window_ops(&mut self) -> WindowOps {
        std::mem::take(&mut self.pending_win)
    }

    /// Wake the Slint event loop cleanly so queued `UiEvent`s drain promptly (<1 ms).
    pub fn wake_ui(&self) {
        (self.ui_wake)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ctrl() -> StudioController {
        let (tx, _rx) = mpsc::channel();
        let tmp = std::env::temp_dir().join(format!("n3k0-idle-ut-{}", std::process::id()));
        let paths = AppPaths::with_override_dir(&tmp);
        let mut s = StudioController::new(
            paths,
            AppConfig::default(),
            &CliArgs::default(),
            None,
            tx,
            None,
            Arc::new(VirtualMic::new()),
            Arc::new(EchoCancel::new()),
        );
        s.mic_meter.reset();
        s.out_meter.reset();
        s.dirty = DirtyFlags(0);
        s
    }

    #[test]
    fn is_fully_idle_ignores_inactive_tab_chart_dirty_bits_and_tracks_hud_clickthrough() {
        let mut s = test_ctrl();
        s.cfg.last_workspace = 0;
        s.window_visible = true;
        s.window_occluded = false;
        assert!(s.is_fully_idle());

        // Off-tab chart bits (Studio EQ, Coach Pitch, Waveform, Calibration, Accent) must NOT keep 30 Hz timer awake!
        s.dirty.set(
            DirtyFlags::CHART_STUDIO
                | DirtyFlags::CHART_COACH
                | DirtyFlags::CHART_WAVE
                | DirtyFlags::CHART_CALIB
                | DirtyFlags::CHART_ACCENT,
        );
        assert!(
            s.is_fully_idle(),
            "off-tab chart dirty bits should not prevent 0 Hz idle pause"
        );

        // Active-tab chart bit (Stage Pitch) MUST keep timer awake until rendered
        s.dirty.set(DirtyFlags::CHART_PITCH);
        assert!(!s.is_fully_idle());

        // When window is occluded/hidden, even active-tab chart bits are not actionable
        s.window_occluded = true;
        assert!(s.is_fully_idle());

        // Pending HUD click-through update MUST keep timer awake
        s.hud_clickthrough_dirty = true;
        assert!(!s.is_fully_idle());
        s.hud_clickthrough_dirty = false;
        assert!(s.is_fully_idle());
    }

    #[test]
    fn slow_housekeeping_deadlines_do_not_require_60hz_tick() {
        let mut s = test_ctrl();
        s.window_visible = true;
        s.window_occluded = false;
        let now = Instant::now();
        s.last_save = now;

        // Debounced config save uses single-shot housekeeping timer, NOT 60 Hz tick
        s.config_dirty = true;
        assert!(!s.needs_60hz_tick(), "config_dirty must not spin 60 Hz timer");
        let wait = s.next_housekeeping_deadline(now).expect("must report config save deadline");
        assert!(wait <= Duration::from_millis(600) && wait >= Duration::from_millis(500));
        assert!(!s.is_fully_idle());
        s.config_dirty = false;

        // Active toast uses single-shot housekeeping timer, NOT 60 Hz tick
        s.toasts.push(ToastEntry {
            id: 1,
            text: "Saved".into(),
            tone: ToastTone::Green,
            action_label: String::new(),
            action: ToastActionKind::None,
            until: now + Duration::from_secs(3),
        });
        assert!(!s.needs_60hz_tick(), "toasts must not spin 60 Hz timer");
        let twait = s.next_housekeeping_deadline(now).expect("must report toast expiry deadline");
        assert!(twait <= Duration::from_secs(3) && twait >= Duration::from_millis(2500));
        s.toasts.clear();

        // Reconnect backoff wait uses single-shot housekeeping timer, NOT 60 Hz tick
        s.engine_state = EngineState::Reconnecting;
        s.reconnect.begin(now);
        assert!(!s.needs_60hz_tick(), "reconnect backoff wait must not spin 60 Hz timer");
        let rwait = s.next_housekeeping_deadline(now).expect("must report reconnect retry deadline");
        assert!(rwait <= ReconnectState::BACKOFF && rwait >= Duration::from_millis(1800));
        s.reconnect = ReconnectState::default();
        s.engine_state = EngineState::Stopped;

        // Test Lab playing flag keeps 60 Hz tick awake for one cleanup tick even after player finishes
        s.lab.playing_wet = true;
        assert!(s.needs_60hz_tick(), "playing_wet must trigger final cleanup tick");
        s.lab.playing_wet = false;
        s.lab.playing_dry = true;
        assert!(s.needs_60hz_tick(), "playing_dry must trigger final cleanup tick");
        s.lab.playing_dry = false;
        assert!(!s.needs_60hz_tick());
    }
}
