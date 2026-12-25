//! Windows Core Audio default-device control (`IMMDeviceEnumerator` + `IPolicyConfig`)
//! and user-initiated 1-click VB-Cable setup helper (SHA-256 verified, ZIP-slip hardened,
//! with automatic Windows default speaker & microphone preservation).
//!
//! VB-CABLE (www.vb-cable.com) is donationware by VB-Audio Software. N3K0 does NOT bundle
//! or redistribute VB-Cable binaries; when the user clicks "Install VB-Cable (1-Click)",
//! N3K0 downloads the official unmodified driver pack directly from vb-audio.com and
//! launches VB-Audio's own installer while protecting the user's default audio devices.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use flate2::read::DeflateDecoder;
use flate2::Crc;
use sha2::{Digest, Sha256};

use crate::config::WIN_VIRTUAL_SINKS;
use crate::integrations::build_http_agent;

pub const VBCABLE_HOME_URL: &str = "https://vb-cable.com/";
pub const VBCABLE_DOWNLOAD_URL: &str =
    "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip";
pub const VBCABLE_SHA256: &str =
    "bc44e8974191a5a2427d6c979e2dab08dbb09925f3f435dfa2f0ba3e45b6eb90";
pub const VBCABLE_PACK_LABEL: &str = "VB-CABLE Driver Pack 46";
pub const VBCABLE_ATTRIBUTION: &str =
    "VB-CABLE (www.vb-cable.com) is donationware by VB-Audio Software — all participations are welcome.";

pub const VBCABLE_MAX_ZIP_BYTES: u64 = 16 * 1024 * 1024;
pub const VBCABLE_MAX_EXTRACTED_BYTES: u64 = 32 * 1024 * 1024;
pub const VBCABLE_MAX_FILES: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VbCableOutcomeKind {
    InstalledReady,
    InstalledNeedsReboot,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone)]
