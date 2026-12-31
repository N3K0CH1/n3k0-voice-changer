//! Windows Core Audio single-pass device enumeration (`IMMDeviceEnumerator`) and default
//! endpoint policy control (`IPolicyConfig`). Retires the redundant C11 miniaudio -> JSON
//! enumeration roundtrip while preserving exact endpoint IDs and friendly names.

use crate::config::WIN_VIRTUAL_SINKS;

#[cfg(target_os = "windows")]
use std::sync::{Mutex, OnceLock};
#[cfg(target_os = "windows")]
use std::time::{Duration, Instant};

use super::AudioDevice;

/// Returns true if a Windows audio endpoint friendly name belongs to a known virtual cable.
pub fn is_virtual_audio_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let low = name.to_ascii_lowercase();
    WIN_VIRTUAL_SINKS
        .iter()
        .any(|&(play, cap, _)| low.contains(play) || low.contains(cap))
}

/// Resolves a target device friendly name (or raw endpoint ID) against `(endpoint_id, friendly_name)`
/// pairs returned by Windows Core Audio `IMMDeviceEnumerator`.
pub fn match_endpoint_by_name<'a>(
    endpoints: &'a [(String, String)],
    kind: &str,
    target: &str,
) -> Option<&'a str> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((id, _)) = endpoints
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(trimmed))
    {
        return Some(id.as_str());
    }
    if let Some((id, _)) = endpoints
        .iter()
        .find(|(_, name)| name.eq_ignore_ascii_case(trimmed))
    {
        return Some(id.as_str());
    }
    let low = trimmed.to_ascii_lowercase();
    for &(play, cap, _) in WIN_VIRTUAL_SINKS {
        let hint = if kind == "sources" { cap } else { play };
        if low.contains(hint) {
            if let Some((id, _)) = endpoints
                .iter()
                .find(|(_, name)| name.to_ascii_lowercase().contains(hint))
            {
                return Some(id.as_str());
            }
        }
    }
    None
}

#[derive(Debug, Clone, Default)]
pub struct WinDefaultSnapshot {
    pub render_console: Option<String>,
    pub render_comm: Option<String>,
    pub capture_console: Option<String>,
    pub capture_comm: Option<String>,
}

#[cfg(target_os = "windows")]
#[derive(Clone, Default)]
struct WinDeviceSnap {
    ts: Option<Instant>,
    sources: Vec<AudioDevice>,
    sinks: Vec<AudioDevice>,
    default_source: String,
    default_sink: String,
}

#[cfg(target_os = "windows")]
static WIN_DEV_CACHE: OnceLock<Mutex<WinDeviceSnap>> = OnceLock::new();

