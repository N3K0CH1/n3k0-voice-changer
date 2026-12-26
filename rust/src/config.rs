//! Presets, parameter metadata, share codes, migrations, and persistent settings (v4.0.0).
//! 100% schema-compatible with N3K0 Voice Changer v3.x `config.json`.

use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const APP_NAME: &str = "N3K0 Voice Changer";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const IS_WIN: bool = cfg!(target_os = "windows");

pub const MIN_FULL_WIDTH: i32 = 1120;
pub const MAX_WINDOW_WIDTH: i32 = 4096;
pub const MIN_WINDOW_HEIGHT: i32 = 680;
pub const MAX_WINDOW_HEIGHT: i32 = 2160;
const MAX_CONFIG_BYTES: u64 = 8 * 1024 * 1024; // 8 MiB safety cap on config.json reads

pub const PITCH_OFF: i32 = 0;
pub const PITCH_FIXED: i32 = 1;
pub const PITCH_AUTO: i32 = 2;

pub const MODE_FEM: i32 = 0;
pub const MODE_MASC: i32 = 1;

pub const DENOISE_BARK: i32 = 0;
pub const DENOISE_GTCRN: i32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum VoiceMode {
    #[default]
    Feminine = 0,
    Masculine = 1,
}

impl VoiceMode {
    pub const fn from_i32(v: i32) -> Self {
        if v == MODE_MASC {
            Self::Masculine
        } else {
            Self::Feminine
        }
    }

    pub const fn as_i32(self) -> i32 {
        self as i32
    }

