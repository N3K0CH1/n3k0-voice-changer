//! Cross-platform in-memory monitor-targeted sample player.

use std::path::{Path, PathBuf};
#[cfg(not(target_os = "windows"))]
use std::process::Child;
use std::time::{Instant, SystemTime};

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
    cached_key: Option<(PathBuf, u64, Option<SystemTime>)>,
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
            cached_key: None,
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
            self.playing_dry = false;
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
                self.playing_dry = false;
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

        let cache_key = std::fs::metadata(path)
            .ok()
            .map(|m| (path.to_path_buf(), m.len(), m.modified().ok()));
        if cache_key.is_none() || self.cached_key != cache_key || self.cached_pcm.is_empty() {
            self.cached_pcm = decode_audio_to_48k_mono(path)?;
            self.cached_key = cache_key;
        }
        if self.cached_pcm.is_empty() {
            return Err("Decoded audio is empty".into());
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
            use std::process::{Command, Stdio};

            let clamped_frac = start_frac.clamp(0.0, 0.995);
            let pcm_bytes = encode_fallback_pcm_slice(&self.cached_pcm, clamped_frac, gain)?;

            let spawn_raw = |prog: &str, args: &[String]| -> std::io::Result<Child> {
                Command::new(prog)
                    .args(args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
            };

            let mut pw_args = vec![
                "--raw".to_string(),
                "--rate=48000".to_string(),
                "--channels=1".to_string(),
                "--format=f32".to_string(),
            ];
            if !target_dev.is_empty() && target_dev != "default" {
                pw_args.push("--target".to_string());
                pw_args.push(target_dev.to_string());
            }
            pw_args.push("-".to_string());

            let child = spawn_raw("pw-play", &pw_args).or_else(|_| {
                let mut pa_args = vec![
                    "--raw".to_string(),
                    "--rate=48000".to_string(),
                    "--channels=1".to_string(),
                    "--format=float32le".to_string(),
                ];
                if !target_dev.is_empty() && target_dev != "default" {
                    pa_args.push("-d".to_string());
                    pa_args.push(target_dev.to_string());
                }
                spawn_raw("paplay", &pa_args)
            });
            match child {
                Ok(c) => {
                    let c = spawn_fallback_feeder(c, pcm_bytes, |f| {
                        std::thread::Builder::new()
                            .name("n3k0-play-fb".into())
                            .spawn(f)
                    })?;
                    self.fallback_proc = Some(c);
                    self.started_at = Some(Instant::now());
                    self.start_frac = clamped_frac;
                    self.total_dur = (self.cached_pcm.len() as f64 / 48000.0)
                        .max(total_dur)
                        .max(0.1);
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
        self.playing_dry = false;
    }

    pub fn invalidate_cache(&mut self) {
        self.cached_key = None;
        self.cached_pcm.clear();
    }
}

impl Drop for SamplePlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(not(target_os = "windows"))]
fn encode_fallback_pcm_slice(pcm: &[f32], start_frac: f64, gain: f32) -> Result<Vec<u8>, String> {
    let clamped_frac = start_frac.clamp(0.0, 0.995);
    let start_idx = ((pcm.len() as f64) * clamped_frac) as usize;
    if start_idx >= pcm.len() {
        return Err("No audio samples remaining at requested seek position".into());
    }
    let eff_gain = if gain.is_finite() {
        gain.clamp(0.0, 4.0)
    } else {
        1.0
    };
    let slice = &pcm[start_idx..];
    let mut buf = Vec::with_capacity(slice.len() * 4);
    for &s in slice {
        let v = (s * eff_gain).clamp(-1.0, 1.0);
        buf.extend_from_slice(&v.to_le_bytes());
    }
    Ok(buf)
}

#[cfg(not(target_os = "windows"))]
fn spawn_fallback_feeder<F>(
    mut child: Child,
    pcm_bytes: Vec<u8>,
    spawn_fn: F,
) -> Result<Child, String>
where
    F: FnOnce(Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<std::thread::JoinHandle<()>>,
{
    use std::io::Write;
    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Fallback playback process did not expose stdin pipe".into());
    };
    let task: Box<dyn FnOnce() + Send + 'static> = Box::new(move || {
        for chunk in pcm_bytes.chunks(16384) {
            if stdin.write_all(chunk).is_err() {
                break;
            }
        }
    });
    match spawn_fn(task) {
        Ok(_handle) => Ok(child),
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(format!("Could not spawn audio playback feeder thread: {e}"))
        }
    }
}

#[cfg(all(test, not(target_os = "windows")))]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn spawn_fallback_feeder_returns_err_and_kills_child_when_thread_spawn_fails() {
        let child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn cat");
        let res = spawn_fallback_feeder(child, vec![0u8; 64], |_task| {
            Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "injected thread spawn failure",
            ))
        });
        let err = res.expect_err("thread spawn failure must propagate as Err");
        assert!(err.contains("injected thread spawn failure"), "unexpected err: {err}");
    }

    #[test]
    fn stop_resets_playing_dry_and_empty_seek_slice_fails_cleanly() {
        let mut p = SamplePlayer::new();
        p.playing_dry = true;
        p.stop();
        assert!(!p.playing_dry());

        assert!(
            encode_fallback_pcm_slice(&[], 0.0, 1.0).is_err(),
            "empty PCM fallback slice must return Err"
        );
        let bytes = encode_fallback_pcm_slice(&[0.5f32, -0.5f32], 0.5, 2.0)
            .expect("non-empty slice must encode f32le");
        assert_eq!(bytes.len(), 4);
        let sample = f32::from_le_bytes(bytes.try_into().unwrap());
        assert!((sample - (-1.0)).abs() < 1e-6);

        // Natural expiry in is_playing() must also clear playing_dry on both native & fallback paths
        let mut p_nat = SamplePlayer::new();
        p_nat.native_active = true;
        p_nat.playing_dry = true;
        assert!(!p_nat.is_playing());
        assert!(!p_nat.playing_dry());

        let mut p_fb = SamplePlayer::new();
        let mut done_child = Command::new("true").spawn().expect("spawn true");
        let _ = done_child.wait();
        p_fb.fallback_proc = Some(done_child);
        p_fb.playing_dry = true;
        assert!(!p_fb.is_playing());
        assert!(!p_fb.playing_dry());
    }
}
