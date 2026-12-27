//! Safe Rust FFI bindings to `src/n3k0_engine_api.h` (battle-tested C11 in-process DSP engine).

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_float, c_int, c_void};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, RwLock};

#[repr(C)]
struct N3k0HostOpaque {
    _unused: [u8; 0],
}

type N3k0EventCb = extern "C" fn(kind: c_int, msg: *const c_char, user: *mut c_void);

#[repr(C)]
struct N3k0HostConfigRaw {
    in_dev: *const c_char,
    out_dev: *const c_char,
    mon_dev: *const c_char,
    low_latency: c_int,
    echo_cancel: c_int,
    f0_init: c_double,
    timbre_init: c_double,
    h12_init: c_double,
    conf_init: c_double,
    rvc_voice: *const c_char,
    rvc_voice2: *const c_char,
    rvc_vec: *const c_char,
    rvc_fcpe: *const c_char,
    rvc_index: *const c_char,
    meanvc_dir: *const c_char,
    meanvc_ref: *const c_char,
    meanvc_ref2: *const c_char,
    pcnsf_model: *const c_char,
    seedvc_dir: *const c_char,
    seedvc_ref: *const c_char,
    param_keys: *const *const c_char,
    param_vals: *const c_double,
    param_count: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FullTelemetry {
    pub seq: u64,
    pub in_db: f64,
    pub in_pk_db: f64,
    pub out_db: f64,
    pub out_pk_db: f64,
    pub gate_gain: f64,
    pub f0_hz: f64,
    pub f0_est_hz: f64,
    pub cur_st: f64,
    pub pready: c_int,
    pub pprog: f64,
    pub formant_cur: f64,
    pub timbre_est: f64,
    pub tprog: f64,
    pub gthr_db: f64,
    pub noise_db: f64,
    pub lvl_gain_db: f64,
    pub contour_st: f64,
    pub h1_boost_db: f64,
    pub lat_ms: f64,
    pub backend: c_int,
    pub vbins: c_int,
    pub spk_sw: c_int,
    pub h12_ema: f64,
    pub prof_conf: f64,
    pub relearn_epoch: c_int,
    pub np_state: c_int,
    pub f1_hz: f64,
    pub f2_hz: f64,
    pub denoise: f64,
    pub denoise_mode: c_int,
    pub dn_att_db: f64,
    pub comp_gr_db: f64,
    pub rvc_state: c_int,
    pub rvc_ms: f64,
    pub rvc_ep: c_int,
    pub rvc_sr: c_int,
    pub io_xruns: u32,
    pub spec_valid: c_int,
    pub spec_pre: [f32; 32],
    pub spec_post: [f32; 32],
}

impl Default for FullTelemetry {
    fn default() -> Self {
        Self {
            seq: 0,
            in_db: -90.0,
            in_pk_db: -90.0,
            out_db: -90.0,
            out_pk_db: -90.0,
            gate_gain: 0.0,
            f0_hz: 0.0,
            f0_est_hz: 0.0,
            cur_st: 0.0,
            pready: 0,
            pprog: 0.0,
            formant_cur: 1.0,
            timbre_est: 0.0,
            tprog: 0.0,
            gthr_db: -55.0,
            noise_db: -70.0,
            lvl_gain_db: 0.0,
            contour_st: 0.0,
            h1_boost_db: 0.0,
            lat_ms: 85.0,
            backend: 1,
            vbins: 0,
            spk_sw: 0,
            h12_ema: 8.0,
            prof_conf: 0.0,
            relearn_epoch: 0,
            np_state: 0,
            f1_hz: 0.0,
            f2_hz: 0.0,
            denoise: 0.0,
            denoise_mode: 0,
            dn_att_db: 0.0,
            comp_gr_db: 0.0,
            rvc_state: 0,
            rvc_ms: 0.0,
            rvc_ep: 0,
            rvc_sr: 0,
            io_xruns: 0,
            spec_valid: 0,
            spec_pre: [-80.0; 32],
            spec_post: [-80.0; 32],
        }
    }
}

#[repr(C)]
struct N3k0OfflineModelsRaw {
    rvc_voice: *const c_char,
    rvc_voice2: *const c_char,
    rvc_vec: *const c_char,
    rvc_fcpe: *const c_char,
    rvc_index: *const c_char,
    meanvc_dir: *const c_char,
    meanvc_ref: *const c_char,
    meanvc_ref2: *const c_char,
    pcnsf_model: *const c_char,
    seedvc_dir: *const c_char,
    seedvc_ref: *const c_char,
}

#[repr(C)]
struct N3k0ScheduledParamRaw {
    at_sec: c_double,
    key: *const c_char,
    val: c_double,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct OfflineStats {
    pub f0_est: f64,
    pub timbre: f64,
    pub shift_st: f64,
    pub formant: f64,
    pub noise_db: f64,
    pub gthr_db: f64,
    pub lvl_gain_db: f64,
    pub sf_voiced: f64,
    pub sf_fric: f64,
    pub h12_ema: f64,
    pub h1_boost_db: f64,
    pub ps_voiced: f64,
    pub rvc_ms: f64,
    pub last_f1: f64,
    pub last_f2: f64,
    pub underflows_dry: u32,
    pub ps_underflows: u32,
    pub initial_latency_samples: u32,
    pub final_latency_samples: u32,
    pub latencies_seen: [u32; 8],
    pub latencies_count: c_int,
    pub backend: c_int,
    pub ps_lat: c_int,
    pub vbins: c_int,
    pub spk_sw: c_int,
    pub np_ready: c_int,
    pub gtcrn_ready: c_int,
    pub rvc_ready: c_int,
    pub rvc_sr: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ParamKvRaw {
    pub id: c_int,
    pub val: c_double,
}

#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamId {
    VoiceMode = 0,
    Formant,
    PitchMode,
    PitchSt,
    TargetHz,
    MaxSt,
    Body,
    EqPres,
    EqSib,
    EqAir,
    InputGain,
    Makeup,
    Gate,
    Comp,
    Wet,
    MonGain,
    Bypass,
    Mute,
    MonEnable,
    AutoFormant,
    AutoGate,
    AutoLevel,
    Intonation,
    Warp,
    Light,
    Breath,
    Fric,
    NeuralPolish,
    Denoise,
    DenoiseMode,
    Hnm,
    Spectrum,
    AutoCep,
    RvcEnable,
    RvcPitchSt,
    RvcProtect,
    RvcIndexRate,
    RvcRmsMix,
    RvcChunkMs,
    RvcEp,
    RvcSid,
    RvcAutoPitch,
    RvcMorph,
    MeanvcEnable,
    MeanvcPreset,
    MeanvcSteps,
    MeanvcMorph,
    PcnsfEnable,
    SeedvcEnable,
    SeedvcSteps,
    SeedvcCfg,
    SeedvcChunkMs,
    Relearn,
}

impl ParamId {
    pub const COUNT: usize = 53;