    pub const fn key_str(self) -> &'static str {
        match self {
            Self::Feminine => "0",
            Self::Masculine => "1",
        }
    }

    pub const fn toggled(self) -> Self {
        match self {
            Self::Feminine => Self::Masculine,
            Self::Masculine => Self::Feminine,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum PitchMode {
    Off = 0,
    Fixed = 1,
    #[default]
    Auto = 2,
}

impl PitchMode {
    pub const fn from_i32(v: i32) -> Self {
        match v {
            0 => Self::Off,
            1 => Self::Fixed,
            _ => Self::Auto,
        }
    }

    pub const fn as_i32(self) -> i32 {
        self as i32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum DenoiseMode {
    #[default]
    Bark = 0,
    Gtcrn = 1,
}

impl DenoiseMode {
    pub const fn from_i32(v: i32) -> Self {
        if v == DENOISE_GTCRN {
            Self::Gtcrn
        } else {
            Self::Bark
        }
    }

    pub const fn as_i32(self) -> i32 {
        self as i32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum EngineMode {
    #[default]
    PureDsp = 0,
    Hybrid = 1,
    Persona = 2,
}

impl EngineMode {
    pub const fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::Hybrid,
            2 => Self::Persona,
            _ => Self::PureDsp,
        }
    }

    pub const fn as_i32(self) -> i32 {
        self as i32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum Workspace {
    #[default]
    Stage = 0,
    Studio = 1,
    Persona = 2,
    Coach = 3,
    TestLab = 4,
    System = 5,
}

impl Workspace {
    pub const fn from_i32(v: i32) -> Option<Self> {
        match v {
            0 => Some(Self::Stage),
            1 => Some(Self::Studio),
            2 => Some(Self::Persona),
            3 => Some(Self::Coach),
            4 => Some(Self::TestLab),
            5 => Some(Self::System),
            _ => None,
        }
    }

    pub const fn from_i32_clamped(v: i32) -> Self {
        match v {
            1 => Self::Studio,
            2 => Self::Persona,
            3 => Self::Coach,
            4 => Self::TestLab,
            5.. => Self::System,
            _ => Self::Stage,
        }
    }

    pub const fn as_i32(self) -> i32 {
        self as i32
    }
}

/// Typed per-voice-mode profile snapshot (100% wire-compatible with v3/v4 `mode_profiles` JSON).
#[derive(Debug, Clone, PartialEq)]
pub struct ModeProfile {
    pub preset: Option<String>,
    pub pitch_mode: Option<PitchMode>,
    pub auto_formant: Option<bool>,
    pub auto_cep: Option<bool>,
    pub params: BTreeMap<String, f64>,
}

impl ModeProfile {
    pub fn capture(cfg: &AppConfig) -> Self {
        let mut params = BTreeMap::new();
        for &pk in PRESET_KEYS {
            params.insert(pk.to_string(), cfg.get_param(pk));
        }
        Self {
            preset: Some(cfg.preset.clone()),
            pitch_mode: Some(cfg.pitch_mode_enum()),
            auto_formant: Some(cfg.auto_formant),
            auto_cep: Some(cfg.auto_cep),
            params,
        }
    }

    pub fn from_json(val: &Value) -> Option<Self> {
        let Value::Object(obj) = val else {
            return None;
        };
        let preset = obj.get("preset").and_then(|v| v.as_str()).map(ToString::to_string);
        let pitch_mode = obj
            .get("pitch_mode")
            .and_then(|v| v.as_i64())
            .map(|pm| PitchMode::from_i32((pm as i32).clamp(0, 2)));
        let auto_formant = obj.get("auto_formant").and_then(|v| v.as_bool());
        let auto_cep = obj.get("auto_cep").and_then(|v| v.as_bool());
        let mut params = BTreeMap::new();
        for &pk in PRESET_KEYS {
            if let Some(fv) = obj.get(pk).and_then(|v| v.as_f64()).filter(|x| x.is_finite()) {
                params.insert(pk.to_string(), fv);
            }
        }
        Some(Self {
            preset,
            pitch_mode,
            auto_formant,
            auto_cep,
            params,
        })
    }

    pub fn to_json(&self) -> Value {
        let mut snap = Map::new();
        if let Some(ref p) = self.preset {
            snap.insert("preset".into(), Value::String(p.clone()));
        }
        if let Some(pm) = self.pitch_mode {
            snap.insert("pitch_mode".into(), Value::from(pm.as_i32()));
        }
        if let Some(af) = self.auto_formant {
            snap.insert("auto_formant".into(), Value::Bool(af));
        }
        if let Some(ac) = self.auto_cep {
            snap.insert("auto_cep".into(), Value::Bool(ac));
        }
        for (k, v) in &self.params {
            snap.insert(k.clone(), Value::from(*v));
        }
        Value::Object(snap)
    }

    pub fn apply_to(&self, cfg: &mut AppConfig) {
        if let Some(ref pn) = self.preset {
            cfg.preset = pn.clone();
        }
        if let Some(pm) = self.pitch_mode {
            cfg.pitch_mode = pm.as_i32();
        }
        if let Some(af) = self.auto_formant {
            cfg.auto_formant = af;
        }
        if let Some(ac) = self.auto_cep {
            cfg.auto_cep = ac;
        }
        for (pk, fv) in &self.params {
            cfg.set_param(pk, *fv);
        }
    }
}

pub const RVC_VEC_FILENAME: &str = "vec-768-layer-12.onnx";
pub const RVC_FCPE_FILENAME: &str = "fcpe.onnx";

pub struct RvcBaseDownload {
    pub filename: &'static str,
    pub url: &'static str,
    pub desc: &'static str,
    pub sha256: &'static str,
    pub min_bytes: u64,
}

pub const RVC_BASE_DOWNLOADS: &[RvcBaseDownload] = &[
    RvcBaseDownload {
        filename: RVC_VEC_FILENAME,
        url: "https://huggingface.co/ozada/onnx_rvc/resolve/73aba2944d5e02d7b64b99cb9fb6efb6d0ad0eea/vec-768-layer-12.onnx",
        desc: "ContentVec v2 speech encoder (~378 MB, MIT)",
        sha256: "b3886e7dff1495cda514f94f4680a7b1261e05d6929f5c764cdb17934b413c2a",
        min_bytes: 100_000_000,
    },
    RvcBaseDownload {
        filename: RVC_FCPE_FILENAME,
        url: "https://huggingface.co/Scicom-intl/fcpe-onnx/resolve/11b6e6f968224227acd682cee8397ebe5b1821e5/fcpe.onnx",
        desc: "Optional FCPE pitch extractor (~48 MB, MIT — SwiftF0 is already bundled!)",
        sha256: "1a36aeb24b8695dce42fb18c432deb2ca9cd46567afb1a12e0e16301d524b925",
        min_bytes: 10_000_000,
    },
];

pub const WIN_VIRTUAL_SINKS: &[(&str, &str, &str)] = &[
    ("cable input", "cable output", "CABLE Output (VB-Audio Virtual Cable)"),
    ("virtual speaker", "virtual microphone", "Virtual Microphone (Virtual Audio Driver)"),
    ("virtual drivers", "virtual microphone", "Virtual Microphone (Virtual Audio Driver)"),
    ("virtual audio driver", "virtual mic driver", "Virtual Mic Driver (Virtual Audio Driver)"),
];

pub const DEFAULT_VIRTUAL_SINK: &str = "N3K0_VoiceChanger_Sink";
pub const DEFAULT_VIRTUAL_MIC: &str = "N3K0_VoiceChanger_Mic";
pub const DEFAULT_ECHO_MIC: &str = "N3K0_VoiceChanger_AEC";

pub fn virtual_prefix() -> String {
    env::var("N3K0_VIRTUAL_PREFIX")
        .unwrap_or_default()
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .skip_while(|&c| c == '-')
        .take(48)
        .collect()
}

pub fn virtual_sink() -> String {
    let vp = virtual_prefix();
    if vp.is_empty() { DEFAULT_VIRTUAL_SINK.to_string() } else { format!("{vp}_Sink") }
}

pub fn virtual_sink_desc() -> String {
    let vp = virtual_prefix();
    if vp.is_empty() {
        "N3K0 Voice Changer (internal - do not select)".to_string()
    } else {
        format!("{vp} (internal - do not select)")
    }
}

pub fn virtual_mic() -> String {
    let vp = virtual_prefix();
    if vp.is_empty() { DEFAULT_VIRTUAL_MIC.to_string() } else { format!("{vp}_Mic") }
}

pub fn virtual_mic_desc() -> String {
    if IS_WIN {
        "CABLE Output (VB-Audio Virtual Cable)".to_string()
    } else {
        let vp = virtual_prefix();
        if vp.is_empty() { "N3K0 Voice Changer Mic".to_string() } else { format!("{vp} Mic") }
    }
}

pub fn echo_mic() -> String {
    let vp = virtual_prefix();
    if vp.is_empty() { DEFAULT_ECHO_MIC.to_string() } else { format!("{vp}_AEC") }
}

pub fn echo_mic_desc() -> String {
    let vp = virtual_prefix();
    if vp.is_empty() {
        "N3K0 Echo-Cancelled Mic (internal - do not select)".to_string()
    } else {
        format!("{vp} AEC (internal - do not select)")
    }
}

pub fn pw_cap_node() -> String {
    let vp = virtual_prefix();
    if vp.is_empty() { "n3k0_mic_capture".to_string() } else { format!("{vp}_mic_capture") }
}

pub fn pw_out_node() -> String {
    let vp = virtual_prefix();
    if vp.is_empty() { "n3k0_processed_voice".to_string() } else { format!("{vp}_processed_voice") }
}

pub fn pw_mon_node() -> String {
    let vp = virtual_prefix();
    if vp.is_empty() { "n3k0_voice_monitor".to_string() } else { format!("{vp}_voice_monitor") }
}

pub fn all_virtual_sinks() -> HashSet<String> {
    HashSet::from([DEFAULT_VIRTUAL_SINK.to_string(), virtual_sink()])
}

pub fn all_virtual_sources() -> HashSet<String> {
    let vs = virtual_sink();
    HashSet::from([
        DEFAULT_VIRTUAL_MIC.to_string(),
        virtual_mic(),
        DEFAULT_ECHO_MIC.to_string(),
        echo_mic(),
        format!("{DEFAULT_VIRTUAL_SINK}.monitor"),
        format!("{vs}.monitor"),
    ])
}

pub fn all_virtual_names() -> HashSet<String> {
    let mut s = all_virtual_sinks();
    s.extend(all_virtual_sources());
    s
}

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub root_dir: PathBuf,
    pub assets_dir: PathBuf,
    pub config_dir: PathBuf,
    pub config_path: PathBuf,
    pub lock_path: PathBuf,
    pub echo_conf_path: PathBuf,
    pub record_dir: PathBuf,
    pub rvc_models_dir: PathBuf,
    pub rvc_voices_dir: PathBuf,
}

fn home_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(p) = env::var("USERPROFILE") {
            if !p.trim().is_empty() {
                return PathBuf::from(p);
            }
        }
    }
    env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn default_music_dir() -> PathBuf {
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(m) = env::var("XDG_MUSIC_DIR") {
            let trimmed = m.trim();
            if !trimmed.is_empty() {
                let expanded = trimmed.replace("$HOME", &home_dir().to_string_lossy());
                return PathBuf::from(expanded);
            }
        }
        let xdg_cfg = env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join(".config"));
        let uds = xdg_cfg.join("user-dirs.dirs");
        if let Ok(txt) = fs::read_to_string(&uds) {
            for ln in txt.lines() {
                let l = ln.trim();
                if let Some(rest) = l.strip_prefix("XDG_MUSIC_DIR=") {
                    let val = rest.trim().trim_matches('"');
                    if !val.is_empty() {
                        let expanded = val.replace("$HOME", &home_dir().to_string_lossy());
                        return PathBuf::from(expanded);
                    }
                }
            }
        }
    }
    home_dir().join("Music")
}

pub fn find_root_dir() -> PathBuf {
    if let Ok(v) = env::var("N3K0_APP_DIR") {
        let p = PathBuf::from(v.trim());
        if p.join("assets").is_dir() {
            return p;
        }
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            for cand in [
                dir.to_path_buf(),
                dir.join(".."),
                dir.join("../.."),
                dir.join("../share/n3k0-voice-changer"),
            ] {
                if cand.join("assets/models").is_dir() {
                    return cand.canonicalize().unwrap_or(cand);
                }
            }
        }
    }
    if let Ok(cwd) = env::current_dir() {
        if cwd.join("assets/models").is_dir() {
            return cwd;
        }
    }
    #[cfg(debug_assertions)]
    {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    }
    #[cfg(not(debug_assertions))]
    {
        env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

impl AppPaths {
    pub fn resolve() -> Self {
        let root_dir = find_root_dir();
        let assets_dir = root_dir.join("assets");
        let config_dir = if IS_WIN {
            env::var("APPDATA")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home_dir().join("AppData").join("Roaming"))
                .join("n3k0-voice-changer")
        } else {
            env::var("XDG_CONFIG_HOME")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home_dir().join(".config"))
                .join("n3k0-voice-changer")
        };
        let vp = virtual_prefix();
        let echo_name = if vp.is_empty() {
            "echo-cancel.conf".to_string()
        } else {
            format!("echo-cancel-{vp}.conf")
        };
        let rvc_models_dir = if IS_WIN {
            config_dir.join("models").join("rvc")
        } else {
            env::var("XDG_DATA_HOME")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home_dir().join(".local").join("share"))
                .join("n3k0-voice-changer")
                .join("models")
                .join("rvc")
        };
        let rvc_voices_dir = rvc_models_dir.join("voices");
        let record_dir = default_music_dir().join("N3K0 Voice Changer");
        Self {
            root_dir,
            assets_dir,
            config_path: config_dir.join("config.json"),
            lock_path: config_dir.join("instance.lock"),
            echo_conf_path: config_dir.join(echo_name),
            config_dir,
            record_dir,
            rvc_models_dir,
            rvc_voices_dir,
        }
    }

    pub fn with_override_dir(base: &Path) -> Self {
        let root_dir = find_root_dir();
        let assets_dir = root_dir.join("assets");
        let config_dir = base.to_path_buf();
        Self {
            root_dir,
            assets_dir,
            config_path: config_dir.join("config.json"),
            lock_path: config_dir.join("instance.lock"),
            echo_conf_path: config_dir.join("echo-cancel.conf"),
            record_dir: config_dir.join("recordings"),
            rvc_models_dir: config_dir.join("models").join("rvc"),
            rvc_voices_dir: config_dir.join("models").join("rvc").join("voices"),
            config_dir,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ParamMeta {
    pub key: &'static str,
    pub title: &'static str,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub unit: &'static str,
    pub origin: Option<f64>,
}

pub const PARAMS: &[ParamMeta] = &[
    ParamMeta { key: "formant", title: "Timbre", min: 0.75, max: 1.40, step: 0.01, unit: "x", origin: Some(1.0) },
    ParamMeta { key: "target_hz", title: "Target pitch", min: 85.0, max: 260.0, step: 1.0, unit: "Hz", origin: None },
    ParamMeta { key: "pitch_st", title: "Pitch shift", min: -12.0, max: 12.0, step: 0.1, unit: "st", origin: Some(0.0) },
    ParamMeta { key: "max_st", title: "Max auto shift", min: 0.0, max: 12.0, step: 0.5, unit: "st", origin: None },
    ParamMeta { key: "body", title: "Chest / body", min: -10.0, max: 6.0, step: 0.5, unit: "dB", origin: Some(0.0) },
    ParamMeta { key: "eq_pres", title: "Presence", min: -6.0, max: 6.0, step: 0.5, unit: "dB", origin: Some(0.0) },
    ParamMeta { key: "eq_sib", title: "De-Esser / Sibilance", min: -8.0, max: 3.0, step: 0.5, unit: "dB", origin: Some(0.0) },
    ParamMeta { key: "eq_air", title: "Air", min: -6.0, max: 6.0, step: 0.5, unit: "dB", origin: Some(0.0) },
    ParamMeta { key: "comp", title: "Smoothing", min: 0.0, max: 1.0, step: 0.01, unit: "%", origin: None },
    ParamMeta { key: "gate", title: "Noise gate", min: -80.0, max: -25.0, step: 1.0, unit: "dB", origin: None },
    ParamMeta { key: "input_gain", title: "Mic gain", min: -12.0, max: 18.0, step: 0.5, unit: "dB", origin: Some(0.0) },
    ParamMeta { key: "makeup", title: "Output gain", min: -12.0, max: 12.0, step: 0.5, unit: "dB", origin: Some(0.0) },
    ParamMeta { key: "wet", title: "Effect mix", min: 0.0, max: 1.0, step: 0.05, unit: "%", origin: None },
    ParamMeta { key: "mon_gain", title: "Monitor volume", min: -30.0, max: 6.0, step: 0.5, unit: "dB", origin: Some(0.0) },
    ParamMeta { key: "intonation", title: "Livelier melody", min: 0.60, max: 1.60, step: 0.01, unit: "x", origin: Some(1.0) },
    ParamMeta { key: "warp", title: "Female resonance shape", min: 0.0, max: 1.5, step: 0.05, unit: "%", origin: None },
    ParamMeta { key: "light", title: "Lighter voice weight", min: 0.0, max: 1.0, step: 0.05, unit: "%", origin: None },
    ParamMeta { key: "breath", title: "Breathiness", min: 0.0, max: 1.0, step: 0.05, unit: "%", origin: None },
    ParamMeta { key: "fric", title: "Brighter s-sounds", min: 0.80, max: 1.20, step: 0.01, unit: "x", origin: Some(1.0) },
    ParamMeta { key: "denoise", title: "Pre-denoiser", min: 0.0, max: 1.0, step: 0.05, unit: "%", origin: None },
    ParamMeta { key: "hnm", title: "High-band clarity (HNM)", min: 0.0, max: 1.0, step: 0.05, unit: "%", origin: None },
];

pub const PRESET_KEYS: &[&str] = &[
    "formant", "target_hz", "pitch_st", "max_st", "body", "eq_pres", "eq_sib", "eq_air",
    "comp", "intonation", "warp", "light", "breath", "fric",
];

pub fn param_meta(key: &str) -> Option<&'static ParamMeta> {
    PARAMS.iter().find(|p| p.key == key)
}

pub fn format_param(key: &str, value: f64) -> String {
    match key {
        "formant" | "intonation" | "fric" => format!("{value:.2}×"),
        "target_hz" => format!("{value:.0} Hz"),
        "pitch_st" => format!("{value:+.1} st"),
        "max_st" => format!("{value:.1} st"),
        "body" | "eq_pres" | "eq_sib" | "eq_air" | "input_gain" | "makeup" | "mon_gain" => {
            format!("{value:+.1} dB")
        }
        "gate" => format!("{value:.0} dB"),
        "comp" | "wet" | "warp" | "light" | "breath" | "denoise" | "hnm" => {
            format!("{:.0}%", value * 100.0)
        }
        _ => format!("{value:.2}"),
    }
}

/// Parses user-typed inline slider values (stripping units like `%`, `×`, `x`, `dB`, `Hz`, `st`).
/// Percent-formatted parameters accept `0..=150` (as percent) and convert to `0.0..=1.5`.
pub fn parse_param_text(key: &str, raw: &str) -> Option<f64> {
    let mut s = raw.trim().replace('×', "").replace('−', "-").replace(',', ".");
    for suffix in ["dB", "db", "DB", "Hz", "hz", "HZ", "st", "ST", "ms", "MS", "%", "x", "X"] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped.trim().to_string();
        }
    }
    let val: f64 = s.parse().ok()?;
    if !val.is_finite() {
        return None;
    }
    let is_pct = matches!(
        key,
        "comp"
            | "wet"
            | "warp"
            | "light"
            | "breath"
            | "denoise"
            | "hnm"
            | "rvc_index_rate"
            | "rvc_rms_mix"
            | "rvc_morph"
            | "hud_opacity"
    );
    if is_pct {
        // Accept either percentage (e.g. "50" or "50%") or raw fraction if <= 1.5 with a decimal
        if raw.contains('%') || val > 1.5 || !s.contains('.') {
            Some(val / 100.0)
        } else {
            Some(val)
        }
    } else {
        Some(val)
    }
}