#[cfg(target_os = "windows")]
mod win_com {
    use super::*;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows_sys::Win32::Media::Audio::{
        eCapture, eCommunications, eConsole, eMultimedia, eRender, MMDeviceEnumerator,
        DEVICE_STATE_ACTIVE,
    };
    use windows_sys::Win32::System::Com::StructuredStorage::{PropVariantClear, PROPVARIANT};
    use windows_sys::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED,
    };
    use windows_sys::Win32::System::Variant::VT_LPWSTR;

    const STGM_READ: u32 = 0;

    const IID_IMM_DEVICE_ENUMERATOR: GUID =
        GUID::from_u128(0xa95664d2_9614_4f35_a746_de8db63617e6);
    const CLSID_POLICY_CONFIG_CLIENT: GUID =
        GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    const CLSID_POLICY_CONFIG_VISTA_CLIENT: GUID =
        GUID::from_u128(0x294935ce_f637_4e7c_a41b_ab255460b862);
    const IID_IPOLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
    const IID_IPOLICY_CONFIG_VISTA: GUID =
        GUID::from_u128(0x568b9108_44bf_40b4_9006_86afe5b5a620);

    #[repr(C)]
    struct PropertyKey {
        fmtid: GUID,
        pid: u32,
    }

    const PKEY_DEVICE_FRIENDLY_NAME: PropertyKey = PropertyKey {
        fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
        pid: 14,
    };

    #[repr(C)]
    struct IUnknownVtbl {
        _qi: usize,
        _add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }

    #[repr(C)]
    struct IMMDeviceEnumeratorVtbl {
        _qi: usize,
        _add_ref: usize,
        _release: usize,
        enum_audio_endpoints:
            unsafe extern "system" fn(*mut c_void, i32, u32, *mut *mut c_void) -> i32,
        get_default_audio_endpoint:
            unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> i32,
    }

    #[repr(C)]
    struct IMMDeviceCollectionVtbl {
        _qi: usize,
        _add_ref: usize,
        _release: usize,
        get_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
        item: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32,
    }

    #[repr(C)]
    struct IMMDeviceVtbl {
        _qi: usize,
        _add_ref: usize,
        _release: usize,
        _activate: usize,
        open_property_store: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32,
        get_id: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32,
    }

    #[repr(C)]
    struct IPropertyStoreVtbl {
        _qi: usize,
        _add_ref: usize,
        _release: usize,
        _get_count: usize,
        _get_at: usize,
        get_value:
            unsafe extern "system" fn(*mut c_void, *const PropertyKey, *mut PROPVARIANT) -> i32,
    }

    #[repr(C)]
    struct IPolicyConfigVtbl {
        _qi: usize,
        _add_ref: usize,
        _release: usize,
        _m3: usize,
        _m4: usize,
        _m5: usize,
        _m6: usize,
        _m7: usize,
        _m8: usize,
        _m9: usize,
        _m10: usize,
        _m11: usize,
        _m12: usize,
        set_default_endpoint: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32,
    }

    #[repr(C)]
    struct IPolicyConfigVistaVtbl {
        _qi: usize,
        _add_ref: usize,
        _release: usize,
        _m3: usize,
        _m4: usize,
        _m5: usize,
        _m6: usize,
        _m7: usize,
        _m8: usize,
        _m9: usize,
        _m10: usize,
        _m11: usize,
        set_default_endpoint: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32,
    }

    struct ComGuard {
        should_uninit: bool,
    }
    impl ComGuard {
        fn enter() -> Option<Self> {
            let hr = unsafe { CoInitializeEx(null(), COINIT_MULTITHREADED as u32) };
            if hr == S_OK || hr == S_FALSE {
                Some(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Some(Self {
                    should_uninit: false,
                })
            } else {
                None
            }
        }
    }
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    unsafe fn release_com(ptr: *mut c_void) {
        if !ptr.is_null() {
            let vtbl = *(ptr as *const *const IUnknownVtbl);
            ((*vtbl).release)(ptr);
        }
    }

    unsafe fn wide_ptr_to_string(ptr: *const u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while len < 4096 && *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }

    fn to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn device_id_and_name(dev: *mut c_void) -> Option<(String, String)> {
        if dev.is_null() {
            return None;
        }
        let vtbl = *(dev as *const *const IMMDeviceVtbl);
        let mut raw_id: *mut u16 = null_mut();
        let hr = ((*vtbl).get_id)(dev, &mut raw_id);
        if hr < 0 || raw_id.is_null() {
            return None;
        }
        let id = wide_ptr_to_string(raw_id);
        CoTaskMemFree(raw_id as *const c_void);

        let mut name = String::new();
        let mut store: *mut c_void = null_mut();
        if ((*vtbl).open_property_store)(dev, STGM_READ, &mut store) >= 0 && !store.is_null() {
            let svtbl = *(store as *const *const IPropertyStoreVtbl);
            let mut pv: PROPVARIANT = std::mem::zeroed();
            if ((*svtbl).get_value)(store, &PKEY_DEVICE_FRIENDLY_NAME, &mut pv) >= 0 {
                if pv.Anonymous.Anonymous.vt == VT_LPWSTR {
                    let pwsz = pv.Anonymous.Anonymous.Anonymous.pwszVal;
                    name = wide_ptr_to_string(pwsz);
                }
                let _ = PropVariantClear(&mut pv);
            }
            release_com(store);
        }
        if id.is_empty() {
            None
        } else {
            Some((id, name))
        }
    }

    fn create_enumerator() -> Option<*mut c_void> {
        let mut enum_ptr: *mut c_void = null_mut();
        let hr = unsafe {
            CoCreateInstance(
                &MMDeviceEnumerator,
                null_mut(),
                CLSCTX_ALL,
                &IID_IMM_DEVICE_ENUMERATOR,
                &mut enum_ptr,
            )
        };
        if hr >= 0 && !enum_ptr.is_null() {
            Some(enum_ptr)
        } else {
            None
        }
    }

    unsafe fn enum_flow_with_enumerator(enum_ptr: *mut c_void, data_flow: i32) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let vtbl = *(enum_ptr as *const *const IMMDeviceEnumeratorVtbl);
        let mut coll: *mut c_void = null_mut();
        if ((*vtbl).enum_audio_endpoints)(enum_ptr, data_flow, DEVICE_STATE_ACTIVE, &mut coll) >= 0
            && !coll.is_null()
        {
            let cvtbl = *(coll as *const *const IMMDeviceCollectionVtbl);
            let mut count = 0u32;
            if ((*cvtbl).get_count)(coll, &mut count) >= 0 {
                for i in 0..count.min(256) {
                    let mut dev: *mut c_void = null_mut();
                    if ((*cvtbl).item)(coll, i, &mut dev) >= 0 && !dev.is_null() {
                        if let Some(pair) = device_id_and_name(dev) {
                            out.push(pair);
                        }
                        release_com(dev);
                    }
                }
            }
            release_com(coll);
        }
        out
    }

    unsafe fn default_pair_with_enumerator(
        enum_ptr: *mut c_void,
        data_flow: i32,
        role: i32,
    ) -> Option<(String, String)> {
        let vtbl = *(enum_ptr as *const *const IMMDeviceEnumeratorVtbl);
        let mut dev: *mut c_void = null_mut();
        let hr = ((*vtbl).get_default_audio_endpoint)(enum_ptr, data_flow, role, &mut dev);
        if hr >= 0 && !dev.is_null() {
            let pair = device_id_and_name(dev);
            release_com(dev);
            pair
        } else {
            None
        }
    }

    /// Single-pass Windows Core Audio snapshot: lists active capture/render endpoints + defaults
    /// in one `IMMDeviceEnumerator` COM call (zero C11 miniaudio/JSON serialization overhead).
    pub fn enumerate_snapshot() -> Option<(Vec<AudioDevice>, Vec<AudioDevice>, String, String)> {
        let _com = ComGuard::enter()?;
        let enum_ptr = create_enumerator()?;
        let (sources, sinks, def_src, def_sink) = unsafe {
            let srcs: Vec<AudioDevice> = enum_flow_with_enumerator(enum_ptr, eCapture)
                .into_iter()
                .filter_map(|(_id, name)| {
                    if name.is_empty() {
                        None
                    } else {
                        Some(AudioDevice {
                            desc: name.clone(),
                            name,
                        })
                    }
                })
                .collect();
            let snks: Vec<AudioDevice> = enum_flow_with_enumerator(enum_ptr, eRender)
                .into_iter()
                .filter_map(|(_id, name)| {
                    if name.is_empty() {
                        None
                    } else {
                        Some(AudioDevice {
                            desc: name.clone(),
                            name,
                        })
                    }
                })
                .collect();
            let ds = default_pair_with_enumerator(enum_ptr, eCapture, eConsole)
                .or_else(|| default_pair_with_enumerator(enum_ptr, eCapture, eCommunications))
                .map(|(_, n)| n)
                .unwrap_or_default();
            let dk = default_pair_with_enumerator(enum_ptr, eRender, eConsole)
                .or_else(|| default_pair_with_enumerator(enum_ptr, eRender, eCommunications))
                .map(|(_, n)| n)
                .unwrap_or_default();
            release_com(enum_ptr);
            (srcs, snks, ds, dk)
        };
        Some((sources, sinks, def_src, def_sink))
    }

    fn get_default_endpoint_pair(data_flow: i32, role: i32) -> Option<(String, String)> {
        let _com = ComGuard::enter()?;
        let enum_ptr = create_enumerator()?;
        unsafe {
            let p = default_pair_with_enumerator(enum_ptr, data_flow, role);
            release_com(enum_ptr);
            p
        }
    }

    fn list_active_endpoints(data_flow: i32) -> Vec<(String, String)> {
        let Some(_com) = ComGuard::enter() else {
            return Vec::new();
        };
        let Some(enum_ptr) = create_enumerator() else {
            return Vec::new();
        };
        unsafe {
            let out = enum_flow_with_enumerator(enum_ptr, data_flow);
            release_com(enum_ptr);
            out
        }
    }

    fn set_default_endpoint_id_for_roles(endpoint_id: &str, roles: &[i32]) -> Result<(), String> {
        if endpoint_id.is_empty() {
            return Err("Empty endpoint ID".into());
        }
        let _com = ComGuard::enter().ok_or_else(|| "COM initialization failed".to_string())?;
        let wide_id = to_wide_nul(endpoint_id);
        unsafe {
            let mut pc: *mut c_void = null_mut();
            let hr = CoCreateInstance(
                &CLSID_POLICY_CONFIG_CLIENT,
                null_mut(),
                CLSCTX_ALL,
                &IID_IPOLICY_CONFIG,
                &mut pc,
            );
            if hr >= 0 && !pc.is_null() {
                let vtbl = *(pc as *const *const IPolicyConfigVtbl);
                let mut any_ok = false;
                let mut last_hr = 0i32;
                for &role in roles {
                    let r = ((*vtbl).set_default_endpoint)(pc, wide_id.as_ptr(), role);
                    if r >= 0 {
                        any_ok = true;
                    } else {
                        last_hr = r;
                    }
                }
                release_com(pc);
                return if any_ok {
                    Ok(())
                } else {
                    Err(format!(
                        "IPolicyConfig::SetDefaultEndpoint failed (0x{:08x})",
                        last_hr as u32
                    ))
                };
            }

            let mut pcv: *mut c_void = null_mut();
            let hr_v = CoCreateInstance(
                &CLSID_POLICY_CONFIG_VISTA_CLIENT,
                null_mut(),
                CLSCTX_ALL,
                &IID_IPOLICY_CONFIG_VISTA,
                &mut pcv,
            );
            if hr_v >= 0 && !pcv.is_null() {
                let vtbl = *(pcv as *const *const IPolicyConfigVistaVtbl);
                let mut any_ok = false;
                let mut last_hr = 0i32;
                for &role in roles {
                    let r = ((*vtbl).set_default_endpoint)(pcv, wide_id.as_ptr(), role);
                    if r >= 0 {
                        any_ok = true;
                    } else {
                        last_hr = r;
                    }
                }
                release_com(pcv);
                return if any_ok {
                    Ok(())
                } else {
                    Err(format!(
                        "IPolicyConfigVista::SetDefaultEndpoint failed (0x{:08x})",
                        last_hr as u32
                    ))
                };
            }
            Err(format!(
                "Windows PolicyConfig COM unavailable (0x{:08x} / vista 0x{:08x})",
                hr as u32, hr_v as u32
            ))
        }
    }

    pub fn default_endpoint_name(kind: &str) -> String {
        let flow = if kind == "sources" { eCapture } else { eRender };
        get_default_endpoint_pair(flow, eConsole)
            .or_else(|| get_default_endpoint_pair(flow, eCommunications))
            .map(|(_, name)| name)
            .unwrap_or_default()
    }

    fn is_virtual_endpoint_name(data_flow: i32, name: &str) -> bool {
        if name.is_empty() {
            return false;
        }
        let low = name.to_ascii_lowercase();
        WIN_VIRTUAL_SINKS.iter().any(|&(play, cap, _)| {
            if data_flow == eCapture {
                low.contains(cap)
            } else {
                low.contains(play)
            }
        })
    }

    static SAVED_COMM_CAPTURE_ID: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

    pub fn any_default_capture_is_virtual() -> bool {
        [eConsole, eMultimedia, eCommunications].iter().any(|&role| {
            get_default_endpoint_pair(eCapture, role)
                .is_some_and(|(_, name)| is_virtual_endpoint_name(eCapture, &name))
        })
    }

    pub fn set_default_endpoint_by_name(kind: &str, target_name: &str) -> Result<(), String> {
        let flow = if kind == "sources" { eCapture } else { eRender };
        if flow == eCapture && is_virtual_endpoint_name(eCapture, target_name) {
            // Preserve a distinct real `eCommunications` capture device before switching all roles
            // to VB-Cable so stopping restores the user's exact communications microphone.
            if let Some((comm_id, comm_name)) = get_default_endpoint_pair(eCapture, eCommunications)
            {
                if !is_virtual_endpoint_name(eCapture, &comm_name) {
                    if let Ok(mut guard) = SAVED_COMM_CAPTURE_ID.lock() {
                        *guard = Some(comm_id);
                    }
                }
            }
        }
        let endpoints = list_active_endpoints(flow);
        let id = match_endpoint_by_name(&endpoints, kind, target_name)
            .ok_or_else(|| format!("Windows audio endpoint not found: {target_name}"))?;
        set_default_endpoint_id_for_roles(id, &[eConsole, eMultimedia, eCommunications])
    }

    pub fn restore_virtual_capture_roles(target_name: &str) -> Result<(), String> {
        let endpoints = list_active_endpoints(eCapture);
        let id = match_endpoint_by_name(&endpoints, "sources", target_name)
            .ok_or_else(|| format!("Windows capture endpoint not found: {target_name}"))?;
        let mut std_roles = Vec::with_capacity(2);
        if get_default_endpoint_pair(eCapture, eConsole)
            .is_some_and(|(_, name)| is_virtual_endpoint_name(eCapture, &name))
        {
            std_roles.push(eConsole);
        }
        if get_default_endpoint_pair(eCapture, eMultimedia)
            .is_some_and(|(_, name)| is_virtual_endpoint_name(eCapture, &name))
        {
            std_roles.push(eMultimedia);
        }
        let comm_virt = get_default_endpoint_pair(eCapture, eCommunications)
            .is_some_and(|(_, name)| is_virtual_endpoint_name(eCapture, &name));
        let saved_comm = SAVED_COMM_CAPTURE_ID
            .lock()
            .ok()
            .and_then(|mut g| g.take());
        let mut res = Ok(());
        if !std_roles.is_empty() {
            res = set_default_endpoint_id_for_roles(id, &std_roles);
        }
        if comm_virt {
            let comm_restored = saved_comm.as_deref().is_some_and(|cid| {
                endpoints.iter().any(|(eid, _)| eid == cid)
                    && set_default_endpoint_id_for_roles(cid, &[eCommunications]).is_ok()
            });
            if !comm_restored {
                let r = set_default_endpoint_id_for_roles(id, &[eCommunications]);
                if res.is_ok() {
                    res = r;
                }
            }
        }
        res
    }

    pub fn snapshot_defaults() -> WinDefaultSnapshot {
        let pick_real = |flow: i32, role: i32| -> Option<String> {
            let (id, name) = get_default_endpoint_pair(flow, role)?;
            if is_virtual_endpoint_name(flow, &name) {
                None
            } else {
                Some(id)
            }
        };
        WinDefaultSnapshot {
            render_console: pick_real(eRender, eConsole),
            render_comm: pick_real(eRender, eCommunications),
            capture_console: pick_real(eCapture, eConsole),
            capture_comm: pick_real(eCapture, eCommunications),
        }
    }

    pub fn restore_defaults_if_hijacked(snap: &WinDefaultSnapshot) -> (bool, bool) {
        let mut speakers_restored = false;
        let mut mic_restored = false;

        if let Some(ref orig_id) = snap.render_console {
            if let Some((cur_id, cur_name)) = get_default_endpoint_pair(eRender, eConsole) {
                if cur_id != *orig_id
                    && is_virtual_endpoint_name(eRender, &cur_name)
                    && set_default_endpoint_id_for_roles(orig_id, &[eConsole, eMultimedia]).is_ok()
                {
                    speakers_restored = true;
                }
            }
        }
        if let Some(ref orig_id) = snap.render_comm {
            if let Some((cur_id, cur_name)) = get_default_endpoint_pair(eRender, eCommunications) {
                if cur_id != *orig_id
                    && is_virtual_endpoint_name(eRender, &cur_name)
                    && set_default_endpoint_id_for_roles(orig_id, &[eCommunications]).is_ok()
                {
                    speakers_restored = true;
                }
            }
        }
        if let Some(ref orig_id) = snap.capture_console {
            if let Some((cur_id, cur_name)) = get_default_endpoint_pair(eCapture, eConsole) {
                if cur_id != *orig_id
                    && is_virtual_endpoint_name(eCapture, &cur_name)
                    && set_default_endpoint_id_for_roles(orig_id, &[eConsole, eMultimedia]).is_ok()
                {
                    mic_restored = true;
                }
            }
        }
        if let Some(ref orig_id) = snap.capture_comm {
            if let Some((cur_id, cur_name)) = get_default_endpoint_pair(eCapture, eCommunications) {
                if cur_id != *orig_id
                    && is_virtual_endpoint_name(eCapture, &cur_name)
                    && set_default_endpoint_id_for_roles(orig_id, &[eCommunications]).is_ok()
                {
                    mic_restored = true;
                }
            }
        }
        (speakers_restored, mic_restored)
    }
}