    pub const ALL: &'static [(&'static str, Self)] = &[
        ("voice_mode", Self::VoiceMode),
        ("formant", Self::Formant),
        ("pitch_mode", Self::PitchMode),
        ("pitch_st", Self::PitchSt),
        ("target_hz", Self::TargetHz),
        ("max_st", Self::MaxSt),
        ("body", Self::Body),
        ("eq_pres", Self::EqPres),
        ("eq_sib", Self::EqSib),
        ("eq_air", Self::EqAir),
        ("input_gain", Self::InputGain),
        ("makeup", Self::Makeup),
        ("gate", Self::Gate),
        ("comp", Self::Comp),
        ("wet", Self::Wet),
        ("mon_gain", Self::MonGain),
        ("bypass", Self::Bypass),
        ("mute", Self::Mute),
        ("mon_enable", Self::MonEnable),
        ("auto_formant", Self::AutoFormant),
        ("auto_gate", Self::AutoGate),
        ("auto_level", Self::AutoLevel),
        ("intonation", Self::Intonation),
        ("warp", Self::Warp),
        ("light", Self::Light),
        ("breath", Self::Breath),
        ("fric", Self::Fric),
        ("neural_polish", Self::NeuralPolish),
        ("denoise", Self::Denoise),
        ("denoise_mode", Self::DenoiseMode),
        ("hnm", Self::Hnm),
        ("spectrum", Self::Spectrum),
        ("auto_cep", Self::AutoCep),
        ("rvc_enable", Self::RvcEnable),
        ("rvc_pitch_st", Self::RvcPitchSt),
        ("rvc_protect", Self::RvcProtect),
        ("rvc_index_rate", Self::RvcIndexRate),
        ("rvc_rms_mix", Self::RvcRmsMix),
        ("rvc_chunk_ms", Self::RvcChunkMs),
        ("rvc_ep", Self::RvcEp),
        ("rvc_sid", Self::RvcSid),
        ("rvc_auto_pitch", Self::RvcAutoPitch),
        ("rvc_morph", Self::RvcMorph),
        ("meanvc_enable", Self::MeanvcEnable),
        ("meanvc_preset", Self::MeanvcPreset),
        ("meanvc_steps", Self::MeanvcSteps),
        ("meanvc_morph", Self::MeanvcMorph),
        ("pcnsf_enable", Self::PcnsfEnable),
        ("seedvc_enable", Self::SeedvcEnable),
        ("seedvc_steps", Self::SeedvcSteps),
        ("seedvc_cfg", Self::SeedvcCfg),
        ("seedvc_chunk_ms", Self::SeedvcChunkMs),
        ("relearn", Self::Relearn),
    ];