#[derive(Debug, Clone)]
pub struct PresetDef {
    pub name: &'static str,
    pub desc: &'static str,
    pub intensity: i32,
    pub values: [(&'static str, f64); 14],
}

pub const FEM_PRESETS: &[PresetDef] = &[
    PresetDef {
        name: "Light",
        desc: "Soft and androgynous",
        intensity: 1,
        values: [
            ("formant", 1.13), ("target_hz", 165.0), ("pitch_st", 4.0), ("max_st", 6.0),
            ("body", -2.0), ("eq_pres", 1.0), ("eq_sib", 0.0), ("eq_air", 1.0),
            ("comp", 0.25), ("intonation", 1.15), ("warp", 0.50), ("light", 0.25),
            ("breath", 0.25), ("fric", 1.00),
        ],
    },
    PresetDef {
        name: "Medium",
        desc: "Natural feminine voice",
        intensity: 2,
        values: [
            ("formant", 1.19), ("target_hz", 185.0), ("pitch_st", 6.0), ("max_st", 8.0),
            ("body", -3.0), ("eq_pres", 1.5), ("eq_sib", -0.5), ("eq_air", 1.5),
            ("comp", 0.28), ("intonation", 1.25), ("warp", 0.50), ("light", 0.30),
            ("breath", 0.30), ("fric", 1.00),
        ],
    },
    PresetDef {
        name: "Strong",
        desc: "Clearly female and bright",
        intensity: 3,
        values: [
            ("formant", 1.25), ("target_hz", 205.0), ("pitch_st", 8.0), ("max_st", 10.0),
            ("body", -4.0), ("eq_pres", 2.0), ("eq_sib", -1.0), ("eq_air", 2.0),
            ("comp", 0.32), ("intonation", 1.30), ("warp", 0.50), ("light", 0.35),
            ("breath", 0.40), ("fric", 1.03),
        ],
    },
];

pub const MASC_PRESETS: &[PresetDef] = &[
    PresetDef {
        name: "Light",
        desc: "Warm and androgynous",
        intensity: 1,
        values: [
            ("formant", 0.88), ("target_hz", 130.0), ("pitch_st", -4.0), ("max_st", 7.0),
            ("body", 2.0), ("eq_pres", 0.5), ("eq_sib", -1.0), ("eq_air", -1.0),
            ("comp", 0.28), ("intonation", 0.88), ("warp", 0.50), ("light", 0.25),
            ("breath", 0.00), ("fric", 0.95),
        ],
    },
    PresetDef {
        name: "Medium",
        desc: "Natural masculine voice",
        intensity: 2,
        values: [
            ("formant", 0.81), ("target_hz", 110.0), ("pitch_st", -7.0), ("max_st", 9.0),
            ("body", 3.0), ("eq_pres", 0.5), ("eq_sib", -1.5), ("eq_air", -2.0),
            ("comp", 0.30), ("intonation", 0.78), ("warp", 0.50), ("light", 0.35),
            ("breath", 0.00), ("fric", 0.91),
        ],
    },
    PresetDef {
        name: "Strong",
        desc: "Deep and clearly male",
        intensity: 3,
        values: [
            ("formant", 0.79), ("target_hz", 96.0), ("pitch_st", -9.0), ("max_st", 11.0),
            ("body", 3.5), ("eq_pres", 0.0), ("eq_sib", -2.0), ("eq_air", -2.5),
            ("comp", 0.32), ("intonation", 0.70), ("warp", 0.50), ("light", 0.45),
            ("breath", 0.00), ("fric", 0.88),
        ],
    },
];

pub fn presets_for(voice_mode: i32) -> &'static [PresetDef] {
    if voice_mode == MODE_MASC { MASC_PRESETS } else { FEM_PRESETS }
}

pub fn preset_by_name(voice_mode: i32, name: &str) -> &'static PresetDef {
    let list = presets_for(voice_mode);
    list.iter().find(|p| p.name.eq_ignore_ascii_case(name)).unwrap_or(&list[1])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoachSession {
    pub date: String,
    pub goal: String,
    pub in_zone_pct: f64,
    pub avg_f0: f64,
    pub avg_vtl: f64,
    pub seconds: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PersonaProfile {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rvc_pitch_st: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rvc_protect: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rvc_index_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rvc_rms_mix: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rvc_target_hz: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rvc_auto_pitch: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rvc_index_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rvc_sid: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub config_version: i32,
    pub voice_mode: i32,
    pub preset: String,
    pub mode_profiles: BTreeMap<String, Value>,
    pub custom_presets: BTreeMap<String, BTreeMap<String, BTreeMap<String, f64>>>,
    pub persona_profiles: BTreeMap<String, PersonaProfile>,
    pub pitch_mode: i32,
    pub auto_formant: bool,
    pub auto_cep: bool,
    pub neural_polish: bool,
    pub auto_gate: bool,
    pub auto_level: bool,
    pub denoise: f64,
    pub denoise_mode: i32,
    pub hnm: f64,
    pub input_device: String,
    pub monitor_device: String,
    pub mon_enable: bool,
    pub mon_gain: f64,
    pub low_latency: bool,
    pub echo_cancel: bool,
    pub set_default_mic: bool,
    pub prev_default_source: String,
    pub autostart: bool,
    pub tray: bool,
    pub close_to_tray: bool,
    pub compact_mode: bool,
    pub simple_mode: bool,
    pub reduced_motion: bool,
    pub first_run_done: bool,
    pub last_workspace: i32,
    pub theme_name: String,
    #[serde(default = "default_surface_theme")]
    pub surface_theme: String,
    #[serde(default = "default_energy_spectrum")]
    pub energy_spectrum: String,
    #[serde(default)]
    pub high_contrast: bool,
    #[serde(default = "default_glow_intensity")]
    pub glow_intensity: String,
    #[serde(default)]
    pub compact_density: bool,
    #[serde(default = "default_true")]
    pub frameless_chrome: bool,
    #[serde(default)]
    pub horizon_compact: bool,
    #[serde(default = "default_true")]
    pub coach_sky_visible: bool,
    pub custom_accent_fem: String,
    pub custom_accent_masc: String,
    pub hud_opacity: f64,
    pub hud_clickthrough: bool,
    pub hud_visible: bool,
    pub hud_pos: Vec<i32>,
    pub full_width: i32,
    #[serde(default)]
    pub window_w: i32,
    #[serde(default)]
    pub window_h: i32,
    #[serde(default)]
    pub window_x: Option<i32>,
    #[serde(default)]
    pub window_y: Option<i32>,
    #[serde(default)]
    pub window_maximized: bool,
    pub global_hotkeys: bool,
    pub hotkeys: BTreeMap<String, String>,
    pub osc_enable: bool,
    pub osc_port: u16,
    pub ws_enable: bool,
    pub ws_port: u16,
    pub app_profiles: BTreeMap<String, String>,
    pub record_seconds: i32,
    pub coach_history: Vec<CoachSession>,
    pub language: String,
    pub rvc_enable: bool,
    pub rvc_voice_path: String,
    pub rvc_voice2_path: String,
    pub rvc_index_path: String,
    pub rvc_pitch_st: f64,
    pub rvc_auto_pitch: bool,
    pub rvc_target_hz: f64,
    pub rvc_protect: f64,
    pub rvc_index_rate: f64,
    pub rvc_rms_mix: f64,
    pub rvc_morph: f64,
    pub rvc_chunk_ms: i32,
    pub rvc_ep: i32,
    pub rvc_sid: i32,
    pub f0_est: f64,
    pub timbre_est: f64,
    pub h12_est: Option<f64>,
    pub profile_conf: f64,
    pub gate: f64,
    pub input_gain: f64,
    pub makeup: f64,
    pub wet: f64,
    pub formant: f64,
    pub target_hz: f64,
    pub pitch_st: f64,
    pub max_st: f64,
    pub body: f64,
    pub eq_pres: f64,
    pub eq_sib: f64,
    pub eq_air: f64,
    pub comp: f64,
    pub intonation: f64,
    pub warp: f64,
    pub light: f64,
    pub breath: f64,
    pub fric: f64,
}

impl Default for AppConfig {
    fn default() -> Self {
        let mut hotkeys = BTreeMap::new();
        for (k, v) in [
            ("toggle_live", "Ctrl+Alt+Space"),
            ("bypass", "Ctrl+Alt+B"),
            ("monitor", "Ctrl+Alt+M"),
            ("mode", "Ctrl+Alt+G"),
            ("preset_1", "Ctrl+Alt+1"),
            ("preset_2", "Ctrl+Alt+2"),
            ("preset_3", "Ctrl+Alt+3"),
            ("persona", "Ctrl+Alt+P"),
            ("mute", "Ctrl+Alt+U"),
        ] {
            hotkeys.insert(k.to_string(), v.to_string());
        }
        Self {
            config_version: 6,
            voice_mode: MODE_FEM,
            preset: "Medium".to_string(),
            mode_profiles: BTreeMap::new(),
            custom_presets: BTreeMap::new(),
            persona_profiles: BTreeMap::new(),
            pitch_mode: PITCH_AUTO,
            auto_formant: true,
            auto_cep: false,
            neural_polish: false,
            auto_gate: true,
            auto_level: true,
            denoise: 0.0,
            denoise_mode: DENOISE_BARK,
            hnm: 1.0,
            input_device: String::new(),
            monitor_device: String::new(),
            mon_enable: false,
            mon_gain: -8.0,
            low_latency: false,
            echo_cancel: false,
            set_default_mic: false,
            prev_default_source: String::new(),
            autostart: false,
            tray: true,
            close_to_tray: false,
            compact_mode: false,
            simple_mode: false,
            reduced_motion: false,
            first_run_done: false,
            last_workspace: 0,
            theme_name: "auto".to_string(),
            surface_theme: "obsidian".to_string(),
            energy_spectrum: "auto".to_string(),
            high_contrast: false,
            glow_intensity: "vivid".to_string(),
            compact_density: false,
            frameless_chrome: true,
            horizon_compact: false,
            coach_sky_visible: true,
            custom_accent_fem: "#8b5cf6".to_string(),
            custom_accent_masc: "#2563eb".to_string(),
            hud_opacity: 0.92,
            hud_clickthrough: false,
            hud_visible: false,
            hud_pos: Vec::new(),
            full_width: 1180,
            window_w: 0,
            window_h: 0,
            window_x: None,
            window_y: None,
            window_maximized: false,
            global_hotkeys: false,
            hotkeys,
            osc_enable: false,
            osc_port: 9001,
            ws_enable: false,
            ws_port: 18730,
            app_profiles: BTreeMap::new(),
            record_seconds: 8,
            coach_history: Vec::new(),
            language: "en".to_string(),
            rvc_enable: false,
            rvc_voice_path: String::new(),
            rvc_voice2_path: String::new(),
            rvc_index_path: String::new(),
            rvc_pitch_st: 0.0,
            rvc_auto_pitch: false,
            rvc_target_hz: 185.0,
            rvc_protect: 0.33,
            rvc_index_rate: 0.35,
            rvc_rms_mix: 0.25,
            rvc_morph: 0.0,
            rvc_chunk_ms: 160,
            rvc_ep: 0,
            rvc_sid: 0,
            f0_est: 0.0,
            timbre_est: 0.0,
            h12_est: None,
            profile_conf: 0.0,
            gate: -55.0,
            input_gain: 0.0,
            makeup: 0.0,
            wet: 1.0,
            formant: 1.19,
            target_hz: 185.0,
            pitch_st: 6.0,
            max_st: 8.0,
            body: -3.0,
            eq_pres: 1.5,
            eq_sib: -0.5,
            eq_air: 1.5,
            comp: 0.28,
            intonation: 1.25,
            warp: 0.50,
            light: 0.30,
            breath: 0.30,
            fric: 1.00,
        }
    }
}

impl AppConfig {
    pub fn get_param(&self, key: &str) -> f64 {
        match key {
            "formant" => self.formant,
            "target_hz" => self.target_hz,
            "pitch_st" => self.pitch_st,
            "max_st" => self.max_st,
            "body" => self.body,
            "eq_pres" => self.eq_pres,
            "eq_sib" => self.eq_sib,
            "eq_air" => self.eq_air,
            "comp" => self.comp,
            "gate" => self.gate,
            "input_gain" => self.input_gain,
            "makeup" => self.makeup,
            "wet" => self.wet,
            "mon_gain" => self.mon_gain,
            "intonation" => self.intonation,
            "warp" => self.warp,
            "light" => self.light,
            "breath" => self.breath,
            "fric" => self.fric,
            "denoise" => self.denoise,
            "hnm" => self.hnm,
            _ => 0.0,
        }
    }

    pub fn set_param(&mut self, key: &str, v: f64) -> bool {
        if !v.is_finite() {
            return false;
        }
        let Some(meta) = param_meta(key) else { return false };
        let c = v.clamp(meta.min, meta.max);
        match key {
            "formant" => self.formant = c,
            "target_hz" => self.target_hz = c,
            "pitch_st" => self.pitch_st = c,
            "max_st" => self.max_st = c,
            "body" => self.body = c,
            "eq_pres" => self.eq_pres = c,
            "eq_sib" => self.eq_sib = c,
            "eq_air" => self.eq_air = c,
            "comp" => self.comp = c,
            "gate" => self.gate = c,
            "input_gain" => self.input_gain = c,
            "makeup" => self.makeup = c,
            "wet" => self.wet = c,
            "mon_gain" => self.mon_gain = c,
            "intonation" => self.intonation = c,
            "warp" => self.warp = c,
            "light" => self.light = c,
            "breath" => self.breath = c,
            "fric" => self.fric = c,
            "denoise" => self.denoise = c,
            "hnm" => self.hnm = c,
            _ => return false,
        }
        true
    }

    pub fn preset_param_snapshot(&self) -> BTreeMap<String, f64> {
        let mut m = BTreeMap::new();
        for &k in PRESET_KEYS {
            m.insert(k.to_string(), self.get_param(k));
        }
        m
    }

    pub fn apply_preset_def(&mut self, p: &PresetDef) {
        self.preset = p.name.to_string();
        for (k, v) in p.values {
            self.set_param(k, v);
        }
    }

    pub fn is_preset_modified(&self) -> bool {
        let p = preset_by_name(self.voice_mode, &self.preset);
        p.values.iter().any(|(k, v)| (self.get_param(k) - *v).abs() > 1e-3)
    }

    pub fn voice_mode_enum(&self) -> VoiceMode {
        VoiceMode::from_i32(self.voice_mode)
    }

    pub fn pitch_mode_enum(&self) -> PitchMode {
        PitchMode::from_i32(self.pitch_mode)
    }

    pub fn denoise_mode_enum(&self) -> DenoiseMode {
        DenoiseMode::from_i32(self.denoise_mode)
    }

    pub fn engine_mode(&self) -> EngineMode {
        if self.rvc_enable {
            EngineMode::Persona
        } else if self.neural_polish {
            EngineMode::Hybrid
        } else {
            EngineMode::PureDsp
        }
    }

    pub fn workspace(&self) -> Workspace {
        Workspace::from_i32_clamped(self.last_workspace)
    }

    pub fn save_mode_profile(&mut self, mode: VoiceMode) {
        let prof = ModeProfile::capture(self);
        self.mode_profiles
            .insert(mode.key_str().to_string(), prof.to_json());
    }

    pub fn load_mode_profile(&self, mode: VoiceMode) -> Option<ModeProfile> {
        self.mode_profiles
            .get(mode.key_str())
            .and_then(ModeProfile::from_json)
    }

    pub fn effective_engine_target_hz(&self) -> f64 {
        if self.rvc_enable && self.rvc_auto_pitch {
            self.rvc_target_hz
        } else {
            self.target_hz
        }
    }

    pub fn engine_param_pairs(&self, bypass: bool, mute: bool, spec_enable: bool) -> Vec<(String, f64)> {
        vec![
            ("voice_mode".into(), self.voice_mode as f64),
            ("pitch_mode".into(), self.pitch_mode as f64),
            ("auto_formant".into(), if self.auto_formant { 1.0 } else { 0.0 }),
            ("auto_cep".into(), if self.auto_cep { 1.0 } else { 0.0 }),
            ("neural_polish".into(), if self.neural_polish { 1.0 } else { 0.0 }),
            ("auto_gate".into(), if self.auto_gate { 1.0 } else { 0.0 }),
            ("auto_level".into(), if self.auto_level { 1.0 } else { 0.0 }),
            ("denoise_mode".into(), self.denoise_mode as f64),
            ("mon_enable".into(), if self.mon_enable { 1.0 } else { 0.0 }),
            ("bypass".into(), if bypass { 1.0 } else { 0.0 }),
            ("mute".into(), if mute { 1.0 } else { 0.0 }),
            ("spectrum".into(), if spec_enable { 1.0 } else { 0.0 }),
            ("rvc_enable".into(), if self.rvc_enable { 1.0 } else { 0.0 }),
            ("rvc_pitch_st".into(), self.rvc_pitch_st),
            ("rvc_protect".into(), self.rvc_protect),
            ("rvc_index_rate".into(), self.rvc_index_rate),
            ("rvc_rms_mix".into(), self.rvc_rms_mix),
            ("rvc_morph".into(), self.rvc_morph),
            ("rvc_chunk_ms".into(), self.rvc_chunk_ms as f64),
            ("rvc_ep".into(), self.rvc_ep as f64),
            ("rvc_sid".into(), self.rvc_sid as f64),
            ("rvc_auto_pitch".into(), if self.rvc_auto_pitch { 1.0 } else { 0.0 }),
            ("formant".into(), self.formant),
            ("target_hz".into(), self.effective_engine_target_hz()),
            ("pitch_st".into(), self.pitch_st),
            ("max_st".into(), self.max_st),
            ("body".into(), self.body),
            ("eq_pres".into(), self.eq_pres),
            ("eq_sib".into(), self.eq_sib),
            ("eq_air".into(), self.eq_air),
            ("comp".into(), self.comp),
            ("gate".into(), self.gate),
            ("input_gain".into(), self.input_gain),
            ("makeup".into(), self.makeup),
            ("wet".into(), self.wet),
            ("mon_gain".into(), self.mon_gain),
            ("intonation".into(), self.intonation),
            ("warp".into(), self.warp),
            ("light".into(), self.light),
            ("breath".into(), self.breath),
            ("fric".into(), self.fric),
            ("denoise".into(), self.denoise),
            ("hnm".into(), self.hnm),
        ]
    }
}

fn default_surface_theme() -> String {
    "obsidian".to_string()
}

fn default_energy_spectrum() -> String {
    "auto".to_string()
}

fn default_glow_intensity() -> String {
    "vivid".to_string()
}

fn default_true() -> bool {
    true
}

fn finite_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().filter(|x| x.is_finite()),
        _ => None,
    }
}

