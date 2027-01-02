//! Cross-platform (Linux + Windows) pure-Rust CLAP 1.2 ABI host test.
//! Loads `N3K0VoiceChanger.clap` dynamically and exercises plugin discovery, version match,
//! sample-rate gating, parameters/flags/flush, null/missing input zero-fill, timed events,
//! latency restart negotiation, odd frame counts with NaN sanitization, reset, and `clap.state`.

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::PathBuf;
use std::ptr;

use crate::common::{read_cargo_version, repo_root, TempDir};

type ClapId = u32;

#[repr(C)]
#[derive(Clone, Copy)]
struct ClapVersion {
    major: u32,
    minor: u32,
    revision: u32,
}

#[repr(C)]
struct ClapPluginDescriptor {
    clap_version: ClapVersion,
    id: *const c_char,
    name: *const c_char,
    vendor: *const c_char,
    url: *const c_char,
    manual_url: *const c_char,
    support_url: *const c_char,
    version: *const c_char,
    description: *const c_char,
    features: *const *const c_char,
}

#[repr(C)]
struct ClapHost {
    clap_version: ClapVersion,
    host_data: *mut c_void,
    name: *const c_char,
    vendor: *const c_char,
    url: *const c_char,
    version: *const c_char,
    get_extension: Option<unsafe extern "C" fn(*const ClapHost, *const c_char) -> *const c_void>,
    request_restart: Option<unsafe extern "C" fn(*const ClapHost)>,
    request_process: Option<unsafe extern "C" fn(*const ClapHost)>,
    request_callback: Option<unsafe extern "C" fn(*const ClapHost)>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ClapEventHeader {
    size: u32,
    time: u32,
    space_id: u16,
    ev_type: u16,
    flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ClapEventParamValue {
    header: ClapEventHeader,
    param_id: ClapId,
    cookie: *mut c_void,
    note_id: i32,
    port_index: i16,
    channel: i16,
    key: i16,
    value: f64,
}

#[repr(C)]
struct ClapInputEvents {
    ctx: *mut c_void,
    size: Option<unsafe extern "C" fn(*const ClapInputEvents) -> u32>,
    get: Option<unsafe extern "C" fn(*const ClapInputEvents, u32) -> *const ClapEventHeader>,
}

#[repr(C)]
struct ClapAudioBuffer {
    data32: *mut *mut f32,
    data64: *mut *mut f64,
    channel_count: u32,
    latency: u32,
    constant_mask: u64,
}

#[repr(C)]
struct ClapProcess {
    steady_time: i64,
    frames_count: u32,
    transport: *const c_void,
    audio_inputs: *const ClapAudioBuffer,
    audio_outputs: *mut ClapAudioBuffer,
    audio_inputs_count: u32,
    audio_outputs_count: u32,
    in_events: *const ClapInputEvents,
    out_events: *const c_void,
}

#[repr(C)]
struct ClapPlugin {
    desc: *const ClapPluginDescriptor,
    plugin_data: *mut c_void,
    init: Option<unsafe extern "C" fn(*const ClapPlugin) -> bool>,
    destroy: Option<unsafe extern "C" fn(*const ClapPlugin)>,
    activate: Option<unsafe extern "C" fn(*const ClapPlugin, f64, u32, u32) -> bool>,
    deactivate: Option<unsafe extern "C" fn(*const ClapPlugin)>,
    start_processing: Option<unsafe extern "C" fn(*const ClapPlugin) -> bool>,
    stop_processing: Option<unsafe extern "C" fn(*const ClapPlugin)>,
    reset: Option<unsafe extern "C" fn(*const ClapPlugin)>,
    process: Option<unsafe extern "C" fn(*const ClapPlugin, *const ClapProcess) -> i32>,
    get_extension: Option<unsafe extern "C" fn(*const ClapPlugin, *const c_char) -> *const c_void>,
    on_main_thread: Option<unsafe extern "C" fn(*const ClapPlugin)>,
}

#[repr(C)]
struct ClapPluginLatency {
    get: Option<unsafe extern "C" fn(*const ClapPlugin) -> u32>,
}

#[repr(C)]
struct ClapHostLatency {
    changed: Option<unsafe extern "C" fn(*const ClapHost)>,
}

#[repr(C)]
struct ClapParamInfo {
    id: ClapId,
    flags: u32,
    cookie: *mut c_void,
    name: [c_char; 256],
    module: [c_char; 1024],
    min_value: f64,
    max_value: f64,
    default_value: f64,
}

#[repr(C)]
struct ClapPluginParams {
    count: Option<unsafe extern "C" fn(*const ClapPlugin) -> u32>,
    get_info: Option<unsafe extern "C" fn(*const ClapPlugin, u32, *mut ClapParamInfo) -> bool>,
    get_value: Option<unsafe extern "C" fn(*const ClapPlugin, ClapId, *mut f64) -> bool>,
    value_to_text: Option<unsafe extern "C" fn(*const ClapPlugin, ClapId, f64, *mut c_char, u32) -> bool>,
    text_to_value: Option<unsafe extern "C" fn(*const ClapPlugin, ClapId, *const c_char, *mut f64) -> bool>,
    flush: Option<unsafe extern "C" fn(*const ClapPlugin, *const ClapInputEvents, *const c_void)>,
}

#[repr(C)]
struct ClapHostParams {
    rescan: Option<unsafe extern "C" fn(*const ClapHost, u32)>,
    clear: Option<unsafe extern "C" fn(*const ClapHost, ClapId, u32)>,
    request_flush: Option<unsafe extern "C" fn(*const ClapHost)>,
}

#[repr(C)]
struct ClapPluginFactory {
    get_plugin_count: Option<unsafe extern "C" fn(*const ClapPluginFactory) -> u32>,
    get_plugin_descriptor:
        Option<unsafe extern "C" fn(*const ClapPluginFactory, u32) -> *const ClapPluginDescriptor>,
    create_plugin: Option<
        unsafe extern "C" fn(
            *const ClapPluginFactory,
            *const ClapHost,
            *const c_char,
        ) -> *const ClapPlugin,
    >,
}

#[repr(C)]
struct ClapPluginEntry {
    clap_version: ClapVersion,
    init: Option<unsafe extern "C" fn(*const c_char) -> bool>,
    deinit: Option<unsafe extern "C" fn()>,
    get_factory: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
}

#[repr(C)]
struct ClapIStream {
    ctx: *mut c_void,
    read: Option<unsafe extern "C" fn(*const ClapIStream, *mut c_void, u64) -> i64>,
}

#[repr(C)]
struct ClapOStream {
    ctx: *mut c_void,
    write: Option<unsafe extern "C" fn(*const ClapOStream, *const c_void, u64) -> i64>,
}

#[repr(C)]
struct ClapPluginState {
    save: Option<unsafe extern "C" fn(*const ClapPlugin, *const ClapOStream) -> bool>,
    load: Option<unsafe extern "C" fn(*const ClapPlugin, *const ClapIStream) -> bool>,
}

// --------------------------------------------------------------------------- Host Callbacks & Helpers

struct HostState {
    cb_req: i32,
    lat_changed: i32,
    restart_req: i32,
    rescan_req: i32,
}

unsafe extern "C" fn h_lat_changed(h: *const ClapHost) {
    let st = &mut *((*h).host_data as *mut HostState);
    st.lat_changed += 1;
}

unsafe extern "C" fn h_par_rescan(h: *const ClapHost, flags: u32) {
    let st = &mut *((*h).host_data as *mut HostState);
    if (flags & 1) != 0 {
        st.rescan_req += 1;
    }
}

unsafe extern "C" fn h_par_clear(_h: *const ClapHost, _id: ClapId, _flags: u32) {}

static K_HOST_LAT: ClapHostLatency = ClapHostLatency {
    changed: Some(h_lat_changed),
};
static K_HOST_PAR: ClapHostParams = ClapHostParams {
    rescan: Some(h_par_rescan),
    clear: Some(h_par_clear),
    request_flush: None,
};

unsafe extern "C" fn h_get_ext(_h: *const ClapHost, id: *const c_char) -> *const c_void {
    let s = CStr::from_ptr(id).to_bytes();
    if s == b"clap.latency" {
        &K_HOST_LAT as *const ClapHostLatency as *const c_void
    } else if s == b"clap.params" {
        &K_HOST_PAR as *const ClapHostParams as *const c_void
    } else {
        ptr::null()
    }
}

unsafe extern "C" fn h_noop(_h: *const ClapHost) {}

unsafe extern "C" fn h_restart(h: *const ClapHost) {
    let st = &mut *((*h).host_data as *mut HostState);
    st.restart_req += 1;
}

unsafe extern "C" fn h_callback(h: *const ClapHost) {
    let st = &mut *((*h).host_data as *mut HostState);
    st.cb_req += 1;
}

struct MemStream {
    buf: Vec<u8>,
    pos: usize,
}

unsafe extern "C" fn ms_write(s: *const ClapOStream, buf: *const c_void, sz: u64) -> i64 {
    let m = &mut *((*s).ctx as *mut MemStream);
    let n = sz as usize;
    if m.buf.len().saturating_add(n) > 4096 {
        return -1;
    }
    let slice = std::slice::from_raw_parts(buf as *const u8, n);
    m.buf.extend_from_slice(slice);
    n as i64
}

unsafe extern "C" fn ms_read(s: *const ClapIStream, buf: *mut c_void, sz: u64) -> i64 {
    let m = &mut *((*s).ctx as *mut MemStream);
    let rem = m.buf.len().saturating_sub(m.pos);
    if rem == 0 {
        return 0;
    }
    let n = (sz as usize).min(rem);
    ptr::copy_nonoverlapping(m.buf.as_ptr().add(m.pos), buf as *mut u8, n);
    m.pos += n;
    n as i64
}

struct EvList {
    items: [ClapEventParamValue; 4],
    count: u32,
}

unsafe extern "C" fn ev_size(l: *const ClapInputEvents) -> u32 {
    (*((*l).ctx as *const EvList)).count
}

unsafe extern "C" fn ev_get(l: *const ClapInputEvents, i: u32) -> *const ClapEventHeader {
    &(*((*l).ctx as *const EvList)).items[i as usize].header
}

fn empty_param_ev() -> ClapEventParamValue {
    ClapEventParamValue {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventParamValue>() as u32,
            time: 0,
            space_id: 0,
            ev_type: 5, // CLAP_EVENT_PARAM_VALUE
            flags: 0,
        },
        param_id: 0,
        cookie: ptr::null_mut(),
        note_id: 0,
        port_index: 0,
        channel: 0,
        key: 0,
        value: 0.0,
    }
}

// --------------------------------------------------------------------------- Platform Library Loader

struct DynLib {
    #[cfg(unix)]
    handle: *mut c_void,
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HMODULE,
}

impl DynLib {
    #[cfg(unix)]
    unsafe fn open(path: &std::path::Path) -> Self {
        let cpath = CString::new(path.to_str().expect("utf8 path")).expect("cstr");
        let h = libc::dlopen(cpath.as_ptr(), libc::RTLD_NOW);
        assert!(!h.is_null(), "dlopen({}) failed", path.display());
        Self { handle: h }
    }