    pub fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "voice_mode" => Self::VoiceMode,
            "formant" => Self::Formant,
            "pitch_mode" => Self::PitchMode,
            "pitch_st" => Self::PitchSt,
            "target_hz" => Self::TargetHz,
            "max_st" => Self::MaxSt,
            "body" => Self::Body,
            "eq_pres" => Self::EqPres,
            "eq_sib" => Self::EqSib,
            "eq_air" => Self::EqAir,
            "input_gain" => Self::InputGain,
            "makeup" => Self::Makeup,
            "gate" => Self::Gate,
            "comp" => Self::Comp,
            "wet" => Self::Wet,
            "mon_gain" => Self::MonGain,
            "bypass" => Self::Bypass,
            "mute" => Self::Mute,
            "mon_enable" => Self::MonEnable,
            "auto_formant" => Self::AutoFormant,
            "auto_gate" => Self::AutoGate,
            "auto_level" => Self::AutoLevel,
            "intonation" => Self::Intonation,
            "warp" => Self::Warp,
            "light" => Self::Light,
            "breath" => Self::Breath,
            "fric" => Self::Fric,
            "neural_polish" => Self::NeuralPolish,
            "denoise" => Self::Denoise,
            "denoise_mode" => Self::DenoiseMode,
            "hnm" => Self::Hnm,
            "spectrum" => Self::Spectrum,
            "auto_cep" => Self::AutoCep,
            "rvc_enable" => Self::RvcEnable,
            "rvc_pitch_st" => Self::RvcPitchSt,
            "rvc_protect" => Self::RvcProtect,
            "rvc_index_rate" => Self::RvcIndexRate,
            "rvc_rms_mix" => Self::RvcRmsMix,
            "rvc_chunk_ms" => Self::RvcChunkMs,
            "rvc_ep" => Self::RvcEp,
            "rvc_sid" => Self::RvcSid,
            "rvc_auto_pitch" => Self::RvcAutoPitch,
            "rvc_morph" => Self::RvcMorph,
            "meanvc_enable" => Self::MeanvcEnable,
            "meanvc_preset" => Self::MeanvcPreset,
            "meanvc_steps" => Self::MeanvcSteps,
            "meanvc_morph" => Self::MeanvcMorph,
            "pcnsf_enable" => Self::PcnsfEnable,
            "seedvc_enable" => Self::SeedvcEnable,
            "seedvc_steps" => Self::SeedvcSteps,
            "seedvc_cfg" => Self::SeedvcCfg,
            "seedvc_chunk_ms" => Self::SeedvcChunkMs,
            "relearn" => Self::Relearn,
            _ => return None,
        })
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct AbiLayout {
    pub tel_size: usize,
    pub off_size: usize,
    pub cfg_size: usize,
    pub kv_size: usize,
    pub sched_size: usize,
    pub param_count: c_int,
    pub off_tel_in_db: usize,
    pub off_tel_rvc_state: usize,
    pub off_tel_spec_post: usize,
    pub off_off_final_lat: usize,
    pub off_off_rvc_sr: usize,
}

extern "C" {
    fn n3k0_host_start(
        cfg: *const N3k0HostConfigRaw,
        cb: Option<N3k0EventCb>,
        user: *mut c_void,
    ) -> *mut N3k0HostOpaque;
    fn n3k0_host_stop(h: *mut N3k0HostOpaque);
    fn n3k0_host_is_alive(h: *const N3k0HostOpaque) -> c_int;
    fn n3k0_host_set_param_id(h: *mut N3k0HostOpaque, param_id: c_int, val: c_double) -> c_int;
    fn n3k0_host_set_params_id_batch(
        h: *mut N3k0HostOpaque,
        items: *const ParamKvRaw,
        count: c_int,
    ) -> c_int;
    fn n3k0_host_param_id_from_key(key: *const c_char) -> c_int;
    fn n3k0_host_get_abi_layout(out: *mut AbiLayout);
    fn n3k0_host_relearn(h: *mut N3k0HostOpaque);
    fn n3k0_host_record_start(
        h: *mut N3k0HostOpaque,
        wet_path: *const c_char,
        dry_path: *const c_char,
    );
    fn n3k0_host_record_stop(h: *mut N3k0HostOpaque);
    fn n3k0_host_rvc_load(
        h: *mut N3k0HostOpaque,
        voice: *const c_char,
        voice2: *const c_char,
        vec: *const c_char,
        fcpe: *const c_char,
        index: *const c_char,
    );
    fn n3k0_host_rvc_unload(h: *mut N3k0HostOpaque);
    fn n3k0_host_meanvc_load(
        h: *mut N3k0HostOpaque,
        dir: *const c_char,
        ref1: *const c_char,
        ref2: *const c_char,
        preset: c_int,
    );
    fn n3k0_host_meanvc_unload(h: *mut N3k0HostOpaque);
    fn n3k0_host_pcnsf_load(h: *mut N3k0HostOpaque, model_path: *const c_char);
    fn n3k0_host_pcnsf_unload(h: *mut N3k0HostOpaque);
    fn n3k0_host_seedvc_load(
        h: *mut N3k0HostOpaque,
        dir: *const c_char,
        ref_path: *const c_char,
    );
    fn n3k0_host_seedvc_unload(h: *mut N3k0HostOpaque);
    fn n3k0_host_poll_telemetry(h: *mut N3k0HostOpaque, out: *mut FullTelemetry) -> c_int;
    fn n3k0_host_list_linux_devices(json_buf: *mut c_char, buf_cap: usize) -> c_int;
    fn n3k0_linux_graph_snapshot(json_buf: *mut c_char, buf_cap: usize) -> c_int;
    fn n3k0_linux_graph_event_seq() -> u64;
    fn n3k0_linux_set_default_source(source_name: *const c_char) -> c_int;
    fn n3k0_linux_move_sink_input(idx: u32, sink_name: *const c_char) -> c_int;
    fn n3k0_linux_move_source_output(idx: u32, source_name: *const c_char) -> c_int;
    fn n3k0_host_set_ort_lib_hint(path: *const c_char);
    fn n3k0_sample_play_f32(
        pcm: *const c_float,
        n_samples: usize,
        device_name: *const c_char,
        gain: c_float,
        start_frac: c_double,
    ) -> c_int;
    fn n3k0_sample_stop();
    fn n3k0_sample_is_playing() -> c_int;
    fn n3k0_sample_progress_frac() -> c_double;
    fn n3k0_host_process_offline_v2(
        in_f32: *const c_float,
        out_f32: *mut c_float,
        n_samples: usize,
        low_latency: c_int,
        f0_init: c_double,
        timbre_init: c_double,
        h12_init: c_double,
        conf_init: c_double,
        param_keys: *const *const c_char,
        param_vals: *const c_double,
        param_count: c_int,
        sched: *const N3k0ScheduledParamRaw,
        sched_count: c_int,
        models: *const N3k0OfflineModelsRaw,
        trim_latency: c_int,
        cancel_flag: *const c_int,
        out_stats: *mut OfflineStats,
    ) -> c_int;
    fn n3k0_host_test_gtcrn_async_zero_gap(
        out_max_zero_run: *mut c_int,
        out_active: *mut c_int,
    ) -> c_int;
    fn n3k0_host_set_asset_dir(dir: *const c_char);
    fn n3k0_host_set_asset_override(rel_path: *const c_char, target_path: *const c_char);
    #[cfg(target_os = "android")]
    fn n3k0_android_bridge_set_monitor_allowed(allowed: c_int);
}

