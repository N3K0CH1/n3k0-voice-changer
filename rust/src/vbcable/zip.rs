//! Hardened pure-Rust ZIP extractor (Store + Deflate) with strict ZIP-slip protection,
//! CRC-32 validation, symlink & Windows reserved-name rejection, and bounded extraction limits.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use flate2::read::DeflateDecoder;
use flate2::Crc;

pub const VBCABLE_MAX_EXTRACTED_BYTES: u64 = 32 * 1024 * 1024;
pub const VBCABLE_MAX_FILES: usize = 128;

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
    let entry_count_u16 = read_u16_le(zip_bytes, eocd + 10).unwrap_or(0);
    let cd_size_u32 = read_u32_le(zip_bytes, eocd + 12).unwrap_or(0);
    let cd_offset_u32 = read_u32_le(zip_bytes, eocd + 16).unwrap_or(0);
    if entry_count_u16 == u16::MAX || cd_size_u32 == u32::MAX || cd_offset_u32 == u32::MAX {
        return Err("Unsupported ZIP64 archive".into());
    }
    let entry_count = entry_count_u16 as usize;
    let cd_size = cd_size_u32 as usize;
    let cd_offset = cd_offset_u32 as usize;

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
    let mut seen_paths: HashSet<String> = HashSet::with_capacity(entry_count);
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
        let comp_u32 = read_u32_le(zip_bytes, pos + 20).unwrap_or(0);
        let uncomp_u32 = read_u32_le(zip_bytes, pos + 24).unwrap_or(0);
        let name_len = read_u16_le(zip_bytes, pos + 28).unwrap_or(0) as usize;
        let extra_len = read_u16_le(zip_bytes, pos + 30).unwrap_or(0) as usize;
        let comment_len = read_u16_le(zip_bytes, pos + 32).unwrap_or(0) as usize;
        let ext_attr = read_u32_le(zip_bytes, pos + 38).unwrap_or(0);
        let local_hdr_u32 = read_u32_le(zip_bytes, pos + 42).unwrap_or(0);
        if comp_u32 == u32::MAX || uncomp_u32 == u32::MAX || local_hdr_u32 == u32::MAX {
            return Err("Unsupported ZIP64 entry".into());
        }
        let comp_size = comp_u32 as usize;
        let uncomp_size = uncomp_u32 as u64;
        let local_hdr_off = local_hdr_u32 as usize;

        if (flags & 1) != 0 {
            return Err("Encrypted ZIP entries are not supported".into());
        }
        if (flags & 0x0008) != 0 {
            return Err("Streaming data-descriptor ZIP entries are not supported".into());
        }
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
                fs::create_dir_all(dst_dir.join(rel)).map_err(|e| format!("create dir: {e}"))?;
            }
            continue;
        }

        let rel = sanitize_zip_rel_path(raw_name)?;
        let rel_key = rel.to_string_lossy().to_ascii_lowercase();
        if !seen_paths.insert(rel_key) {
            return Err(format!("Duplicate ZIP entry path: {raw_name:?}"));
        }
        if uncomp_size > VBCABLE_MAX_EXTRACTED_BYTES
            || total_written.saturating_add(uncomp_size) > VBCABLE_MAX_EXTRACTED_BYTES
        {
            return Err("ZIP archive exceeds extraction safety size limit".into());
        }

        if local_hdr_off.checked_add(30).is_none_or(|e| e > cd_offset)
            || read_u32_le(zip_bytes, local_hdr_off) != Some(0x0403_4b50)
        {
            return Err(format!("Corrupt local header for {raw_name}"));
        }
        let lfh_gp = read_u16_le(zip_bytes, local_hdr_off + 6).unwrap_or(u16::MAX);
        let lfh_method = read_u16_le(zip_bytes, local_hdr_off + 8).unwrap_or(u16::MAX);
        let lfh_crc = read_u32_le(zip_bytes, local_hdr_off + 14).unwrap_or(0);
        let lfh_comp = read_u32_le(zip_bytes, local_hdr_off + 18).unwrap_or(0);
        let lfh_uncomp = read_u32_le(zip_bytes, local_hdr_off + 22).unwrap_or(0);
        if lfh_method != method
            || (lfh_gp & 0x0009) != (flags & 0x0009)
            || lfh_crc != expected_crc
            || lfh_comp != comp_u32
            || lfh_uncomp != uncomp_u32
        {
            return Err(format!("ZIP local header metadata mismatch for {raw_name}"));
        }
        let lfh_name_len = read_u16_le(zip_bytes, local_hdr_off + 26).unwrap_or(0) as usize;
        let lfh_extra_len = read_u16_le(zip_bytes, local_hdr_off + 28).unwrap_or(0) as usize;
        let lfh_name_start = local_hdr_off + 30;
        let lfh_name_end = lfh_name_start
            .checked_add(lfh_name_len)
            .ok_or_else(|| "ZIP local header filename overflow".to_string())?;
        if lfh_name_end > cd_offset || &zip_bytes[lfh_name_start..lfh_name_end] != raw_name.as_bytes()
        {
            return Err(format!("ZIP local header filename mismatch for {raw_name}"));
        }
        let data_start = lfh_name_end
            .checked_add(lfh_extra_len)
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
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&out_path)
            .map_err(|e| format!("create {raw_name}: {e}"))?;
        f.write_all(&decoded)
            .map_err(|e| format!("write {raw_name}: {e}"))?;
        total_written = total_written.saturating_add(decoded.len() as u64);
        extracted.push(out_path);
    }

    Ok(())
}
