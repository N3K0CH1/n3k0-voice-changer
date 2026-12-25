//! Cross-platform in-memory monitor-targeted sample player & OS file-explorer launcher.

use std::fs;
use std::path::{Path, PathBuf};
#[cfg(not(target_os = "windows"))]
use std::process::{Child, Stdio};
use std::process::Command;
use std::time::Instant;

use crate::config::{IS_WIN, WIN_VIRTUAL_SINKS};
use crate::engine_ffi;

use super::codecs::decode_audio_to_48k_mono;
use super::is_own_virtual_mic;

/// Cross-platform in-memory monitor-targeted sample player (PipeWire/Pulse on Linux,
/// WASAPI via miniaudio on Windows — zero temp WAV files, sample-accurate playhead).
pub struct SamplePlayer {
    native_active: bool,
    #[cfg(not(target_os = "windows"))]
    fallback_proc: Option<Child>,
    started_at: Option<Instant>,
    start_frac: f64,
    total_dur: f64,
    playing_dry: bool,
    cached_path: Option<PathBuf>,
    cached_pcm: Vec<f32>,
}

impl Default for SamplePlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl SamplePlayer {
    pub fn new() -> Self {
        Self {
            native_active: false,
            #[cfg(not(target_os = "windows"))]
            fallback_proc: None,
            started_at: None,
            start_frac: 0.0,
            total_dur: 0.0,
            playing_dry: false,
            cached_path: None,
            cached_pcm: Vec::new(),
        }
    }

    pub fn is_playing(&mut self) -> bool {
        if self.native_active {
            if engine_ffi::sample_is_playing() {
                return true;
            }
            engine_ffi::sample_stop();
            self.native_active = false;
            self.started_at = None;
            return false;
        }
        #[cfg(not(target_os = "windows"))]
        {
            if let Some(ref mut ch) = self.fallback_proc {
                if matches!(ch.try_wait(), Ok(None)) {
                    return true;
                }
                self.fallback_proc = None;
                self.started_at = None;
            }
        }
        false
    }

    pub fn playing_dry(&self) -> bool {
        self.playing_dry
    }

    pub fn progress_frac(&mut self) -> Option<f64> {
        if !self.is_playing() {
            return None;
        }
        if self.native_active {
            return Some(engine_ffi::sample_progress_frac().clamp(0.0, 1.0));
        }
        let t0 = self.started_at?;
        if self.total_dur <= 0.01 {
            return Some(0.0);
        }
        Some((self.start_frac + t0.elapsed().as_secs_f64() / self.total_dur).clamp(0.0, 1.0))
    }

    pub fn play(
        &mut self,
        path: &Path,
        total_dur: f64,
        start_frac: f64,
        dry: bool,
    ) -> Result<(), String> {
        self.play_on_device(path, total_dur, start_frac, dry, "", 1.0)
    }

    pub fn play_on_device(
        &mut self,
        path: &Path,
        total_dur: f64,
        start_frac: f64,
        dry: bool,
        device_name: &str,
        gain: f32,
    ) -> Result<(), String> {
        self.stop();

        if self.cached_path.as_deref() != Some(path) || self.cached_pcm.is_empty() {
            self.cached_pcm = decode_audio_to_48k_mono(path)?;
            self.cached_path = Some(path.to_path_buf());
        }
        let low_dev = device_name.to_ascii_lowercase();
        let is_win_vsink = IS_WIN
            && WIN_VIRTUAL_SINKS
                .iter()
                .any(|&(play, _, _)| low_dev.contains(play));
        let target_dev = if is_own_virtual_mic(device_name) || is_win_vsink {
            ""
        } else {
            device_name
        };

        if engine_ffi::sample_play_f32(
            &self.cached_pcm,
            target_dev,
            gain,
            start_frac.clamp(0.0, 0.995),
        ) {
            self.native_active = true;
            self.started_at = Some(Instant::now());
            self.start_frac = start_frac.clamp(0.0, 0.995);
            self.total_dur = (self.cached_pcm.len() as f64 / 48000.0)
                .max(total_dur)
                .max(0.1);
            self.playing_dry = dry;
            return Ok(());
        }

        #[cfg(not(target_os = "windows"))]
        {
            let mut pw_args = Vec::new();
            if !target_dev.is_empty() && target_dev != "default" {
                pw_args.push("--target".to_string());
                pw_args.push(target_dev.to_string());
            }
            pw_args.push("--".to_string());
            pw_args.push(path.to_string_lossy().into_owned());

            let child = super::linux::spawn_daemon("pw-play", &pw_args).or_else(|_| {
                let mut pa_args = Vec::new();
                if !target_dev.is_empty() && target_dev != "default" {
                    pa_args.push("-d".to_string());
                    pa_args.push(target_dev.to_string());
                }
                pa_args.push("--".to_string());
                pa_args.push(path.to_string_lossy().into_owned());
                super::linux::spawn_daemon("paplay", &pa_args)
            });
            match child {
                Ok(c) => {
                    self.fallback_proc = Some(c);
                    self.started_at = Some(Instant::now());
                    self.start_frac = 0.0;
                    self.total_dur = total_dur.max(0.1);
                    self.playing_dry = dry;
                    Ok(())
                }
                Err(e) => Err(format!("Could not start audio playback: {e}")),
            }
        }

        #[cfg(target_os = "windows")]
        Err("Could not start WASAPI playback stream".into())
    }

    pub fn stop(&mut self) {
        if self.native_active {
            engine_ffi::sample_stop();
            self.native_active = false;
        }
        #[cfg(not(target_os = "windows"))]
        {
            if let Some(mut ch) = self.fallback_proc.take() {
                let _ = ch.kill();
                let _ = ch.wait();
            }
        }
        self.started_at = None;
    }

    pub fn invalidate_cache(&mut self) {
        self.cached_path = None;
        self.cached_pcm.clear();
    }
}

impl Drop for SamplePlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn open_folder_in_os(dir: &Path) -> Result<(), String> {
    let _ = fs::create_dir_all(dir);
    #[cfg(target_os = "windows")]
    let res = Command::new("explorer").arg(dir).spawn();
    #[cfg(not(target_os = "windows"))]
    let res = Command::new("xdg-open")
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match res {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Err(e) => Err(format!("Could not open folder: {e}")),
    }
}
