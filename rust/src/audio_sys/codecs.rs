//! Unified pure-Rust audio codecs (Symphonia WAV/MP3/FLAC/OGG/M4A -> 48 kHz mono via a single
//! streaming 4-point Catmull-Rom cubic resampler), 16-bit WAV writing, O(1)-RAM peak extraction,
//! and paired dry-take discovery.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const MAX_DECODE_FILE_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB
const MAX_DECODE_SAMPLES: usize = 48_000 * 60 * 15;   // 15 min @ 48 kHz

/// Streaming 4-point Catmull-Rom cubic resampler state targeting 48 kHz mono.
struct StreamingCubicResampler {
    ring: Vec<f32>,
    ring_origin: usize,
    out_idx: usize,
    step: f64,
}

impl StreamingCubicResampler {
    fn new(src_sr: u32) -> Self {
        Self {
            ring: Vec::new(),
            ring_origin: 0,
            out_idx: 0,
            step: src_sr as f64 / 48000.0,
        }
    }

    fn emit(&mut self, out: &mut Vec<f32>, flush: bool) {
        if self.ring.is_empty() {
            return;
        }
        let total_avail = self.ring_origin + self.ring.len();
        let last_global = total_avail - 1;
        while out.len() < MAX_DECODE_SAMPLES {
            let p = self.out_idx as f64 * self.step;
            let g_idx = p.floor() as usize;
            if !flush {
                if g_idx + 2 >= total_avail {
                    break;
                }
            } else if g_idx > last_global {
                break;
            }
            let t = (p - g_idx as f64) as f32;
            let sample_at = |gi: usize| -> f32 {
                let c = gi.min(last_global).max(self.ring_origin);
                self.ring[c - self.ring_origin]
            };
            let y0 = sample_at(g_idx.saturating_sub(1));
            let y1 = sample_at(g_idx);
            let y2 = sample_at(g_idx + 1);
            let y3 = sample_at(g_idx + 2);
            let c0 = y1;
            let c1 = 0.5 * (y2 - y0);
            let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
            let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
            let val = ((c3 * t + c2) * t + c1) * t + c0;
            out.push(if val.is_finite() {
                val.clamp(-1.5, 1.5)
            } else {
                0.0
            });
            self.out_idx += 1;
        }
        if !flush && self.ring.len() > 8192 {
            let next_g = (self.out_idx as f64 * self.step).floor() as usize;
            let keep_from = next_g.saturating_sub(2);
            if keep_from > self.ring_origin {
                let drop_n = (keep_from - self.ring_origin).min(self.ring.len());
                self.ring.drain(..drop_n);
                self.ring_origin += drop_n;
            }
        }
    }
}