#[derive(Debug, Clone)]
pub enum EngineEvent {
    Ready(String),
    Warn(String),
    Error(String),
    Exited(i32),
}

extern "C" fn event_trampoline(kind: c_int, msg: *const c_char, user: *mut c_void) {
    if user.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let tx_mtx = unsafe { &*(user as *const Mutex<Sender<EngineEvent>>) };
        let text = if msg.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(msg) }.to_string_lossy().into_owned()
        };
        let ev = match kind {
            1 => EngineEvent::Ready(text),
            2 => EngineEvent::Warn(text),
            3 => EngineEvent::Error(text),
            4 => EngineEvent::Exited(text.trim().parse::<i32>().unwrap_or(0)),
            _ => return,
        };
        let guard = tx_mtx.lock().unwrap_or_else(|e| e.into_inner());
        let _ = guard.send(ev);
    }));
}

#[derive(Debug, Clone, Default)]
pub struct HostStartConfig {
    pub in_dev: String,
    pub out_dev: String,
    pub mon_dev: String,
    pub low_latency: bool,
    pub echo_cancel: bool,
    pub f0_init: f64,
    pub timbre_init: f64,
    pub h12_init: Option<f64>,
    pub conf_init: f64,
    pub rvc_voice: String,
    pub rvc_voice2: String,
    pub rvc_vec: String,
    pub rvc_fcpe: String,
    pub rvc_index: String,
    pub meanvc_dir: String,
    pub meanvc_ref: String,
    pub meanvc_ref2: String,
    pub pcnsf_model: String,
    pub seedvc_dir: String,
    pub seedvc_ref: String,
    pub params: Vec<(String, f64)>,
}

struct HostInner {
    raw: *mut N3k0HostOpaque,
    cb_box: *mut Mutex<Sender<EngineEvent>>,
}

pub struct EngineHost {
    inner: RwLock<HostInner>,
    rx: Mutex<Receiver<EngineEvent>>,
}

// EngineHost synchronizes host lifecycle via RwLock and C11 pthread mutexes / atomics.
unsafe impl Send for EngineHost {}
unsafe impl Sync for EngineHost {}

fn to_cstring(s: &str) -> CString {
    let clean: String = s.chars().filter(|&c| c != '\0').collect();
    CString::new(clean).unwrap_or_else(|_| CString::new("").unwrap())
}

