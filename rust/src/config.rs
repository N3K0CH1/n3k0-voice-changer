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

pub const MIN_COMPACT_WIDTH: i32 = 440;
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
        let preset = obj.get("preset").and_then(|v| v.as_str()).and_then(|raw| {
            ["Light", "Medium", "Strong"]
                .iter()
                .find(|&&b| b.eq_ignore_ascii_case(raw.trim()))
                .map(|&b| b.to_string())
        });
        let pitch_mode = obj
            .get("pitch_mode")
            .and_then(|v| v.as_i64())
            .filter(|&pm| (0..=2).contains(&pm))
            .map(|pm| PitchMode::from_i32(pm as i32));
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
pub const PCNSF_FILENAME: &str = "pc_nsf_hifigan_44.1k_hop512_128bin_2025.02.onnx";
pub const PCNSF_ARCHIVE_URL: &str =
    "https://github.com/openvpi/vocoders/releases/download/pc-nsf-hifigan-44.1k-hop512-128bin-2025.02/pc_nsf_hifigan_44.1k_hop512_128bin_2025.02.oudep";
pub const PCNSF_ARCHIVE_SHA256: &str =
    "ba7d43142d41f6900c8264b5662ca7125a50feb8760bb8b9615c61a8f5e6902e";
pub const PCNSF_ONNX_SHA256: &str =
    "b297c0c790dbcfe6b2123d87cc20bf8718969f91ffa3170a198c8fb53686155d";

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

pub const MEANVC2_DOWNLOADS: &[RvcBaseDownload] = &[
    RvcBaseDownload {
        filename: "content_160ms.onnx",
        url: "https://huggingface.co/moonbox-dev/MeanVC2-ONNX/resolve/efb0d9bcca3c96511e7a120d2f0f10d73d479610/int8/content_160ms.onnx",
        desc: "MeanVC2 120ms quality content encoder (int8)",
        sha256: "b0fbc32e871eb5fc8d2d5919ca0e53f7ee2840065e0990316bcc181e27203af4",
        min_bytes: 5_000_000,
    },
    RvcBaseDownload {
        filename: "content_80ms.onnx",
        url: "https://huggingface.co/moonbox-dev/MeanVC2-ONNX/resolve/efb0d9bcca3c96511e7a120d2f0f10d73d479610/int8/content_80ms.onnx",
        desc: "MeanVC2 40ms low-latency content encoder (int8)",
        sha256: "74466705219e625223b0584b5aced1fd0bdf1188149c4c09b5a9b1a029d9ff3c",
        min_bytes: 5_000_000,
    },
    RvcBaseDownload {
        filename: "dit_120ms.onnx",
        url: "https://huggingface.co/moonbox-dev/MeanVC2-ONNX/resolve/efb0d9bcca3c96511e7a120d2f0f10d73d479610/int8/dit_120ms.onnx",
        desc: "MeanVC2 120ms causal MeanFlow DiT (int8)",
        sha256: "1d2bb292220ac718efba40cf4fdf8175d330efd6273970774038b46a35682dea",
        min_bytes: 10_000_000,
    },
    RvcBaseDownload {
        filename: "dit_40ms.onnx",
        url: "https://huggingface.co/moonbox-dev/MeanVC2-ONNX/resolve/efb0d9bcca3c96511e7a120d2f0f10d73d479610/int8/dit_40ms.onnx",
        desc: "MeanVC2 40ms causal MeanFlow DiT (int8)",
        sha256: "ae5ecb1c244f2e667385a139860dfeea4b87c1abc17c3599b5cfd3b8ad8022fe",
        min_bytes: 10_000_000,
    },
    RvcBaseDownload {
        filename: "speaker.onnx",
        url: "https://huggingface.co/moonbox-dev/MeanVC2-ONNX/resolve/efb0d9bcca3c96511e7a120d2f0f10d73d479610/int8/speaker.onnx",
        desc: "MeanVC2 WavLM+ECAPA speaker encoder (int8)",
        sha256: "24764e4095c917db72078cf8490947a0d623a61e078b72dbfb8efbc8d76f2b46",
        min_bytes: 20_000_000,
    },
    RvcBaseDownload {
        filename: "vocoder.onnx",
        url: "https://huggingface.co/moonbox-dev/MeanVC2-ONNX/resolve/efb0d9bcca3c96511e7a120d2f0f10d73d479610/int8/vocoder.onnx",
        desc: "MeanVC2 Vocos neural vocoder (int8)",
        sha256: "8f1153cee321abc3e684744390f0f1c41848c9fa0038af34fc9be2ef0f4fc0f2",
        min_bytes: 2_000_000,
    },
];