/// Pure-Rust `symphonia` decoder for WAV/PCM, MP3, FLAC, OGG/Vorbis, and AAC/M4A.
/// Streams decoded packets directly into a bounded 48 kHz mono output buffer via incremental
/// 4-point Catmull-Rom resampling (preventing high-sample-rate memory amplification DoS).
pub fn decode_audio_symphonia(path: &Path) -> Result<Vec<f32>, String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
    use symphonia::core::errors::Error as SymError;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let meta = fs::metadata(path).map_err(|e| format!("open audio: {e}"))?;
    if !meta.is_file() {
        return Err("Selected path is not a regular file".into());
    }
    if meta.len() > MAX_DECODE_FILE_BYTES {
        return Err("Audio file exceeds 128 MiB limit".into());
    }

    let file = File::open(path).map_err(|e| format!("open audio: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("symphonia probe: {e}"))?;
    let mut format = probed.format;

    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| "no supported audio track found".to_string())?;
    let track_id = track.id;
    let fallback_sr = track.codec_params.sample_rate.unwrap_or(0);
    if fallback_sr != 0 && !(8000..=384000).contains(&fallback_sr) {
        return Err(format!("unsupported sample rate: {fallback_sr} Hz"));
    }

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("symphonia decoder: {e}"))?;

    let mut out_48k: Vec<f32> = Vec::new();
    let mut src_sr_opt: Option<u32> = None;
    let mut resampler: Option<StreamingCubicResampler> = None;
    let mut total_src_frames: usize = 0;
    let mut sbuf: Option<SampleBuffer<f32>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(ref e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => break,
            Err(_) => break,
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymError::DecodeError(_)) => continue,
            Err(_) => break,
        };
        let spec = *decoded.spec();
        let ch = spec.channels.count();
        let frames = decoded.frames();
        if ch == 0 || frames == 0 {
            continue;
        }
        let pkt_sr = if spec.rate > 0 { spec.rate } else { fallback_sr };
        if !(8000..=384000).contains(&pkt_sr) {
            return Err(format!("unsupported sample rate: {pkt_sr} Hz"));
        }
        let src_sr = match src_sr_opt {
            Some(sr) if sr != pkt_sr => {
                return Err(format!(
                    "sample rate changed mid-stream ({sr} Hz -> {pkt_sr} Hz)"
                ));
            }
            Some(sr) => sr,
            None => {
                src_sr_opt = Some(pkt_sr);
                if pkt_sr != 48000 {
                    resampler = Some(StreamingCubicResampler::new(pkt_sr));
                }
                pkt_sr
            }
        };

        let need_cap = decoded.capacity() as u64;
        if sbuf
            .as_ref()
            .is_none_or(|b| b.capacity() < need_cap as usize * ch)
        {
            sbuf = Some(SampleBuffer::<f32>::new(need_cap, spec));
        }
        let sb = sbuf.as_mut().unwrap();
        sb.copy_interleaved_ref(decoded);
        let interleaved = sb.samples();
        let avail_frames = interleaved.len() / ch;
        if avail_frames == 0 {
            continue;
        }

        if src_sr == 48000 {
            let rem = MAX_DECODE_SAMPLES.saturating_sub(out_48k.len());
            let take = avail_frames.min(rem);
            out_48k.reserve(take);
            for f in 0..take {
                let mut acc = 0.0f32;
                for c in 0..ch {
                    let v = interleaved[f * ch + c];
                    acc += if v.is_finite() { v } else { 0.0 };
                }
                out_48k.push((acc / ch as f32).clamp(-1.5, 1.5));
            }
            if out_48k.len() >= MAX_DECODE_SAMPLES {
                break;
            }
        } else if let Some(rs) = resampler.as_mut() {
            let max_src =
                ((MAX_DECODE_SAMPLES as f64) * (src_sr as f64 / 48000.0)).floor() as usize;
            let rem_src = max_src.saturating_sub(total_src_frames);
            let take = avail_frames.min(rem_src);
            rs.ring.reserve(take);
            for f in 0..take {
                let mut acc = 0.0f32;
                for c in 0..ch {
                    let v = interleaved[f * ch + c];
                    acc += if v.is_finite() { v } else { 0.0 };
                }
                rs.ring.push(acc / ch as f32);
            }
            total_src_frames += take;
            rs.emit(&mut out_48k, false);
            if out_48k.len() >= MAX_DECODE_SAMPLES || total_src_frames >= max_src {
                break;
            }
        }
    }

    if let (Some(src_sr), Some(mut rs)) = (src_sr_opt, resampler) {
        let target_len = ((total_src_frames as f64) * 48000.0 / (src_sr as f64))
            .round()
            .clamp(0.0, MAX_DECODE_SAMPLES as f64) as usize;
        if !rs.ring.is_empty() {
            rs.emit(&mut out_48k, true);
        }
        out_48k.truncate(target_len);
    }

    if out_48k.is_empty() {
        return Err("Decoded audio stream is empty".into());
    }
    Ok(out_48k)
}

