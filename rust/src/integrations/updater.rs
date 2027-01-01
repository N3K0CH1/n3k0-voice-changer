//! HTTPS-only TLS client, GitHub release checker, and SHA-256 verified ONNX model pack downloaders
//! (RVC v2 base models, PC-NSF-HiFiGAN 44.1 kHz, MeanVC2 int8, and Seed-VC v2 int8).

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

static PART_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_part_path(base: &Path) -> PathBuf {
    let pid = std::process::id();
    let seq = PART_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut os = base.as_os_str().to_os_string();
    os.push(format!(".part.{pid}.{seq}"));
    PathBuf::from(os)
}

use flate2::read::DeflateDecoder;
use flate2::Crc;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::config::{
    AppPaths, RvcBaseDownload, MEANVC2_DOWNLOADS, PCNSF_ARCHIVE_SHA256, PCNSF_ARCHIVE_URL,
    PCNSF_FILENAME, PCNSF_ONNX_SHA256, RVC_BASE_DOWNLOADS, RVC_FCPE_FILENAME, RVC_VEC_FILENAME,
    SEEDVC2_DOWNLOADS, VERSION,
};
use super::task_util::CancellableTask;
use n3k0_ipc::hex_lower;

pub fn build_http_agent(
    recv_timeout_secs: u64,
    total_timeout_secs: u64,
) -> Result<ureq::Agent, String> {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls_cfg = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(provider)
        .root_certs(ureq::tls::RootCerts::WebPki)
        .build();

    let cfg = ureq::config::Config::builder()
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(20)))
        .timeout_per_read(Some(Duration::from_secs(recv_timeout_secs)))
        .timeout_global(Some(Duration::from_secs(total_timeout_secs)))
        .tls_config(tls_cfg)
        .user_agent(format!("N3K0-Voice-Changer/{VERSION}"))
        .build();
    Ok(cfg.new_agent())
}

#[derive(Debug, Clone)]
pub struct UpdateCheckResult {
    pub latest_tag: String,
    pub html_url: String,
    pub is_newer: bool,
}

pub fn check_github_updates() -> Result<UpdateCheckResult, String> {
    let agent = build_http_agent(10, 15)?;
    let mut resp = agent
        .get("https://api.github.com/repos/N3K0CH1/n3k0-voice-changer/releases/latest")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("GitHub request failed: {e}"))?;
    let mut body = String::new();
    resp.body_mut()
        .as_reader()
        .take(512 * 1024)
        .read_to_string(&mut body)
        .map_err(|e| format!("read response: {e}"))?;
    let val: Value = serde_json::from_str(&body).map_err(|e| format!("invalid JSON: {e}"))?;
    let tag = val
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim_start_matches(['v', 'V'])
        .to_string();
    let html_url = val
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let safe_url = if html_url.starts_with("https://github.com/N3K0CH1/n3k0-voice-changer/releases/")
        && !html_url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        html_url
    } else {
        String::new()
    };
    let remote = crate::config::parse_semver(&tag);
    let local = crate::config::parse_semver(VERSION);
    let is_newer = matches!((remote, local), (Some(r), Some(l)) if r > l);
    Ok(UpdateCheckResult {
        latest_tag: tag,
        html_url: safe_url,
        is_newer,
    })
}

pub fn min_base_file_size(fname: &str) -> u64 {
    if fname == RVC_VEC_FILENAME {
        100_000_000
    } else if fname == RVC_FCPE_FILENAME {
        10_000_000
    } else if fname == PCNSF_FILENAME {
        30_000_000
    } else if fname == "content.onnx" {
        200_000_000
    } else {
        1_000_000
    }
}

pub fn max_base_file_size(fname: &str) -> u64 {
    if fname == RVC_VEC_FILENAME || fname == "content.onnx" {
        700_000_000
    } else if fname == RVC_FCPE_FILENAME || fname == PCNSF_FILENAME {
        120_000_000
    } else {
        300_000_000
    }
}

pub fn valid_base_file(path: &Path) -> bool {
    let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let min_sz = min_base_file_size(fname);
    let max_sz = max_base_file_size(fname);
    fs::metadata(path)
        .map(|m| m.is_file() && m.len() >= min_sz && m.len() <= max_sz)
        .unwrap_or(false)
}