fn int_val(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        _ => None,
    }
}

pub fn sanitize(raw: Option<&Value>) -> AppConfig {
    let mut cfg = AppConfig::default();
    let Some(Value::Object(obj)) = raw else {
        return cfg;
    };

    let old_ver = obj
        .get("config_version")
        .and_then(int_val)
        .unwrap_or(1);

    if let Some(v) = obj.get("voice_mode").and_then(int_val) {
        cfg.voice_mode = if v == 1 { MODE_MASC } else { MODE_FEM };
    }
    if let Some(s) = obj.get("preset").and_then(|v| v.as_str()) {
        if ["Light", "Medium", "Strong"].contains(&s) {
            cfg.preset = s.to_string();
        }
    }
    if let Some(v) = obj.get("pitch_mode").and_then(int_val) {
        if (0..=2).contains(&v) {
            cfg.pitch_mode = v as i32;
        }
    }
    for (k, dst) in [
        ("auto_formant", &mut cfg.auto_formant),
        ("auto_cep", &mut cfg.auto_cep),
        ("neural_polish", &mut cfg.neural_polish),
        ("auto_gate", &mut cfg.auto_gate),
        ("auto_level", &mut cfg.auto_level),
        ("mon_enable", &mut cfg.mon_enable),
        ("low_latency", &mut cfg.low_latency),
        ("echo_cancel", &mut cfg.echo_cancel),
        ("set_default_mic", &mut cfg.set_default_mic),
        ("autostart", &mut cfg.autostart),
        ("tray", &mut cfg.tray),
        ("close_to_tray", &mut cfg.close_to_tray),
        ("compact_mode", &mut cfg.compact_mode),
        ("simple_mode", &mut cfg.simple_mode),
        ("reduced_motion", &mut cfg.reduced_motion),
        ("high_contrast", &mut cfg.high_contrast),
        ("compact_density", &mut cfg.compact_density),
        ("frameless_chrome", &mut cfg.frameless_chrome),
        ("horizon_compact", &mut cfg.horizon_compact),
        ("coach_sky_visible", &mut cfg.coach_sky_visible),
        ("first_run_done", &mut cfg.first_run_done),
        ("hud_clickthrough", &mut cfg.hud_clickthrough),
        ("hud_visible", &mut cfg.hud_visible),
        ("global_hotkeys", &mut cfg.global_hotkeys),
        ("osc_enable", &mut cfg.osc_enable),
        ("ws_enable", &mut cfg.ws_enable),
        ("rvc_enable", &mut cfg.rvc_enable),
        ("rvc_auto_pitch", &mut cfg.rvc_auto_pitch),
    ] {
        if let Some(b) = obj.get(k).and_then(|v| v.as_bool()) {
            *dst = b;
        }
    }
    for (k, dst) in [
        ("input_device", &mut cfg.input_device),
        ("monitor_device", &mut cfg.monitor_device),
        ("prev_default_source", &mut cfg.prev_default_source),
        ("theme_name", &mut cfg.theme_name),
        ("surface_theme", &mut cfg.surface_theme),
        ("energy_spectrum", &mut cfg.energy_spectrum),
        ("glow_intensity", &mut cfg.glow_intensity),
        ("custom_accent_fem", &mut cfg.custom_accent_fem),
        ("custom_accent_masc", &mut cfg.custom_accent_masc),
        ("language", &mut cfg.language),
        ("rvc_voice_path", &mut cfg.rvc_voice_path),
        ("rvc_voice2_path", &mut cfg.rvc_voice2_path),
        ("rvc_index_path", &mut cfg.rvc_index_path),
    ] {
        if let Some(s) = obj.get(k).and_then(|v| v.as_str()) {
            *dst = s.to_string();
        }
    }
    for p in PARAMS {
        if let Some(fv) = obj.get(p.key).and_then(finite_f64) {
            cfg.set_param(p.key, fv);
        }
    }
    if let Some(v) = obj.get("denoise_mode").and_then(int_val) {
        cfg.denoise_mode = if v == 1 { DENOISE_GTCRN } else { DENOISE_BARK };
    }
    if let Some(v) = obj.get("f0_est").and_then(finite_f64) {
        cfg.f0_est = v.clamp(0.0, 550.0);
    }
    if let Some(v) = obj.get("timbre_est").and_then(finite_f64) {
        cfg.timbre_est = v.clamp(0.0, 2500.0);
    }
    if let Some(v) = obj.get("h12_est") {
        if v.is_null() {
            cfg.h12_est = None;
        } else if let Some(fv) = finite_f64(v) {
            cfg.h12_est = Some(fv.clamp(-25.0, 35.0));
        }
    }
    if let Some(v) = obj.get("profile_conf").and_then(finite_f64) {
        cfg.profile_conf = v.clamp(0.0, 1.0);
    }
    if let Some(v) = obj.get("rvc_pitch_st").and_then(finite_f64) {
        cfg.rvc_pitch_st = v.clamp(-24.0, 24.0);
    }
    if let Some(v) = obj.get("rvc_target_hz").and_then(finite_f64) {
        cfg.rvc_target_hz = v.clamp(80.0, 320.0);
    }
    if let Some(v) = obj.get("rvc_protect").and_then(finite_f64) {
        cfg.rvc_protect = v.clamp(0.0, 0.5);
    }
    if let Some(v) = obj.get("rvc_index_rate").and_then(finite_f64) {
        cfg.rvc_index_rate = v.clamp(0.0, 1.0);
    }
    if let Some(v) = obj.get("rvc_rms_mix").and_then(finite_f64) {
        cfg.rvc_rms_mix = v.clamp(0.0, 1.0);
    }
    if let Some(v) = obj.get("rvc_morph").and_then(finite_f64) {
        cfg.rvc_morph = v.clamp(0.0, 1.0);
    }
    if let Some(v) = obj.get("rvc_chunk_ms").and_then(int_val) {
        cfg.rvc_chunk_ms = *[80i32, 120, 160, 240]
            .iter()
            .min_by_key(|&&x| (x as i64).abs_diff(v))
            .unwrap_or(&160);
    }
    if let Some(v) = obj.get("rvc_ep").and_then(int_val) {
        cfg.rvc_ep = if (0..=2).contains(&v) { v as i32 } else { 0 };
    }
    if let Some(v) = obj.get("rvc_sid").and_then(int_val) {
        cfg.rvc_sid = v.clamp(0, 63) as i32;
    }
    if let Some(v) = obj.get("full_width").and_then(int_val) {
        cfg.full_width = v.clamp(MIN_FULL_WIDTH as i64, MAX_WINDOW_WIDTH as i64) as i32;
    }
    if let Some(v) = obj.get("window_w").and_then(int_val) {
        if v > 0 {
            cfg.window_w = v.clamp(MIN_FULL_WIDTH as i64, MAX_WINDOW_WIDTH as i64) as i32;
        }
    }
    if let Some(v) = obj.get("window_h").and_then(int_val) {
        if v > 0 {
            cfg.window_h = v.clamp(MIN_WINDOW_HEIGHT as i64, MAX_WINDOW_HEIGHT as i64) as i32;
        }
    }
    if let Some(v) = obj.get("window_x").and_then(int_val) {
        cfg.window_x = Some(v.clamp(-8192, 16384) as i32);
    }
    if let Some(v) = obj.get("window_y").and_then(int_val) {
        cfg.window_y = Some(v.clamp(-8192, 16384) as i32);
    }
    if let Some(b) = obj.get("window_maximized").and_then(|v| v.as_bool()) {
        cfg.window_maximized = b;
    }
    if let Some(v) = obj.get("last_workspace").and_then(int_val) {
        cfg.last_workspace = v.clamp(0, 5) as i32;
    }
    if let Some(v) = obj.get("hud_opacity").and_then(finite_f64) {
        cfg.hud_opacity = v.clamp(0.45, 1.0);
    }
    if let Some(Value::Array(arr)) = obj.get("hud_pos") {
        if arr.len() == 2 {
            if let (Some(x), Some(y)) = (finite_f64(&arr[0]), finite_f64(&arr[1])) {
                cfg.hud_pos = vec![(x as i32).clamp(-8192, 16384), (y as i32).clamp(-8192, 16384)];
            }
        }
    }
    if let Some(v) = obj.get("osc_port").and_then(int_val) {
        cfg.osc_port = v.clamp(1024, 65535) as u16;
    }
    if let Some(v) = obj.get("ws_port").and_then(int_val) {
        cfg.ws_port = v.clamp(1024, 65535) as u16;
    }
    if let Some(v) = obj.get("record_seconds").and_then(int_val) {
        cfg.record_seconds = v.clamp(3, 30) as i32;
    }
    if !["auto", "midnight", "abyss", "daylight", "oled", "high_contrast", "custom"]
        .contains(&cfg.theme_name.as_str())
    {
        cfg.theme_name = "auto".to_string();
    }
    // Migrate legacy v3/v4 `theme_name` + `reduced_motion` when new Optical Kinetic keys are absent
    if obj.get("surface_theme").is_none() {
        cfg.surface_theme = match cfg.theme_name.as_str() {
            "daylight" => "porcelain",
            "oled" => "oled",
            _ => "obsidian",
        }
        .to_string();
    }
    if obj.get("high_contrast").is_none() && cfg.theme_name == "high_contrast" {
        cfg.high_contrast = true;
    }
    if obj.get("energy_spectrum").is_none() {
        cfg.energy_spectrum = if cfg.theme_name == "custom" {
            "custom"
        } else {
            "auto"
        }
        .to_string();
    }
    if cfg.energy_spectrum == "auto_vocal" {
        cfg.energy_spectrum = "auto".to_string();
    }
    if obj.get("glow_intensity").is_none() && cfg.reduced_motion {
        cfg.glow_intensity = "none".to_string();
    }
    if !["obsidian", "porcelain", "oled"].contains(&cfg.surface_theme.as_str()) {
        cfg.surface_theme = "obsidian".to_string();
    }
    if !["auto", "fem", "masc", "prism", "aurora", "ember", "mint", "mono", "custom"]
        .contains(&cfg.energy_spectrum.as_str())
    {
        cfg.energy_spectrum = "auto".to_string();
    }
    if !["none", "subtle", "vivid", "ultra"].contains(&cfg.glow_intensity.as_str()) {
        cfg.glow_intensity = "vivid".to_string();
    }
    if cfg.glow_intensity == "none" {
        cfg.reduced_motion = true;
    }
    let valid_hex = |s: &str| {
        s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
    };
    if !valid_hex(&cfg.custom_accent_fem) {
        cfg.custom_accent_fem = "#8b5cf6".to_string();
    }
    if !valid_hex(&cfg.custom_accent_masc) {
        cfg.custom_accent_masc = "#2563eb".to_string();
    }

    // Refuse self-capture virtual devices and virtual sinks as monitor target
    let vnames = all_virtual_names();
    let vsinks = all_virtual_sinks();
    if vnames.contains(&cfg.input_device)
        || (IS_WIN && WIN_VIRTUAL_SINKS.iter().any(|(_, ch, _)| cfg.input_device.to_lowercase().contains(ch)))
    {
        cfg.input_device.clear();
    }
    if vsinks.contains(&cfg.monitor_device)
        || vnames.contains(&cfg.monitor_device)
        || (IS_WIN && WIN_VIRTUAL_SINKS.iter().any(|(sh, _, _)| cfg.monitor_device.to_lowercase().contains(sh)))
    {
        cfg.monitor_device.clear();
    }
    if vnames.contains(&cfg.prev_default_source)
        || (IS_WIN
            && WIN_VIRTUAL_SINKS
                .iter()
                .any(|(_, ch, _)| cfg.prev_default_source.to_lowercase().contains(ch)))
    {
        cfg.prev_default_source.clear();
    }
    if let Some(Value::Object(hk_map)) = obj.get("hotkeys") {
        for (k, v) in hk_map.iter().take(32) {
            if let Some(vs) = v.as_str() {
                let kt = k.trim();
                let vt = vs.trim();
                if !kt.is_empty() && !vt.is_empty() {
                    cfg.hotkeys.insert(
                        kt.chars().take(32).collect(),
                        vt.chars().take(48).collect(),
                    );
                }
            }
        }
    }

    // Migrate old configs v1..v5 -> v6
    if old_ver < 4 {
        cfg.timbre_est = 0.0;
        cfg.h12_est = None;
        cfg.profile_conf = 0.0;
    }
    if old_ver < 6 && !obj.is_empty() {
        cfg.first_run_done = true;
    }
    cfg.config_version = 6;

    // Sanitize mode_profiles
    if let Some(Value::Object(mp_map)) = obj.get("mode_profiles") {
        for (mkey, val) in mp_map {
            if (mkey == "0" || mkey == "1") && val.is_object() {
                if let Value::Object(mp) = val {
                    let mut clean = Map::new();
                    if let Some(pn) = mp.get("preset").and_then(|v| v.as_str()) {
                        if ["Light", "Medium", "Strong"].contains(&pn) {
                            clean.insert("preset".into(), Value::String(pn.to_string()));
                        }
                    }
                    if let Some(pm) = mp.get("pitch_mode").and_then(int_val) {
                        if (0..=2).contains(&pm) {
                            clean.insert("pitch_mode".into(), Value::from(pm));
                        }
                    }
                    for bk in ["auto_formant", "auto_cep"] {
                        if let Some(b) = mp.get(bk).and_then(|v| v.as_bool()) {
                            clean.insert(bk.into(), Value::Bool(b));
                        }
                    }
                    for &pk in PRESET_KEYS {
                        if let (Some(fv), Some(meta)) = (mp.get(pk).and_then(finite_f64), param_meta(pk)) {
                            clean.insert(pk.into(), Value::from(fv.clamp(meta.min, meta.max)));
                        }
                    }
                    if !clean.is_empty() {
                        cfg.mode_profiles.insert(mkey.clone(), Value::Object(clean));
                    }
                }
            }
        }
    }

    // Sanitize custom_presets
    if let Some(Value::Object(cp_map)) = obj.get("custom_presets") {
        for (mkey, val) in cp_map {
            if mkey != "0" && mkey != "1" {
                continue;
            }
            let mv = if mkey == "1" { MODE_MASC } else { MODE_FEM };
            let def_med = preset_by_name(mv, "Medium");
            if let Value::Object(pmap) = val {
                let mut clean_mode = BTreeMap::new();
                for (pname, pval) in pmap.iter().take(100) {
                    let trimmed = pname.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Value::Object(pv) = pval {
                        let mut vals = BTreeMap::new();
                        let mut valid_cnt = 0usize;
                        for &(k, def_v) in &def_med.values {
                            if let (Some(fv), Some(meta)) = (pv.get(k).and_then(finite_f64), param_meta(k)) {
                                vals.insert(k.to_string(), fv.clamp(meta.min, meta.max));
                                valid_cnt += 1;
                            } else {
                                vals.insert(k.to_string(), def_v);
                            }
                        }
                        if valid_cnt > 0 {
                            let safe_name: String = trimmed.chars().take(40).collect();
                            clean_mode.insert(safe_name, vals);
                        }
                    }
                }
                if !clean_mode.is_empty() {
                    cfg.custom_presets.insert(mkey.clone(), clean_mode);
                }
            }
        }
    }

    // Sanitize persona_profiles
    if let Some(Value::Object(pp_map)) = obj.get("persona_profiles") {
        for (name, val) in pp_map.iter().take(200) {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Value::Object(ent) = val {
                let mut p = PersonaProfile::default();
                let mut any = false;
                if let Some(v) = ent.get("rvc_pitch_st").and_then(finite_f64) {
                    p.rvc_pitch_st = Some(v.clamp(-24.0, 24.0));
                    any = true;
                }
                if let Some(v) = ent.get("rvc_protect").and_then(finite_f64) {
                    p.rvc_protect = Some(v.clamp(0.0, 0.5));
                    any = true;
                }
                if let Some(v) = ent.get("rvc_index_rate").and_then(finite_f64) {
                    p.rvc_index_rate = Some(v.clamp(0.0, 1.0));
                    any = true;
                }
                if let Some(v) = ent.get("rvc_rms_mix").and_then(finite_f64) {
                    p.rvc_rms_mix = Some(v.clamp(0.0, 1.0));
                    any = true;
                }
                if let Some(v) = ent.get("rvc_target_hz").and_then(finite_f64) {
                    p.rvc_target_hz = Some(v.clamp(80.0, 320.0));
                    any = true;
                }
                if let Some(b) = ent.get("rvc_auto_pitch").and_then(|v| v.as_bool()) {
                    p.rvc_auto_pitch = Some(b);
                    any = true;
                }
                if let Some(s) = ent.get("rvc_index_path").and_then(|v| v.as_str()) {
                    p.rvc_index_path = Some(s.to_string());
                    any = true;
                }
                if let Some(v) = ent.get("rvc_sid").and_then(int_val) {
                    p.rvc_sid = Some(v.clamp(0, 63) as i32);
                    any = true;
                }
                if any {
                    let safe: String = trimmed.chars().take(120).collect();
                    cfg.persona_profiles.insert(safe, p);
                }
            }
        }
    }

    // Sanitize app_profiles
    if let Some(Value::Object(ap_map)) = obj.get("app_profiles") {
        for (k, v) in ap_map.iter().take(200) {
            if let Some(vs) = v.as_str() {
                let kt = k.trim();
                let vt = vs.trim();
                if !kt.is_empty() && !vt.is_empty() {
                    cfg.app_profiles.insert(
                        kt.chars().take(120).collect(),
                        vt.chars().take(60).collect(),
                    );
                }
            }
        }
    }

    // Sanitize coach_history
    if let Some(Value::Array(arr)) = obj.get("coach_history") {
        let start = arr.len().saturating_sub(50);
        for item in &arr[start..] {
            if let Value::Object(h) = item {
                let pct = h.get("in_zone_pct").and_then(finite_f64).unwrap_or(0.0).clamp(0.0, 100.0);
                let f0 = h.get("avg_f0").and_then(finite_f64).unwrap_or(0.0).clamp(0.0, 600.0);
                let vtl = h.get("avg_vtl").and_then(finite_f64).unwrap_or(0.0).clamp(0.0, 3000.0);
                let sec = h.get("seconds").and_then(finite_f64).unwrap_or(0.0).clamp(0.0, 86400.0) as u32;
                cfg.coach_history.push(CoachSession {
                    date: h.get("date").and_then(|v| v.as_str()).unwrap_or("").chars().take(32).collect(),
                    goal: h.get("goal").and_then(|v| v.as_str()).unwrap_or("").chars().take(40).collect(),
                    in_zone_pct: (pct * 10.0).round() / 10.0,
                    avg_f0: (f0 * 10.0).round() / 10.0,
                    avg_vtl: vtl.round(),
                    seconds: sec,
                });
            }
        }
    }

    cfg
}