/// Decodes WAV, MP3, FLAC, OGG/Vorbis, or AAC/M4A into mono 48 kHz float32 using Symphonia
/// (with an optional last-resort `ffmpeg` fallback for exotic containers like Opus/WMA).
pub fn decode_audio_to_48k_mono(path: &Path) -> Result<Vec<f32>, String> {
    let meta = fs::metadata(path).map_err(|e| format!("Cannot read audio file: {e}"))?;
    if !meta.is_file() {
        return Err("Selected path is not a regular file".into());
    }
    if meta.len() > MAX_DECODE_FILE_BYTES {
        return Err("Audio file exceeds 128 MiB limit".into());
    }
    if let Ok(samples) = decode_audio_symphonia(path) {
        return Ok(samples);
    }

    #[allow(unused_mut)]
    let mut canon = path.canonicalize().unwrap_or_else(|_| {
        if path.is_relative() && path.to_string_lossy().starts_with('-') {
            Path::new(".").join(path)
        } else {
            path.to_path_buf()
        }
    });
    #[cfg(windows)]
    {
        if let Some(s) = canon.to_str() {
            if let Some(stripped) = s.strip_prefix(r"\\?\") {
                if stripped.len() < 260 && !stripped.starts_with("UNC\\") {
                    canon = PathBuf::from(stripped);
                }
            }
        }
    }
    let max_pcm_bytes = (MAX_DECODE_SAMPLES * 4) as u64;
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-nostdin",
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-i",
    ])
    .arg(&canon)
    .args(["-t", "600", "-ac", "1", "-ar", "48000", "-f", "f32le", "pipe:1"])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| {
        format!("Unsupported audio format (native WAV/MP3/FLAC/OGG/M4A failed; ffmpeg unavailable: {e})")
    })?;

    let err_thread = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut tmp = [0u8; 2048];
            loop {
                match stderr.read(&mut tmp) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if buf.len() < 4096 {
                            let take = (4096 - buf.len()).min(n);
                            buf.extend_from_slice(&tmp[..take]);
                        }
                    }
                }
            }
            String::from_utf8_lossy(&buf).into_owned()
        })
    });

    let mut bytes = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        let _ = stdout.take(max_pcm_bytes).read_to_end(&mut bytes);
    }
    let capped = (bytes.len() as u64) >= max_pcm_bytes;
    if capped {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| format!("ffmpeg wait failed: {e}"))?;
    let err_buf = err_thread.and_then(|t| t.join().ok()).unwrap_or_default();
    if !status.success() && !capped {
        return Err(format!("ffmpeg decode failed: {}", err_buf.trim()));
    }
    let n = bytes.len() / 4;
    let mut samples = Vec::with_capacity(n);
    for &ch in bytes.as_chunks::<4>().0 {
        let fv = f32::from_le_bytes(ch);
        samples.push(if fv.is_finite() { fv } else { 0.0 });
    }
    if samples.is_empty() {
        return Err("Decoded audio is empty".into());
    }
    Ok(samples)
}

pub const fn wav_max_samples() -> usize {
    ((u32::MAX - 36) / 2) as usize
}

pub fn write_wav_16bit_48k_mono(path: &Path, samples: &[f32]) -> std::io::Result<()> {
    if samples.len() > wav_max_samples() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "WAV audio exceeds 4 GiB RIFF container limit",
        ));
    }
    if let Some(par) = path.parent() {
        fs::create_dir_all(par)?;
    }
    let data_bytes = (samples.len() * 2) as u32;
    let mut f = File::create(path)?;
    f.write_all(b"RIFF")?;
    f.write_all(&(36u32.saturating_add(data_bytes)).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&48000u32.to_le_bytes())?;
    f.write_all(&(48000u32 * 2).to_le_bytes())?;
    f.write_all(&2u16.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_bytes.to_le_bytes())?;
    let mut buf = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        let clamped = if s.is_finite() {
            s.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let q = (clamped * 32767.0).round() as i16;
        buf.extend_from_slice(&q.to_le_bytes());
    }
    f.write_all(&buf)?;
    Ok(())
}