pub struct VbCableSetupOutcome {
    pub kind: VbCableOutcomeKind,
    pub message: String,
    pub speakers_restored: bool,
    pub mic_restored: bool,
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// Returns true if a Windows audio endpoint friendly name belongs to a known virtual cable
/// (either its playback input like `CABLE Input` or its capture output like `CABLE Output`).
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
    // 1. Direct raw endpoint ID match (e.g., "{0.0.1.00000000}.{...}")
    if let Some((id, _)) = endpoints.iter().find(|(id, _)| id.eq_ignore_ascii_case(trimmed)) {
        return Some(id.as_str());
    }
    // 2. Exact case-insensitive friendly-name match (matches miniaudio's AudioDevice.name)
    if let Some((id, _)) = endpoints
        .iter()
        .find(|(_, name)| name.eq_ignore_ascii_case(trimmed))
    {
        return Some(id.as_str());
    }
    // 3. Known virtual-cable capture/playback hint fallback (never loosely matches unrelated mics)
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

fn is_windows_reserved_stem(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or(component)
        .trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn sanitize_zip_rel_path(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty()
        || raw.contains('\0')
        || raw.contains('\\')
        || raw.contains(':')
        || raw.starts_with('/')
    {
        return Err(format!("Unsafe ZIP entry path: {raw:?}"));
    }
    let mut clean = PathBuf::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg
                    .to_str()
                    .ok_or_else(|| "Non-UTF-8 ZIP path component".to_string())?;
                if s.is_empty()
                    || s == "."
                    || s == ".."
                    || s.ends_with('.')
                    || s.ends_with(' ')
                    || is_windows_reserved_stem(s)
                {
                    return Err(format!("Unsafe ZIP component: {s:?}"));
                }
                clean.push(s);
            }
            _ => return Err(format!("Disallowed ZIP path component in {raw:?}")),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("Empty ZIP entry path".into());
    }
    Ok(clean)
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let end = off.checked_add(2)?;
    let b = buf.get(off..end)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let b = buf.get(off..end)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Pure-Rust ZIP extractor (Store + Deflate) with strict ZIP-slip protection,
/// CRC-32 validation, symlink rejection, and bounded extraction limits.
/// Removes any partially written files if a mid-archive entry fails validation.
pub fn extract_zip_safe(zip_bytes: &[u8], dst_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut extracted = Vec::new();
    let res = extract_zip_safe_inner(zip_bytes, dst_dir, &mut extracted);
    if res.is_err() {
        for p in extracted.iter().rev() {
            let _ = fs::remove_file(p);
        }
    }
    res.map(|()| extracted)
}

fn extract_zip_safe_inner(
    zip_bytes: &[u8],
    dst_dir: &Path,
    extracted: &mut Vec<PathBuf>,
) -> Result<(), String> {
    if zip_bytes.len() < 22 {
        return Err("ZIP archive is truncated".into());
    }
    // Locate End of Central Directory (EOCD) signature 0x06054b50 from the tail
    let min_eocd = zip_bytes.len().saturating_sub(22 + 65535);
    let mut eocd_pos = None;
    for pos in (min_eocd..=zip_bytes.len() - 22).rev() {
        if read_u32_le(zip_bytes, pos) == Some(0x0605_4b50) {
            let comment_len = read_u16_le(zip_bytes, pos + 20).unwrap_or(0) as usize;
            if pos + 22 + comment_len == zip_bytes.len() {
                eocd_pos = Some(pos);
                break;
            }
        }
    }
    let eocd = eocd_pos.ok_or_else(|| "Invalid ZIP archive (missing EOCD)".to_string())?;
    let entry_count = read_u16_le(zip_bytes, eocd + 10).unwrap_or(0) as usize;
    let cd_size = read_u32_le(zip_bytes, eocd + 12).unwrap_or(0) as usize;
    let cd_offset = read_u32_le(zip_bytes, eocd + 16).unwrap_or(0) as usize;

    if entry_count == 0 || entry_count > VBCABLE_MAX_FILES {
        return Err(format!("Unexpected ZIP entry count ({entry_count})"));
    }
    let cd_end = cd_offset
        .checked_add(cd_size)
        .ok_or_else(|| "ZIP central directory overflow".to_string())?;
    if cd_end > eocd {
        return Err("ZIP central directory extends past EOCD".into());
    }

    fs::create_dir_all(dst_dir).map_err(|e| format!("create extract dir: {e}"))?;

    extracted.reserve(entry_count);
    let mut total_written: u64 = 0;
    let mut pos = cd_offset;

    for _ in 0..entry_count {
        if pos.checked_add(46).is_none_or(|e| e > cd_end)
            || read_u32_le(zip_bytes, pos) != Some(0x0201_4b50)
        {
            return Err("Corrupt ZIP central directory entry".into());
        }
        let flags = read_u16_le(zip_bytes, pos + 8).unwrap_or(0);
        let method = read_u16_le(zip_bytes, pos + 10).unwrap_or(u16::MAX);
        let expected_crc = read_u32_le(zip_bytes, pos + 16).unwrap_or(0);
        let comp_size = read_u32_le(zip_bytes, pos + 20).unwrap_or(0) as usize;
        let uncomp_size = read_u32_le(zip_bytes, pos + 24).unwrap_or(0) as u64;
        let name_len = read_u16_le(zip_bytes, pos + 28).unwrap_or(0) as usize;
        let extra_len = read_u16_le(zip_bytes, pos + 30).unwrap_or(0) as usize;
        let comment_len = read_u16_le(zip_bytes, pos + 32).unwrap_or(0) as usize;
        let ext_attr = read_u32_le(zip_bytes, pos + 38).unwrap_or(0);
        let local_hdr_off = read_u32_le(zip_bytes, pos + 42).unwrap_or(0) as usize;

        if (flags & 1) != 0 {
            return Err("Encrypted ZIP entries are not supported".into());
        }
        // Reject Unix symlinks (S_IFLNK = 0o120000)
        if ((ext_attr >> 16) & 0o170000) == 0o120000 {
            return Err("Symlink entries in ZIP archive are disallowed".into());
        }

        let name_start = pos + 46;
        let name_end = name_start
            .checked_add(name_len)
            .ok_or_else(|| "ZIP filename overflow".to_string())?;
        let next_pos = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| "ZIP entry length overflow".to_string())?;
        if next_pos > cd_end {
            return Err("ZIP central directory entry truncated".into());
        }
        let raw_name = std::str::from_utf8(&zip_bytes[name_start..name_end])
            .map_err(|_| "Non-UTF-8 filename in ZIP".to_string())?;
        pos = next_pos;

        if raw_name.ends_with('/') {
            let trimmed = raw_name.trim_end_matches('/');
            if !trimmed.is_empty() {
                let rel = sanitize_zip_rel_path(trimmed)?;
                fs::create_dir_all(dst_dir.join(rel))
                    .map_err(|e| format!("create dir: {e}"))?;
            }
            continue;
        }

        let rel = sanitize_zip_rel_path(raw_name)?;
        if uncomp_size > VBCABLE_MAX_EXTRACTED_BYTES
            || total_written.saturating_add(uncomp_size) > VBCABLE_MAX_EXTRACTED_BYTES
        {
            return Err("ZIP archive exceeds extraction safety size limit".into());
        }

        // Validate Local File Header (0x04034b50) with checked arithmetic
        if local_hdr_off.checked_add(30).is_none_or(|e| e > cd_offset)
            || read_u32_le(zip_bytes, local_hdr_off) != Some(0x0403_4b50)
        {
            return Err(format!("Corrupt local header for {raw_name}"));
        }
        let lfh_name_len = read_u16_le(zip_bytes, local_hdr_off + 26).unwrap_or(0) as usize;
        let lfh_extra_len = read_u16_le(zip_bytes, local_hdr_off + 28).unwrap_or(0) as usize;
        let data_start = local_hdr_off
            .checked_add(30)
            .and_then(|v| v.checked_add(lfh_name_len))
            .and_then(|v| v.checked_add(lfh_extra_len))
            .ok_or_else(|| "ZIP local header overflow".to_string())?;
        let data_end = data_start
            .checked_add(comp_size)
            .ok_or_else(|| "ZIP compressed data overflow".to_string())?;
        if data_end > cd_offset {
            return Err(format!("ZIP data truncated for {raw_name}"));
        }
        let comp_slice = &zip_bytes[data_start..data_end];

        let max_rem = VBCABLE_MAX_EXTRACTED_BYTES.saturating_sub(total_written);
        let decoded: Vec<u8> = match method {
            0 => {
                if comp_slice.len() as u64 != uncomp_size || comp_slice.len() as u64 > max_rem {
                    return Err(format!("ZIP stored size mismatch for {raw_name}"));
                }
                comp_slice.to_vec()
            }
            8 => {
                let mut dec = DeflateDecoder::new(comp_slice).take(max_rem.saturating_add(1));
                let mut out = Vec::with_capacity((uncomp_size as usize).min(1_048_576));
                dec.read_to_end(&mut out)
                    .map_err(|e| format!("deflate error on {raw_name}: {e}"))?;
                if out.len() as u64 > max_rem {
                    return Err("ZIP decompression exceeded safety limit (zip-bomb guard)".into());
                }
                out
            }
            other => {
                return Err(format!(
                    "Unsupported ZIP compression method {other} for {raw_name}"
                ));
            }
        };

        if decoded.len() as u64 != uncomp_size {
            return Err(format!(
                "ZIP uncompressed length mismatch for {raw_name} (expected {uncomp_size}, got {})",
                decoded.len()
            ));
        }
        let mut crc = Crc::new();
        crc.update(&decoded);
        if crc.sum() != expected_crc {
            return Err(format!("ZIP CRC-32 mismatch for {raw_name}"));
        }

        let out_path = dst_dir.join(&rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create parent dir: {e}"))?;
        }
        let mut f = File::create(&out_path).map_err(|e| format!("create {raw_name}: {e}"))?;
        f.write_all(&decoded)
            .map_err(|e| format!("write {raw_name}: {e}"))?;
        total_written = total_written.saturating_add(decoded.len() as u64);
        extracted.push(out_path);
    }

