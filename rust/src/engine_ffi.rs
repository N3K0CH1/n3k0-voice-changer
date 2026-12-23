//! Safe Rust FFI bindings to `src/n3k0_engine_api.h` (battle-tested C11 in-process DSP engine).

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_int, c_uint, c_void};
use std::sync::mpsc::{self, Receiver, Sender};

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

extern "C" {
    fn n3k0_host_start(cfg: *const N3k0HostConfigRaw, cb: Option<N3k0EventCb>, user: *mut c_void) -> *mut N3k0HostOpaque;
    fn n3k0_host_stop(h: *mut N3k0HostOpaque);
    fn n3k0_host_is_alive(h: *const N3k0HostOpaque) -> c_int;
    fn n3k0_host_set_param(h: *mut N3k0HostOpaque, key: *const c_char, val: c_double) -> c_int;
    fn n3k0_host_set_params_batch(h: *mut N3k0HostOpaque, keys: *const *const c_char, vals: *const c_double, count: c_int) -> c_int;
    fn n3k0_host_relearn(h: *mut N3k0HostOpaque);
    fn n3k0_host_record_start(h: *mut N3k0HostOpaque, wet_path: *const c_char, dry_path: *const c_char);
    fn n3k0_host_record_stop(h: *mut N3k0HostOpaque);
    fn n3k0_host_rvc_load(h: *mut N3k0HostOpaque, voice: *const c_char, voice2: *const c_char, vec: *const c_char, fcpe: *const c_char, index: *const c_char);
    fn n3k0_host_rvc_unload(h: *mut N3k0HostOpaque);
    fn n3k0_host_poll_telemetry(h: *mut N3k0HostOpaque, out: *mut FullTelemetry) -> c_int;
    fn n3k0_host_list_win_devices(json_buf: *mut c_char, buf_cap: usize) -> c_int;
    fn n3k0_host_process_offline_f32(
        in_f32: *const f32,
        out_f32: *mut f32,
        n_samples: usize,
        low_latency: c_int,
        f0_init: c_double,
        timbre_init: c_double,
        h12_init: c_double,
        conf_init: c_double,
        param_keys: *const *const c_char,
        param_vals: *const c_double,
        param_count: c_int,
        rvc_voice: *const c_char,
        rvc_voice2: *const c_char,
        rvc_vec: *const c_char,
        rvc_fcpe: *const c_char,
        rvc_index: *const c_char,
        out_latency_samples: *mut c_uint,
    ) -> c_int;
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
    let tx = unsafe { &*(user as *const Sender<EngineEvent>) };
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
    let _ = tx.send(ev);
}

#[derive(Debug, Clone)]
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
    pub params: Vec<(String, f64)>,
}

pub struct EngineHost {
    raw: *mut N3k0HostOpaque,
    cb_box: *mut Sender<EngineEvent>,
    rx: Receiver<EngineEvent>,
}

// EngineHost methods synchronize via C pthread mutexes and atomics.
unsafe impl Send for EngineHost {}

fn to_cstring(s: &str) -> CString {
    let clean: String = s.chars().filter(|&c| c != '\0').collect();
    CString::new(clean).unwrap_or_else(|_| CString::new("").unwrap())
}