#[cfg(target_os = "windows")]
fn win_cached_snapshot(force: bool) -> WinDeviceSnap {
    let cache = WIN_DEV_CACHE.get_or_init(|| Mutex::new(WinDeviceSnap::default()));
    if !force {
        let g = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ts) = g.ts {
            if ts.elapsed() < Duration::from_millis(1200)
                && (!g.sources.is_empty() || !g.sinks.is_empty())
            {
                return g.clone();
            }
        }
    }
    if let Some((sources, sinks, default_source, default_sink)) = win_com::enumerate_snapshot() {
        let snap = WinDeviceSnap {
            ts: Some(Instant::now()),
            sources,
            sinks,
            default_source,
            default_sink,
        };
        let mut g = cache.lock().unwrap_or_else(|e| e.into_inner());
        *g = snap.clone();
        return snap;
    }
    if force {
        let mut g = cache.lock().unwrap_or_else(|e| e.into_inner());
        *g = WinDeviceSnap::default();
    }
    WinDeviceSnap::default()
}

pub fn invalidate_win_dev_cache() {
    #[cfg(target_os = "windows")]
    if let Some(cache) = WIN_DEV_CACHE.get() {
        cache.lock().unwrap_or_else(|e| e.into_inner()).ts = None;
    }
}

pub fn win_raw_devices(force: bool) -> (Vec<AudioDevice>, Vec<AudioDevice>) {
    #[cfg(target_os = "windows")]
    {
        let snap = win_cached_snapshot(force);
        (snap.sources, snap.sinks)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = force;
        (Vec::new(), Vec::new())
    }
}