    Ok(())
}

/// Downloads the official unmodified VB-Cable driver pack over HTTPS and verifies its SHA-256.
pub fn download_and_verify_vbcable(
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(u32, String) + Send + Sync),
) -> Result<Vec<u8>, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Setup cancelled".into());
    }
    on_progress(5, format!("Connecting to vb-audio.com for {VBCABLE_PACK_LABEL}…"));
    let agent = build_http_agent(20, 120)?;
    let mut resp = agent
        .get(VBCABLE_DOWNLOAD_URL)
        .call()
        .map_err(|e| format!("Could not download VB-Cable from vb-audio.com: {e}"))?;

    let content_len: u64 = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    if content_len > VBCABLE_MAX_ZIP_BYTES {
        return Err(format!(
            "Remote VB-Cable package exceeds safety limit ({content_len} bytes)"
        ));
    }

    let mut reader = resp.body_mut().as_reader();
    let mut data = Vec::with_capacity((content_len as usize).min(2 * 1024 * 1024));
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Setup cancelled".into());
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Download interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        if (data.len() as u64).saturating_add(n as u64) > VBCABLE_MAX_ZIP_BYTES {
            return Err("VB-Cable download exceeded safety size limit".into());
        }
        data.extend_from_slice(&buf[..n]);
        hasher.update(&buf[..n]);

        let kb = data.len() as f64 / 1024.0;
        if content_len > 0 {
            let tot_kb = content_len as f64 / 1024.0;
            let pct = 5 + ((data.len() as f64 / content_len as f64) * 45.0).min(45.0) as u32;
            on_progress(
                pct,
                format!("Downloading {VBCABLE_PACK_LABEL} ({kb:.0} / {tot_kb:.0} KB)…"),
            );
        } else {
            on_progress(25, format!("Downloading {VBCABLE_PACK_LABEL} ({kb:.0} KB)…"));
        }
    }

    if cancel.load(Ordering::Relaxed) {
        return Err("Setup cancelled".into());
    }
    if content_len > 0 && (data.len() as u64) < content_len {
        return Err("Incomplete VB-Cable download".into());
    }
    if data.len() < 100_000 {
        return Err("Downloaded VB-Cable archive is unexpectedly small".into());
    }

    on_progress(54, "Verifying SHA-256 checksum…".into());
    let got = hex_lower(&hasher.finalize());
    if got != VBCABLE_SHA256 {
        return Err(format!(
            "VB-Cable checksum changed on vb-audio.com (got {}…). Use 'Open vb-cable.com' to download the latest official pack manually.",
            &got[..12.min(got.len())]
        ));
    }
    Ok(data)
}