impl EngineHost {
    pub fn start(cfg: &HostStartConfig) -> Result<Self, String> {
        let c_in = to_cstring(&cfg.in_dev);
        let c_out = to_cstring(&cfg.out_dev);
        let c_mon = to_cstring(&cfg.mon_dev);
        let c_rv = to_cstring(&cfg.rvc_voice);
        let c_rv2 = to_cstring(&cfg.rvc_voice2);
        let c_vec = to_cstring(&cfg.rvc_vec);
        let c_fcpe = to_cstring(&cfg.rvc_fcpe);
        let c_idx = to_cstring(&cfg.rvc_index);

        let c_keys: Vec<CString> = cfg.params.iter().map(|(k, _)| to_cstring(k)).collect();
        let key_ptrs: Vec<*const c_char> = c_keys.iter().map(|s| s.as_ptr()).collect();
        let vals: Vec<c_double> = cfg.params.iter().map(|(_, v)| *v).collect();

        let (tx, rx) = mpsc::channel();
        let cb_box = Box::into_raw(Box::new(tx));

        let raw_cfg = N3k0HostConfigRaw {
            in_dev: c_in.as_ptr(),
            out_dev: c_out.as_ptr(),
            mon_dev: if cfg.mon_dev.is_empty() { std::ptr::null() } else { c_mon.as_ptr() },
            low_latency: if cfg.low_latency { 1 } else { 0 },
            echo_cancel: if cfg.echo_cancel { 1 } else { 0 },
            f0_init: cfg.f0_init,
            timbre_init: cfg.timbre_init,
            h12_init: cfg.h12_init.unwrap_or(f64::NAN),
            conf_init: if cfg.f0_init > 0.0 || cfg.timbre_init > 0.0 { cfg.conf_init } else { f64::NAN },
            rvc_voice: if cfg.rvc_voice.is_empty() { std::ptr::null() } else { c_rv.as_ptr() },
            rvc_voice2: if cfg.rvc_voice2.is_empty() { std::ptr::null() } else { c_rv2.as_ptr() },
            rvc_vec: if cfg.rvc_vec.is_empty() { std::ptr::null() } else { c_vec.as_ptr() },
            rvc_fcpe: if cfg.rvc_fcpe.is_empty() { std::ptr::null() } else { c_fcpe.as_ptr() },
            rvc_index: if cfg.rvc_index.is_empty() { std::ptr::null() } else { c_idx.as_ptr() },
            param_keys: if key_ptrs.is_empty() { std::ptr::null() } else { key_ptrs.as_ptr() },
            param_vals: if vals.is_empty() { std::ptr::null() } else { vals.as_ptr() },
            param_count: key_ptrs.len() as c_int,
        };

        let raw = unsafe { n3k0_host_start(&raw_cfg, Some(event_trampoline), cb_box as *mut c_void) };
        if raw.is_null() {
            unsafe { drop(Box::from_raw(cb_box)); }
            return Err("Failed to start embedded N3K0 DSP engine".to_string());
        }
        Ok(Self { raw, cb_box, rx })
    }

    pub fn is_alive(&self) -> bool {
        if self.raw.is_null() {
            return false;
        }
        unsafe { n3k0_host_is_alive(self.raw) != 0 }
    }

    pub fn set_param(&self, key: &str, val: f64) {
        if self.raw.is_null() || !val.is_finite() {
            return;
        }
        let ck = to_cstring(key);
        unsafe {
            n3k0_host_set_param(self.raw, ck.as_ptr(), val);
        }
    }

    pub fn set_params_batch(&self, pairs: &[(String, f64)]) {
        if self.raw.is_null() || pairs.is_empty() {
            return;
        }
        let c_keys: Vec<CString> = pairs.iter().filter(|(_, v)| v.is_finite()).map(|(k, _)| to_cstring(k)).collect();
        let key_ptrs: Vec<*const c_char> = c_keys.iter().map(|s| s.as_ptr()).collect();
        let vals: Vec<c_double> = pairs.iter().filter(|(_, v)| v.is_finite()).map(|(_, v)| *v).collect();
        if !key_ptrs.is_empty() {
            unsafe {
                n3k0_host_set_params_batch(self.raw, key_ptrs.as_ptr(), vals.as_ptr(), key_ptrs.len() as c_int);
            }
        }
    }

    pub fn relearn(&self) {
        if !self.raw.is_null() {
            unsafe { n3k0_host_relearn(self.raw); }
        }
    }

    pub fn record_start(&self, wet_path: &str, dry_path: &str) {
        if self.raw.is_null() {
            return;
        }
        let cw = to_cstring(wet_path);
        let cd = to_cstring(dry_path);
        unsafe { n3k0_host_record_start(self.raw, cw.as_ptr(), cd.as_ptr()); }
    }

    pub fn record_stop(&self) {
        if !self.raw.is_null() {
            unsafe { n3k0_host_record_stop(self.raw); }
        }
    }

