//! HTTPS-only TLS client, GitHub release checker, and SHA-256 verified RVC base downloader.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::config::{AppPaths, RVC_BASE_DOWNLOADS, RVC_FCPE_FILENAME, RVC_VEC_FILENAME, VERSION};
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
    } else {
        1_000_000
    }
}

pub fn max_base_file_size(fname: &str) -> u64 {
    if fname == RVC_VEC_FILENAME {
        600_000_000
    } else if fname == RVC_FCPE_FILENAME {
        120_000_000
    } else {
        150_000_000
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

pub struct BaseModelDownloader {
    cancel_flag: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    done: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl BaseModelDownloader {
    pub fn start(
        paths: AppPaths,
        verify_existing: bool,
        on_progress: Arc<dyn Fn(u32, String) + Send + Sync>,
        on_done: Arc<dyn Fn(bool, String) + Send + Sync>,
    ) -> Self {
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let running = Arc::new(AtomicBool::new(true));
        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let c_bg = cancel_flag.clone();
        let r_bg = running.clone();
        let done_bg = done.clone();
        let on_done_bg = on_done.clone();

        let th = match thread::Builder::new()
            .name("n3k0-dl".into())
            .spawn(move || {
                let res = run_base_download(&paths, verify_existing, &c_bg, &on_progress);
                r_bg.store(false, Ordering::SeqCst);
                match res {
                    Ok(msg) => on_done_bg(true, msg),
                    Err(msg) => on_done_bg(false, msg),
                }
                let (lk, cv) = &*done_bg;
                if let Ok(mut g) = lk.lock() {
                    *g = true;
                    cv.notify_all();
                }
            }) {
            Ok(h) => Some(h),
            Err(e) => {
                running.store(false, Ordering::SeqCst);
                if let Ok(mut g) = done.0.lock() {
                    *g = true;
                }
                on_done(false, format!("Could not start download worker thread: {e}"));
                None
            }
        };

        Self {
            cancel_flag,
            running,
            done,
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
        self.join_timeout(Duration::from_millis(1500));
    }

    /// Cancels and waits up to `timeout` for the background thread to exit cleanly,
    /// detaching instead of hanging app shutdown if a socket is stalled.
    pub fn join_timeout(&mut self, timeout: Duration) {
        self.cancel();
        let Some(th) = self.thread.take() else {
            return;
        };
        let (lk, cv) = &*self.done;
        let deadline = Instant::now() + timeout;
        let finished = if let Ok(mut g) = lk.lock() {
            while !*g {
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                match cv.wait_timeout(g, rem) {
                    Ok((ng, _)) => g = ng,
                    Err(e) => {
                        g = e.into_inner().0;
                        break;
                    }
                }
            }
            *g
        } else {
            false
        };
        if finished {
            let _ = th.join();
        }
    }
}

impl Drop for BaseModelDownloader {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn run_base_download(
    paths: &AppPaths,
    verify_existing: bool,
    cancel: &AtomicBool,
    on_progress: &Arc<dyn Fn(u32, String) + Send + Sync>,
) -> Result<String, String> {
    fs::create_dir_all(&paths.rvc_models_dir)
        .map_err(|e| format!("Could not create models folder: {e}"))?;
    fs::create_dir_all(&paths.rvc_voices_dir)
        .map_err(|e| format!("Could not create voices folder: {e}"))?;

    let agent = build_http_agent(20, 1800)?;
    let total_files = RVC_BASE_DOWNLOADS.len().max(1);

    for (idx, item) in RVC_BASE_DOWNLOADS.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Download cancelled".into());
        }
        let dst = paths.rvc_models_dir.join(item.filename);
        if valid_base_file(&dst) {
            if verify_existing && !item.sha256.is_empty() {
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
            } else {
                on_progress(
                    (100 * (idx + 1) / total_files) as u32,
                    format!("Already installed: {}", item.filename),
                );
                continue;
            }
        }

        let tmp = dst.with_extension("onnx.part");
        let min_sz = min_base_file_size(item.filename);
        let max_sz = max_base_file_size(item.filename);
        let dl_res: Result<(), String> = (|| {
            let mut resp = agent
                .get(item.url)
                .call()
                .map_err(|e| format!("HTTP error: {e}"))?;
            let total: u64 = resp
                .headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            if total > max_sz {
                return Err(format!("remote file exceeds safety size limit ({total} bytes)"));
            }

            let mut reader = resp.body_mut().as_reader();
            let mut file = File::create(&tmp).map_err(|e| format!("create part file: {e}"))?;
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
            if !item.sha256.is_empty() {
                let got = hex_lower(&hasher.finalize());
                if got != item.sha256.to_ascii_lowercase() {
                    return Err(format!(
                        "SHA-256 checksum mismatch for {} (expected {}…, got {}…)",
                        item.filename,
                        &item.sha256[..12.min(item.sha256.len())],
                        &got[..12.min(got.len())]
                    ));
                }
            }
            fs::rename(&tmp, &dst).map_err(|e| format!("rename model: {e}"))?;
            Ok(())
        })();

        if let Err(err) = dl_res {
            let _ = fs::remove_file(&tmp);
            if cancel.load(Ordering::Relaxed) {
                return Err("Download cancelled".into());
            }
            return Err(format!("Failed downloading {}: {err}", item.filename));
        }
    }

    on_progress(100, "Base models ready (ContentVec + SwiftF0/FCPE)".into());
    Ok("RVC v2 base models downloaded and ready".into())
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