    #[cfg(unix)]
    unsafe fn symbol(&self, name: &str) -> *const c_void {
        let cname = CString::new(name).unwrap();
        libc::dlsym(self.handle, cname.as_ptr()) as *const c_void
    }

    #[cfg(windows)]
    unsafe fn open(path: &std::path::Path) -> Self {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let h = LoadLibraryW(wide.as_ptr());
        assert!(!h.is_null(), "LoadLibraryW({}) failed", path.display());
        Self { handle: h }
    }

    #[cfg(windows)]
    unsafe fn symbol(&self, name: &str) -> *const c_void {
        use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
        let cname = CString::new(name).unwrap();
        match GetProcAddress(self.handle, cname.as_ptr() as *const u8) {
            Some(f) => f as *const c_void,
            None => ptr::null(),
        }
    }
}

impl Drop for DynLib {
    fn drop(&mut self) {
        unsafe {
            #[cfg(unix)]
            if !self.handle.is_null() {
                libc::dlclose(self.handle);
            }
            #[cfg(windows)]
            if !self.handle.is_null() {
                windows_sys::Win32::Foundation::FreeLibrary(self.handle);
            }
        }
    }
}

#[cfg(unix)]
fn parse_c_sources_env(root: &std::path::Path) -> std::collections::BTreeMap<String, Vec<String>> {
    let txt = std::fs::read_to_string(root.join("scripts/c_sources.env"))
        .expect("read scripts/c_sources.env");
    let mut map = std::collections::BTreeMap::new();
    for line in txt.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            map.insert(
                k.trim().to_string(),
                v.trim()
                    .trim_matches('"')
                    .split_whitespace()
                    .map(ToString::to_string)
                    .collect(),
            );
        }
    }
    map
}

