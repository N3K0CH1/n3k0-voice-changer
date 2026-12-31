//! User-initiated 1-click VB-Cable setup helper (HTTPS + SHA-256 verified, ZIP-slip hardened,
//! exclusive private extraction directory, and Windows default speaker/microphone protection).
//!
//! VB-CABLE (www.vb-cable.com) is donationware by VB-Audio Software. N3K0 does NOT bundle
//! or redistribute VB-Cable binaries; when the user clicks "Install VB-Cable (1-Click)",
//! N3K0 downloads the official unmodified driver pack directly from vb-audio.com and
//! launches VB-Audio's own installer while protecting the user's default audio devices.

pub mod zip;

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use n3k0_ipc::hex_lower;
use sha2::{Digest, Sha256};

use crate::integrations::{build_http_agent, CancellableTask};
pub use zip::{extract_zip_safe, VBCABLE_MAX_EXTRACTED_BYTES, VBCABLE_MAX_FILES};

pub const VBCABLE_HOME_URL: &str = "https://vb-cable.com/";
pub const VBCABLE_DOWNLOAD_URL: &str =
    "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip";
pub const VBCABLE_SHA256: &str =
    "bc44e8974191a5a2427d6c979e2dab08dbb09925f3f435dfa2f0ba3e45b6eb90";
pub const VBCABLE_PACK_LABEL: &str = "VB-CABLE Driver Pack 46";
pub const VBCABLE_ATTRIBUTION: &str =
    "VB-CABLE (www.vb-cable.com) is donationware by VB-Audio Software — all participations are welcome.";
pub const VBCABLE_MAX_ZIP_BYTES: u64 = 16 * 1024 * 1024;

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

/// Downloads the official unmodified VB-Cable driver pack over HTTPS and verifies its SHA-256.
pub fn download_and_verify_vbcable(
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(u32, String) + Send + Sync),
) -> Result<Vec<u8>, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Setup cancelled".into());
    }
    on_progress(
        5,
        format!("Connecting to vb-audio.com for {VBCABLE_PACK_LABEL}…"),
    );
    let agent = build_http_agent(20, 120)?;
    let mut resp = agent
        .get(VBCABLE_DOWNLOAD_URL)
        .call()
        .map_err(|e| format!("Could not download VB-Cable from vb-audio.com: {e}"))?;

    let has_encoding = resp.headers().get("content-encoding").is_some();
    let content_len: u64 = if has_encoding {
        0
    } else {
        resp.headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
    };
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
            on_progress(
                25,
                format!("Downloading {VBCABLE_PACK_LABEL} ({kb:.0} KB)…"),
            );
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