// ============================================================================
// Windows Core Audio (`IMMDeviceEnumerator` + `IPolicyConfig`) & UAC Launcher
// ============================================================================

#[derive(Debug, Clone, Default)]
pub struct WinDefaultSnapshot {
    pub render_console: Option<String>,
    pub render_comm: Option<String>,
    pub capture_console: Option<String>,
    pub capture_comm: Option<String>,
}

#[cfg(target_os = "windows")]
mod win_com {
    use super::*;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_CANCELLED, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
    };
    use windows_sys::Win32::Media::Audio::{
        eCapture, eCommunications, eConsole, eMultimedia, eRender, MMDeviceEnumerator,
        DEVICE_STATE_ACTIVE,
    };
    use windows_sys::Win32::System::Com::StructuredStorage::{PropVariantClear, PROPVARIANT};
    use windows_sys::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, WaitForSingleObject,
    };
    use windows_sys::Win32::System::Variant::VT_LPWSTR;
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    const STGM_READ: u32 = 0;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const ERROR_SUCCESS_REBOOT_REQUIRED: u32 = 3010;

    // IID_IMMDeviceEnumerator = {A95664D2-9614-4F35-A746-DE8DB63617E6}
    const IID_IMM_DEVICE_ENUMERATOR: GUID =
        GUID::from_u128(0xa95664d2_9614_4f35_a746_de8db63617e6);
    // CLSID_PolicyConfigClient      = {870AF99C-171D-4F9E-AF0D-E63DF40C2BC9}
    const CLSID_POLICY_CONFIG_CLIENT: GUID =
        GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    // CLSID_PolicyConfigVistaClient = {294935CE-F637-4E7C-A41B-AB255460B862}
    const CLSID_POLICY_CONFIG_VISTA_CLIENT: GUID =
        GUID::from_u128(0x294935ce_f637_4e7c_a41b_ab255460b862);
    // IID_IPolicyConfig (Win 7/8/10/11) = {F8679F50-850A-41CF-9C72-430F290290C8} (SetDefaultEndpoint = slot 13)
    const IID_IPOLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
    // IID_IPolicyConfigVista fallback   = {568B9108-44BF-40B4-9006-86AFE5B5A620} (SetDefaultEndpoint = slot 12)
    const IID_IPOLICY_CONFIG_VISTA: GUID =
        GUID::from_u128(0x568b9108_44bf_40b4_9006_86afe5b5a620);

    #[repr(C)]
    #[allow(dead_code)]
    struct PropertyKey {
        fmtid: GUID,
        pid: u32,
    }

    // PKEY_Device_FriendlyName = {a45c254e-df1c-4efd-8020-67d146a850e0}, pid = 14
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
        _m3: usize,  // GetMixFormat
        _m4: usize,  // GetDeviceFormat
        _m5: usize,  // ResetDeviceFormat
        _m6: usize,  // SetDeviceFormat
        _m7: usize,  // GetProcessingPeriod
        _m8: usize,  // SetProcessingPeriod
        _m9: usize,  // GetShareMode
        _m10: usize, // SetShareMode
        _m11: usize, // GetPropertyValue
        _m12: usize, // SetPropertyValue
        set_default_endpoint: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32,
    }

    #[repr(C)]
    struct IPolicyConfigVistaVtbl {
        _qi: usize,
        _add_ref: usize,
        _release: usize,
        _m3: usize,  // GetMixFormat
        _m4: usize,  // GetDeviceFormat
        _m5: usize,  // SetDeviceFormat
        _m6: usize,  // GetProcessingPeriod
        _m7: usize,  // SetProcessingPeriod
        _m8: usize,  // GetShareMode
        _m9: usize,  // SetShareMode
        _m10: usize, // GetPropertyValue
        _m11: usize, // SetPropertyValue
        set_default_endpoint: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32,
    }

    struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
        fn enter_with(flags: u32) -> Option<Self> {
            let hr = unsafe { CoInitializeEx(null(), flags) };
            if hr == S_OK || hr == S_FALSE {
                Some(Self { should_uninit: true })
            } else if hr == RPC_E_CHANGED_MODE {
                // Thread already initialized COM in the other apartment model — reuse without uninit!
                Some(Self {
                    should_uninit: false,
                })
            } else {
                None
            }
        }

        fn enter() -> Option<Self> {
            Self::enter_with(COINIT_MULTITHREADED as u32)
        }

        fn enter_sta_shell() -> Option<Self> {
            Self::enter_with((COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32)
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

    fn get_default_endpoint_pair(data_flow: i32, role: i32) -> Option<(String, String)> {
        let _com = ComGuard::enter()?;
        let enum_ptr = create_enumerator()?;
        unsafe {
            let vtbl = *(enum_ptr as *const *const IMMDeviceEnumeratorVtbl);
            let mut dev: *mut c_void = null_mut();
            let hr = ((*vtbl).get_default_audio_endpoint)(enum_ptr, data_flow, role, &mut dev);
            let out = if hr >= 0 && !dev.is_null() {
                let pair = device_id_and_name(dev);
                release_com(dev);
                pair
            } else {
                None
            };
            release_com(enum_ptr);
            out
        }
    }

    fn list_active_endpoints(data_flow: i32) -> Vec<(String, String)> {
        let Some(_com) = ComGuard::enter() else {
            return Vec::new();
        };
        let Some(enum_ptr) = create_enumerator() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        unsafe {
            let vtbl = *(enum_ptr as *const *const IMMDeviceEnumeratorVtbl);
            let mut coll: *mut c_void = null_mut();
            if ((*vtbl).enum_audio_endpoints)(enum_ptr, data_flow, DEVICE_STATE_ACTIVE, &mut coll)
                >= 0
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
            release_com(enum_ptr);
        }
        out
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
                    Err(format!("IPolicyConfig::SetDefaultEndpoint failed (0x{:08x})", last_hr as u32))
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

    pub fn any_default_capture_is_virtual() -> bool {
        let console_virt = get_default_endpoint_pair(eCapture, eConsole)
            .is_some_and(|(_, name)| is_virtual_endpoint_name(eCapture, &name));
        let comm_virt = get_default_endpoint_pair(eCapture, eCommunications)
            .is_some_and(|(_, name)| is_virtual_endpoint_name(eCapture, &name));
        console_virt || comm_virt
    }

    pub fn set_default_endpoint_by_name(kind: &str, target_name: &str) -> Result<(), String> {
        let flow = if kind == "sources" { eCapture } else { eRender };
        let endpoints = list_active_endpoints(flow);
        let id = match_endpoint_by_name(&endpoints, kind, target_name)
            .ok_or_else(|| format!("Windows audio endpoint not found: {target_name}"))?;
        set_default_endpoint_id_for_roles(id, &[eConsole, eMultimedia, eCommunications])
    }

    /// Restores whichever capture role (`eConsole`/`eMultimedia` and/or `eCommunications`)
    /// is currently pointing at a virtual mic without clobbering roles the user moved elsewhere.
    pub fn restore_virtual_capture_roles(target_name: &str) -> Result<(), String> {
        let endpoints = list_active_endpoints(eCapture);
        let id = match_endpoint_by_name(&endpoints, "sources", target_name)
            .ok_or_else(|| format!("Windows capture endpoint not found: {target_name}"))?;
        let mut roles = Vec::with_capacity(3);
        if get_default_endpoint_pair(eCapture, eConsole)
            .is_some_and(|(_, name)| is_virtual_endpoint_name(eCapture, &name))
        {
            roles.push(eConsole);
            roles.push(eMultimedia);
        }
        if get_default_endpoint_pair(eCapture, eCommunications)
            .is_some_and(|(_, name)| is_virtual_endpoint_name(eCapture, &name))
        {
            roles.push(eCommunications);
        }
        if roles.is_empty() {
            return Ok(());
        }
        set_default_endpoint_id_for_roles(id, &roles)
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

    /// Restores saved real default speakers / microphone if VB-Cable installation
    /// caused Windows PnP to auto-promote `CABLE Input` or `CABLE Output`.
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

    enum ElevateResult {
        Exited(u32),
        Cancelled,
        StillRunningOnQuit,
        TimedOut,
        Failed(String),
    }

    fn run_elevated_setup(exe: &Path, work_dir: &Path, cancel: &AtomicBool) -> ElevateResult {
        let verb = to_wide_nul("runas");
        let file = to_wide_nul(&exe.to_string_lossy());
        // Pass `-i` (auto-start install) WITHOUT `-h` so VB-Audio's own official UI &
        // donationware/completion dialog remain visible and Windows Publisher prompts never hang!
        let params = to_wide_nul("-i");
        let dir = to_wide_nul(&work_dir.to_string_lossy());

        let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        sei.lpVerb = verb.as_ptr();
        sei.lpFile = file.as_ptr();
        sei.lpParameters = params.as_ptr();
        sei.lpDirectory = dir.as_ptr();
        sei.nShow = SW_SHOWNORMAL;

        let ok = {
            let _sta = ComGuard::enter_sta_shell();
            unsafe { ShellExecuteExW(&mut sei) }
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_CANCELLED {
                return ElevateResult::Cancelled;
            }
            return ElevateResult::Failed(format!(
                "Could not launch elevated VB-Cable setup (Win32 error {err})"
            ));
        }

        let hproc = sei.hProcess;
        if hproc.is_null() {
            return ElevateResult::Failed(
                "Windows did not return a process handle for VB-Cable setup — check whether the installer window opened and click Re-check."
                    .into(),
            );
        }

        let deadline = Instant::now() + Duration::from_secs(300);
        let res = loop {
            if cancel.load(Ordering::Relaxed) {
                break ElevateResult::StillRunningOnQuit;
            }
            let wait = unsafe { WaitForSingleObject(hproc, 200) };
            if wait == WAIT_OBJECT_0 {
                let mut code = 0u32;
                let got = unsafe { GetExitCodeProcess(hproc, &mut code) };
                break ElevateResult::Exited(if got != 0 { code } else { 0 });
            }
            if wait != WAIT_TIMEOUT {
                let err = unsafe { GetLastError() };
                break ElevateResult::Failed(format!(
                    "Failed waiting for VB-Cable setup process (Win32 error {err})"
                ));
            }
            if Instant::now() >= deadline {
                break ElevateResult::TimedOut;
            }
        };
        unsafe {
            CloseHandle(hproc);
        }
        res
    }

    pub fn run_vbcable_setup_flow(
        cancel: &AtomicBool,
        on_progress: &Arc<dyn Fn(u32, String) + Send + Sync>,
    ) -> VbCableSetupOutcome {
        if !crate::audio_sys::find_vbcable_sink(true).is_empty() {
            on_progress(100, "Virtual audio cable is already installed!".into());
            return VbCableSetupOutcome {
                kind: VbCableOutcomeKind::InstalledReady,
                message: "Virtual audio cable is already installed and ready.".into(),
                speakers_restored: false,
                mic_restored: false,
            };
        }

        let zip_bytes = match download_and_verify_vbcable(cancel, on_progress.as_ref()) {
            Ok(b) => b,
            Err(e) => {
                let kind = if cancel.load(Ordering::Relaxed) {
                    VbCableOutcomeKind::Cancelled
                } else {
                    VbCableOutcomeKind::Failed
                };
                return VbCableSetupOutcome {
                    kind,
                    message: e,
                    speakers_restored: false,
                    mic_restored: false,
                };
            }
        };

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        // Extract into an exclusive directory under the user's private LOCALAPPDATA folder
        // (never shared %TEMP% with create_dir_all) before elevating VBCABLE_Setup_x64.exe.
        let private_tmp_root = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("N3K0VoiceChanger")
            .join("tmp");
        let _ = fs::create_dir_all(&private_tmp_root);
        let mut extract_dir = None;
        for attempt in 0u32..32 {
            let cand = private_tmp_root.join(format!(
                "vbcable-{}-{stamp}-{attempt}",
                std::process::id()
            ));
            match fs::create_dir(&cand) {
                Ok(()) => {
                    extract_dir = Some(cand);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return VbCableSetupOutcome {
                        kind: VbCableOutcomeKind::Failed,
                        message: format!("Failed creating private VB-Cable extract folder: {e}"),
                        speakers_restored: false,
                        mic_restored: false,
                    };
                }
            }
        }
        let Some(extract_dir) = extract_dir else {
            return VbCableSetupOutcome {
                kind: VbCableOutcomeKind::Failed,
                message: "Could not create a unique private VB-Cable extraction folder".into(),
                speakers_restored: false,
                mic_restored: false,
            };
        };

        on_progress(60, "Extracting verified VB-Cable driver package…".into());
        if let Err(e) = extract_zip_safe(&zip_bytes, &extract_dir) {
            let _ = fs::remove_dir_all(&extract_dir);
            return VbCableSetupOutcome {
                kind: VbCableOutcomeKind::Failed,
                message: format!("Failed extracting VB-Cable archive: {e}"),
                speakers_restored: false,
                mic_restored: false,
            };
        }

        let setup_exe = extract_dir.join("VBCABLE_Setup_x64.exe");
        let inf_file = extract_dir.join("vbMmeCable64_win10.inf");
        if !setup_exe.is_file() || !inf_file.is_file() {
            let _ = fs::remove_dir_all(&extract_dir);
            return VbCableSetupOutcome {
                kind: VbCableOutcomeKind::Failed,
                message: "VB-Cable archive missing VBCABLE_Setup_x64.exe or driver INF".into(),
                speakers_restored: false,
                mic_restored: false,
            };
        }

        on_progress(
            68,
            "Saving your default speakers & launching VB-Cable installer (approve UAC prompt)…".into(),
        );
        let snap = snapshot_defaults();

        let launch_res = run_elevated_setup(&setup_exe, &extract_dir, cancel);
        // Only remove temp folder if the elevated process is no longer running out of it
        if !matches!(
            launch_res,
            ElevateResult::StillRunningOnQuit | ElevateResult::TimedOut
        ) {
            let _ = fs::remove_dir_all(&extract_dir);
        }

        match launch_res {
            ElevateResult::Cancelled => VbCableSetupOutcome {
                kind: VbCableOutcomeKind::Cancelled,
                message: "VB-Cable setup was cancelled at the administrator prompt.".into(),
                speakers_restored: false,
                mic_restored: false,
            },
            ElevateResult::StillRunningOnQuit => {
                // VB-Cable installs the driver BEFORE showing its blocking modal OK dialog —
                // undo any speaker/mic hijack even if N3K0 is closing early!
                let (speakers_restored, mic_restored) = restore_defaults_if_hijacked(&snap);
                VbCableSetupOutcome {
                    kind: VbCableOutcomeKind::Cancelled,
                    message: "Setup interrupted because N3K0 is closing.".into(),
                    speakers_restored,
                    mic_restored,
                }
            }
            ElevateResult::TimedOut => {
                let (speakers_restored, mic_restored) = restore_defaults_if_hijacked(&snap);
                VbCableSetupOutcome {
                    kind: VbCableOutcomeKind::Failed,
                    message: "Timed out waiting for VB-Cable setup window to finish — finish the installer window and click Re-check.".into(),
                    speakers_restored,
                    mic_restored,
                }
            }
            ElevateResult::Failed(e) => {
                // In case ShellExecuteExW launched the installer before failing to return/wait on a handle,
                // still protect the user's original default speakers & microphone.
                let (speakers_restored, mic_restored) = restore_defaults_if_hijacked(&snap);
                VbCableSetupOutcome {
                    kind: VbCableOutcomeKind::Failed,
                    message: e,
                    speakers_restored,
                    mic_restored,
                }
            }
            ElevateResult::Exited(code) => {
                on_progress(
                    85,
                    "Checking virtual cable & preserving your default speakers…".into(),
                );
                let mut speakers_restored = false;
                let mut mic_restored = false;
                let mut detected_step: Option<usize> = None;
                // Windows PnP often finishes enumerating CABLE Input & promoting it 300-2500 ms
                // after VBCABLE_Setup_x64.exe exits — keep polling at least 750 ms AFTER first
                // detection (up to 3.75 s max) so Windows Audio Policy Service cannot hijack late!
                let mut step = 0usize;
                while step < 15 && (step < 12 || detected_step.is_some_and(|d| step < d + 3)) {
                    let (sr, mr) = restore_defaults_if_hijacked(&snap);
                    speakers_restored |= sr;
                    mic_restored |= mr;
                    if detected_step.is_none() && !crate::audio_sys::find_vbcable_sink(true).is_empty() {
                        detected_step = Some(step);
                    }
                    if let Some(d_step) = detected_step {
                        if step >= d_step + 3 {
                            break;
                        }
                    }
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(250));
                    step += 1;
                }
                let (sr, mr) = restore_defaults_if_hijacked(&snap);
                speakers_restored |= sr;
                mic_restored |= mr;

                let detected = detected_step.is_some();
                let restore_note = match (speakers_restored, mic_restored) {
                    (true, true) => " Your original default speakers and microphone were automatically preserved.",
                    (true, false) => " Your original default speakers were automatically preserved.",
                    (false, true) => " Your original default microphone was automatically preserved.",
                    (false, false) => "",
                };
                if detected {
                    on_progress(100, "VB-Cable setup finished".into());
                    VbCableSetupOutcome {
                        kind: VbCableOutcomeKind::InstalledReady,
                        message: format!(
                            "VB-Cable installed and detected!{restore_note} (If Discord/VRChat don't list CABLE Output yet, restart Windows once.)"
                        ),
                        speakers_restored,
                        mic_restored,
                    }
                } else if code != 0 && code != ERROR_SUCCESS_REBOOT_REQUIRED {
                    VbCableSetupOutcome {
                        kind: VbCableOutcomeKind::Failed,
                        message: format!(
                            "VB-Cable installer exited with code {code} and no virtual cable was detected.{restore_note} Try again or download manually from vb-cable.com."
                        ),
                        speakers_restored,
                        mic_restored,
                    }
                } else {
                    on_progress(100, "VB-Cable setup finished — reboot required".into());
                    VbCableSetupOutcome {
                        kind: VbCableOutcomeKind::InstalledNeedsReboot,
                        message: format!(
                            "VB-Cable installer finished.{restore_note} Please restart Windows once to finalize the audio driver, then re-open N3K0."
                        ),
                        speakers_restored,
                        mic_restored,
                    }
                }
            }
        }
    }
}

/// Returns true if either Windows default capture role (`eConsole` or `eCommunications`)
/// currently points at a virtual audio cable.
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

/// Restores whichever Windows capture role (`eConsole`/`eMultimedia` and/or `eCommunications`)
/// is currently pointing at a virtual mic.
pub fn win_restore_virtual_capture_roles(target_name: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        win_com::restore_virtual_capture_roles(target_name)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = target_name;
        Err("Windows Core Audio unavailable on this OS".into())
    }
}

/// Returns the active Windows default audio endpoint friendly name (`"sources"` or `"sinks"`).
pub fn win_default_endpoint_name(kind: &str) -> String {
    #[cfg(target_os = "windows")]
    {
        win_com::default_endpoint_name(kind)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = kind;
        String::new()
    }
}

/// Sets the Windows default audio endpoint (`eConsole`, `eMultimedia`, `eCommunications`)
/// matching `target_name` (friendly name or raw endpoint ID).
pub fn win_set_default_endpoint_by_name(kind: &str, target_name: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        win_com::set_default_endpoint_by_name(kind, target_name)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (kind, target_name);
        Err("Windows Core Audio unavailable on this OS".into())
    }
}