impl EngineHost {
    pub fn start(cfg: &HostStartConfig) -> Result<Self, String> {
        n3k0_engine_sys::link_anchor();
        let c_in = to_cstring(&cfg.in_dev);
        let c_out = to_cstring(&cfg.out_dev);
        let c_mon = to_cstring(&cfg.mon_dev);
        let c_rv = to_cstring(&cfg.rvc_voice);
        let c_rv2 = to_cstring(&cfg.rvc_voice2);
        let c_vec = to_cstring(&cfg.rvc_vec);
        let c_fcpe = to_cstring(&cfg.rvc_fcpe);
        let c_idx = to_cstring(&cfg.rvc_index);
        let c_mvc_dir = to_cstring(&cfg.meanvc_dir);
        let c_mvc_r1 = to_cstring(&cfg.meanvc_ref);
        let c_mvc_r2 = to_cstring(&cfg.meanvc_ref2);
        let c_pcnsf = to_cstring(&cfg.pcnsf_model);
        let c_svc_dir = to_cstring(&cfg.seedvc_dir);
        let c_svc_ref = to_cstring(&cfg.seedvc_ref);

        let c_keys: Vec<CString> = cfg.params.iter().map(|(k, _)| to_cstring(k)).collect();
        let key_ptrs: Vec<*const c_char> = c_keys.iter().map(|s| s.as_ptr()).collect();
        let vals: Vec<c_double> = cfg.params.iter().map(|(_, v)| *v).collect();

        let (tx, rx) = mpsc::channel();
        let cb_box = Box::into_raw(Box::new(Mutex::new(tx)));

        let raw_cfg = N3k0HostConfigRaw {
            in_dev: c_in.as_ptr(),
            out_dev: c_out.as_ptr(),
            mon_dev: if cfg.mon_dev.is_empty() {
                std::ptr::null()
            } else {
                c_mon.as_ptr()
            },
            low_latency: if cfg.low_latency { 1 } else { 0 },
            echo_cancel: if cfg.echo_cancel { 1 } else { 0 },
            f0_init: cfg.f0_init,
            timbre_init: cfg.timbre_init,
            h12_init: cfg.h12_init.unwrap_or(f64::NAN),
            conf_init: if cfg.f0_init > 0.0 || cfg.timbre_init > 0.0 {
                cfg.conf_init
            } else {
                f64::NAN
            },
            rvc_voice: if cfg.rvc_voice.is_empty() {
                std::ptr::null()
            } else {
                c_rv.as_ptr()
            },
            rvc_voice2: if cfg.rvc_voice2.is_empty() {
                std::ptr::null()
            } else {
                c_rv2.as_ptr()
            },
            rvc_vec: if cfg.rvc_vec.is_empty() {
                std::ptr::null()
            } else {
                c_vec.as_ptr()
            },
            rvc_fcpe: if cfg.rvc_fcpe.is_empty() {
                std::ptr::null()
            } else {
                c_fcpe.as_ptr()
            },
            rvc_index: if cfg.rvc_index.is_empty() {
                std::ptr::null()
            } else {
                c_idx.as_ptr()
            },
            meanvc_dir: if cfg.meanvc_dir.is_empty() {
                std::ptr::null()
            } else {
                c_mvc_dir.as_ptr()
            },
            meanvc_ref: if cfg.meanvc_ref.is_empty() {
                std::ptr::null()
            } else {
                c_mvc_r1.as_ptr()
            },
            meanvc_ref2: if cfg.meanvc_ref2.is_empty() {
                std::ptr::null()
            } else {
                c_mvc_r2.as_ptr()
            },
            pcnsf_model: if cfg.pcnsf_model.is_empty() {
                std::ptr::null()
            } else {
                c_pcnsf.as_ptr()
            },
            seedvc_dir: if cfg.seedvc_dir.is_empty() {
                std::ptr::null()
            } else {
                c_svc_dir.as_ptr()
            },
            seedvc_ref: if cfg.seedvc_ref.is_empty() {
                std::ptr::null()
            } else {
                c_svc_ref.as_ptr()
            },
            param_keys: if key_ptrs.is_empty() {
                std::ptr::null()
            } else {
                key_ptrs.as_ptr()
            },
            param_vals: if vals.is_empty() {
                std::ptr::null()
            } else {
                vals.as_ptr()
            },
            param_count: key_ptrs.len() as c_int,
        };

        let raw = unsafe { n3k0_host_start(&raw_cfg, Some(event_trampoline), cb_box as *mut c_void) };
        if raw.is_null() {
            unsafe {
                drop(Box::from_raw(cb_box));
            }
            return Err("Failed to start embedded N3K0 DSP engine".to_string());
        }
        Ok(Self {
            inner: RwLock::new(HostInner { raw, cb_box }),
            rx: Mutex::new(rx),
        })
    }

    pub fn is_alive(&self) -> bool {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if g.raw.is_null() {
            return false;
        }
        unsafe { n3k0_host_is_alive(g.raw) != 0 }
    }

    pub fn set_param_id(&self, id: ParamId, val: f64) {
        if !val.is_finite() {
            return;
        }
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if g.raw.is_null() {
            return;
        }
        unsafe {
            n3k0_host_set_param_id(g.raw, id as c_int, val);
        }
    }

    pub fn set_param(&self, key: &str, val: f64) {
        if let Some(id) = ParamId::from_key(key) {
            self.set_param_id(id, val);
        }
    }

    pub fn set_params_id_batch(&self, pairs: &[(ParamId, f64)]) {
        if pairs.is_empty() {
            return;
        }
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if g.raw.is_null() {
            return;
        }
        let items: Vec<ParamKvRaw> = pairs
            .iter()
            .filter_map(|&(id, v)| {
                v.is_finite().then_some(ParamKvRaw {
                    id: id as c_int,
                    val: v,
                })
            })
            .collect();
        if !items.is_empty() {
            unsafe {
                n3k0_host_set_params_id_batch(g.raw, items.as_ptr(), items.len() as c_int);
            }
        }
    }

    pub fn set_params_batch(&self, pairs: &[(String, f64)]) {
        if pairs.is_empty() {
            return;
        }
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if g.raw.is_null() {
            return;
        }
        let items: Vec<ParamKvRaw> = pairs
            .iter()
            .filter_map(|(k, v)| {
                if v.is_finite() {
                    ParamId::from_key(k).map(|id| ParamKvRaw {
                        id: id as c_int,
                        val: *v,
                    })
                } else {
                    None
                }
            })
            .collect();
        if !items.is_empty() {
            unsafe {
                n3k0_host_set_params_id_batch(g.raw, items.as_ptr(), items.len() as c_int);
            }
        }
    }

    pub fn relearn(&self) {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if !g.raw.is_null() {
            unsafe {
                n3k0_host_relearn(g.raw);
            }
        }
    }

    pub fn record_start(&self, wet_path: &str, dry_path: &str) {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if g.raw.is_null() {
            return;
        }
        let cw = to_cstring(wet_path);
        let cd = to_cstring(dry_path);
        unsafe {
            n3k0_host_record_start(g.raw, cw.as_ptr(), cd.as_ptr());
        }
    }

