// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared telemetry math: effective output F0, logarithmic pitch normalization,
//! F1×F2 vowel classification, and 60-bin GPU Pitch Ribbon timestamp resampling.

use std::collections::VecDeque;
use std::time::Instant;

use crate::config::{AppConfig, PITCH_OFF};
use crate::domain::rvc::RvcState;
use crate::engine_ffi::FullTelemetry;
use crate::motion::VocalSceneState;

/// Computes the true rendered output pitch (Hz), honoring mute, A/B bypass,
/// active RVC Persona mode, Pitch-Off singing mode, and dynamic intonation contour.
pub fn effective_output_f0(
    cfg: &AppConfig,
    tel: &FullTelemetry,
    bypass: bool,
    muted: bool,
) -> f64 {
    if muted
        || !tel.f0_hz.is_finite()
        || !tel.gate_gain.is_finite()
        || tel.f0_hz <= 40.0
        || tel.gate_gain <= 0.1
    {
        return 0.0;
    }
    if bypass {
        return tel.f0_hz;
    }
    if RvcState::from(tel.rvc_state) == RvcState::Active {
        // Zero-shot engines (MeanVC2 @ 16 kHz, Seed-VC v2 @ 22.05 kHz) synthesize target pitch
        // natively from the reference speaker — never multiply by stale RVC semitone offsets!
        if tel.rvc_sr == 16000 || tel.rvc_sr == 22050 {
            return tel.f0_hz;
        }
        let st = if cfg.rvc_auto_pitch {
            let base = if tel.f0_est_hz.is_finite() && tel.f0_est_hz > 50.0 {
                tel.f0_est_hz
            } else if cfg.f0_est.is_finite() && cfg.f0_est > 50.0 {
                cfg.f0_est
            } else {
                tel.f0_hz
            };
            let target = cfg.effective_engine_target_hz();
            (12.0 * (target / base).log2()).clamp(-24.0, 24.0)
        } else {
            cfg.rvc_pitch_st.clamp(-24.0, 24.0)
        };
        if !st.is_finite() {
            return tel.f0_hz.clamp(50.0, 1200.0);
        }
        return (tel.f0_hz * 2.0_f64.powf(st / 12.0)).clamp(50.0, 1200.0);
    }
    if cfg.pitch_mode == PITCH_OFF {
        return tel.f0_hz;
    }
    let cur_st = if tel.cur_st.is_finite() { tel.cur_st } else { 0.0 };
    let contour_st = if tel.contour_st.is_finite() { tel.contour_st } else { 0.0 };
    let total_st = (cur_st + contour_st).clamp(-36.0, 36.0);
    (tel.f0_hz * 2.0_f64.powf(total_st / 12.0)).clamp(50.0, 1200.0)
}

/// Logarithmic pitch mapping matching `PitchGraphState` (`65..380 Hz` -> `0..1`).
pub fn f0_to_norm(hz: f64) -> f32 {
    if !hz.is_finite() || hz < 55.0 {
        return 0.0;
    }
    let lo = 65.0_f64.ln();
    let hi = 380.0_f64.ln();
    ((hz.clamp(65.0, 380.0).ln() - lo) / (hi - lo)).clamp(0.01, 0.99) as f32
}

/// Maps measured `(F1, F2)` Hz into a human-friendly acoustic resonance zone label.
pub fn classify_vowel_label(f1: f64, f2: f64) -> &'static str {
    if !f1.is_finite() || !f2.is_finite() || f1 < 150.0 || f2 < 450.0 {
        return "listening…";
    }
    if f2 >= 2100.0 {
        "/i/ bright front"
    } else if f2 >= 1650.0 && f1 >= 550.0 {
        "/æ/ open bright"
    } else if f2 >= 1500.0 {
        "/e/ forward"
    } else if f1 >= 600.0 {
        "/ɑ/ warm open"
    } else if f2 <= 1150.0 {
        "/u/ deep back"
    } else {
        "/ə/ balanced"
    }
}

/// Resamples recent `(timestamp, f0_in_hz, f0_out_hz)` pitch points onto 60 uniform
/// timestamps for the GLES 3.0 / GL 3.3 Pitch Ribbon shader.
pub fn resample_pitch_ribbon(
    pts: &VecDeque<(Instant, f64, f64)>,
    span_s: f64,
    target_hz: Option<f64>,
    corridor: (f64, f64),
    scene: &mut VocalSceneState,
) {
    scene.pitch_out_samples.resize(60, 0.0);
    scene.pitch_in_samples.resize(60, 0.0);
    scene.pitch_out_samples.fill(0.0);
    scene.pitch_in_samples.fill(0.0);

    if !pts.is_empty() {
        const MAX_GAP_S: f64 = 0.28;
        let now = Instant::now();
        let span = span_s.max(2.0);
        let near_tol = (span / 118.0).clamp(0.04, 0.16);
        let n_pts = pts.len();
        let age_at =
            |idx: usize| -> f64 { now.saturating_duration_since(pts[idx].0).as_secs_f64() };
        let val_at = |idx: usize, is_out: bool| -> f64 {
            let v = if is_out { pts[idx].2 } else { pts[idx].1 };
            if v.is_finite() && v > 50.0 {
                v
            } else {
                0.0
            }
        };
        let mut hi = 0usize;
        for i in 0..60 {
            let target_age = span * (1.0 - i as f64 / 59.0);
            while hi < n_pts && age_at(hi) > target_age {
                hi += 1;
            }
            for is_out in [false, true] {
                let norm = if hi == 0 {
                    if (target_age - age_at(0)).abs() <= MAX_GAP_S {
                        f0_to_norm(val_at(0, is_out))
                    } else {
                        0.0
                    }
                } else if hi >= n_pts {
                    let last = n_pts - 1;
                    if age_at(last) <= MAX_GAP_S {
                        f0_to_norm(val_at(last, is_out))
                    } else {
                        0.0
                    }
                } else {
                    let lo = hi - 1;
                    let a_lo = age_at(lo);
                    let a_hi = age_at(hi);
                    let v_lo = val_at(lo, is_out);
                    let v_hi = val_at(hi, is_out);
                    let dt_seg = (a_lo - a_hi).max(0.0);
                    if v_lo > 0.0 && v_hi > 0.0 && dt_seg <= MAX_GAP_S {
                        let t = if dt_seg > 1e-6 {
                            ((a_lo - target_age) / dt_seg).clamp(0.0, 1.0)
                        } else {
                            1.0
                        };
                        f0_to_norm(v_lo + (v_hi - v_lo) * t)
                    } else if v_hi > 0.0 && (target_age - a_hi).abs() <= near_tol {
                        f0_to_norm(v_hi)
                    } else if v_lo > 0.0 && (a_lo - target_age).abs() <= near_tol {
                        f0_to_norm(v_lo)
                    } else {
                        0.0
                    }
                };
                if is_out {
                    scene.pitch_out_samples[i] = norm;
                } else {
                    scene.pitch_in_samples[i] = norm;
                }
            }
        }
    }

    scene.target_norm = target_hz.map(f0_to_norm).unwrap_or(0.0);
    scene.corridor_lo = f0_to_norm(corridor.0);
    scene.corridor_hi = f0_to_norm(corridor.1);
}