pub fn pick_win_virtual_pair_from(
    sources: &[AudioDevice],
    sinks: &[AudioDevice],
) -> Option<(String, String, &'static str)> {
    for &(play_hint, cap_hint, lbl) in WIN_VIRTUAL_SINKS {
        if let Some(sink) = sinks
            .iter()
            .find(|d| d.name.to_lowercase().contains(play_hint))
        {
            if let Some(src) = sources
                .iter()
                .find(|d| d.name.to_lowercase().contains(cap_hint))
            {
                return Some((sink.name.clone(), src.name.clone(), lbl));
            }
        }
    }
    // Keep sink-only fallback only for third-party drivers whose capture endpoint may be renamed;
    // standard VB-Cable requires CABLE Output to be enabled so apps can actually receive audio.
    for &(play_hint, _cap_hint, lbl) in WIN_VIRTUAL_SINKS {
        if play_hint == "cable input" {
            continue;
        }
        if let Some(sink) = sinks
            .iter()
            .find(|d| d.name.to_lowercase().contains(play_hint))
        {
            return Some((sink.name.clone(), String::new(), lbl));
        }
    }
    None
}

pub fn win_vbcable_missing_output_from(sources: &[AudioDevice], sinks: &[AudioDevice]) -> bool {
    let has_in = sinks
        .iter()
        .any(|d| d.name.to_lowercase().contains("cable input"));
    let has_out = sources
        .iter()
        .any(|d| d.name.to_lowercase().contains("cable output"));
    has_in && !has_out
}