    pub fn record_stop(&self) {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if !g.raw.is_null() {
            unsafe {
                n3k0_host_record_stop(g.raw);
            }
        }
    }

    pub fn rvc_load(&self, voice: &str, voice2: &str, vec: &str, fcpe: &str, index: &str) {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if g.raw.is_null() {
            return;
        }
        let cv = to_cstring(voice);
        let cv2 = to_cstring(voice2);
        let cvec = to_cstring(vec);
        let cfc = to_cstring(fcpe);
        let cidx = to_cstring(index);
        unsafe {
            n3k0_host_rvc_load(
                g.raw,
                cv.as_ptr(),
                cv2.as_ptr(),
                cvec.as_ptr(),
                cfc.as_ptr(),
                cidx.as_ptr(),
            );
        }
    }

    pub fn rvc_unload(&self) {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if !g.raw.is_null() {
            unsafe {
                n3k0_host_rvc_unload(g.raw);
            }
        }
    }

    pub fn meanvc_load(&self, dir: &str, ref1: &str, ref2: &str, preset: i32) {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if g.raw.is_null() {
            return;
        }
        let cd = to_cstring(dir);
        let cr1 = to_cstring(ref1);
        let cr2 = to_cstring(ref2);
        unsafe {
            n3k0_host_meanvc_load(
                g.raw,
                cd.as_ptr(),
                cr1.as_ptr(),
                cr2.as_ptr(),
                preset as c_int,
            );
        }
    }

    pub fn meanvc_unload(&self) {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if !g.raw.is_null() {
            unsafe {
                n3k0_host_meanvc_unload(g.raw);
            }
        }
    }

    pub fn pcnsf_load(&self, model_path: &str) {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if g.raw.is_null() {
            return;
        }
        let cp = to_cstring(model_path);
        unsafe {
            n3k0_host_pcnsf_load(g.raw, cp.as_ptr());
        }
    }

    pub fn pcnsf_unload(&self) {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if !g.raw.is_null() {
            unsafe {
                n3k0_host_pcnsf_unload(g.raw);
            }
        }
    }

    pub fn seedvc_load(&self, dir: &str, ref_path: &str) {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if g.raw.is_null() {
            return;
        }
        let cd = to_cstring(dir);
        let cr = to_cstring(ref_path);
        unsafe {
            n3k0_host_seedvc_load(g.raw, cd.as_ptr(), cr.as_ptr());
        }
    }

    pub fn seedvc_unload(&self) {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if !g.raw.is_null() {
            unsafe {
                n3k0_host_seedvc_unload(g.raw);
            }
        }
    }

    pub fn poll_telemetry(&self, tel: &mut FullTelemetry) -> bool {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if g.raw.is_null() {
            return false;
        }
        unsafe { n3k0_host_poll_telemetry(g.raw, tel as *mut FullTelemetry) != 0 }
    }

    pub fn drain_events(&self) -> Vec<EngineEvent> {
        let mut out = Vec::new();
        if let Ok(rx) = self.rx.lock() {
            while let Ok(ev) = rx.try_recv() {
                out.push(ev);
            }
        }
        out
    }

    pub fn stop(self) {
        self.stop_shared();
    }

    /// Idempotent, thread-safe teardown (safe to invoke through `Arc<EngineHost>`).
    pub fn stop_shared(&self) {
        let (ptr, bx) = {
            let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
            let ptr = g.raw;
            let bx = g.cb_box;
            g.raw = std::ptr::null_mut();
            g.cb_box = std::ptr::null_mut();
            (ptr, bx)
        };
        if !ptr.is_null() {
            unsafe {
                n3k0_host_stop(ptr);
            }
        }
        if !bx.is_null() {
            unsafe {
                drop(Box::from_raw(bx));
            }
        }
    }
}

impl Drop for EngineHost {
    fn drop(&mut self) {
        self.stop_shared();
    }
}

pub fn list_linux_devices_json() -> Option<String> {
    let mut buf = vec![0u8; 131072];
    let rc = unsafe { n3k0_host_list_linux_devices(buf.as_mut_ptr() as *mut c_char, buf.len()) };
    if rc != 0 {
        return None;
    }
    let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..nul]).into_owned())
}

pub fn linux_graph_snapshot_json() -> Option<String> {
    let mut buf = vec![0u8; 262144];
    let rc = unsafe { n3k0_linux_graph_snapshot(buf.as_mut_ptr() as *mut c_char, buf.len()) };
    if rc != 0 {
        return None;
    }
    let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..nul]).into_owned())
}

pub fn linux_graph_event_seq() -> u64 {
    unsafe { n3k0_linux_graph_event_seq() }
}

pub fn linux_set_default_source(source_name: &str) -> bool {
    if source_name.is_empty() {
        return false;
    }
    let cname = to_cstring(source_name);
    unsafe { n3k0_linux_set_default_source(cname.as_ptr()) == 0 }
}

pub fn linux_move_sink_input(idx: u32, sink_name: &str) -> bool {
    if sink_name.is_empty() {
        return false;
    }
    let cname = to_cstring(sink_name);
    unsafe { n3k0_linux_move_sink_input(idx, cname.as_ptr()) == 0 }
}

pub fn linux_move_source_output(idx: u32, source_name: &str) -> bool {
    if source_name.is_empty() {
        return false;
    }
    let cname = to_cstring(source_name);
    unsafe { n3k0_linux_move_source_output(idx, cname.as_ptr()) == 0 }
}