#[cfg(target_os = "windows")]
mod win_installer {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::ptr::null;
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_CANCELLED, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
    };
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    use crate::audio_sys::{
        find_vbcable_sink, is_vbcable_installed, is_vbcable_output_disabled,
        windows::{restore_win_defaults_if_hijacked, snapshot_win_defaults},
    };

    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const ERROR_SUCCESS_REBOOT_REQUIRED: u32 = 3010;

    fn to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct StaGuard {
        should_uninit: bool,
    }
    impl StaGuard {
        fn enter() -> Option<Self> {
            let hr = unsafe {
                CoInitializeEx(
                    null(),
                    (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
                )
            };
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
    impl Drop for StaGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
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
            let _sta = StaGuard::enter();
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
        if !find_vbcable_sink(true).is_empty() {
            on_progress(100, "Virtual audio cable is already installed!".into());
            return VbCableSetupOutcome {
                kind: VbCableOutcomeKind::InstalledReady,
                message: "Virtual audio cable is already installed and ready.".into(),
                speakers_restored: false,
                mic_restored: false,
            };
        }
        if is_vbcable_output_disabled(false) {
            on_progress(100, "VB-Cable is installed — enable 'CABLE Output' in Windows Sound".into());
            return VbCableSetupOutcome {
                kind: VbCableOutcomeKind::Failed,
                message: "VB-Cable is already installed, but its recording device 'CABLE Output' is disabled — enable 'CABLE Output' in Windows Sound settings and click Re-check.".into(),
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
        let private_tmp_root = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("N3K0VoiceChanger")
            .join("tmp");
        let _ = fs::create_dir_all(&private_tmp_root);
        // Opportunistically prune stale `vbcable-*` dirs (>1h old) left behind by aborted installs.
        if let Ok(entries) = fs::read_dir(&private_tmp_root) {
            let now = SystemTime::now();
            for ent in entries.flatten() {
                let p = ent.path();
                let is_vb = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("vbcable-"));
                if is_vb && p.is_dir() {
                    let stale = ent
                        .metadata()
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|mt| now.duration_since(mt).ok())
                        .is_some_and(|age| age >= Duration::from_secs(3600));
                    if stale {
                        let _ = fs::remove_dir_all(&p);
                    }
                }
            }
        }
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
            "Saving your default speakers & launching VB-Cable installer (approve UAC prompt)…"
                .into(),
        );
        let snap = snapshot_win_defaults();

        let launch_res = run_elevated_setup(&setup_exe, &extract_dir, cancel);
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
                let (speakers_restored, mic_restored) = restore_win_defaults_if_hijacked(&snap);
                VbCableSetupOutcome {
                    kind: VbCableOutcomeKind::Cancelled,
                    message: "Setup interrupted because N3K0 is closing.".into(),
                    speakers_restored,
                    mic_restored,
                }
            }
            ElevateResult::TimedOut => {
                let (speakers_restored, mic_restored) = restore_win_defaults_if_hijacked(&snap);
                VbCableSetupOutcome {
                    kind: VbCableOutcomeKind::Failed,
                    message: "Timed out waiting for VB-Cable setup window to finish — finish the installer window and click Re-check.".into(),
                    speakers_restored,
                    mic_restored,
                }
            }
            ElevateResult::Failed(e) => {
                let (speakers_restored, mic_restored) = restore_win_defaults_if_hijacked(&snap);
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
                let mut step = 0usize;
                while step < 15 && (step < 12 || detected_step.is_some_and(|d| step < d + 3)) {
                    let (sr, mr) = restore_win_defaults_if_hijacked(&snap);
                    speakers_restored |= sr;
                    mic_restored |= mr;
                    if detected_step.is_none() && is_vbcable_installed(true) {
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
                let (sr, mr) = restore_win_defaults_if_hijacked(&snap);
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
                    if is_vbcable_output_disabled(false) {
                        on_progress(100, "VB-Cable installed — enable 'CABLE Output' in Windows Sound".into());
                        VbCableSetupOutcome {
                            kind: VbCableOutcomeKind::Failed,
                            message: format!(
                                "VB-Cable installed!{restore_note} However, 'CABLE Output' is currently disabled in Windows Sound settings — enable it under Recording devices so Discord & N3K0 can use it."
                            ),
                            speakers_restored,
                            mic_restored,
                        }
                    } else {
                        on_progress(100, "VB-Cable setup finished".into());
                        VbCableSetupOutcome {
                            kind: VbCableOutcomeKind::InstalledReady,
                            message: format!(
                                "VB-Cable installed and detected!{restore_note} (If Discord/VRChat don't list CABLE Output yet, restart Windows once.)"
                            ),
                            speakers_restored,
                            mic_restored,
                        }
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

/// Background controller for the user-initiated 1-click VB-Cable setup flow on Windows.
pub struct VbCableInstaller {
    task: CancellableTask,
}

impl VbCableInstaller {
    pub fn start(
        on_progress: Arc<dyn Fn(u32, String) + Send + Sync>,
        on_done: Arc<dyn Fn(VbCableSetupOutcome) + Send + Sync>,
    ) -> Self {
        let on_done_err = on_done.clone();
        let task = CancellableTask::spawn(
            "n3k0-vbcable",
            move |cancel| {
                #[cfg(target_os = "windows")]
                {
                    win_installer::run_vbcable_setup_flow(&cancel, &on_progress)
                }
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = (&cancel, &on_progress);
                    VbCableSetupOutcome {
                        kind: VbCableOutcomeKind::Failed,
                        message: "VB-Cable setup is only needed on Windows.".into(),
                        speakers_restored: false,
                        mic_restored: false,
                    }
                }
            },
            move |outcome| on_done(outcome),
            move |e| {
                on_done_err(VbCableSetupOutcome {
                    kind: VbCableOutcomeKind::Failed,
                    message: format!("Could not start VB-Cable setup worker thread: {e}"),
                    speakers_restored: false,
                    mic_restored: false,
                });
            },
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

    /// Cancels and waits up to `timeout` for the background installer thread to finish,
    /// detaching cleanly if an elevated UAC dialog or download socket is still open.
    pub fn join_timeout(&mut self, timeout: Duration) {
        self.task.join_timeout(timeout);
    }
}