pub fn valid_pcnsf_model(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && m.len() >= 30_000_000 && m.len() <= 120_000_000)
        .unwrap_or(false)
}

pub fn valid_meanvc2_dir(dir: &Path) -> bool {
    dir.is_dir()
        && MEANVC2_DOWNLOADS.iter().all(|item| {
            let max_sz = max_base_file_size(item.filename);
            fs::metadata(dir.join(item.filename))
                .map(|m| m.is_file() && m.len() >= item.min_bytes && m.len() <= max_sz)
                .unwrap_or(false)
        })
}

pub fn valid_seedvc2_dir(dir: &Path) -> bool {
    dir.is_dir()
        && SEEDVC2_DOWNLOADS.iter().all(|item| {
            let max_sz = max_base_file_size(item.filename);
            fs::metadata(dir.join(item.filename))
                .map(|m| m.is_file() && m.len() >= item.min_bytes && m.len() <= max_sz)
                .unwrap_or(false)
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelPackKind {
    RvcBase,
    PcNsf,
    MeanVc2,
    SeedVc2,
}

pub struct BaseModelDownloader {
    task: CancellableTask,
}

impl BaseModelDownloader {
    pub fn start(
        paths: AppPaths,
        verify_existing: bool,
        on_progress: Arc<dyn Fn(u32, String) + Send + Sync>,
        on_done: Arc<dyn Fn(bool, String) + Send + Sync>,
    ) -> Self {
        Self::start_pack(paths, ModelPackKind::RvcBase, verify_existing, on_progress, on_done)
    }

    pub fn start_pack(
        paths: AppPaths,
        pack: ModelPackKind,
        verify_existing: bool,
        on_progress: Arc<dyn Fn(u32, String) + Send + Sync>,
        on_done: Arc<dyn Fn(bool, String) + Send + Sync>,
    ) -> Self {
        let on_done_err = on_done.clone();
        let task = CancellableTask::spawn(
            "n3k0-dl",
            move |cancel| match pack {
                ModelPackKind::RvcBase => run_list_download(
                    &paths.rvc_models_dir,
                    Some(&paths.rvc_voices_dir),
                    RVC_BASE_DOWNLOADS,
                    verify_existing,
                    "RVC v2 base models downloaded and ready",
                    &cancel,
                    &on_progress,
                ),
                ModelPackKind::PcNsf => {
                    run_pcnsf_download(&paths.rvc_models_dir, verify_existing, &cancel, &on_progress)
                }
                ModelPackKind::MeanVc2 => run_list_download(
                    &paths.rvc_models_dir.join("meanvc2"),
                    None,
                    MEANVC2_DOWNLOADS,
                    verify_existing,
                    "MeanVC2 Zero-Shot ONNX pack ready",
                    &cancel,
                    &on_progress,
                ),
                ModelPackKind::SeedVc2 => run_list_download(
                    &paths.rvc_models_dir.join("seedvc2"),
                    None,
                    SEEDVC2_DOWNLOADS,
                    verify_existing,
                    "Seed-VC v2 Ultra-Natural ONNX pack ready",
                    &cancel,
                    &on_progress,
                ),
            },
            move |res| match res {
                Ok(msg) => on_done(true, msg),
                Err(msg) => on_done(false, msg),
            },
            move |e| on_done_err(false, format!("Could not start download worker thread: {e}")),
        );
        Self { task }
    }

    pub fn is_running(&self) -> bool {
        self.task.is_running()
    }

    pub fn cancel(&self) {
        self.task.cancel();
    }

    pub fn join(&mut self) {
        self.join_timeout(Duration::from_millis(1500));
    }

    /// Cancels and waits up to `timeout` for the background thread to exit cleanly,
    /// detaching instead of hanging app shutdown if a socket is stalled.
    pub fn join_timeout(&mut self, timeout: Duration) {
        self.task.join_timeout(timeout);
    }
}

fn stream_download_checked(
    agent: &ureq::Agent,
    url: &str,
    dst_part: &Path,
    size_bounds: (u64, u64),
    expected_sha256: &str,
    cancel: &AtomicBool,
    mut on_chunk: impl FnMut(u64, u64),
) -> Result<(), String> {
    let (min_sz, max_sz) = size_bounds;
    let mut resp = agent
        .get(url)
        .call()
        .map_err(|e| format!("HTTP error: {e}"))?;
    // Ignore content-length when response uses transparent content-encoding (e.g. gzip)
    let has_encoding = resp.headers().get("content-encoding").is_some();
    let total: u64 = if has_encoding {
        0
    } else {
        resp.headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
    };
    if total > max_sz {
        return Err(format!("remote file exceeds safety size limit ({total} bytes)"));
    }

    let mut reader = resp.body_mut().as_reader();
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst_part)
        .map_err(|e| format!("create part file: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 262_144];
    let mut done: u64 = 0;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Download cancelled".into());
        }
        let n = reader.read(&mut buf).map_err(|e| format!("read stream: {e}"))?;
        if n == 0 {
            break;
        }
        done = done.saturating_add(n as u64);
        if done > max_sz {
            return Err(format!("stream exceeded safety size limit ({max_sz} bytes)"));
        }
        file.write_all(&buf[..n])
            .map_err(|e| format!("write part file: {e}"))?;
        hasher.update(&buf[..n]);
        on_chunk(done, total);
    }
    file.flush().map_err(|e| format!("flush: {e}"))?;
    drop(file);

    if cancel.load(Ordering::Relaxed) {
        return Err("Download cancelled".into());
    }
    if total > 0 && done < total {
        return Err(format!("incomplete download ({done} / {total} bytes)"));
    }
    if done < min_sz {
        return Err(format!("downloaded file unexpectedly small ({done} bytes)"));
    }
    if !expected_sha256.is_empty() {
        let got = hex_lower(&hasher.finalize());
        if got != expected_sha256.to_ascii_lowercase() {
            return Err(format!(
                "SHA-256 checksum mismatch (expected {}…, got {}…)",
                &expected_sha256[..12.min(expected_sha256.len())],
                &got[..12.min(got.len())]
            ));
        }
    }
    Ok(())
}

fn run_list_download(
    target_dir: &Path,
    extra_dir: Option<&Path>,
    items: &[RvcBaseDownload],
    verify_existing: bool,
    success_msg: &str,
    cancel: &AtomicBool,
    on_progress: &Arc<dyn Fn(u32, String) + Send + Sync>,
) -> Result<String, String> {
    fs::create_dir_all(target_dir).map_err(|e| format!("Could not create models folder: {e}"))?;
    if let Some(ed) = extra_dir {
        fs::create_dir_all(ed).map_err(|e| format!("Could not create voices folder: {e}"))?;
    }

    let agent = build_http_agent(25, 2400)?;
    let total_files = items.len().max(1);

    for (idx, item) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Download cancelled".into());
        }
        let dst = target_dir.join(item.filename);
        let min_sz = item.min_bytes.max(100_000);
        let max_sz = max_base_file_size(item.filename);
        let exists_ok = fs::metadata(&dst)
            .map(|m| m.is_file() && m.len() >= min_sz && m.len() <= max_sz)
            .unwrap_or(false);
        if exists_ok {
            if !item.sha256.is_empty() {
                on_progress(
                    (100 * idx / total_files) as u32,
                    format!("Verifying SHA-256 of {}…", item.filename),
                );
                if verify_file_sha256(&dst, item.sha256, cancel)? {
                    on_progress(
                        (100 * (idx + 1) / total_files) as u32,
                        format!("Verified OK: {}", item.filename),
                    );
                    continue;
                }
            } else if !verify_existing {
                on_progress(
                    (100 * (idx + 1) / total_files) as u32,
                    format!("Already installed: {}", item.filename),
                );
                continue;
            }
        }

        let tmp = unique_part_path(&dst);
        let dl_res = stream_download_checked(
            &agent,
            item.url,
            &tmp,
            (min_sz, max_sz),
            item.sha256,
            cancel,
            |done, total| {
                let mb_done = done as f64 / (1024.0 * 1024.0);
                if total > 0 {
                    let mb_tot = total as f64 / (1024.0 * 1024.0);
                    let frac = (idx as f64 + (done as f64 / total as f64)) / total_files as f64;
                    on_progress(
                        (frac * 100.0).min(99.0) as u32,
                        format!(
                            "Downloading {} ({mb_done:.1} / {mb_tot:.1} MB) — {}",
                            item.filename, item.desc
                        ),
                    );
                } else {
                    on_progress(
                        (100 * idx / total_files) as u32,
                        format!("Downloading {} ({mb_done:.1} MB)…", item.filename),
                    );
                }
            },
        )
        .and_then(|()| fs::rename(&tmp, &dst).map_err(|e| format!("rename model: {e}")));

        if let Err(err) = dl_res {
            let _ = fs::remove_file(&tmp);
            if cancel.load(Ordering::Relaxed) {
                return Err("Download cancelled".into());
            }
            return Err(format!("Failed downloading {}: {err}", item.filename));
        }
    }

    on_progress(100, success_msg.to_string());
    Ok(success_msg.to_string())
}