    pub fn rvc_load(&self, voice: &str, voice2: &str, vec: &str, fcpe: &str, index: &str) {
        if self.raw.is_null() {
            return;
        }
        let cv = to_cstring(voice);
        let cv2 = to_cstring(voice2);
        let cvec = to_cstring(vec);
        let cfc = to_cstring(fcpe);
        let cidx = to_cstring(index);
        unsafe {
            n3k0_host_rvc_load(self.raw, cv.as_ptr(), cv2.as_ptr(), cvec.as_ptr(), cfc.as_ptr(), cidx.as_ptr());
        }
    }

    pub fn rvc_unload(&self) {
        if !self.raw.is_null() {
            unsafe { n3k0_host_rvc_unload(self.raw); }
        }
    }

    pub fn poll_telemetry(&self, tel: &mut FullTelemetry) -> bool {
        if self.raw.is_null() {
            return false;
        }
        unsafe { n3k0_host_poll_telemetry(self.raw, tel as *mut FullTelemetry) != 0 }
    }

    pub fn drain_events(&self) -> Vec<EngineEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            out.push(ev);
        }
        out
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if !self.raw.is_null() {
            let ptr = self.raw;
            self.raw = std::ptr::null_mut();
            // Joins audio thread and clears callback before freeing cb_box
            unsafe { n3k0_host_stop(ptr); }
        }
        if !self.cb_box.is_null() {
            let bx = self.cb_box;
            self.cb_box = std::ptr::null_mut();
            unsafe { drop(Box::from_raw(bx)); }
        }
    }
}

impl Drop for EngineHost {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

pub fn list_win_devices_json() -> Option<String> {
    let mut buf = vec![0u8; 65536];
    let rc = unsafe { n3k0_host_list_win_devices(buf.as_mut_ptr() as *mut c_char, buf.len()) };
    if rc != 0 {
        return None;
    }
    let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..nul].to_vec()).ok()
}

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
}

pub fn process_offline_f32(req: &OfflineProcessRequest) -> Result<(Vec<f32>, u32), String> {
    if req.input_f32.is_empty() {
        return Err("Empty input audio".to_string());
    }
    let mut out = vec![0.0f32; req.input_f32.len()];
    let c_keys: Vec<CString> = req.params.iter().map(|(k, _)| to_cstring(k)).collect();
    let key_ptrs: Vec<*const c_char> = c_keys.iter().map(|s| s.as_ptr()).collect();
    let vals: Vec<c_double> = req.params.iter().map(|(_, v)| *v).collect();
    let c_rv = to_cstring(&req.rvc_voice);
    let c_rv2 = to_cstring(&req.rvc_voice2);
    let c_vec = to_cstring(&req.rvc_vec);
    let c_fcpe = to_cstring(&req.rvc_fcpe);
    let c_idx = to_cstring(&req.rvc_index);
    let mut lat_samples: c_uint = 0;

    let rc = unsafe {
        n3k0_host_process_offline_f32(
            req.input_f32.as_ptr(),
            out.as_mut_ptr(),
            req.input_f32.len(),
            if req.low_latency { 1 } else { 0 },
            req.f0_init,
            req.timbre_init,
            req.h12_init.unwrap_or(f64::NAN),
            if req.f0_init > 0.0 || req.timbre_init > 0.0 { req.conf_init } else { f64::NAN },
            if key_ptrs.is_empty() { std::ptr::null() } else { key_ptrs.as_ptr() },
            if vals.is_empty() { std::ptr::null() } else { vals.as_ptr() },
            key_ptrs.len() as c_int,
            if req.rvc_voice.is_empty() { std::ptr::null() } else { c_rv.as_ptr() },
            if req.rvc_voice2.is_empty() { std::ptr::null() } else { c_rv2.as_ptr() },
            if req.rvc_vec.is_empty() { std::ptr::null() } else { c_vec.as_ptr() },
            if req.rvc_fcpe.is_empty() { std::ptr::null() } else { c_fcpe.as_ptr() },
            if req.rvc_index.is_empty() { std::ptr::null() } else { c_idx.as_ptr() },
            &mut lat_samples as *mut c_uint,
        )
    };
    if rc != 0 {
        return Err(format!("Offline DSP engine returned error {rc}"));
    }
    Ok((out, lat_samples))
}