pub fn win_vbcable_missing_output(force: bool) -> bool {
    let (sources, sinks) = win_raw_devices(force);
    win_vbcable_missing_output_from(&sources, &sinks)
}

pub fn win_vbcable_installed_from(sources: &[AudioDevice], sinks: &[AudioDevice]) -> bool {
    pick_win_virtual_pair_from(sources, sinks).is_some()
        || win_vbcable_missing_output_from(sources, sinks)
}

pub fn win_vbcable_installed(force: bool) -> bool {
    let (sources, sinks) = win_raw_devices(force);
    win_vbcable_installed_from(&sources, &sinks)
}

pub fn pick_win_virtual_pair(force: bool) -> Option<(String, String, &'static str)> {
    let (sources, sinks) = win_raw_devices(force);
    pick_win_virtual_pair_from(&sources, &sinks)
}

pub fn win_any_default_capture_is_virtual() -> bool {
    #[cfg(target_os = "windows")]
    {
        win_com::any_default_capture_is_virtual()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

pub fn win_restore_virtual_capture_roles(target_name: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let res = win_com::restore_virtual_capture_roles(target_name);
        invalidate_win_dev_cache();
        res
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = target_name;
        Err("Windows Core Audio unavailable on this OS".into())
    }
}

pub fn win_default_endpoint_name(kind: &str, force: bool) -> String {
    #[cfg(target_os = "windows")]
    {
        if !force {
            let snap = win_cached_snapshot(false);
            let cached = if kind == "sources" {
                snap.default_source
            } else {
                snap.default_sink
            };
            if !cached.is_empty() {
                return cached;
            }
        }
        win_com::default_endpoint_name(kind)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (kind, force);
        String::new()
    }
}

pub fn win_set_default_endpoint_by_name(kind: &str, target_name: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let res = win_com::set_default_endpoint_by_name(kind, target_name);
        invalidate_win_dev_cache();
        res
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (kind, target_name);
        Err("Windows Core Audio unavailable on this OS".into())
    }
}

pub fn snapshot_win_defaults() -> WinDefaultSnapshot {
    #[cfg(target_os = "windows")]
    {
        win_com::snapshot_defaults()
    }
    #[cfg(not(target_os = "windows"))]
    {
        WinDefaultSnapshot::default()
    }
}

pub fn restore_win_defaults_if_hijacked(snap: &WinDefaultSnapshot) -> (bool, bool) {
    #[cfg(target_os = "windows")]
    {
        let res = win_com::restore_defaults_if_hijacked(snap);
        if res.0 || res.1 {
            invalidate_win_dev_cache();
        }
        res
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = snap;
        (false, false)
    }
}