/// O(1)-RAM chunked full-duration waveform peak extractor for 16-bit PCM WAV files.
pub fn extract_wav_peaks(path: &Path, bars: usize) -> (Vec<f32>, f64) {
    let Ok(mut f) = File::open(path) else {
        return (Vec::new(), 0.0);
    };
    let mut riff = [0u8; 12];
    if f.read_exact(&mut riff).is_err() || &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return (Vec::new(), 0.0);
    }
    let file_len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut pos = 12u64;
    let mut fmt_tag = 0u16;
    let mut ch = 0usize;
    let mut sr = 0u32;
    let mut bits = 0u16;
    let mut data_off = 0u64;
    let mut data_len = 0u64;

    while pos.checked_add(8).is_some_and(|e| e <= file_len) {
        if f.seek(SeekFrom::Start(pos)).is_err() {
            break;
        }
        let mut chdr = [0u8; 8];
        if f.read_exact(&mut chdr).is_err() {
            break;
        }
        let sz = u32::from_le_bytes([chdr[4], chdr[5], chdr[6], chdr[7]]) as u64;
        let body_off = pos + 8;
        if &chdr[0..4] == b"fmt " && sz >= 16 && body_off + 16 <= file_len {
            let mut fbuf = [0u8; 16];
            if f.read_exact(&mut fbuf).is_ok() {
                fmt_tag = u16::from_le_bytes([fbuf[0], fbuf[1]]);
                ch = u16::from_le_bytes([fbuf[2], fbuf[3]]) as usize;
                sr = u32::from_le_bytes([fbuf[4], fbuf[5], fbuf[6], fbuf[7]]);
                bits = u16::from_le_bytes([fbuf[14], fbuf[15]]);
            }
        } else if &chdr[0..4] == b"data" {
            data_off = body_off;
            data_len = sz.min(file_len.saturating_sub(data_off));
        }
        if fmt_tag != 0 && data_off != 0 {
            break;
        }
        let Some(next) = body_off.checked_add(sz).and_then(|v| v.checked_add(sz & 1)) else {
            break;
        };
        pos = next;
    }
    if fmt_tag != 1 || bits != 16 || sr == 0 || !(1..=16).contains(&ch) || data_off == 0 {
        return (Vec::new(), 0.0);
    }
    let frame_bytes = (ch * 2) as u64;
    let n_frames = (data_len / frame_bytes) as usize;
    if n_frames == 0 || bars == 0 {
        return (Vec::new(), 0.0);
    }
    let dur = n_frames as f64 / sr as f64;
    let mut peaks = vec![0.0f32; bars];
    if f.seek(SeekFrom::Start(data_off)).is_err() {
        return (Vec::new(), 0.0);
    }
    let chunk_frames = 8192usize;
    let mut raw = vec![0u8; chunk_frames * ch * 2];
    let mut frame_pos = 0usize;
    while frame_pos < n_frames {
        let want_frames = (n_frames - frame_pos).min(chunk_frames);
        let want_bytes = want_frames * ch * 2;
        let nread = f.read(&mut raw[..want_bytes]).unwrap_or(0);
        let got_frames = nread / (ch * 2);
        if got_frames == 0 {
            break;
        }
        for i in 0..got_frames {
            let g_frame = frame_pos + i;
            let bar = ((g_frame as u64 * bars as u64) / n_frames as u64).min((bars - 1) as u64) as usize;
            let base = i * ch * 2;
            let mut sum = 0i32;
            for c in 0..ch {
                let o = base + c * 2;
                sum += i16::from_le_bytes([raw[o], raw[o + 1]]) as i32;
            }
            let mono_abs = (sum / ch as i32).abs();
            let norm = (mono_abs as f32 / 32768.0).min(1.0);
            if norm > peaks[bar] {
                peaks[bar] = norm;
            }
        }
        frame_pos += got_frames;
    }
    (peaks, dur)
}

pub fn find_paired_dry(wet_path: &Path) -> Option<PathBuf> {
    let stem = wet_path.file_stem()?.to_str()?;
    let direct = wet_path.with_file_name(format!("{stem}-original.wav"));
    if direct.exists() {
        return Some(direct);
    }
    if let Some(rest) = stem.strip_prefix("audition-") {
        let parts: Vec<&str> = rest.rsplitn(3, '-').collect();
        if parts.len() == 3
            && parts[0].len() == 3
            && parts[0].chars().all(|c| c.is_ascii_digit())
            && parts[1].len() == 6
            && parts[1].chars().all(|c| c.is_ascii_digit())
        {
            let base = parts[2];
            for cand_name in [
                format!("{base}-original.wav"),
                format!("test-{base}-original.wav"),
            ] {
                let cand = wet_path.with_file_name(cand_name);
                if cand.exists() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_max_samples_respects_4gib_riff_u32_boundary() {
        let max = wav_max_samples() as u64;
        assert!(36u64 + 2 * max <= u32::MAX as u64);
        assert!(36u64 + 2 * (max + 1) > u32::MAX as u64);
    }
}