pub fn load_config(paths: &AppPaths) -> AppConfig {
    let Ok(file) = fs::File::open(&paths.config_path) else {
        return AppConfig::default();
    };
    let mut bytes = Vec::new();
    if file
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || (bytes.len() as u64) > MAX_CONFIG_BYTES
    {
        return AppConfig::default();
    }
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(v) if v.is_object() => sanitize(Some(&v)),
        Ok(_) | Err(_) => {
            let bak = paths.config_path.with_extension("json.corrupt.bak");
            if !bak.exists() {
                let _ = fs::write(&bak, &bytes);
            }
            AppConfig::default()
        }
    }
}

static SAVE_CONFIG_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
static SAVE_CONFIG_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static SAVE_CONFIG_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn next_save_config_gen() -> u64 {
    SAVE_CONFIG_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1
}

/// Atomically writes `config.json` serialized across UI and background worker threads.
/// If `min_gen` is `Some(g)` and a newer save generation has already been scheduled, skips the stale write.
pub fn save_config_with_gen(
    paths: &AppPaths,
    cfg: &AppConfig,
    min_gen: Option<u64>,
) -> std::io::Result<()> {
    let lock = SAVE_CONFIG_LOCK.get_or_init(|| std::sync::Mutex::new(()));
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(g) = min_gen {
        if g < SAVE_CONFIG_GEN.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
    }
    fs::create_dir_all(&paths.config_dir)?;
    let seq = SAVE_CONFIG_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = paths
        .config_dir
        .join(format!("config.{}.{seq}.tmp", std::process::id()));
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let write_res = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(json.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, &paths.config_path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

pub fn save_config(paths: &AppPaths, cfg: &AppConfig) -> std::io::Result<()> {
    let g = next_save_config_gen();
    save_config_with_gen(paths, cfg, Some(g))
}

/// Encode a preset payload into a Discord-pasteable `n3k0://preset/...` share code.
pub fn encode_share_code(payload: &Value) -> Result<String, String> {
    let raw = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
    std::io::Write::write_all(&mut enc, &raw).map_err(|e| e.to_string())?;
    let comp = enc.finish().map_err(|e| e.to_string())?;
    Ok(format!("n3k0://preset/{}", URL_SAFE_NO_PAD.encode(comp)))
}

/// Decode a `n3k0://preset/...` share code with strict 64 KiB zip-bomb guard.
pub fn decode_share_code(code: &str) -> Option<Value> {
    let mut s = code.trim();
    if let Some(rest) = s.strip_prefix("n3k0://preset/") {
        s = rest;
    } else if let Some(rest) = s.strip_prefix("n3k0:") {
        s = rest;
    }
    if s.is_empty() || s.len() > 16384 {
        return None;
    }
    let trimmed = s.trim_end_matches('=');
    let comp = URL_SAFE_NO_PAD.decode(trimmed).ok()?;
    let dec = ZlibDecoder::new(comp.as_slice());
    let mut raw = Vec::new();
    let n = dec.take(65537).read_to_end(&mut raw).ok()?;
    if n > 65536 {
        return None;
    }
    let val: Value = serde_json::from_slice(&raw).ok()?;
    if val.is_object() { Some(val) } else { None }
}

/// Export a portable `.n3k0profile` full settings backup (stripping machine-specific IDs & local paths).
pub fn export_full_profile(path: &Path, cfg: &AppConfig) -> std::io::Result<()> {
    let mut val = serde_json::to_value(cfg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if let Value::Object(ref mut m) = val {
        for skip in [
            "input_device", "monitor_device", "prev_default_source",
            "rvc_voice_path", "rvc_voice2_path", "rvc_index_path",
        ] {
            m.remove(skip);
        }
        if let Some(Value::Object(ref mut pp)) = m.get_mut("persona_profiles") {
            for ent in pp.values_mut() {
                if let Value::Object(ref mut em) = ent {
                    em.remove("rvc_index_path");
                }
            }
        }
    }
    let bundle = serde_json::json!({
        "format": "n3k0profile",
        "version": VERSION,
        "settings": val,
    });
    let txt = serde_json::to_string_pretty(&bundle)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    fs::write(path, txt.as_bytes())
}

pub fn import_full_profile(path: &Path) -> Option<Value> {
    const MAX_BACKUP_BYTES: usize = 2 * 1024 * 1024;
    let file = fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_BACKUP_BYTES as u64 {
        return None;
    }
    let mut raw = Vec::new();
    let n = file.take((MAX_BACKUP_BYTES + 1) as u64).read_to_end(&mut raw).ok()?;
    if n > MAX_BACKUP_BYTES {
        return None;
    }
    let txt = String::from_utf8(raw).ok()?;
    let mut val: Value = serde_json::from_str(&txt).ok()?;
    let obj = val.as_object_mut()?;
    if obj.get("format")?.as_str()? != "n3k0profile" {
        return None;
    }
    let mut settings = obj.remove("settings")?;
    if let Value::Object(ref mut m) = settings {
        // Strip machine-specific device IDs, local/UNC paths, and privileged host/network settings on import!
        for skip in [
            "input_device",
            "monitor_device",
            "prev_default_source",
            "rvc_voice_path",
            "rvc_voice2_path",
            "rvc_index_path",
            "ws_enable",
            "ws_port",
            "osc_enable",
            "osc_port",
            "global_hotkeys",
            "hotkeys",
            "set_default_mic",
            "autostart",
            "tray",
            "close_to_tray",
        ] {
            m.remove(skip);
        }
        if let Some(Value::Object(ref mut pp)) = m.get_mut("persona_profiles") {
            for ent in pp.values_mut() {
                if let Value::Object(ref mut em) = ent {
                    em.remove("rvc_index_path");
                }
            }
        }
        return Some(settings);
    }
    None
}

pub fn pitch_word(hz: f64) -> &'static str {
    if hz < 100.0 { "deep male range" }
    else if hz < 135.0 { "typical male range" }
    else if hz < 165.0 { "high male / androgynous" }
    else if hz < 200.0 { "low female / androgynous" }
    else if hz < 255.0 { "typical female range" }
    else { "high female range" }
}

pub fn timbre_word(gm: f64) -> &'static str {
    if gm < 1180.0 { "very deep resonance" }
    else if gm < 1265.0 { "average male resonance" }
    else if gm < 1345.0 { "lighter / neutral resonance" }
    else if gm < 1425.0 { "feminine resonance" }
    else { "bright feminine resonance" }
}

pub fn parse_semver(tag: &str) -> Option<(u32, u32, u32, u32, String)> {
    let clean = tag.trim().trim_start_matches(['v', 'V']);
    let (core, pre) = match clean.split_once('-') {
        Some((a, b)) => (a, b),
        None => (clean, ""),
    };
    let mut it = core.split('.');
    let maj: u32 = it.next()?.parse().ok()?;
    let min: u32 = it.next()?.parse().ok()?;
    let pat: u32 = it.next()?.parse().ok()?;
    if it.next().is_some() {
        return None;
    }
    Some((maj, min, pat, if pre.is_empty() { 1 } else { 0 }, pre.to_string()))
}
