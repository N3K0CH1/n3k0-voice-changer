//! Dedicated serialized background `EngineLifecycleWorker` thread.
//! Keeps PipeWire `pw-loopback` startup, `pactl`/WASAPI enumeration, `pthread_join` teardown,
//! 200 ms VRChat detach grace sleep, and 50–400 MB `.onnx` file copies completely off the UI thread!

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::audio_sys::{
    active_virtual_mic_target, any_default_capture_is_virtual, default_device_for,
    default_device_fresh_for, detach_virtual_clients, extract_wav_peaks, find_vbcable_sink,
    is_own_virtual_mic, is_vbcable_installed, is_vbcable_output_disabled, list_devices_for,
    restore_default_capture_target, set_default_source, virtual_mic_display_name, AudioDevice,
    DeviceFlow, EchoCancel, VirtualMic,
};
use crate::config::{echo_mic, virtual_sink, AppConfig, AppPaths, IS_WIN};
use crate::engine_ffi::{EngineHost, HostStartConfig};

use super::state::UiEvent;

#[derive(Debug, Clone, Default)]
pub struct InitialNeuralModels {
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
    pub rvc_key: Option<String>,
    pub mvc_key: Option<String>,
    pub svc_key: Option<String>,
    pub pcnsf_key: Option<String>,
}

pub struct StartSpec {
    pub gen: u64,
    pub paths: AppPaths,
    pub real_mic: String,
    pub mon_dev: String,
    pub low_latency: bool,
    pub echo_cancel: bool,
    pub set_default_mic: bool,
    pub prev_default_source: String,
    pub f0_init: f64,
    pub timbre_init: f64,
    pub h12_init: Option<f64>,
    pub conf_init: f64,
    pub initial_models: InitialNeuralModels,
    pub params: Vec<(String, f64)>,
    pub is_reconnect: bool,
    pub existing_host: Option<Arc<EngineHost>>,
    pub keep_vmic_on_restart: bool,
}

pub enum WorkerJob {
    Start(Box<StartSpec>),
    Stop {
        gen: u64,
        host: Option<Arc<EngineHost>>,
        keep_vmic: bool,
        restore_default_target: Option<String>,
        detach_fallback: String,
        preserve_error: bool,
    },
    DisposeHost {
        host: Arc<EngineHost>,
        close_aec: bool,
    },
    RefreshDevices {
        gen: u64,
        force: bool,
    },
    CopyRvcFiles {
        files: Vec<PathBuf>,
        dst_dir: PathBuf,
    },
    SaveConfig {
        gen: u64,
        paths: Box<AppPaths>,
        cfg: Box<AppConfig>,
    },
    ExtractWavPeaks {
        gen: u64,
        wet: Option<PathBuf>,
        dry: Option<PathBuf>,
    },
    SwitchDefaultMic {
        enable: bool,
        restore_target: Option<String>,
        force_check: bool,
    },
    SyncSavedDefault(Option<String>),
    Shutdown,
}

pub enum WorkerResult {
    Started {
        gen: u64,
        res: Result<Arc<EngineHost>, String>,
        prev_default_saved: Option<String>,
        switched_default_mic: bool,
        used_fallback_mic: Option<(String, String)>,
        aec_warn: Option<String>,
        is_reconnect: bool,
        preloaded: Box<InitialNeuralModels>,
    },
    Stopped {
        gen: u64,
        preserve_error: bool,
        restored_default: bool,
    },
    DevicesRefreshed {
        gen: u64,
        sources: Vec<AudioDevice>,
        sinks: Vec<AudioDevice>,
        default_source: String,
        default_sink: String,
        vbcable_present: bool,
        vbcable_output_disabled: bool,
        vmic_display: String,
    },
    RvcFilesCopied {
        count: usize,
        copy_errors: usize,
        last_onnx: String,
        last_idx: String,
    },
    DefaultMicSwitched {
        enable: bool,
        prev_default_saved: Option<String>,
        restored: bool,
        err: Option<String>,
    },
    ConfigSaveResult {
        gen: u64,
        res: Result<(), String>,
    },
    WavPeaksReady {
        gen: u64,
        wet_peaks: Vec<f32>,
        dry_peaks: Vec<f32>,
        duration_s: f64,
    },
}