/// Downloads OpenVPI `PC-NSF-HiFiGAN 44.1 kHz` `.oudep` (ZIP), verifies SHA-256 of both archive
/// and extracted `.onnx` using zero-dependency `flate2` Deflate extraction.
fn run_pcnsf_download(
    models_dir: &Path,
    _verify_existing: bool,
    cancel: &AtomicBool,
    on_progress: &Arc<dyn Fn(u32, String) + Send + Sync>,
) -> Result<String, String> {
    fs::create_dir_all(models_dir).map_err(|e| format!("create models dir: {e}"))?;
    let dst = models_dir.join(PCNSF_FILENAME);
    if valid_pcnsf_model(&dst) && verify_file_sha256(&dst, PCNSF_ONNX_SHA256, cancel)? {
        on_progress(100, "PC-NSF-HiFiGAN 44.1 kHz ready".into());
        return Ok("PC-NSF-HiFiGAN 44.1 kHz model verified and ready".into());
    }

    let agent = build_http_agent(25, 1800)?;
    let tmp_zip = unique_part_path(&models_dir.join(".pcnsf_dl.oudep"));
    let tmp_onnx = unique_part_path(&models_dir.join(".pcnsf_extract.onnx"));
    let res: Result<(), String> = (|| {
        stream_download_checked(
            &agent,
            PCNSF_ARCHIVE_URL,
            &tmp_zip,
            (30_000_000, 80_000_000),
            PCNSF_ARCHIVE_SHA256,
            cancel,
            |done, total| {
                let mb_done = done as f64 / (1024.0 * 1024.0);
                if total > 0 {
                    let mb_tot = total as f64 / (1024.0 * 1024.0);
                    let pct = ((done as f64 / total as f64) * 90.0).min(90.0) as u32;
                    on_progress(
                        pct,
                        format!("Downloading PC-NSF-HiFiGAN 44.1 kHz ({mb_done:.1} / {mb_tot:.1} MB)…"),
                    );
                } else {
                    on_progress(45, format!("Downloading PC-NSF-HiFiGAN ({mb_done:.1} MB)…"));
                }
            },
        )?;
        on_progress(92, "Extracting & verifying PC-NSF-HiFiGAN ONNX…".into());
        extract_zip_entry_checked(
            &tmp_zip,
            PCNSF_FILENAME,
            &tmp_onnx,
            80_000_000,
            PCNSF_ONNX_SHA256,
            cancel,
        )?;
        fs::rename(&tmp_onnx, &dst).map_err(|e| format!("rename extracted onnx: {e}"))?;
        Ok(())
    })();
    let _ = fs::remove_file(&tmp_zip);
    if res.is_err() {
        let _ = fs::remove_file(&tmp_onnx);
    }
    res?;
    on_progress(100, "PC-NSF-HiFiGAN 44.1 kHz ready".into());
    Ok("PC-NSF-HiFiGAN 44.1 kHz Hybrid Neural model ready".into())
}