pub fn set_ort_lib_hint(path: &str) {
    let cp = to_cstring(path);
    unsafe {
        n3k0_host_set_ort_lib_hint(cp.as_ptr());
    }
}

pub fn set_asset_dir(dir: &str) {
    let cd = to_cstring(dir);
    unsafe {
        n3k0_host_set_asset_dir(cd.as_ptr());
    }
}

pub fn set_asset_override(rel_path: &str, target_path: &str) {
    let cr = to_cstring(rel_path);
    let ct = to_cstring(target_path);
    unsafe {
        n3k0_host_set_asset_override(cr.as_ptr(), ct.as_ptr());
    }
}

#[cfg(target_os = "android")]
pub fn android_set_monitor_allowed(allowed: bool) {
    unsafe {
        n3k0_android_bridge_set_monitor_allowed(if allowed { 1 } else { 0 });
    }
}

pub fn sample_play_f32(pcm: &[f32], device_name: &str, gain: f32, start_frac: f64) -> bool {
    if pcm.is_empty() {
        return false;
    }
    let cdev = to_cstring(device_name);
    let dev_ptr = if device_name.is_empty() {
        std::ptr::null()
    } else {
        cdev.as_ptr()
    };
    unsafe { n3k0_sample_play_f32(pcm.as_ptr(), pcm.len(), dev_ptr, gain, start_frac) == 0 }
}

pub fn sample_stop() {
    unsafe {
        n3k0_sample_stop();
    }
}

pub fn sample_is_playing() -> bool {
    unsafe { n3k0_sample_is_playing() != 0 }
}

pub fn sample_progress_frac() -> f64 {
    unsafe { n3k0_sample_progress_frac() }
}

#[derive(Debug, Clone)]
pub struct ScheduledParam {
    pub at_sec: f64,
    pub key: String,
    pub val: f64,
}

#[derive(Default)]
pub struct OfflineProcessRequest {
    pub input_f32: Vec<f32>,
    pub low_latency: bool,
    pub f0_init: f64,
    pub timbre_init: f64,
    pub h12_init: Option<f64>,
    pub conf_init: f64,
    pub params: Vec<(String, f64)>,
    pub rvc_voice: String,
    pub rvc_voice2: String,
    pub rvc_vec: String,
    pub rvc_fcpe: String,
    pub rvc_index: String,
    pub meanvc_dir: String,
    pub meanvc_ref: String,
    pub meanvc_ref2: String,
    pub pcnsf_model: String,
    pub seedvc_dir: String,
    pub seedvc_ref: String,
}

pub fn process_offline_f32_ex(
    req: &OfflineProcessRequest,
    sched: &[ScheduledParam],
    trim_latency: bool,
    cancel_flag: Option<&AtomicI32>,
) -> Result<(Vec<f32>, OfflineStats), String> {
    n3k0_engine_sys::link_anchor();
    if req.input_f32.is_empty() {
        return Err("Empty input audio".to_string());
    }
    let mut out = vec![0.0f32; req.input_f32.len()];
    let c_keys: Vec<CString> = req.params.iter().map(|(k, _)| to_cstring(k)).collect();
    let key_ptrs: Vec<*const c_char> = c_keys.iter().map(|s| s.as_ptr()).collect();
    let vals: Vec<c_double> = req.params.iter().map(|(_, v)| *v).collect();
    let s_keys: Vec<CString> = sched.iter().map(|s| to_cstring(&s.key)).collect();
    let s_raw: Vec<N3k0ScheduledParamRaw> = sched
        .iter()
        .zip(s_keys.iter())
        .map(|(s, ck)| N3k0ScheduledParamRaw {
            at_sec: s.at_sec,
            key: ck.as_ptr(),
            val: s.val,
        })
        .collect();
    let c_rv = to_cstring(&req.rvc_voice);
    let c_rv2 = to_cstring(&req.rvc_voice2);
    let c_vec = to_cstring(&req.rvc_vec);
    let c_fcpe = to_cstring(&req.rvc_fcpe);
    let c_idx = to_cstring(&req.rvc_index);
    let c_mdir = to_cstring(&req.meanvc_dir);
    let c_mref = to_cstring(&req.meanvc_ref);
    let c_mref2 = to_cstring(&req.meanvc_ref2);
    let c_pcnsf = to_cstring(&req.pcnsf_model);
    let c_sdir = to_cstring(&req.seedvc_dir);
    let c_sref = to_cstring(&req.seedvc_ref);
    let opt_ptr = |s: &str, cs: &CString| -> *const c_char {
        if s.is_empty() { std::ptr::null() } else { cs.as_ptr() }
    };
    let models = N3k0OfflineModelsRaw {
        rvc_voice: opt_ptr(&req.rvc_voice, &c_rv),
        rvc_voice2: opt_ptr(&req.rvc_voice2, &c_rv2),
        rvc_vec: opt_ptr(&req.rvc_vec, &c_vec),
        rvc_fcpe: opt_ptr(&req.rvc_fcpe, &c_fcpe),
        rvc_index: opt_ptr(&req.rvc_index, &c_idx),
        meanvc_dir: opt_ptr(&req.meanvc_dir, &c_mdir),
        meanvc_ref: opt_ptr(&req.meanvc_ref, &c_mref),
        meanvc_ref2: opt_ptr(&req.meanvc_ref2, &c_mref2),
        pcnsf_model: opt_ptr(&req.pcnsf_model, &c_pcnsf),
        seedvc_dir: opt_ptr(&req.seedvc_dir, &c_sdir),
        seedvc_ref: opt_ptr(&req.seedvc_ref, &c_sref),
    };
    let mut stats = OfflineStats::default();
    let cancel_ptr: *const c_int = match cancel_flag {
        Some(cf) => {
            let _ = cf.load(Ordering::Relaxed);
            cf.as_ptr() as *const c_int
        }
        None => std::ptr::null(),
    };

    let rc = unsafe {
        n3k0_host_process_offline_v2(
            req.input_f32.as_ptr(),
            out.as_mut_ptr(),
            req.input_f32.len(),
            if req.low_latency { 1 } else { 0 },
            req.f0_init,
            req.timbre_init,
            req.h12_init.unwrap_or(f64::NAN),
            if req.f0_init > 0.0 || req.timbre_init > 0.0 {
                req.conf_init
            } else {
                f64::NAN
            },
            if key_ptrs.is_empty() {
                std::ptr::null()
            } else {
                key_ptrs.as_ptr()
            },
            if vals.is_empty() {
                std::ptr::null()
            } else {
                vals.as_ptr()
            },
            key_ptrs.len() as c_int,
            if s_raw.is_empty() {
                std::ptr::null()
            } else {
                s_raw.as_ptr()
            },
            s_raw.len() as c_int,
            &models as *const N3k0OfflineModelsRaw,
            if trim_latency { 1 } else { 0 },
            cancel_ptr,
            &mut stats as *mut OfflineStats,
        )
    };
    if rc == -4 {
        return Err("Offline DSP cancelled".to_string());
    }
    if rc != 0 {
        return Err(format!("Offline DSP engine returned error {rc}"));
    }
    Ok((out, stats))
}