pub struct EngineLifecycleWorker {
    tx: mpsc::Sender<WorkerJob>,
    latest_gen: Arc<AtomicU64>,
    copy_cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl EngineLifecycleWorker {
    pub fn spawn(
        vmic: Arc<VirtualMic>,
        aec: Arc<EchoCancel>,
        ui_tx: mpsc::Sender<UiEvent>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<WorkerJob>();
        let latest_gen = Arc::new(AtomicU64::new(0));
        let copy_cancel = Arc::new(AtomicBool::new(false));
        let lg = latest_gen.clone();
        let cc = copy_cancel.clone();
        let handle = thread::Builder::new()
            .name("n3k0-lifecycle".into())
            .spawn(move || {
                worker_loop(rx, lg, cc, vmic, aec, ui_tx, wake);
            })
            .ok();
        Self {
            tx,
            latest_gen,
            copy_cancel,
            handle,
        }
    }

    pub fn set_latest_gen(&self, gen: u64) {
        self.latest_gen.store(gen, Ordering::Release);
    }

    pub fn send(&self, job: WorkerJob) -> bool {
        if self.handle.is_none() {
            return false;
        }
        self.tx.send(job).is_ok()
    }

    pub fn shutdown(mut self) {
        self.latest_gen.store(u64::MAX, Ordering::Release);
        self.copy_cancel.store(true, Ordering::Release);
        let _ = self.tx.send(WorkerJob::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn copy_rvc_files_batch(
    files: Vec<PathBuf>,
    dst_dir: PathBuf,
    cancel: &AtomicBool,
    seq_ctr: &AtomicU64,
    tx_cp: &mpsc::Sender<UiEvent>,
    wake_cp: &Arc<dyn Fn() + Send + Sync>,
) {
    const MAX_RVC_FILE_BYTES: u64 = 512 * 1024 * 1024;
    let _ = fs::create_dir_all(&dst_dir);
    let mut count = 0usize;
    let mut copy_errors = 0usize;
    let mut last_onnx = String::new();
    let mut last_idx = String::new();
    let pid = std::process::id();
    let mut buf = vec![0u8; 256 * 1024];

    for src in files {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let Some(fname) = src.file_name().and_then(|n| n.to_str()) else {
            copy_errors += 1;
            continue;
        };
        if fname.contains('|') || fname.contains('\n') || fname.contains('\r') {
            copy_errors += 1;
            continue;
        }
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "onnx" | "index" | "npy") {
            copy_errors += 1;
            continue;
        }
        let dst = dst_dir.join(fname);
        if src == dst {
            let ok = fs::metadata(&src)
                .map(|m| m.is_file() && m.len() > 0 && m.len() <= MAX_RVC_FILE_BYTES)
                .unwrap_or(false);
            if ok {
                count += 1;
                if ext == "onnx" {
                    last_onnx = dst.to_string_lossy().into_owned();
                } else if ext == "index" || ext == "npy" {
                    last_idx = dst.to_string_lossy().into_owned();
                }
            } else {
                copy_errors += 1;
            }
            continue;
        }

        // Open source once and verify it's a regular non-empty file before streaming bounded bytes.
        let Ok(src_file) = fs::File::open(&src) else {
            copy_errors += 1;
            continue;
        };
        let meta_ok = src_file
            .metadata()
            .map(|m| m.is_file() && m.len() > 0 && m.len() <= MAX_RVC_FILE_BYTES)
            .unwrap_or(false);
        if !meta_ok {
            copy_errors += 1;
            continue;
        }

        let seq = seq_ctr.fetch_add(1, Ordering::Relaxed);
        let stem = dst
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("rvc");
        let tmp = dst_dir.join(format!(".{stem}.{pid}.{seq}.{ext}.part"));
        let Ok(mut out_file) = OpenOptions::new().write(true).create_new(true).open(&tmp) else {
            copy_errors += 1;
            continue;
        };

        let mut reader = src_file.take(MAX_RVC_FILE_BYTES + 1);
        let mut total: u64 = 0;
        let mut stream_ok = true;
        loop {
            if cancel.load(Ordering::Acquire) {
                stream_ok = false;
                break;
            }
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    total += n as u64;
                    if total > MAX_RVC_FILE_BYTES || out_file.write_all(&buf[..n]).is_err() {
                        stream_ok = false;
                        break;
                    }
                }
                Err(_) => {
                    stream_ok = false;
                    break;
                }
            }
        }
        if stream_ok && total > 0 && out_file.flush().is_ok() {
            drop(out_file);
            if fs::rename(&tmp, &dst).is_ok() {
                count += 1;
                if ext == "onnx" {
                    last_onnx = dst.to_string_lossy().into_owned();
                } else if ext == "index" || ext == "npy" {
                    last_idx = dst.to_string_lossy().into_owned();
                }
            } else {
                copy_errors += 1;
                let _ = fs::remove_file(&tmp);
            }
        } else {
            drop(out_file);
            let _ = fs::remove_file(&tmp);
            if !cancel.load(Ordering::Acquire) {
                copy_errors += 1;
            }
        }
    }

    if !cancel.load(Ordering::Acquire) {
        let _ = tx_cp.send(UiEvent::Worker(WorkerResult::RvcFilesCopied {
            count,
            copy_errors,
            last_onnx,
            last_idx,
        }));
        wake_cp();
    }
}

fn worker_loop(
    rx: mpsc::Receiver<WorkerJob>,
    latest_gen: Arc<AtomicU64>,
    copy_cancel: Arc<AtomicBool>,
    vmic: Arc<VirtualMic>,
    aec: Arc<EchoCancel>,
    ui_tx: mpsc::Sender<UiEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let mut active_host: Option<Arc<EngineHost>> = None;
    let mut saved_prev_default: Option<String> = None;

    // Dedicated serialized RVC copy worker owned and cleanly joined on Shutdown.
    let copy_seq = Arc::new(AtomicU64::new(1));
    let (copy_tx_raw, copy_rx) = mpsc::channel::<(Vec<PathBuf>, PathBuf)>();
    let mut copy_tx: Option<mpsc::Sender<(Vec<PathBuf>, PathBuf)>> = Some(copy_tx_raw);
    let mut copy_handle = {
        let cc = copy_cancel.clone();
        let cs = copy_seq.clone();
        let tx_cp = ui_tx.clone();
        let wake_cp = wake.clone();
        thread::Builder::new()
            .name("n3k0-rvc-copy".into())
            .spawn(move || {
                while let Ok((files, dst_dir)) = copy_rx.recv() {
                    if cc.load(Ordering::Acquire) {
                        break;
                    }
                    copy_rvc_files_batch(files, dst_dir, &cc, &cs, &tx_cp, &wake_cp);
                }
            })
            .ok()
    };

    let restore_saved_default =
        |saved: &mut Option<String>, explicit: Option<&str>, force_check: bool| -> bool {
            if !force_check && explicit.is_none() && saved.is_none() {
                return false;
            }
            let target = explicit
                .filter(|t| !t.is_empty() && !is_own_virtual_mic(t))
                .map(str::to_string)
                .or_else(|| saved.take().filter(|t| !t.is_empty() && !is_own_virtual_mic(t)));
            *saved = None;
            if any_default_capture_is_virtual() {
                let restored = target
                    .as_deref()
                    .is_some_and(|t| restore_default_capture_target(t).is_ok());
                if !restored {
                    if let Some(fb) = list_devices_for(DeviceFlow::Capture, true)
                        .into_iter()
                        .find(|d| {
                            target.as_deref() != Some(d.name.as_str())
                                && !is_own_virtual_mic(&d.name)
                                && !d.name.ends_with(".monitor")
                        })
                        .map(|d| d.name)
                    {
                        let _ = restore_default_capture_target(&fb);
                    }
                }
                return true;
            }
            target.is_some()
        };

    while let Ok(job) = rx.recv() {
        let job_kind = match &job {
            WorkerJob::Start(spec) => Some((0u8, spec.gen, spec.is_reconnect, false)),
            WorkerJob::Stop {
                gen,
                preserve_error,
                ..
            } => Some((1u8, *gen, false, *preserve_error)),
            _ => None,
        };
        let step_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> bool {
            match job {
                WorkerJob::SyncSavedDefault(next) => {
                    saved_prev_default = next;
                }
                WorkerJob::SwitchDefaultMic {
                    enable,
                    restore_target,
                    force_check,
                } => {
                    if enable {
                        let cur = default_device_fresh_for(DeviceFlow::Capture);
                        let mut prev_saved: Option<String> = None;
                        let err = if !is_own_virtual_mic(&cur) {
                            let target = active_virtual_mic_target();
                            if target.is_empty() {
                                Some("Could not find virtual microphone endpoint to set as default".into())
                            } else {
                                match set_default_source(&target) {
                                    Ok(()) => {
                                        saved_prev_default = Some(cur.clone());
                                        if !cur.is_empty() {
                                            prev_saved = Some(cur);
                                        }
                                        None
                                    }
                                    Err(_) => {
                                        Some("Could not switch system default microphone".into())
                                    }
                                }
                            }
                        } else {
                            None
                        };
                        let _ = ui_tx.send(UiEvent::Worker(WorkerResult::DefaultMicSwitched {
                            enable: true,
                            prev_default_saved: prev_saved,
                            restored: false,
                            err,
                        }));
                        wake();
                    } else {
                        let restored = restore_saved_default(
                            &mut saved_prev_default,
                            restore_target.as_deref(),
                            force_check,
                        );
                        let _ = ui_tx.send(UiEvent::Worker(WorkerResult::DefaultMicSwitched {
                            enable: false,
                            prev_default_saved: None,
                            restored,
                            err: None,
                        }));
                        wake();
                    }
                }
                WorkerJob::SaveConfig { gen, paths, cfg } => {
                    let res = crate::config::save_config_with_gen(&paths, &cfg, Some(gen))
                        .map_err(|e| e.to_string());
                    let _ = ui_tx.send(UiEvent::Worker(WorkerResult::ConfigSaveResult { gen, res }));
                    wake();
                }
                WorkerJob::ExtractWavPeaks { gen, wet, dry } => {
                    let (wet_peaks, wet_dur) = wet
                        .as_deref()
                        .filter(|p| p.is_file())
                        .map(|p| extract_wav_peaks(p, 120))
                        .unwrap_or_else(|| (Vec::new(), 0.0));
                    let (dry_peaks, dry_dur) = dry
                        .as_deref()
                        .filter(|p| p.is_file())
                        .map(|p| extract_wav_peaks(p, 120))
                        .unwrap_or_else(|| (Vec::new(), 0.0));
                    let _ = ui_tx.send(UiEvent::Worker(WorkerResult::WavPeaksReady {
                        gen,
                        wet_peaks,
                        dry_peaks,
                        duration_s: wet_dur.max(dry_dur),
                    }));
                    wake();
                }
                WorkerJob::Shutdown => {
                    copy_cancel.store(true, Ordering::Release);
                    drop(copy_tx.take());
                    if let Some(ch) = copy_handle.take() {
                        let _ = ch.join();
                    }
                    if let Some(h) = active_host.take() {
                        h.stop_shared();
                    }
                    aec.close();
                    let _ = restore_saved_default(&mut saved_prev_default, None, false);
                    return false;
                }
            WorkerJob::DisposeHost { host, close_aec } => {
                host.stop_shared();
                if active_host.as_ref().is_some_and(|a| Arc::ptr_eq(a, &host)) {
                    active_host = None;
                }
                if close_aec {
                    aec.close();
                }
            }
            WorkerJob::RefreshDevices { gen, force } => {
                let sources = list_devices_for(DeviceFlow::Capture, force);
                // On Windows, `list_devices_for(Capture, force)` already refreshed `WIN_DEV_CACHE`
                // with both capture and playback endpoints; avoid enumerating WASAPI twice!
                let sinks = list_devices_for(DeviceFlow::Render, if IS_WIN { false } else { force });
                let default_source = default_device_for(DeviceFlow::Capture);
                let default_sink = default_device_for(DeviceFlow::Render);
                let vbcable_present = is_vbcable_installed(false);
                let vbcable_output_disabled = is_vbcable_output_disabled(false);
                let vmic_display = virtual_mic_display_name(false);
                let _ = ui_tx.send(UiEvent::Worker(WorkerResult::DevicesRefreshed {
                    gen,
                    sources,
                    sinks,
                    default_source,
                    default_sink,
                    vbcable_present,
                    vbcable_output_disabled,
                    vmic_display,
                }));
                wake();
            }
            WorkerJob::CopyRvcFiles { files, dst_dir } => {
                let n_files = files.len();
                let dispatched = copy_handle.is_some()
                    && copy_tx
                        .as_ref()
                        .is_some_and(|tx| tx.send((files, dst_dir)).is_ok());
                if !dispatched {
                    let _ = ui_tx.send(UiEvent::Worker(WorkerResult::RvcFilesCopied {
                        count: 0,
                        copy_errors: n_files,
                        last_onnx: String::new(),
                        last_idx: String::new(),
                    }));
                    wake();
                }
            }
            WorkerJob::Stop {
                gen,
                host,
                keep_vmic,
                restore_default_target,
                detach_fallback,
                preserve_error,
            } => {
                if let Some(h) = host {
                    h.stop_shared();
                }
                if let Some(h) = active_host.take() {
                    h.stop_shared();
                }
                aec.close();
                let mut restored_default = false;
                if !keep_vmic {
                    restored_default = restore_saved_default(
                        &mut saved_prev_default,
                        restore_default_target.as_deref(),
                        !IS_WIN,
                    );
                    if !IS_WIN && detach_virtual_clients(&detach_fallback) > 0 {
                        thread::sleep(Duration::from_millis(200));
                    }
                    vmic.close();
                }
                let _ = ui_tx.send(UiEvent::Worker(WorkerResult::Stopped {
                    gen,
                    preserve_error,
                    restored_default,
                }));
                wake();
            }
            WorkerJob::Start(mut spec) => {
                // Skip superseded Start jobs BEFORE touching active aec/vmic handles!
                if latest_gen.load(Ordering::Acquire) != spec.gen {
                    if let Some(old) = spec.existing_host.take() {
                        old.stop_shared();
                    }
                    return true;
                }
                // Always stop any prior/in-flight host so C11 `g_host_active` is guaranteed 0!
                if let Some(old) = spec.existing_host.take() {
                    old.stop_shared();
                }
                if let Some(prev) = active_host.take() {
                    prev.stop_shared();
                }
                aec.close();
                if !spec.keep_vmic_on_restart && !spec.is_reconnect {
                    vmic.close();
                }

                let mut prev_default_saved = None;
                let mut used_fallback_mic = None;
                let mut aec_warn = None;
                // Capture OS default source BEFORE vmic.ensure() / default-mic switch so
                // WirePlumber or Windows Core Audio switching cannot hide the user's real default mic!
                let pre_vmic_def = default_device_fresh_for(DeviceFlow::Capture);

                // Ensure virtual mic / VB-Cable exists (propagating exact OS failure reason!)
                if let Err(err) = vmic.ensure() {
                    let _ = ui_tx.send(UiEvent::Worker(WorkerResult::Started {
                        gen: spec.gen,
                        res: Err(err),
                        prev_default_saved,
                        switched_default_mic: false,
                        used_fallback_mic,
                        aec_warn,
                        is_reconnect: spec.is_reconnect,
                        preloaded: Box::default(),
                    }));
                    wake();
                    return true;
                }

                // Resolve microphone (also falls back on autostart when saved device is unplugged!)
                let mut real_mic = spec.real_mic.clone();
                let srcs = list_devices_for(DeviceFlow::Capture, spec.is_reconnect);
                let exists = !real_mic.is_empty()
                    && !is_own_virtual_mic(&real_mic)
                    && srcs.iter().any(|d| d.name == real_mic);
                if !exists
                    && (!srcs.is_empty() || real_mic.is_empty() || is_own_virtual_mic(&real_mic))
                {
                    let def = if !pre_vmic_def.is_empty()
                        && !is_own_virtual_mic(&pre_vmic_def)
                        && !pre_vmic_def.ends_with(".monitor")
                    {
                        pre_vmic_def.clone()
                    } else {
                        let d = default_device_for(DeviceFlow::Capture);
                        if !d.is_empty() && !is_own_virtual_mic(&d) && !d.ends_with(".monitor") {
                            d
                        } else if !spec.prev_default_source.is_empty()
                            && !is_own_virtual_mic(&spec.prev_default_source)
                            && srcs.iter().any(|s| s.name == spec.prev_default_source)
                        {
                            spec.prev_default_source.clone()
                        } else {
                            String::new()
                        }
                    };
                    if !def.is_empty() && !is_own_virtual_mic(&def) && !def.ends_with(".monitor") {
                        if spec.is_reconnect && !real_mic.is_empty() && def != real_mic {
                            let desc = srcs
                                .iter()
                                .find(|d| d.name == def)
                                .map(|d| d.desc.clone())
                                .unwrap_or_else(|| def.clone());
                            used_fallback_mic = Some((def.clone(), desc));
                        }
                        real_mic = def;
                    } else if let Some(first) = srcs.first() {
                        if spec.is_reconnect && !real_mic.is_empty() && first.name != real_mic {
                            used_fallback_mic = Some((first.name.clone(), first.desc.clone()));
                        }
                        real_mic = first.name.clone();
                    }
                }

                // Never proceed (or touch system default mic) if no physical microphone is available!
                if real_mic.is_empty() || is_own_virtual_mic(&real_mic) {
                    if !spec.is_reconnect {
                        vmic.close();
                    }
                    let _ = ui_tx.send(UiEvent::Worker(WorkerResult::Started {
                        gen: spec.gen,
                        res: Err(
                            "No physical microphone found — connect a microphone and try again"
                                .into(),
                        ),
                        prev_default_saved,
                        switched_default_mic: false,
                        used_fallback_mic,
                        aec_warn,
                        is_reconnect: spec.is_reconnect,
                        preloaded: Box::default(),
                    }));
                    wake();
                    return true;
                }

                // Optional WebRTC AEC3
                let mut cap_dev = real_mic.clone();
                if spec.echo_cancel {
                    if IS_WIN {
                        aec.set_win_active(true);
                    } else {
                        match aec.ensure(&spec.paths, &real_mic, &spec.mon_dev) {
                            Ok(()) => cap_dev = echo_mic(),
                            Err(msg) => aec_warn = Some(msg),
                        }
                    }
                }

                // Optional system default mic switch (Linux PipeWire + Windows IPolicyConfig).
                // On Linux, also record pre-vmic default even when set_default_mic=false to guard
                // against WirePlumber auto-promoting our virtual source; on Windows, VB-Cable is a
                // shared system driver so only record/restore default mic when set_default_mic=true!
                let vmic_target = if spec.set_default_mic {
                    active_virtual_mic_target()
                } else {
                    String::new()
                };
                let mut switched_default_mic = false;
                if !IS_WIN || spec.set_default_mic {
                    let cur_def = if !pre_vmic_def.is_empty() && !is_own_virtual_mic(&pre_vmic_def)
                    {
                        pre_vmic_def
                    } else if spec.set_default_mic {
                        default_device_fresh_for(DeviceFlow::Capture)
                    } else {
                        String::new()
                    };
                    if !cur_def.is_empty() && !is_own_virtual_mic(&cur_def) {
                        prev_default_saved = Some(cur_def);
                    }
                }
                let fallback_saved = prev_default_saved
                    .as_deref()
                    .or_else(|| {
                        saved_prev_default
                            .as_deref()
                            .filter(|s| !s.is_empty() && !is_own_virtual_mic(s))
                    })
                    .or_else(|| {
                        (!spec.prev_default_source.is_empty()
                            && !is_own_virtual_mic(&spec.prev_default_source))
                        .then_some(spec.prev_default_source.as_str())
                    })
                    .map(str::to_string);

                if spec.set_default_mic
                    && !vmic_target.is_empty()
                    && set_default_source(&vmic_target).is_ok()
                {
                    switched_default_mic = true;
                    // Record immediately BEFORE EngineHost::start() so any superseding Stop/Shutdown
                    // reliably restores the original default mic even if Start fails!
                    saved_prev_default = Some(fallback_saved.clone().unwrap_or_default());
                } else if !IS_WIN {
                    if let Some(ref prev) = prev_default_saved {
                        saved_prev_default = Some(prev.clone());
                    }
                }

                let out_dev = if IS_WIN {
                    find_vbcable_sink(false)
                } else {
                    virtual_sink()
                };

                let im = spec.initial_models;
                let start_cfg = HostStartConfig {
                    in_dev: cap_dev,
                    out_dev,
                    mon_dev: spec.mon_dev.clone(),
                    low_latency: spec.low_latency,
                    echo_cancel: (IS_WIN && spec.echo_cancel) || (!IS_WIN && aec.active()),
                    f0_init: spec.f0_init,
                    timbre_init: spec.timbre_init,
                    h12_init: spec.h12_init,
                    conf_init: spec.conf_init,
                    rvc_voice: im.rvc_voice.clone(),
                    rvc_voice2: im.rvc_voice2.clone(),
                    rvc_vec: im.rvc_vec.clone(),
                    rvc_fcpe: im.rvc_fcpe.clone(),
                    rvc_index: im.rvc_index.clone(),
                    meanvc_dir: im.meanvc_dir.clone(),
                    meanvc_ref: im.meanvc_ref.clone(),
                    meanvc_ref2: im.meanvc_ref2.clone(),
                    pcnsf_model: im.pcnsf_model.clone(),
                    seedvc_dir: im.seedvc_dir.clone(),
                    seedvc_ref: im.seedvc_ref.clone(),
                    params: spec.params,
                };

                let res = EngineHost::start(&start_cfg).map(Arc::new);
                let reported_prev_default = prev_default_saved
                    .or_else(|| switched_default_mic.then(|| fallback_saved.clone()).flatten());
                match &res {
                    Ok(h) => {
                        if latest_gen.load(Ordering::Acquire) != spec.gen {
                            // Superseded while starting — tear down immediately without surfacing stale host!
                            h.stop_shared();
                            aec.close();
                            let _ = restore_saved_default(
                                &mut saved_prev_default,
                                fallback_saved
                                    .as_deref()
                                    .or(switched_default_mic.then_some("")),
                                false,
                            );
                            return true;
                        }
                        active_host = Some(h.clone());
                    }
                    Err(_) => {
                        aec.close();
                        if latest_gen.load(Ordering::Acquire) != spec.gen {
                            // Superseded by a newer Start/Stop/Shutdown job — saved_prev_default is
                            // already populated above so the newer job restores the default mic.
                            return true;
                        }
                        if !spec.is_reconnect {
                            let _ = restore_saved_default(
                                &mut saved_prev_default,
                                fallback_saved
                                    .as_deref()
                                    .or(switched_default_mic.then_some("")),
                                false,
                            );
                            if !IS_WIN && spec.keep_vmic_on_restart {
                                let fb = fallback_saved.unwrap_or_else(|| real_mic.clone());
                                let fb_arg = if is_own_virtual_mic(&fb) { "" } else { fb.as_str() };
                                if detach_virtual_clients(fb_arg) > 0 {
                                    thread::sleep(Duration::from_millis(200));
                                }
                            }
                            vmic.close();
                        }
                    }
                }
                let _ = ui_tx.send(UiEvent::Worker(WorkerResult::Started {
                    gen: spec.gen,
                    res,
                    prev_default_saved: reported_prev_default,
                    switched_default_mic,
                    used_fallback_mic,
                    aec_warn,
                    is_reconnect: spec.is_reconnect,
                    preloaded: Box::new(im),
                }));
                wake();
            }
        }
            true
        }));
        match step_res {
            Ok(true) => {}
            Ok(false) => break,
            Err(payload) => {
                let msg = payload
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                    .unwrap_or("unexpected internal error");
                aec.close();
                let _ = restore_saved_default(&mut saved_prev_default, None, false);
                vmic.close();
                match job_kind {
                    Some((0, gen, is_reconnect, _)) => {
                        let _ = ui_tx.send(UiEvent::Worker(WorkerResult::Started {
                            gen,
                            res: Err(format!("Internal audio worker panic: {msg}")),
                            prev_default_saved: None,
                            switched_default_mic: false,
                            used_fallback_mic: None,
                            aec_warn: None,
                            is_reconnect,
                            preloaded: Box::default(),
                        }));
                        wake();
                    }
                    Some((1, gen, _, preserve_error)) => {
                        let _ = ui_tx.send(UiEvent::Worker(WorkerResult::Stopped {
                            gen,
                            preserve_error,
                            restored_default: false,
                        }));
                        wake();
                    }
                    _ => {}
                }
            }
        }
    }
}