/// Safe, bounded pure-Rust ZIP entry extractor (supports Store=0 and Deflate=8 via `flate2`).
/// Strictly validates EOCD comment length, rejects encryption/data-descriptors/ZIP64/symlinks,
/// verifies LFH vs CD consistency, checks CRC-32, exact uncompressed length, and SHA-256.
pub(crate) fn extract_zip_entry_checked(
    zip_path: &Path,
    entry_suffix: &str,
    dst_path: &Path,
    max_uncompressed: u64,
    expected_sha256: &str,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut f = File::open(zip_path).map_err(|e| format!("open archive: {e}"))?;
    let file_len = f.metadata().map_err(|e| format!("stat archive: {e}"))?.len();
    if file_len < 22 {
        return Err("invalid ZIP archive (file too small)".into());
    }
    let tail_len = file_len.min(65557) as usize;
    f.seek(SeekFrom::End(-(tail_len as i64)))
        .map_err(|e| format!("seek eocd: {e}"))?;
    let mut tail = vec![0u8; tail_len];
    f.read_exact(&mut tail).map_err(|e| format!("read eocd: {e}"))?;

    let eocd_pos = (0..=tail_len.saturating_sub(22))
        .rev()
        .find(|&i| {
            if &tail[i..i + 4] != b"PK\x05\x06" {
                return false;
            }
            let cmt_len = u16::from_le_bytes(tail[i + 20..i + 22].try_into().unwrap()) as usize;
            i + 22 + cmt_len == tail_len
        })
        .ok_or_else(|| "invalid ZIP archive (missing or malformed EOCD)".to_string())?;
    let disk_entries = u16::from_le_bytes(tail[eocd_pos + 8..eocd_pos + 10].try_into().unwrap());
    let total_entries = u16::from_le_bytes(tail[eocd_pos + 10..eocd_pos + 12].try_into().unwrap());
    let cd_size_u32 = u32::from_le_bytes(tail[eocd_pos + 12..eocd_pos + 16].try_into().unwrap());
    let cd_off_u32 = u32::from_le_bytes(tail[eocd_pos + 16..eocd_pos + 20].try_into().unwrap());
    if disk_entries == u16::MAX
        || total_entries == u16::MAX
        || cd_size_u32 == u32::MAX
        || cd_off_u32 == u32::MAX
    {
        return Err("unsupported ZIP64 archive".into());
    }
    let cd_size = cd_size_u32 as u64;
    let cd_off = cd_off_u32 as u64;
    let eocd_file_off = file_len - (tail_len as u64) + (eocd_pos as u64);
    if cd_off.saturating_add(cd_size) > eocd_file_off || cd_size > 16 * 1024 * 1024 {
        return Err("invalid ZIP central directory bounds".into());
    }
    f.seek(SeekFrom::Start(cd_off))
        .map_err(|e| format!("seek cd: {e}"))?;
    let mut cd = vec![0u8; cd_size as usize];
    f.read_exact(&mut cd).map_err(|e| format!("read cd: {e}"))?;

    let mut pos = 0usize;
    while pos + 46 <= cd.len() {
        if &cd[pos..pos + 4] != b"PK\x01\x02" {
            return Err("corrupt ZIP central directory signature".into());
        }
        let ver_made = u16::from_le_bytes(cd[pos + 4..pos + 6].try_into().unwrap());
        let gp_flags = u16::from_le_bytes(cd[pos + 8..pos + 10].try_into().unwrap());
        let method = u16::from_le_bytes(cd[pos + 10..pos + 12].try_into().unwrap());
        let expected_crc = u32::from_le_bytes(cd[pos + 16..pos + 20].try_into().unwrap());
        let comp_u32 = u32::from_le_bytes(cd[pos + 20..pos + 24].try_into().unwrap());
        let uncomp_u32 = u32::from_le_bytes(cd[pos + 24..pos + 28].try_into().unwrap());
        let name_len = u16::from_le_bytes(cd[pos + 28..pos + 30].try_into().unwrap()) as usize;
        let extra_len = u16::from_le_bytes(cd[pos + 30..pos + 32].try_into().unwrap()) as usize;
        let comment_len = u16::from_le_bytes(cd[pos + 32..pos + 34].try_into().unwrap()) as usize;
        let ext_attr = u32::from_le_bytes(cd[pos + 38..pos + 42].try_into().unwrap());
        let lfh_off_u32 = u32::from_le_bytes(cd[pos + 42..pos + 46].try_into().unwrap());
        let name_end = pos
            .checked_add(46)
            .and_then(|v| v.checked_add(name_len))
            .ok_or_else(|| "ZIP entry metadata overflow".to_string())?;
        let next_pos = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| "ZIP entry metadata overflow".to_string())?;
        if name_end > cd.len() || next_pos > cd.len() {
            return Err("truncated ZIP entry metadata".into());
        }
        let name_bytes = &cd[pos + 46..name_end];
        let name = String::from_utf8_lossy(name_bytes);
        if name.contains('\0')
            || name.contains('\\')
            || name.starts_with('/')
            || name.split('/').any(|seg| seg == "..")
        {
            return Err("unsafe path segment in ZIP archive".into());
        }
        let matches_target = name == entry_suffix || name.ends_with(&format!("/{entry_suffix}"));
        pos = next_pos;
        if !matches_target {
            continue;
        }
        if (gp_flags & 0x0001) != 0 {
            return Err("encrypted ZIP entries are not allowed".into());
        }
        if (gp_flags & 0x0008) != 0 {
            return Err("streaming data-descriptor ZIP entries are not allowed".into());
        }
        if comp_u32 == u32::MAX || uncomp_u32 == u32::MAX || lfh_off_u32 == u32::MAX {
            return Err("unsupported ZIP64 entry".into());
        }
        // Reject Unix symlinks (version_made_by high byte == 3 Unix, mode S_IFLNK == 0120000)
        if (ver_made >> 8) == 3 && ((ext_attr >> 16) & 0o170000) == 0o120000 {
            return Err("ZIP symlink entries are not allowed".into());
        }
        let comp_sz = comp_u32 as u64;
        let uncomp_sz = uncomp_u32 as u64;
        let lfh_off = lfh_off_u32 as u64;
        if uncomp_sz == 0 || uncomp_sz > max_uncompressed {
            return Err(format!("ZIP entry size out of bounds ({uncomp_sz} bytes)"));
        }
        if method == 0 && comp_sz != uncomp_sz {
            return Err("stored ZIP entry compressed/uncompressed length mismatch".into());
        }
        if lfh_off.saturating_add(30) > cd_off {
            return Err("ZIP local file header overlaps central directory".into());
        }
        f.seek(SeekFrom::Start(lfh_off))
            .map_err(|e| format!("seek lfh: {e}"))?;
        let mut lfh = [0u8; 30];
        f.read_exact(&mut lfh).map_err(|e| format!("read lfh: {e}"))?;
        if &lfh[0..4] != b"PK\x03\x04" {
            return Err("invalid ZIP local file header".into());
        }
        let lfh_gp = u16::from_le_bytes(lfh[6..8].try_into().unwrap());
        let lfh_method = u16::from_le_bytes(lfh[8..10].try_into().unwrap());
        let lfh_crc = u32::from_le_bytes(lfh[14..18].try_into().unwrap());
        let lfh_comp = u32::from_le_bytes(lfh[18..22].try_into().unwrap());
        let lfh_uncomp = u32::from_le_bytes(lfh[22..26].try_into().unwrap());
        let ln = u16::from_le_bytes(lfh[26..28].try_into().unwrap()) as usize;
        let le = u16::from_le_bytes(lfh[28..30].try_into().unwrap()) as u64;
        if lfh_method != method
            || (lfh_gp & 0x0009) != (gp_flags & 0x0009)
            || lfh_crc != expected_crc
            || lfh_comp != comp_u32
            || lfh_uncomp != uncomp_u32
            || ln != name_len
        {
            return Err("ZIP local file header does not match central directory".into());
        }
        let mut lfh_name = vec![0u8; ln];
        f.read_exact(&mut lfh_name)
            .map_err(|e| format!("read lfh name: {e}"))?;
        if lfh_name.as_slice() != name_bytes {
            return Err("ZIP local file header filename mismatch".into());
        }
        let data_off = lfh_off
            .saturating_add(30)
            .saturating_add(ln as u64)
            .saturating_add(le);
        if data_off.saturating_add(comp_sz) > cd_off {
            return Err("ZIP entry data exceeds central directory offset".into());
        }
        f.seek(SeekFrom::Start(data_off))
            .map_err(|e| format!("seek entry data: {e}"))?;
        let limited = f.take(comp_sz);
        let mut out_file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dst_path)
            .map_err(|e| format!("create extracted: {e}"))?;
        let mut hasher = Sha256::new();
        let mut crc = Crc::new();
        let mut buf = vec![0u8; 262_144];
        let mut written: u64 = 0;

        let mut reader: Box<dyn Read> = match method {
            0 => Box::new(limited),
            8 => Box::new(DeflateDecoder::new(limited)),
            other => return Err(format!("unsupported ZIP compression method {other}")),
        };
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("Download cancelled".into());
            }
            let n = reader.read(&mut buf).map_err(|e| format!("decompress: {e}"))?;
            if n == 0 {
                break;
            }
            written = written.saturating_add(n as u64);
            if written > max_uncompressed || written > uncomp_sz {
                return Err("ZIP entry exceeded declared decompressed limit".into());
            }
            out_file
                .write_all(&buf[..n])
                .map_err(|e| format!("write extracted: {e}"))?;
            crc.update(&buf[..n]);
            hasher.update(&buf[..n]);
        }
        out_file.flush().map_err(|e| format!("flush extracted: {e}"))?;
        if written != uncomp_sz {
            return Err(format!(
                "ZIP entry truncated ({written} / {uncomp_sz} bytes)"
            ));
        }
        if crc.sum() != expected_crc {
            return Err(format!(
                "ZIP entry CRC-32 mismatch (expected {expected_crc:#010x}, got {:#010x})",
                crc.sum()
            ));
        }
        if !expected_sha256.is_empty() {
            let got = hex_lower(&hasher.finalize());
            if got != expected_sha256.to_ascii_lowercase() {
                return Err("extracted ONNX SHA-256 mismatch".into());
            }
        }
        return Ok(());
    }
    if pos < cd.len() {
        return Err("truncated ZIP central directory entry".into());
    }
    Err(format!("archive did not contain {entry_suffix}"))
}