pub fn process_offline_f32(req: &OfflineProcessRequest) -> Result<(Vec<f32>, u32), String> {
    let (out, st) = process_offline_f32_ex(req, &[], true, None)?;
    Ok((out, st.initial_latency_samples))
}

pub fn process_offline_f32_cancellable(
    req: &OfflineProcessRequest,
    cancel_flag: &AtomicI32,
) -> Result<(Vec<f32>, u32), String> {
    let (out, st) = process_offline_f32_ex(req, &[], true, Some(cancel_flag))?;
    Ok((out, st.initial_latency_samples))
}

pub fn c11_abi_layout() -> AbiLayout {
    n3k0_engine_sys::link_anchor();
    let mut layout = AbiLayout::default();
    unsafe {
        n3k0_host_get_abi_layout(&mut layout);
    }
    layout
}

pub fn c11_param_id_from_key(key: &str) -> Option<i32> {
    n3k0_engine_sys::link_anchor();
    let ck = to_cstring(key);
    let id = unsafe { n3k0_host_param_id_from_key(ck.as_ptr()) };
    (id >= 0).then_some(id)
}

pub fn rust_abi_layout() -> AbiLayout {
    AbiLayout {
        tel_size: std::mem::size_of::<FullTelemetry>(),
        off_size: std::mem::size_of::<OfflineStats>(),
        cfg_size: std::mem::size_of::<N3k0HostConfigRaw>(),
        kv_size: std::mem::size_of::<ParamKvRaw>(),
        sched_size: std::mem::size_of::<N3k0ScheduledParamRaw>(),
        param_count: ParamId::COUNT as c_int,
        off_tel_in_db: std::mem::offset_of!(FullTelemetry, in_db),
        off_tel_rvc_state: std::mem::offset_of!(FullTelemetry, rvc_state),
        off_tel_spec_post: std::mem::offset_of!(FullTelemetry, spec_post),
        off_off_final_lat: std::mem::offset_of!(OfflineStats, final_latency_samples),
        off_off_rvc_sr: std::mem::offset_of!(OfflineStats, rvc_sr),
    }
}

/// Runs the in-process GTCRN async-load transition regression hook.
/// Returns `Ok(None)` if ORT / `gtcrn_simple.onnx` is unavailable, or `Ok(Some((max_zero_run, active)))`.
pub fn test_gtcrn_async_zero_gap() -> Result<Option<(i32, bool)>, String> {
    let mut max_zero: c_int = 0;
    let mut active: c_int = 0;
    let rc = unsafe { n3k0_host_test_gtcrn_async_zero_gap(&mut max_zero, &mut active) };
    if rc == 1 {
        return Ok(None);
    }
    if rc != 0 {
        return Err(format!("gtcrn async hook returned error {rc}"));
    }
    Ok(Some((max_zero, active != 0)))
}

#[cfg(target_os = "android")]
extern "C" {
    fn n3k0_android_bridge_get_capture_sr() -> c_int;
    fn n3k0_android_bridge_is_capture_silenced() -> c_int;
}

#[cfg(target_os = "android")]
pub fn android_get_capture_sr() -> u32 {
    let sr = unsafe { n3k0_android_bridge_get_capture_sr() };
    if (8_000..=192_000).contains(&sr) {
        sr as u32
    } else {
        48_000
    }
}

#[cfg(target_os = "android")]
pub fn android_is_capture_silenced() -> bool {
    unsafe { n3k0_android_bridge_is_capture_silenced() != 0 }
}