fn locate_or_build_clap(td: &TempDir) -> Option<PathBuf> {
    let root = repo_root();
    let built = root.join("N3K0VoiceChanger.clap");
    if built.is_file() {
        return Some(built);
    }
    #[cfg(unix)]
    {
        let out_so = td.path().join("N3K0VoiceChanger.clap");
        let ver = read_cargo_version();
        let manifest = parse_c_sources_env(&root);
        let mut cmd = std::process::Command::new("gcc");
        cmd.args([
            "-O2",
            "-std=gnu11",
            "-fPIC",
            "-shared",
            "-fvisibility=hidden",
            "-Wl,--exclude-libs,ALL",
            "-DN3K0_DSP_PURE_ONLY=1",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-I",
        ])
        .arg(&root)
        .arg("-isystem")
        .arg(root.join("third_party"))
        .arg(format!("-DN3K0_VERSION=\"{ver}\""));
        for key in ["N3K0_CLAP_LIB_SRCS", "N3K0_CLAP_PLUGIN_SRCS"] {
            for rel in manifest
                .get(key)
                .unwrap_or_else(|| panic!("missing {key} in scripts/c_sources.env"))
            {
                cmd.arg(root.join(rel));
            }
        }
        let status = cmd.args(["-lm", "-lpthread", "-o"]).arg(&out_so).output();
        if let Ok(out) = status {
            assert!(
                out.status.success(),
                "gcc CLAP compile failed:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            return Some(out_so);
        }
    }
    let _ = td;
    None
}

fn goertzel_power(samples: &[f32], sr: f64, freq_hz: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * freq_hz / sr;
    let coeff = 2.0 * w.cos();
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for &x in samples {
        let s0 = (x as f64) + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(1e-18)
}

#[test]
fn clap_plugin_abi_full_lifecycle() {
    let td = TempDir::new("clap-abi");
    let Some(clap_path) = locate_or_build_clap(&td) else {
        if std::env::var("N3K0_REQUIRE_ENGINE").ok().as_deref() == Some("1") {
            panic!("N3K0_REQUIRE_ENGINE=1 is set, but N3K0VoiceChanger.clap is missing and could not be built");
        }
        eprintln!("SKIP N3K0VoiceChanger.clap not built and gcc unavailable");
        return;
    };
    let expected_ver = read_cargo_version();

    unsafe {
        let lib = DynLib::open(&clap_path);
        let entry_ptr = lib.symbol("clap_entry") as *const ClapPluginEntry;
        assert!(!entry_ptr.is_null(), "clap_entry symbol missing");
        let e = &*entry_ptr;
        assert_eq!(e.clap_version.major, 1);
        assert_eq!(e.clap_version.minor, 2);

        let c_path = CString::new(clap_path.to_str().unwrap()).unwrap();
        assert!((e.init.unwrap())(c_path.as_ptr()));

        let factory_id = CString::new("clap.plugin-factory").unwrap();
        let f_ptr = (e.get_factory.unwrap())(factory_id.as_ptr()) as *const ClapPluginFactory;
        assert!(!f_ptr.is_null());
        let f = &*f_ptr;
        assert_eq!((f.get_plugin_count.unwrap())(f_ptr), 1);

        let d_ptr = (f.get_plugin_descriptor.unwrap())(f_ptr, 0);
        assert!(!d_ptr.is_null());
        let d = &*d_ptr;
        let desc_ver = CStr::from_ptr(d.version).to_str().unwrap();
        assert_eq!(desc_ver, expected_ver, "CLAP descriptor version mismatch");

        let mut hstate = HostState {
            cb_req: 0,
            lat_changed: 0,
            restart_req: 0,
            rescan_req: 0,
        };
        let c_name = CString::new("test").unwrap();
        let c_vend = CString::new("n3k0").unwrap();
        let c_empty = CString::new("").unwrap();
        let c_ver = CString::new("1.0").unwrap();
        let host = ClapHost {
            clap_version: ClapVersion {
                major: 1,
                minor: 2,
                revision: 0,
            },
            host_data: &mut hstate as *mut HostState as *mut c_void,
            name: c_name.as_ptr(),
            vendor: c_vend.as_ptr(),
            url: c_empty.as_ptr(),
            version: c_ver.as_ptr(),
            get_extension: Some(h_get_ext),
            request_restart: Some(h_restart),
            request_process: Some(h_noop),
            request_callback: Some(h_callback),
        };

        let p_ptr = (f.create_plugin.unwrap())(f_ptr, &host, d.id);
        assert!(!p_ptr.is_null());
        let p = &*p_ptr;
        assert!((p.init.unwrap())(p_ptr));
        // Invalid sample rates rejected; universal DAW rates (44.1 / 48 / 96 kHz) supported
        assert!(!(p.activate.unwrap())(p_ptr, 0.0, 64, 1024));
        assert!(!(p.activate.unwrap())(p_ptr, 8000.0, 64, 1024));
        assert!(!(p.activate.unwrap())(p_ptr, 768000.0, 64, 1024));

        // Verify universal DAW sample rates (44.1 / 48 / 88.2 / 96 kHz):
        // monotonic proportional latency, odd block sizes, RT reset(), zero-gap continuity,
        // and 220 Hz sine spectral preservation through the precomputed Blackman-sinc LUT resampler!
        let id_lat_early = CString::new("clap.latency").unwrap();
        let id_par_early = CString::new("clap.params").unwrap();
        let lat_early =
            &*((p.get_extension.unwrap())(p_ptr, id_lat_early.as_ptr()) as *const ClapPluginLatency);
        let par_early =
            &*((p.get_extension.unwrap())(p_ptr, id_par_early.as_ptr()) as *const ClapPluginParams);
        // Configure Pitch=Off (param 1=0.0) & Formant=1.0 (param 2=1.0) BEFORE the rate loop so
        // every sample rate reports apples-to-apples latency and 220 Hz passes unshifted through
        // the full 48 kHz Pure-DSP engine + I/O Blackman-sinc LUT resampler.
        let mut cfg_ev = EvList {
            items: [empty_param_ev(); 4],
            count: 2,
        };
        cfg_ev.items[0].param_id = 1;
        cfg_ev.items[0].value = 0.0;
        cfg_ev.items[1].param_id = 2;
        cfg_ev.items[1].value = 1.0;
        let cfg_in = ClapInputEvents {
            ctx: &mut cfg_ev as *mut EvList as *mut c_void,
            size: Some(ev_size),
            get: Some(ev_get),
        };
        (par_early.flush.unwrap())(p_ptr, &cfg_in, ptr::null());

        let mut reported_lats: Vec<(f64, u32)> = Vec::new();
        for &sr_hz in &[44100.0_f64, 48000.0_f64, 88200.0_f64, 96000.0_f64] {
            assert!(
                (p.activate.unwrap())(p_ptr, sr_hz, 64, 1024),
                "CLAP plugin must activate cleanly at {sr_hz} Hz"
            );
            let sr_lat = (lat_early.get.unwrap())(p_ptr);
            assert!(
                sr_lat > 256,
                "CLAP latency at {sr_hz} Hz must exceed 256 samples (got {sr_lat})"
            );
            reported_lats.push((sr_hz, sr_lat));

            assert!((p.start_processing.unwrap())(p_ptr));
            let mut r_in_l = [0.0f32; 512];
            let mut r_in_r = [0.0f32; 512];
            let mut r_out_l = [0.0f32; 512];
            let mut r_out_r = [0.0f32; 512];
            let mut r_in_p = [r_in_l.as_mut_ptr(), r_in_r.as_mut_ptr()];
            let mut r_out_p = [r_out_l.as_mut_ptr(), r_out_r.as_mut_ptr()];
            let r_ib = ClapAudioBuffer {
                data32: r_in_p.as_mut_ptr(),
                data64: ptr::null_mut(),
                channel_count: 2,
                latency: 0,
                constant_mask: 0,
            };
            let mut r_ob = ClapAudioBuffer {
                data32: r_out_p.as_mut_ptr(),
                data64: ptr::null_mut(),
                channel_count: 2,
                latency: 0,
                constant_mask: 0,
            };
            let block_sizes: [u32; 5] = [512, 137, 333, 77, 512];
            let mut collected: Vec<f32> = Vec::new();
            let mut ph = 0.0f64;
            let total_blocks = if sr_hz > 60000.0 { 110 } else { 64 };
            for blk in 0..total_blocks {
                let nf = block_sizes[blk % block_sizes.len()];
                for i in 0..(nf as usize) {
                    let s = (0.3 * (2.0 * std::f64::consts::PI * 220.0 * ph / sr_hz).sin()) as f32;
                    r_in_l[i] = s;
                    r_in_r[i] = s;
                    ph += 1.0;
                }
                let pr = ClapProcess {
                    steady_time: 0,
                    frames_count: nf,
                    transport: ptr::null(),
                    audio_inputs: &r_ib,
                    audio_outputs: &mut r_ob,
                    audio_inputs_count: 1,
                    audio_outputs_count: 1,
                    in_events: ptr::null(),
                    out_events: ptr::null(),
                };
                assert_eq!((p.process.unwrap())(p_ptr, &pr), 1);
                for &v in r_out_l[..nf as usize]
                    .iter()
                    .chain(r_out_r[..nf as usize].iter())
                {
                    assert!(v.is_finite(), "non-finite output at {sr_hz} Hz");
                }
                collected.extend_from_slice(&r_out_l[..nf as usize]);
            }
            let steady_start = (sr_lat as usize + (sr_hz * 0.15) as usize).min(collected.len() / 2);
            let steady = &collected[steady_start..];
            let peak = steady.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
            assert!(
                peak > 0.02,
                "expected active resampled audio at {sr_hz} Hz, got peak={peak}"
            );
            let mut max_zero = 0usize;
            let mut cur_zero = 0usize;
            for &v in steady {
                if v.abs() < 1e-6 {
                    cur_zero += 1;
                    max_zero = max_zero.max(cur_zero);
                } else {
                    cur_zero = 0;
                }
            }
            assert!(
                max_zero < 64,
                "silence dropout detected at {sr_hz} Hz (max_zero_run={max_zero})"
            );
            let p220 = goertzel_power(steady, sr_hz, 220.0);
            let p600 = goertzel_power(steady, sr_hz, 600.0);
            let snr_db = 10.0 * (p220 / p600).log10();
            assert!(
                snr_db > 15.0,
                "220 Hz sine not cleanly preserved at {sr_hz} Hz (SNR={snr_db:.1} dB)"
            );

            // RT reset() at non-48 kHz must clear resampler state cleanly without trig/allocs
            (p.reset.unwrap())(p_ptr);
            let mut post_reset_peak = 0.0f32;
            for _ in 0..32 {
                for i in 0..512 {
                    let s = (0.3 * (2.0 * std::f64::consts::PI * 220.0 * ph / sr_hz).sin()) as f32;
                    r_in_l[i] = s;
                    r_in_r[i] = s;
                    ph += 1.0;
                }
                let pr = ClapProcess {
                    steady_time: 0,
                    frames_count: 512,
                    transport: ptr::null(),
                    audio_inputs: &r_ib,
                    audio_outputs: &mut r_ob,
                    audio_inputs_count: 1,
                    audio_outputs_count: 1,
                    in_events: ptr::null(),
                    out_events: ptr::null(),
                };
                assert_eq!((p.process.unwrap())(p_ptr, &pr), 1);
                for &v in r_out_l.iter() {
                    assert!(v.is_finite());
                    post_reset_peak = post_reset_peak.max(v.abs());
                }
            }
            assert!(
                post_reset_peak > 0.02,
                "post-reset audio silent at {sr_hz} Hz (peak={post_reset_peak})"
            );

            (p.stop_processing.unwrap())(p_ptr);
            (p.deactivate.unwrap())(p_ptr);
        }
        // Assert monotonic latency scaling across 44.1 < 48 < 88.2 < 96 kHz
        for w in reported_lats.windows(2) {
            assert!(
                w[0].1 < w[1].1,
                "CLAP latency must increase monotonically with sample rate: {:?} vs {:?}",
                w[0],
                w[1]
            );
        }
        let lat_48 = reported_lats[1].1 as f64;
        for &(sr_hz, sr_lat) in &reported_lats {
            let expected = lat_48 * (sr_hz / 48000.0);
            let ratio = (sr_lat as f64) / expected;
            assert!(
                (0.85..=1.20).contains(&ratio),
                "CLAP latency at {sr_hz} Hz ({sr_lat}) out of proportional range vs 48 kHz ({lat_48})"
            );
        }
        // Restore default pitch_mode (Auto=2) & formant (1.19) before 48 kHz lifecycle checks
        let mut restore_ev = EvList {
            items: [empty_param_ev(); 4],
            count: 2,
        };
        restore_ev.items[0].param_id = 1;
        restore_ev.items[0].value = 2.0;
        restore_ev.items[1].param_id = 2;
        restore_ev.items[1].value = 1.19;
        let restore_in = ClapInputEvents {
            ctx: &mut restore_ev as *mut EvList as *mut c_void,
            size: Some(ev_size),
            get: Some(ev_get),
        };
        (par_early.flush.unwrap())(p_ptr, &restore_in, ptr::null());
        hstate.lat_changed = 0;
        assert!((p.activate.unwrap())(p_ptr, 48000.0, 64, 1024));

        let id_params = CString::new("clap.params").unwrap();
        let id_lat = CString::new("clap.latency").unwrap();
        let id_state = CString::new("clap.state").unwrap();
        let par = &*((p.get_extension.unwrap())(p_ptr, id_params.as_ptr()) as *const ClapPluginParams);
        let lat = &*((p.get_extension.unwrap())(p_ptr, id_lat.as_ptr()) as *const ClapPluginLatency);
        let st_ext = &*((p.get_extension.unwrap())(p_ptr, id_state.as_ptr()) as *const ClapPluginState);

        let lat0 = (lat.get.unwrap())(p_ptr);
        assert!(lat0 > 256, "expected initial latency > 256, got {lat0}");
        let npar = (par.count.unwrap())(p_ptr);
        assert_eq!(npar, 16);
        for i in 0..npar {
            let mut info: ClapParamInfo = std::mem::zeroed();
            assert!((par.get_info.unwrap())(p_ptr, i, &mut info));
            assert_ne!(info.flags & (1u32 << 5), 0, "param {i} should be automatable");
            assert_eq!(info.flags & (1u32 << 3), 0, "param {i} should not be readonly");
            if i == 7 {
                assert_ne!(info.flags & (1u32 << 4), 0, "param 7 should carry bypass flag");
            }
        }
        // Human-readable enum formatting + text-to-value roundtrip
        let mut txt_buf = [0 as std::os::raw::c_char; 64];
        assert!((par.value_to_text.unwrap())(p_ptr, 0, 1.0, txt_buf.as_mut_ptr(), 64));
        assert_eq!(CStr::from_ptr(txt_buf.as_ptr()).to_str().unwrap(), "Masculine");
        assert!((par.value_to_text.unwrap())(p_ptr, 1, 2.0, txt_buf.as_mut_ptr(), 64));
        assert_eq!(CStr::from_ptr(txt_buf.as_ptr()).to_str().unwrap(), "Auto (Speech)");
        assert!((par.value_to_text.unwrap())(p_ptr, 8, 0.0, txt_buf.as_mut_ptr(), 64));
        assert_eq!(CStr::from_ptr(txt_buf.as_ptr()).to_str().unwrap(), "Off");
        // Verify P_FORMANT (2), P_TARGET_HZ (3), P_INTONATION (9) & P_FRIC (13) match src/n3k0_params.h bounds
        let mut info_fmt: ClapParamInfo = std::mem::zeroed();
        assert!((par.get_info.unwrap())(p_ptr, 2, &mut info_fmt));
        assert!((info_fmt.min_value - 0.70).abs() < 1e-6 && (info_fmt.max_value - 1.50).abs() < 1e-6);
        let mut info_tgt: ClapParamInfo = std::mem::zeroed();
        assert!((par.get_info.unwrap())(p_ptr, 3, &mut info_tgt));
        assert!((info_tgt.min_value - 80.0).abs() < 1e-6 && (info_tgt.max_value - 400.0).abs() < 1e-6);
        let mut info_int: ClapParamInfo = std::mem::zeroed();
        assert!((par.get_info.unwrap())(p_ptr, 9, &mut info_int));
        assert!((info_int.min_value - 0.50).abs() < 1e-6 && (info_int.max_value - 2.00).abs() < 1e-6);
        assert!((par.value_to_text.unwrap())(p_ptr, 9, 1.25, txt_buf.as_mut_ptr(), 64));
        assert_eq!(CStr::from_ptr(txt_buf.as_ptr()).to_str().unwrap(), "1.25x");
        let mut info_fric: ClapParamInfo = std::mem::zeroed();
        assert!((par.get_info.unwrap())(p_ptr, 13, &mut info_fric));
        assert!((info_fric.min_value - 0.75).abs() < 1e-6 && (info_fric.max_value - 1.25).abs() < 1e-6);
        assert!((par.value_to_text.unwrap())(p_ptr, 13, 1.10, txt_buf.as_mut_ptr(), 64));
        assert_eq!(CStr::from_ptr(txt_buf.as_ptr()).to_str().unwrap(), "1.10x");
        let mut parsed_v = -1.0f64;
        let c_masc = CString::new("Masculine").unwrap();
        assert!((par.text_to_value.unwrap())(p_ptr, 0, c_masc.as_ptr(), &mut parsed_v));
        assert!((parsed_v - 1.0).abs() < 1e-6);
        let c_pct = CString::new("75%").unwrap();
        assert!((par.text_to_value.unwrap())(p_ptr, 6, c_pct.as_ptr(), &mut parsed_v));
        assert!((parsed_v - 0.75).abs() < 1e-6);

        // Flush + get_value roundtrip
        let mut fl = EvList {
            items: [empty_param_ev(); 4],
            count: 1,
        };
        fl.items[0].param_id = 6;
        fl.items[0].value = 0.75;
        let fl_ev = ClapInputEvents {
            ctx: &mut fl as *mut EvList as *mut c_void,
            size: Some(ev_size),
            get: Some(ev_get),
        };
        (par.flush.unwrap())(p_ptr, &fl_ev, ptr::null());
        let mut pv = 0.0f64;
        assert!((par.get_value.unwrap())(p_ptr, 6, &mut pv));
        assert!((pv - 0.75).abs() < 1e-6);

        let mut in_l = [0.0f32; 512];
        let mut in_r = [0.0f32; 512];
        let mut out_l = [0.0f32; 512];
        let mut out_r = [0.0f32; 512];
        let mut in_ptrs = [in_l.as_mut_ptr(), in_r.as_mut_ptr()];
        let mut out_ptrs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
        let ib = ClapAudioBuffer {
            data32: in_ptrs.as_mut_ptr(),
            data64: ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let mut ob = ClapAudioBuffer {
            data32: out_ptrs.as_mut_ptr(),
            data64: ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };

        assert!((p.start_processing.unwrap())(p_ptr));

        // 0-input zero-fill
        out_l[..128].fill(99.0);
        out_r[..128].fill(99.0);
        let pr_noin = ClapProcess {
            steady_time: 0,
            frames_count: 128,
            transport: ptr::null(),
            audio_inputs: ptr::null(),
            audio_outputs: &mut ob,
            audio_inputs_count: 0,
            audio_outputs_count: 1,
            in_events: ptr::null(),
            out_events: ptr::null(),
        };
        assert_eq!((p.process.unwrap())(p_ptr, &pr_noin), 1);
        assert!(out_l[..128].iter().all(|&v| v == 0.0));
        assert!(out_r[..128].iter().all(|&v| v == 0.0));

        // Null input channel pointer zero-fill
        let mut null_in_ptrs = [ptr::null_mut(), in_r.as_mut_ptr()];
        let ib_null = ClapAudioBuffer {
            data32: null_in_ptrs.as_mut_ptr(),
            data64: ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        out_l[..128].fill(-77.0);
        out_r[..128].fill(-77.0);
        let pr_nullin = ClapProcess {
            steady_time: 0,
            frames_count: 128,
            transport: ptr::null(),
            audio_inputs: &ib_null,
            audio_outputs: &mut ob,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: ptr::null(),
            out_events: ptr::null(),
        };
        assert_eq!((p.process.unwrap())(p_ptr, &pr_nullin), 1);
        assert!(out_l[..128].iter().all(|&v| v == 0.0));
        assert!(out_r[..128].iter().all(|&v| v == 0.0));

        // Timed mid-block events + latency restart flow
        for i in 0..512 {
            let s = 0.2f32 * (2.0 * std::f32::consts::PI * 200.0 * i as f32 / 48000.0).sin();
            in_l[i] = s;
            in_r[i] = s;
        }
        let mut timed = EvList {
            items: [empty_param_ev(); 4],
            count: 2,
        };
        timed.items[0].header.time = 0;
        timed.items[0].param_id = 6;
        timed.items[0].value = 1.0;
        timed.items[1].header.time = 256;
        timed.items[1].param_id = 1;
        timed.items[1].value = 0.0;
        let tev = ClapInputEvents {
            ctx: &mut timed as *mut EvList as *mut c_void,
            size: Some(ev_size),
            get: Some(ev_get),
        };
        let pr_t = ClapProcess {
            steady_time: 0,
            frames_count: 512,
            transport: ptr::null(),
            audio_inputs: &ib,
            audio_outputs: &mut ob,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: &tev,
            out_events: ptr::null(),
        };
        assert_eq!((p.process.unwrap())(p_ptr, &pr_t), 1);
        for _ in 0..3 {
            let pr2 = ClapProcess {
                steady_time: 0,
                frames_count: 512,
                transport: ptr::null(),
                audio_inputs: &ib,
                audio_outputs: &mut ob,
                audio_inputs_count: 1,
                audio_outputs_count: 1,
                in_events: ptr::null(),
                out_events: ptr::null(),
            };
            assert_eq!((p.process.unwrap())(p_ptr, &pr2), 1);
            assert!(out_l.iter().all(|v| v.is_finite()) && out_r.iter().all(|v| v.is_finite()));
        }

        assert_eq!(
            hstate.cb_req, 1,
            "latency change while active must request_callback once, not spam every block"
        );
        (p.on_main_thread.unwrap())(p_ptr);
        assert_eq!(hstate.restart_req, 1);
        // Further blocks before host actually restarts must NOT re-spam request_callback
        let pr_post = ClapProcess {
            steady_time: 0,
            frames_count: 512,
            transport: ptr::null(),
            audio_inputs: &ib,
            audio_outputs: &mut ob,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: ptr::null(),
            out_events: ptr::null(),
        };
        assert_eq!((p.process.unwrap())(p_ptr, &pr_post), 1);
        assert_eq!(
            hstate.cb_req, 1,
            "deferred host restart must not re-trigger request_callback"
        );
        (p.stop_processing.unwrap())(p_ptr);
        (p.deactivate.unwrap())(p_ptr);
        assert!((p.activate.unwrap())(p_ptr, 48000.0, 64, 1024));
        assert!(hstate.lat_changed > 0);
        assert_ne!((lat.get.unwrap())(p_ptr), lat0);
        assert!((p.start_processing.unwrap())(p_ptr));

        // Odd frame counts with NaN injected on left channel
        for nf in [137u32, 333, 1, 0] {
            for i in 0..(nf as usize) {
                in_l[i] = f32::NAN;
                in_r[i] = 0.25f32 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / 48000.0).sin();
            }
            let pr_o = ClapProcess {
                steady_time: 0,
                frames_count: nf,
                transport: ptr::null(),
                audio_inputs: &ib,
                audio_outputs: &mut ob,
                audio_inputs_count: 1,
                audio_outputs_count: 1,
                in_events: ptr::null(),
                out_events: ptr::null(),
            };
            assert_eq!((p.process.unwrap())(p_ptr, &pr_o), 1);
            assert!(out_l[..nf as usize].iter().all(|v| v.is_finite()));
            assert!(out_r[..nf as usize].iter().all(|v| v.is_finite()));
        }

        // Reset + clap.state save/load roundtrip onto fresh plugin instance
        (p.reset.unwrap())(p_ptr);
        assert!((par.get_value.unwrap())(p_ptr, 1, &mut pv));
        assert!(pv.abs() < 1e-6);

        let mut ms = MemStream {
            buf: Vec::new(),
            pos: 0,
        };
        let os_s = ClapOStream {
            ctx: &mut ms as *mut MemStream as *mut c_void,
            write: Some(ms_write),
        };
        assert!((st_ext.save.unwrap())(p_ptr, &os_s));
        assert!(ms.buf.len() > 16);

        let p2_ptr = (f.create_plugin.unwrap())(f_ptr, &host, d.id);
        assert!(!p2_ptr.is_null());
        let p2 = &*p2_ptr;
        assert!((p2.init.unwrap())(p2_ptr));
        assert!((p2.activate.unwrap())(p2_ptr, 48000.0, 64, 1024));
        let is_s = ClapIStream {
            ctx: &mut ms as *mut MemStream as *mut c_void,
            read: Some(ms_read),
        };
        assert!((st_ext.load.unwrap())(p2_ptr, &is_s));
        assert!(hstate.rescan_req > 0);
        let mut pv2 = -1.0f64;
        assert!((par.get_value.unwrap())(p2_ptr, 1, &mut pv2) && pv2.abs() < 1e-6);
        assert!((par.get_value.unwrap())(p2_ptr, 6, &mut pv2) && (pv2 - 1.0).abs() < 1e-6);

        // Verify backward-compatible v1 8-param state loading (sets new params to defaults!)
        let mut v1_bytes = Vec::new();
        v1_bytes.extend_from_slice(b"N3K0");
        v1_bytes.extend_from_slice(&1u32.to_ne_bytes());
        v1_bytes.extend_from_slice(&8u32.to_ne_bytes());
        v1_bytes.extend_from_slice(&0u32.to_ne_bytes());
        for v in [1.0f64, 1.0, 0.92, 130.0, -5.0, 0.4, 0.8, 0.0] {
            v1_bytes.extend_from_slice(&v.to_ne_bytes());
        }
        let mut ms_v1 = MemStream { buf: v1_bytes, pos: 0 };
        let is_v1 = ClapIStream {
            ctx: &mut ms_v1 as *mut MemStream as *mut c_void,
            read: Some(ms_read),
        };
        assert!((st_ext.load.unwrap())(p2_ptr, &is_v1), "v1 state must load cleanly");
        assert!((par.get_value.unwrap())(p2_ptr, 2, &mut pv2) && (pv2 - 0.92).abs() < 1e-6);
        assert!((par.get_value.unwrap())(p2_ptr, 8, &mut pv2) && (pv2 - 1.0).abs() < 1e-6);
        // v1 migration must preserve exact engine defaults for v2 params (P_INTONATION..P_FRIC)
        assert!((par.get_value.unwrap())(p2_ptr, 9, &mut pv2) && (pv2 - 1.25).abs() < 1e-6);
        assert!((par.get_value.unwrap())(p2_ptr, 10, &mut pv2) && (pv2 - 0.50).abs() < 1e-6);
        assert!((par.get_value.unwrap())(p2_ptr, 11, &mut pv2) && (pv2 - 0.30).abs() < 1e-6);
        assert!((par.get_value.unwrap())(p2_ptr, 12, &mut pv2) && (pv2 - 0.30).abs() < 1e-6);
        assert!((par.get_value.unwrap())(p2_ptr, 13, &mut pv2) && (pv2 - 1.00).abs() < 1e-6);
        assert!((par.value_to_text.unwrap())(p2_ptr, 13, 1.0, txt_buf.as_mut_ptr(), txt_buf.len() as u32));
        assert_eq!(CStr::from_ptr(txt_buf.as_ptr()).to_str().unwrap(), "1.00x");

        // Verify forward-compatible v2 state loading with an unknown future param ID (99)
        let mut v2_fut = Vec::new();
        v2_fut.extend_from_slice(b"N3K0");
        v2_fut.extend_from_slice(&2u32.to_ne_bytes());
        v2_fut.extend_from_slice(&2u32.to_ne_bytes());
        v2_fut.extend_from_slice(&0u32.to_ne_bytes());
        // Known param 8 (auto_formant = 0.0) + unknown future param 99
        v2_fut.extend_from_slice(&8u32.to_ne_bytes());
        v2_fut.extend_from_slice(&0u32.to_ne_bytes());
        v2_fut.extend_from_slice(&0.0f64.to_ne_bytes());
        v2_fut.extend_from_slice(&99u32.to_ne_bytes());
        v2_fut.extend_from_slice(&0u32.to_ne_bytes());
        v2_fut.extend_from_slice(&42.0f64.to_ne_bytes());
        let mut ms_fut = MemStream { buf: v2_fut, pos: 0 };
        let is_fut = ClapIStream {
            ctx: &mut ms_fut as *mut MemStream as *mut c_void,
            read: Some(ms_read),
        };
        assert!((st_ext.load.unwrap())(p2_ptr, &is_fut), "future v2 state must skip unknown IDs");
        assert!((par.get_value.unwrap())(p2_ptr, 8, &mut pv2) && pv2.abs() < 1e-6);
        assert!((p2.start_processing.unwrap())(p2_ptr));
        let pr_p2 = ClapProcess {
            steady_time: 0,
            frames_count: 256,
            transport: ptr::null(),
            audio_inputs: &ib,
            audio_outputs: &mut ob,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: ptr::null(),
            out_events: ptr::null(),
        };
        assert_eq!((p2.process.unwrap())(p2_ptr, &pr_p2), 1);

        // Verify CLAP 64-bit audio-buffer (data64, data32 = NULL) processing & zeroing
        let mut in64_l = [0.0f64; 512];
        let mut in64_r = [0.0f64; 512];
        for i in 0..512 {
            let s = 0.25 * (2.0 * std::f64::consts::PI * 160.0 * (i as f64) / 48000.0).sin();
            in64_l[i] = s;
            in64_r[i] = s;
        }
        let mut out64_l = [99.0f64; 512];
        let mut out64_r = [99.0f64; 512];
        let mut in64_ptrs = [in64_l.as_mut_ptr(), in64_r.as_mut_ptr()];
        let mut out64_ptrs = [out64_l.as_mut_ptr(), out64_r.as_mut_ptr()];
        let ib64 = ClapAudioBuffer {
            data32: ptr::null_mut(),
            data64: in64_ptrs.as_mut_ptr(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let mut ob64 = ClapAudioBuffer {
            data32: ptr::null_mut(),
            data64: out64_ptrs.as_mut_ptr(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        // First verify null input zeros data64 output cleanly
        let ib64_null = ClapAudioBuffer {
            data32: ptr::null_mut(),
            data64: ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let pr64_zero = ClapProcess {
            steady_time: 0,
            frames_count: 256,
            transport: ptr::null(),
            audio_inputs: &ib64_null,
            audio_outputs: &mut ob64,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: ptr::null(),
            out_events: ptr::null(),
        };
        assert_eq!((p2.process.unwrap())(p2_ptr, &pr64_zero), 1);
        assert!(out64_l[..256].iter().all(|&v| v == 0.0) && out64_r[..256].iter().all(|&v| v == 0.0));

        // Process several blocks of 64-bit audio and confirm finite non-zero output + repeated momentary Relearn
        let mut relearn_ev = EvList {
            items: [empty_param_ev(); 4],
            count: 2,
        };
        relearn_ev.items[0].param_id = 15; // P_RELEARN
        relearn_ev.items[0].value = 1.0;
        relearn_ev.items[1].param_id = 15; // repeated 1.0 without intervening 0.0
        relearn_ev.items[1].value = 1.0;
        let rl_in = ClapInputEvents {
            ctx: &mut relearn_ev as *mut EvList as *mut c_void,
            size: Some(ev_size),
            get: Some(ev_get),
        };
        let mut saw_nonzero64 = false;
        for blk in 0..16 {
            let pr64 = ClapProcess {
                steady_time: (blk * 512) as i64,
                frames_count: 512,
                transport: ptr::null(),
                audio_inputs: &ib64,
                audio_outputs: &mut ob64,
                audio_inputs_count: 1,
                audio_outputs_count: 1,
                in_events: if blk == 0 { &rl_in } else { ptr::null() },
                out_events: ptr::null(),
            };
            assert_eq!((p2.process.unwrap())(p2_ptr, &pr64), 1);
            for i in 0..512 {
                assert!(out64_l[i].is_finite() && out64_r[i].is_finite());
                if out64_l[i].abs() > 1e-4 {
                    saw_nonzero64 = true;
                }
            }
        }
        assert!(saw_nonzero64, "64-bit CLAP buffer path must emit non-zero processed audio");
        // Momentary P_RELEARN resets stored value to 0.0 so repeated 1.0 events always trigger
        let mut rl_val = -1.0f64;
        assert!((par.get_value.unwrap())(p2_ptr, 15, &mut rl_val));
        assert!(rl_val.abs() < 1e-6, "momentary P_RELEARN must read back as 0.0");

        (p2.stop_processing.unwrap())(p2_ptr);
        (p2.deactivate.unwrap())(p2_ptr);
        (p2.destroy.unwrap())(p2_ptr);

        (p.stop_processing.unwrap())(p_ptr);
        (p.deactivate.unwrap())(p_ptr);
        (p.destroy.unwrap())(p_ptr);
        (e.deinit.unwrap())();
    }
}