/// Snapshots current real Windows default playback/capture endpoint IDs.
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

/// Restores saved default speakers/microphone if a newly installed virtual cable hijacked them.
pub fn restore_win_defaults_if_hijacked(snap: &WinDefaultSnapshot) -> (bool, bool) {
    #[cfg(target_os = "windows")]
    {
        win_com::restore_defaults_if_hijacked(snap)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = snap;
        (false, false)
    }
}

/// Background controller for the user-initiated 1-click VB-Cable setup flow on Windows.
pub struct VbCableInstaller {
    cancel_flag: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl VbCableInstaller {
    pub fn start(
        on_progress: Arc<dyn Fn(u32, String) + Send + Sync>,
        on_done: Arc<dyn Fn(VbCableSetupOutcome) + Send + Sync>,
    ) -> Self {
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let running = Arc::new(AtomicBool::new(true));
        let c_bg = cancel_flag.clone();
        let r_bg = running.clone();
        let on_done_bg = on_done.clone();

        let th = match thread::Builder::new()
            .name("n3k0-vbcable".into())
            .spawn(move || {
                #[cfg(target_os = "windows")]
                let outcome = win_com::run_vbcable_setup_flow(&c_bg, &on_progress);
                #[cfg(not(target_os = "windows"))]
                let outcome = {
                    let _ = (&c_bg, &on_progress);
                    VbCableSetupOutcome {
                        kind: VbCableOutcomeKind::Failed,
                        message: "VB-Cable setup is only needed on Windows.".into(),
                        speakers_restored: false,
                        mic_restored: false,
                    }
                };
                r_bg.store(false, Ordering::SeqCst);
                on_done_bg(outcome);
            }) {
            Ok(h) => Some(h),
            Err(e) => {
                running.store(false, Ordering::SeqCst);
                on_done(VbCableSetupOutcome {
                    kind: VbCableOutcomeKind::Failed,
                    message: format!("Could not start VB-Cable setup worker thread: {e}"),
                    speakers_restored: false,
                    mic_restored: false,
                });
                None
            }
        };

        Self {
            cancel_flag,
            running,
            thread: th,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    pub fn join(&mut self) {
        self.cancel();
        if let Some(th) = self.thread.take() {
            let _ = th.join();
        }
    }
}

impl Drop for VbCableInstaller {
    fn drop(&mut self) {
        self.cancel();
    }
}