pub const SEEDVC2_DOWNLOADS: &[RvcBaseDownload] = &[
    RvcBaseDownload {
        filename: "campplus.onnx",
        url: "https://huggingface.co/moonbox-dev/Seed-VC-v2-ONNX/resolve/dc7f5b75ad555dfa5a9428e62f995bbef926aa08/int8/campplus.onnx",
        desc: "Seed-VC v2 CAM++ speaker style encoder (~8 MB)",
        sha256: "19f695c405140882ec516e4f3a6622f5fbff0ef2431bb25979a33df4cbb1b3f5",
        min_bytes: 3_000_000,
    },
    RvcBaseDownload {
        filename: "regulator.onnx",
        url: "https://huggingface.co/moonbox-dev/Seed-VC-v2-ONNX/resolve/dc7f5b75ad555dfa5a9428e62f995bbef926aa08/int8/regulator.onnx",
        desc: "Seed-VC v2 length regulator (~7 MB)",
        sha256: "d506570ca0b376d57734786c967de44b9cc5c02795790a783c9e41dcfa275db8",
        min_bytes: 2_000_000,
    },
    RvcBaseDownload {
        filename: "estimator.onnx",
        url: "https://huggingface.co/moonbox-dev/Seed-VC-v2-ONNX/resolve/dc7f5b75ad555dfa5a9428e62f995bbef926aa08/int8/estimator.onnx",
        desc: "Seed-VC v2 DiT flow-matching estimator (~66 MB)",
        sha256: "6eaebaf7e153a1a9bfb89a266d7fb9629e44ba57277800f281753b369a43c4f2",
        min_bytes: 30_000_000,
    },
    RvcBaseDownload {
        filename: "vocoder.onnx",
        url: "https://huggingface.co/moonbox-dev/Seed-VC-v2-ONNX/resolve/dc7f5b75ad555dfa5a9428e62f995bbef926aa08/int8/vocoder.onnx",
        desc: "Seed-VC v2 BigVGAN v2 22.05 kHz vocoder (~109 MB)",
        sha256: "8e53e1b761fa52c648a2e8338d572febd1a6fb340922acb010b1a987870fc467",
        min_bytes: 50_000_000,
    },
    RvcBaseDownload {
        filename: "content.onnx",
        url: "https://huggingface.co/moonbox-dev/Seed-VC-v2-ONNX/resolve/dc7f5b75ad555dfa5a9428e62f995bbef926aa08/int8/content.onnx",
        desc: "Seed-VC v2 ASTRAL content encoder (~496 MB)",
        sha256: "3d97f097f695161888b0c94f3b6a5d73f14a022912a9d5099131585572eefead",
        min_bytes: 200_000_000,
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
pub enum ParamFmt {
    Mult2,
    Hz0,
    StSigned1,
    StSigned0,
    St1,
    DbSigned1,
    Db0,
    Pct0,
    Plain2,
}

impl ParamFmt {
    pub fn format(self, value: f64) -> String {
        match self {
            Self::Mult2 => format!("{value:.2}×"),
            Self::Hz0 => format!("{value:.0} Hz"),
            Self::StSigned1 => format!("{value:+.1} st"),
            Self::StSigned0 => format!("{value:+.0} st"),
            Self::St1 => format!("{value:.1} st"),
            Self::DbSigned1 => format!("{value:+.1} dB"),
            Self::Db0 => format!("{value:.0} dB"),
            Self::Pct0 => format!("{:.0}%", value * 100.0),
            Self::Plain2 => format!("{value:.2}"),
        }
    }

    pub const fn is_percent(self) -> bool {
        matches!(self, Self::Pct0)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ParamMeta {
    pub key: &'static str,
    pub title: &'static str,
    pub default: f64,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub unit: &'static str,
    pub origin: Option<f64>,
    pub fmt: ParamFmt,
}

macro_rules! define_slider_params {
    (
        dsp: [ $( ( $dk:literal, $df:ident, $dt:literal, $ddef:expr, $dmin:expr, $dmax:expr, $dstep:expr, $du:literal, $dorig:expr, $dfmt:expr ) ),* $(,)? ],
        rvc: [ $( ( $rk:literal, $rf:ident, $rt:literal, $rdef:expr, $rmin:expr, $rmax:expr, $rstep:expr, $ru:literal, $rorig:expr, $rfmt:expr ) ),* $(,)? ]
    ) => {
        pub const PARAMS: &[ParamMeta] = &[
            $( ParamMeta { key: $dk, title: $dt, default: $ddef, min: $dmin, max: $dmax, step: $dstep, unit: $du, origin: $dorig, fmt: $dfmt }, )*
        ];

        pub const RVC_PARAMS: &[ParamMeta] = &[
            $( ParamMeta { key: $rk, title: $rt, default: $rdef, min: $rmin, max: $rmax, step: $rstep, unit: $ru, origin: $rorig, fmt: $rfmt }, )*
        ];

        pub const ALL_SLIDER_PARAMS: &[ParamMeta] = &[
            $( ParamMeta { key: $dk, title: $dt, default: $ddef, min: $dmin, max: $dmax, step: $dstep, unit: $du, origin: $dorig, fmt: $dfmt }, )*
            $( ParamMeta { key: $rk, title: $rt, default: $rdef, min: $rmin, max: $rmax, step: $rstep, unit: $ru, origin: $rorig, fmt: $rfmt }, )*
        ];

        /// Looks up metadata for one of the 21 Pure-DSP sliders (`PARAMS`).
        pub fn param_meta(key: &str) -> Option<&'static ParamMeta> {
            PARAMS.iter().find(|p| p.key == key)
        }

        /// Looks up metadata for any of the 29 continuous sliders (21 DSP + 8 Persona/Zero-Shot).
        pub fn slider_meta(key: &str) -> Option<&'static ParamMeta> {
            ALL_SLIDER_PARAMS.iter().find(|p| p.key == key)
        }

        pub fn param_default(key: &str) -> Option<f64> {
            slider_meta(key).map(|m| m.default)
        }

        pub fn clamp_slider_param(key: &str, value: f64) -> Option<f64> {
            if !value.is_finite() {
                return None;
            }
            slider_meta(key).map(|m| value.clamp(m.min, m.max))
        }

        pub fn is_percent_param(key: &str) -> bool {
            key == "hud_opacity" || slider_meta(key).is_some_and(|m| m.fmt.is_percent())
        }

        pub fn format_param(key: &str, value: f64) -> String {
            match slider_meta(key) {
                Some(m) => m.fmt.format(value),
                None => format!("{value:.2}"),
            }
        }

        impl AppConfig {
            pub fn get_param(&self, key: &str) -> f64 {
                match key {
                    $( $dk => self.$df, )*
                    $( $rk => self.$rf, )*
                    _ => 0.0,
                }
            }

            pub fn set_param(&mut self, key: &str, v: f64) -> bool {
                let Some(c) = clamp_slider_param(key, v) else { return false };
                match key {
                    $( $dk => self.$df = c, )*
                    $( $rk => self.$rf = c, )*
                    _ => return false,
                }
                true
            }
        }
    };
}

define_slider_params! {
    dsp: [
        ("formant",    formant,    "Timbre",                  1.19,   0.75,   1.40, 0.01, "x",  Some(1.0), ParamFmt::Mult2),
        ("target_hz",  target_hz,  "Target pitch",           185.0,   85.0,  260.0, 1.00, "Hz", None,      ParamFmt::Hz0),
        ("pitch_st",   pitch_st,   "Pitch shift",              6.0,  -12.0,   12.0, 0.10, "st", Some(0.0), ParamFmt::StSigned1),
        ("max_st",     max_st,     "Max auto shift",           8.0,    0.0,   12.0, 0.50, "st", None,      ParamFmt::St1),
        ("body",       body,       "Chest / body",            -3.0,  -10.0,    6.0, 0.50, "dB", Some(0.0), ParamFmt::DbSigned1),
        ("eq_pres",    eq_pres,    "Presence",                 1.5,   -6.0,    6.0, 0.50, "dB", Some(0.0), ParamFmt::DbSigned1),
        ("eq_sib",     eq_sib,     "De-Esser / Sibilance",    -0.5,   -8.0,    3.0, 0.50, "dB", Some(0.0), ParamFmt::DbSigned1),
        ("eq_air",     eq_air,     "Air",                      1.5,   -6.0,    6.0, 0.50, "dB", Some(0.0), ParamFmt::DbSigned1),
        ("comp",       comp,       "Smoothing",               0.28,    0.0,    1.0, 0.01, "%",  None,      ParamFmt::Pct0),
        ("gate",       gate,       "Noise gate",             -55.0,  -80.0,  -25.0, 1.00, "dB", None,      ParamFmt::Db0),
        ("input_gain", input_gain, "Mic gain",                 0.0,  -12.0,   18.0, 0.50, "dB", Some(0.0), ParamFmt::DbSigned1),
        ("makeup",     makeup,     "Output gain",              0.0,  -12.0,   12.0, 0.50, "dB", Some(0.0), ParamFmt::DbSigned1),
        ("wet",        wet,        "Effect mix",               1.0,    0.0,    1.0, 0.05, "%",  None,      ParamFmt::Pct0),
        ("mon_gain",   mon_gain,   "Monitor volume",          -8.0,  -30.0,    6.0, 0.50, "dB", Some(0.0), ParamFmt::DbSigned1),
        ("intonation", intonation, "Livelier melody",         1.25,   0.60,   1.60, 0.01, "x",  Some(1.0), ParamFmt::Mult2),
        ("warp",       warp,       "Female resonance shape",  0.50,    0.0,    1.5, 0.05, "%",  None,      ParamFmt::Pct0),
        ("light",      light,      "Lighter voice weight",    0.30,    0.0,    1.0, 0.05, "%",  None,      ParamFmt::Pct0),
        ("breath",     breath,     "Breathiness",             0.30,    0.0,    1.0, 0.05, "%",  None,      ParamFmt::Pct0),
        ("fric",       fric,       "Brighter s-sounds",       1.00,   0.80,   1.20, 0.01, "x",  Some(1.0), ParamFmt::Mult2),
        ("denoise",    denoise,    "Pre-denoiser",             0.0,    0.0,    1.0, 0.05, "%",  None,      ParamFmt::Pct0),
        ("hnm",        hnm,        "High-band clarity (HNM)",  1.0,    0.0,    1.0, 0.05, "%",  None,      ParamFmt::Pct0),
    ],
    rvc: [
        ("rvc_pitch_st",   rvc_pitch_st,   "Persona pitch shift",  0.0, -24.0,  24.0, 1.00, "st", Some(0.0), ParamFmt::StSigned0),
        ("rvc_target_hz",  rvc_target_hz,  "Persona target pitch", 185.0, 80.0, 320.0, 1.00, "Hz", None,     ParamFmt::Hz0),
        ("rvc_protect",    rvc_protect,    "Consonant protect",    0.33,  0.0,   0.5, 0.01, "",   None,      ParamFmt::Plain2),
        ("rvc_index_rate", rvc_index_rate, "Feature index rate",   0.35,  0.0,   1.0, 0.05, "%",  None,      ParamFmt::Pct0),
        ("rvc_rms_mix",    rvc_rms_mix,    "Volume envelope mix",  0.25,  0.0,   1.0, 0.05, "%",  None,      ParamFmt::Pct0),
        ("rvc_morph",      rvc_morph,      "Voice morph blend",    0.0,   0.0,   1.0, 0.05, "%",  None,      ParamFmt::Pct0),
        ("meanvc_morph",   meanvc_morph,   "MeanVC2 voice morph",  0.0,   0.0,   1.0, 0.05, "%",  None,      ParamFmt::Pct0),
        ("seedvc_cfg",     seedvc_cfg,     "Similarity CFG",       0.70,  0.0,   1.0, 0.05, "%",  None,      ParamFmt::Pct0),
    ]
}

pub const PRESET_KEYS: &[&str] = &[
    "formant", "target_hz", "pitch_st", "max_st", "body", "eq_pres", "eq_sib", "eq_air",
    "comp", "intonation", "warp", "light", "breath", "fric",
];

/// Parses user-typed inline slider values (stripping units like `%`, `×`, `x`, `dB`, `Hz`, `st`).
/// Percent-formatted parameters accept `0..=150` (as percent) and convert to `0.0..=1.5`.
pub fn parse_param_text(key: &str, raw: &str) -> Option<f64> {
    let mut s = raw.trim().replace('×', "").replace('−', "-").replace(',', ".");
    loop {
        let mut changed = false;
        for suffix in ["dB", "db", "DB", "Hz", "hz", "HZ", "st", "ST", "ms", "MS", "%", "x", "X"] {
            if let Some(stripped) = s.strip_suffix(suffix) {
                s = stripped.trim().to_string();
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let val: f64 = s.parse().ok()?;
    if !val.is_finite() {
        return None;
    }
    if is_percent_param(key) {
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
            ("formant", 0.86), ("target_hz", 122.0), ("pitch_st", -5.0), ("max_st", 8.0),
            ("body", 2.5), ("eq_pres", 0.5), ("eq_sib", -1.0), ("eq_air", -1.0),
            ("comp", 0.28), ("intonation", 0.88), ("warp", 0.50), ("light", 0.30),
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
    if let Some(found) = list.iter().find(|p| p.name.eq_ignore_ascii_case(name)) {
        return found;
    }
    if !name.trim().is_empty() {
        #[cfg(target_os = "android")]
        log::warn!("Unknown preset {name:?} for voice_mode={voice_mode}; falling back to Medium");
        #[cfg(not(target_os = "android"))]
        eprintln!("[n3k0] WARN: unknown preset {name:?} for voice_mode={voice_mode}; falling back to Medium");
    }
    list.get(1).unwrap_or(&list[0])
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
    #[serde(default = "default_true")]
    pub coach_auto_bypass: bool,
    #[serde(default)]
    pub coach_goal: Option<i32>,
    #[serde(default = "default_pitch_window")]
    pub pitch_window_s: i32,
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
    #[serde(default)]
    pub meanvc_enable: bool,
    #[serde(default)]
    pub meanvc_preset: i32,
    #[serde(default = "default_meanvc_steps")]
    pub meanvc_steps: i32,
    #[serde(default)]
    pub meanvc_morph: f64,
    #[serde(default)]
    pub meanvc_dir: String,
    #[serde(default)]
    pub meanvc_ref_path: String,
    #[serde(default)]
    pub meanvc_ref2_path: String,
    #[serde(default)]
    pub pcnsf_enable: bool,
    #[serde(default)]
    pub pcnsf_model_path: String,
    #[serde(default)]
    pub persona_engine: i32,
    #[serde(default)]
    pub seedvc_enable: bool,
    #[serde(default)]
    pub seedvc_dir: String,
    #[serde(default)]
    pub seedvc_ref_path: String,
    #[serde(default = "default_seedvc_steps")]
    pub seedvc_steps: i32,
    #[serde(default = "default_seedvc_cfg")]
    pub seedvc_cfg: f64,
    #[serde(default = "default_seedvc_chunk_ms")]
    pub seedvc_chunk_ms: i32,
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
            auto_cep: true,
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
            coach_auto_bypass: true,
            coach_goal: None,
            pitch_window_s: 10,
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
            meanvc_enable: false,
            meanvc_preset: 0,
            meanvc_steps: 2,
            meanvc_morph: 0.0,
            meanvc_dir: String::new(),
            meanvc_ref_path: String::new(),
            meanvc_ref2_path: String::new(),
            pcnsf_enable: false,
            pcnsf_model_path: String::new(),
            persona_engine: 0,
            seedvc_enable: false,
            seedvc_dir: String::new(),
            seedvc_ref_path: String::new(),
            seedvc_steps: 6,
            seedvc_cfg: 0.70,
            seedvc_chunk_ms: 320,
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
        if self.rvc_enable || self.meanvc_enable || self.seedvc_enable {
            EngineMode::Persona
        } else if self.neural_polish || self.pcnsf_enable {
            EngineMode::Hybrid
        } else {
            EngineMode::PureDsp
        }
    }

    pub fn any_persona_enabled(&self) -> bool {
        self.rvc_enable || self.meanvc_enable || self.seedvc_enable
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

    /// Enforces strict C11 neural-engine priority mutual exclusion (`seedvc > meanvc > rvc > pcnsf`)
    /// and disables incompatible FlashSR polish when RVC or PC-NSF is active.
    pub fn enforce_neural_exclusivity(&mut self) {
        if self.seedvc_enable {
            self.meanvc_enable = false;
            self.rvc_enable = false;
            self.pcnsf_enable = false;
            self.persona_engine = 2;
        } else if self.meanvc_enable {
            self.rvc_enable = false;
            self.pcnsf_enable = false;
            self.persona_engine = 1;
        } else if self.rvc_enable {
            self.pcnsf_enable = false;
            self.neural_polish = false;
            self.persona_engine = 0;
        } else if self.pcnsf_enable {
            self.neural_polish = false;
        }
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
            ("meanvc_enable".into(), if self.meanvc_enable { 1.0 } else { 0.0 }),
            ("meanvc_preset".into(), self.meanvc_preset as f64),
            ("meanvc_steps".into(), self.meanvc_steps as f64),
            ("meanvc_morph".into(), self.meanvc_morph),
            ("pcnsf_enable".into(), if self.pcnsf_enable { 1.0 } else { 0.0 }),
            ("seedvc_enable".into(), if self.seedvc_enable { 1.0 } else { 0.0 }),
            ("seedvc_steps".into(), self.seedvc_steps as f64),
            ("seedvc_cfg".into(), self.seedvc_cfg),
            ("seedvc_chunk_ms".into(), self.seedvc_chunk_ms as f64),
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

fn default_meanvc_steps() -> i32 {
    2
}

fn default_seedvc_steps() -> i32 {
    6
}

fn default_seedvc_cfg() -> f64 {
    0.70
}

fn default_seedvc_chunk_ms() -> i32 {
    320
}

fn default_pitch_window() -> i32 {
    10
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
        ("coach_auto_bypass", &mut cfg.coach_auto_bypass),
        ("first_run_done", &mut cfg.first_run_done),
        ("hud_clickthrough", &mut cfg.hud_clickthrough),
        ("hud_visible", &mut cfg.hud_visible),
        ("global_hotkeys", &mut cfg.global_hotkeys),
        ("osc_enable", &mut cfg.osc_enable),
        ("ws_enable", &mut cfg.ws_enable),
        ("rvc_enable", &mut cfg.rvc_enable),
        ("rvc_auto_pitch", &mut cfg.rvc_auto_pitch),
        ("meanvc_enable", &mut cfg.meanvc_enable),
        ("pcnsf_enable", &mut cfg.pcnsf_enable),
        ("seedvc_enable", &mut cfg.seedvc_enable),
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
        ("meanvc_dir", &mut cfg.meanvc_dir),
        ("meanvc_ref_path", &mut cfg.meanvc_ref_path),
        ("meanvc_ref2_path", &mut cfg.meanvc_ref2_path),
        ("pcnsf_model_path", &mut cfg.pcnsf_model_path),
        ("seedvc_dir", &mut cfg.seedvc_dir),
        ("seedvc_ref_path", &mut cfg.seedvc_ref_path),
    ] {
        if let Some(s) = obj.get(k).and_then(|v| v.as_str()) {
            let clean: String = s.chars().filter(|&c| c != '\0' && c != '\r' && c != '\n').collect();
            *dst = clean;
        }
    }
    for p in ALL_SLIDER_PARAMS {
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
    if let Some(v) = obj.get("meanvc_preset").and_then(int_val) {
        cfg.meanvc_preset = if v == 1 { 1 } else { 0 };
    }
    if let Some(v) = obj.get("meanvc_steps").and_then(int_val) {
        cfg.meanvc_steps = v.clamp(2, 4) as i32;
    }
    if let Some(v) = obj.get("persona_engine").and_then(int_val) {
        cfg.persona_engine = v.clamp(0, 2) as i32;
    }
    if let Some(v) = obj.get("seedvc_steps").and_then(int_val) {
        cfg.seedvc_steps = v.clamp(4, 16) as i32;
    }
    if let Some(v) = obj.get("seedvc_chunk_ms").and_then(int_val) {
        cfg.seedvc_chunk_ms = *[240i32, 320, 400, 500]
            .iter()
            .min_by_key(|&&x| (x as i64).abs_diff(v))
            .unwrap_or(&320);
    }
    cfg.enforce_neural_exclusivity();
    if let Some(v) = obj.get("full_width").and_then(int_val) {
        cfg.full_width = v.clamp(MIN_FULL_WIDTH as i64, MAX_WINDOW_WIDTH as i64) as i32;
    }
    if let Some(v) = obj.get("window_w").and_then(int_val) {
        if v > 0 {
            let min_w = if cfg.compact_mode {
                MIN_COMPACT_WIDTH as i64
            } else {
                MIN_FULL_WIDTH as i64
            };
            cfg.window_w = v.clamp(min_w, MAX_WINDOW_WIDTH as i64) as i32;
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
    if let Some(v) = obj.get("coach_goal") {
        if v.is_null() {
            cfg.coach_goal = None;
        } else if let Some(iv) = int_val(v) {
            if (0..=2).contains(&iv) {
                cfg.coach_goal = Some(iv as i32);
            }
        }
    }
    if let Some(v) = obj.get("pitch_window_s").and_then(int_val) {
        cfg.pitch_window_s = *[5i32, 10, 30]
            .iter()
            .min_by_key(|&&x| (x as i64).abs_diff(v))
            .unwrap_or(&10);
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
                for (k, dst) in [
                    ("rvc_pitch_st", &mut p.rvc_pitch_st),
                    ("rvc_protect", &mut p.rvc_protect),
                    ("rvc_index_rate", &mut p.rvc_index_rate),
                    ("rvc_rms_mix", &mut p.rvc_rms_mix),
                    ("rvc_target_hz", &mut p.rvc_target_hz),
                ] {
                    if let Some(v) = ent
                        .get(k)
                        .and_then(finite_f64)
                        .and_then(|fv| clamp_slider_param(k, fv))
                    {
                        *dst = Some(v);
                        any = true;
                    }
                }
                if let Some(b) = ent.get("rvc_auto_pitch").and_then(|v| v.as_bool()) {
                    p.rvc_auto_pitch = Some(b);
                    any = true;
                }
                if let Some(s) = ent.get("rvc_index_path").and_then(|v| v.as_str()) {
                    let clean: String = s
                        .chars()
                        .filter(|&c| c != '\0' && c != '\r' && c != '\n')
                        .take(1024)
                        .collect();
                    p.rvc_index_path = Some(clean);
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
        let start = arr
            .len()
            .saturating_sub(crate::domain::coach::COACH_HISTORY_CAP);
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
    if !file.metadata().map(|m| m.is_file()).unwrap_or(false) {
        return AppConfig::default();
    }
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&paths.config_dir, fs::Permissions::from_mode(0o700))?;
    }
    let seq = SAVE_CONFIG_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = paths
        .config_dir
        .join(format!("config.{}.{seq}.tmp", std::process::id()));
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let write_res = (|| -> std::io::Result<()> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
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

/// Single SSOT list of machine-specific device IDs, local file paths, local window-layout
/// state, and privileged host/network/hotkey settings that NEVER travel in portable
/// `.n3k0profile` backups (stripped identically on export, import, and live restore).
pub const HOST_LOCAL_STRIP_KEYS: &[&str] = &[
    "input_device",
    "monitor_device",
    "mon_enable",
    "prev_default_source",
    "rvc_enable",
    "rvc_ep",
    "rvc_voice_path",
    "rvc_voice2_path",
    "rvc_index_path",
    "persona_engine",
    "pcnsf_enable",
    "pcnsf_model_path",
    "meanvc_enable",
    "meanvc_dir",
    "meanvc_ref_path",
    "meanvc_ref2_path",
    "seedvc_enable",
    "seedvc_dir",
    "seedvc_ref_path",
    "app_profiles",
    "last_workspace",
    "compact_mode",
    "frameless_chrome",
    "window_w",
    "window_h",
    "window_x",
    "window_y",
    "window_maximized",
    "full_width",
    "hud_pos",
    "hud_visible",
    "first_run_done",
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
];

/// Typed snapshot of the exact host-local fields in `HOST_LOCAL_STRIP_KEYS` preserved
/// across `.n3k0profile` backup restoration.
#[derive(Debug, Clone)]
pub struct HostLocalConfig {
    pub input_device: String,
    pub monitor_device: String,
    pub mon_enable: bool,
    pub prev_default_source: String,
    pub rvc_enable: bool,
    pub rvc_ep: i32,
    pub rvc_voice_path: String,
    pub rvc_voice2_path: String,
    pub rvc_index_path: String,
    pub persona_engine: i32,
    pub pcnsf_enable: bool,
    pub pcnsf_model_path: String,
    pub meanvc_enable: bool,
    pub meanvc_dir: String,
    pub meanvc_ref_path: String,
    pub meanvc_ref2_path: String,
    pub seedvc_enable: bool,
    pub seedvc_dir: String,
    pub seedvc_ref_path: String,
    pub app_profiles: BTreeMap<String, String>,
    pub last_workspace: i32,
    pub compact_mode: bool,
    pub frameless_chrome: bool,
    pub window_w: i32,
    pub window_h: i32,
    pub window_x: Option<i32>,
    pub window_y: Option<i32>,
    pub window_maximized: bool,
    pub full_width: i32,
    pub hud_pos: Vec<i32>,
    pub hud_visible: bool,
    pub first_run_done: bool,
    pub ws_enable: bool,
    pub ws_port: u16,
    pub osc_enable: bool,
    pub osc_port: u16,
    pub global_hotkeys: bool,
    pub hotkeys: BTreeMap<String, String>,
    pub set_default_mic: bool,
    pub autostart: bool,
    pub tray: bool,
    pub close_to_tray: bool,
}

impl HostLocalConfig {
    pub fn capture(cfg: &AppConfig) -> Self {
        Self {
            input_device: cfg.input_device.clone(),
            monitor_device: cfg.monitor_device.clone(),
            mon_enable: cfg.mon_enable,
            prev_default_source: cfg.prev_default_source.clone(),
            rvc_enable: cfg.rvc_enable,
            rvc_ep: cfg.rvc_ep,
            rvc_voice_path: cfg.rvc_voice_path.clone(),
            rvc_voice2_path: cfg.rvc_voice2_path.clone(),
            rvc_index_path: cfg.rvc_index_path.clone(),
            persona_engine: cfg.persona_engine,
            pcnsf_enable: cfg.pcnsf_enable,
            pcnsf_model_path: cfg.pcnsf_model_path.clone(),
            meanvc_enable: cfg.meanvc_enable,
            meanvc_dir: cfg.meanvc_dir.clone(),
            meanvc_ref_path: cfg.meanvc_ref_path.clone(),
            meanvc_ref2_path: cfg.meanvc_ref2_path.clone(),
            seedvc_enable: cfg.seedvc_enable,
            seedvc_dir: cfg.seedvc_dir.clone(),
            seedvc_ref_path: cfg.seedvc_ref_path.clone(),
            app_profiles: cfg.app_profiles.clone(),
            last_workspace: cfg.last_workspace,
            compact_mode: cfg.compact_mode,
            frameless_chrome: cfg.frameless_chrome,
            window_w: cfg.window_w,
            window_h: cfg.window_h,
            window_x: cfg.window_x,
            window_y: cfg.window_y,
            window_maximized: cfg.window_maximized,
            full_width: cfg.full_width,
            hud_pos: cfg.hud_pos.clone(),
            hud_visible: cfg.hud_visible,
            first_run_done: cfg.first_run_done,
            ws_enable: cfg.ws_enable,
            ws_port: cfg.ws_port,
            osc_enable: cfg.osc_enable,
            osc_port: cfg.osc_port,
            global_hotkeys: cfg.global_hotkeys,
            hotkeys: cfg.hotkeys.clone(),
            set_default_mic: cfg.set_default_mic,
            autostart: cfg.autostart,
            tray: cfg.tray,
            close_to_tray: cfg.close_to_tray,
        }
    }

    pub fn restore_into(self, cfg: &mut AppConfig) {
        cfg.input_device = self.input_device;
        cfg.monitor_device = self.monitor_device;
        cfg.mon_enable = self.mon_enable;
        cfg.prev_default_source = self.prev_default_source;
        cfg.rvc_enable = self.rvc_enable;
        cfg.rvc_ep = self.rvc_ep;
        cfg.rvc_voice_path = self.rvc_voice_path;
        cfg.rvc_voice2_path = self.rvc_voice2_path;
        cfg.rvc_index_path = self.rvc_index_path;
        cfg.persona_engine = self.persona_engine;
        cfg.pcnsf_enable = self.pcnsf_enable;
        cfg.pcnsf_model_path = self.pcnsf_model_path;
        cfg.meanvc_enable = self.meanvc_enable;
        cfg.meanvc_dir = self.meanvc_dir;
        cfg.meanvc_ref_path = self.meanvc_ref_path;
        cfg.meanvc_ref2_path = self.meanvc_ref2_path;
        cfg.seedvc_enable = self.seedvc_enable;
        cfg.seedvc_dir = self.seedvc_dir;
        cfg.seedvc_ref_path = self.seedvc_ref_path;
        cfg.app_profiles = self.app_profiles;
        cfg.last_workspace = self.last_workspace;
        cfg.compact_mode = self.compact_mode;
        cfg.frameless_chrome = self.frameless_chrome;
        cfg.window_w = self.window_w;
        cfg.window_h = self.window_h;
        cfg.window_x = self.window_x;
        cfg.window_y = self.window_y;
        cfg.window_maximized = self.window_maximized;
        cfg.full_width = self.full_width;
        cfg.hud_pos = self.hud_pos;
        cfg.hud_visible = self.hud_visible;
        cfg.first_run_done = self.first_run_done;
        cfg.ws_enable = self.ws_enable;
        cfg.ws_port = self.ws_port;
        cfg.osc_enable = self.osc_enable;
        cfg.osc_port = self.osc_port;
        cfg.global_hotkeys = self.global_hotkeys;
        cfg.hotkeys = self.hotkeys;
        cfg.set_default_mic = self.set_default_mic;
        cfg.autostart = self.autostart;
        cfg.tray = self.tray;
        cfg.close_to_tray = self.close_to_tray;
    }
}

pub fn strip_host_local_settings(obj: &mut Map<String, Value>) {
    for &skip in HOST_LOCAL_STRIP_KEYS {
        obj.remove(skip);
    }
    if let Some(Value::Object(ref mut pp)) = obj.get_mut("persona_profiles") {
        for ent in pp.values_mut() {
            if let Value::Object(ref mut em) = ent {
                em.remove("rvc_index_path");
            }
        }
    }
}

/// Export a portable `.n3k0profile` full settings backup (stripping all host-local keys).
pub fn export_full_profile(path: &Path, cfg: &AppConfig) -> std::io::Result<()> {
    let mut val = serde_json::to_value(cfg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if let Value::Object(ref mut m) = val {
        strip_host_local_settings(m);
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
        strip_host_local_settings(m);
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

#[cfg(all(test, unix))]
mod unix_perm_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn save_config_enforces_private_unix_permissions() {
        let base = std::env::temp_dir().join(format!(
            "n3k0_cfg_perm_test_{}_{}",
            std::process::id(),
            SAVE_CONFIG_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let cfg_dir = base.join("conf");
        let cfg_path = cfg_dir.join("config.json");
        let paths = AppPaths {
            root_dir: base.clone(),
            assets_dir: base.join("assets"),
            config_dir: cfg_dir.clone(),
            config_path: cfg_path.clone(),
            lock_path: cfg_dir.join("app.lock"),
            echo_conf_path: cfg_dir.join("echo.conf"),
            record_dir: base.join("rec"),
            rvc_models_dir: base.join("models"),
            rvc_voices_dir: base.join("voices"),
        };

        let cfg = AppConfig::default();
        // Pre-create permissive 0755 dir and 0644 config file to confirm save_config tightens both
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::set_permissions(&cfg_dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(&cfg_path, "{}").unwrap();
        fs::set_permissions(&cfg_path, fs::Permissions::from_mode(0o644)).unwrap();

        save_config_with_gen(&paths, &cfg, None).expect("save_config should succeed");

        let dir_mode = fs::metadata(&cfg_dir).unwrap().permissions().mode() & 0o777;
        let file_mode = fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777;
        let _ = fs::remove_dir_all(&base);

        assert_eq!(dir_mode, 0o700, "config_dir must be owner-only 0700");
        assert_eq!(file_mode, 0o600, "config.json must be owner-only 0600");
    }

    #[test]
    fn save_config_propagates_unix_chmod_failure() {
        use std::os::unix::fs::MetadataExt;
        // Non-root users cannot chmod /etc (create_dir_all("/etc") is a no-op because it exists,
        // so the failure occurs specifically at set_permissions). Check ownership via metadata
        // rather than probing with set_permissions so running as root never mutates /etc.
        let unowned_dir = PathBuf::from("/etc");
        let euid = unsafe { libc::geteuid() };
        if euid == 0
            || fs::metadata(&unowned_dir)
                .map(|m| m.uid() == euid)
                .unwrap_or(true)
        {
            return;
        }
        let paths = AppPaths {
            root_dir: unowned_dir.clone(),
            assets_dir: unowned_dir.join("assets"),
            config_dir: unowned_dir.clone(),
            config_path: unowned_dir.join("n3k0_never_written.json"),
            lock_path: unowned_dir.join("app.lock"),
            echo_conf_path: unowned_dir.join("echo.conf"),
            record_dir: unowned_dir.join("rec"),
            rvc_models_dir: unowned_dir.join("models"),
            rvc_voices_dir: unowned_dir.join("voices"),
        };
        let err = save_config_with_gen(&paths, &AppConfig::default(), None)
            .expect_err("chmod failure on unowned config_dir must not return Ok");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn parse_param_text_mode_profile_and_compact_window_sanitize() {
        assert!((parse_param_text("comp", "50%%").unwrap() - 0.50).abs() < 1e-6);
        assert!((parse_param_text("comp", "1.5").unwrap() - 1.5).abs() < 1e-6);
        assert!((parse_param_text("comp", "2.0").unwrap() - 0.02).abs() < 1e-6);
        assert!((parse_param_text("comp", "35%").unwrap() - 0.35).abs() < 1e-6);
        assert!((parse_param_text("comp", "0.35").unwrap() - 0.35).abs() < 1e-6);

        let mp_ok = ModeProfile::from_json(&serde_json::json!({"preset": "light"})).unwrap();
        assert_eq!(mp_ok.preset.as_deref(), Some("Light"));
        let mp_bad = ModeProfile::from_json(&serde_json::json!({
            "preset": "Bogus",
            "pitch_mode": 4294967297_i64
        }))
        .unwrap();
        assert_eq!(mp_bad.preset, None);
        assert_eq!(mp_bad.pitch_mode, None);
        let mp_pm_ok = ModeProfile::from_json(&serde_json::json!({"pitch_mode": 2})).unwrap();
        assert_eq!(mp_pm_ok.pitch_mode, Some(PitchMode::Auto));

        let compact_cfg = sanitize(Some(&serde_json::json!({
            "compact_mode": true,
            "window_w": 800
        })));
        assert_eq!(compact_cfg.window_w, 800);
        assert_eq!(
            sanitize(Some(&serde_json::json!({"compact_mode": true, "window_w": 439}))).window_w,
            MIN_COMPACT_WIDTH
        );
        assert_eq!(
            sanitize(Some(&serde_json::json!({"compact_mode": true, "window_w": 440}))).window_w,
            MIN_COMPACT_WIDTH
        );
        assert_eq!(
            sanitize(Some(&serde_json::json!({"compact_mode": true, "window_w": 441}))).window_w,
            441
        );

        let full_cfg = sanitize(Some(&serde_json::json!({
            "compact_mode": false,
            "window_w": 800
        })));
        assert_eq!(full_cfg.window_w, MIN_FULL_WIDTH);

        assert_eq!(preset_by_name(MODE_FEM, "").name, "Medium");
        assert_eq!(preset_by_name(MODE_MASC, "   ").name, "Medium");
    }
}