fn verify_file_sha256(path: &Path, expected: &str, cancel: &AtomicBool) -> Result<bool, String> {
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(_) => return Ok(false),
    };
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 524_288];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Verification cancelled".into());
        }
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return Ok(false),
        }
    }
    Ok(hex_lower(&hasher.finalize()) == expected.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_zip_entry_checked_rejects_corrupt_cd_signature() {
        let tmp = std::env::temp_dir().join(format!(
            "n3k0_updater_corrupt_cd_{}.zip",
            std::process::id()
        ));
        let dst = std::env::temp_dir().join(format!(
            "n3k0_updater_corrupt_out_{}.bin",
            std::process::id()
        ));
        // 46-byte bogus CD entry (bad signature "XXXX") + 22-byte EOCD pointing to offset 0, size 46
        let mut zip = vec![0u8; 46 + 22];
        zip[0..4].copy_from_slice(b"XXXX");
        let eocd = 46;
        zip[eocd..eocd + 4].copy_from_slice(b"PK\x05\x06");
        zip[eocd + 10..eocd + 12].copy_from_slice(&1u16.to_le_bytes());
        zip[eocd + 12..eocd + 16].copy_from_slice(&46u32.to_le_bytes());
        zip[eocd + 16..eocd + 20].copy_from_slice(&0u32.to_le_bytes());
        fs::write(&tmp, &zip).unwrap();

        let cancel = AtomicBool::new(false);
        let err = extract_zip_entry_checked(&tmp, "foo.bin", &dst, 1024 * 1024, "", &cancel)
            .expect_err("bad CD signature must return Err");
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_file(&dst);
        assert!(err.contains("corrupt ZIP central directory"), "got: {err}");
    }

    #[test]
    fn extract_zip_entry_checked_rejects_truncated_cd_trailing_bytes() {
        let tmp = std::env::temp_dir().join(format!(
            "n3k0_updater_trunc_cd_{}.zip",
            std::process::id()
        ));
        let dst = std::env::temp_dir().join(format!(
            "n3k0_updater_trunc_out_{}.bin",
            std::process::id()
        ));
        // 20-byte truncated CD (< 46 bytes) + 22-byte EOCD pointing to offset 0, size 20
        let mut zip = vec![0u8; 20 + 22];
        zip[0..4].copy_from_slice(b"PK\x01\x02");
        let eocd = 20;
        zip[eocd..eocd + 4].copy_from_slice(b"PK\x05\x06");
        zip[eocd + 10..eocd + 12].copy_from_slice(&1u16.to_le_bytes());
        zip[eocd + 12..eocd + 16].copy_from_slice(&20u32.to_le_bytes());
        zip[eocd + 16..eocd + 20].copy_from_slice(&0u32.to_le_bytes());
        fs::write(&tmp, &zip).unwrap();

        let cancel = AtomicBool::new(false);
        let err = extract_zip_entry_checked(&tmp, "foo.bin", &dst, 1024 * 1024, "", &cancel)
            .expect_err("truncated CD must return Err");
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_file(&dst);
        assert!(err.contains("truncated ZIP central directory"), "got: {err}");
    }
}
