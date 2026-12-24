//! Shared DSP signal generators, spectral/YIN analysis, ONNX protobuf builders,
//! and test environment helpers for the unified Rust integration test suite.

use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Once;

use n3k0_studio::engine_ffi::{
    process_offline_f32_ex, set_ort_lib_hint, OfflineProcessRequest, OfflineStats, ScheduledParam,
};

pub const SR: usize = 48_000;
pub const SR_F: f64 = 48_000.0;

pub const MALE_VOWELS: [[(f64, f64); 3]; 4] = [
    [(730.0, 90.0), (1090.0, 110.0), (2440.0, 160.0)], // /a/
    [(270.0, 60.0), (2290.0, 120.0), (3010.0, 170.0)], // /i/
    [(300.0, 60.0), (870.0, 90.0), (2240.0, 160.0)],   // /u/
    [(530.0, 70.0), (1840.0, 110.0), (2480.0, 160.0)], // /e/
];

// --------------------------------------------------------------------------- Deterministic RNG

pub struct Rng {
    state: u64,
    spare: Option<f64>,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9E37_79B9_7F4A_7C15),
            spare: None,
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    pub fn uniform(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }

    pub fn normal(&mut self) -> f64 {
        if let Some(s) = self.spare.take() {
            return s;
        }
        let u1 = self.next_f64().max(1e-12);
        let u2 = self.next_f64();
        let mag = (-2.0 * u1.ln()).sqrt();
        let th = 2.0 * PI * u2;
        self.spare = Some(mag * th.sin());
        mag * th.cos()
    }
}

// --------------------------------------------------------------------------- Formant & Glottal Speech Synthesis

pub fn resonate(input: &[f64], formants: &[(f64, f64)]) -> Vec<f64> {
    let mut x = input.to_vec();
    let mut y = vec![0.0f64; x.len()];
    for &(fc, bw) in formants {
        let r = (-PI * bw / SR_F).exp();
        let th = 2.0 * PI * fc / SR_F;
        let b0 = 1.0 - r;
        let a1 = -2.0 * r * th.cos();
        let a2 = r * r;
        let mut y1 = 0.0f64;
        let mut y2 = 0.0f64;
        for (i, &xi) in x.iter().enumerate() {
            let yi = b0 * xi - a1 * y1 - a2 * y2;
            y2 = y1;
            y1 = yi;
            y[i] = yi;
        }
        std::mem::swap(&mut x, &mut y);
    }
    x
}

pub fn glottal(f0_curve: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0f64; f0_curve.len()];
    let mut phase = 0.0f64;
    let mut prev_floor = 0.0f64;
    let mut y1 = 0.0f64;
    for (i, &f0) in f0_curve.iter().enumerate() {
        phase += f0 / SR_F;
        let fl = phase.floor();
        let impulse = if fl > prev_floor { 1.0 } else { 0.0 };
        prev_floor = fl;
        let y = impulse + 0.97 * y1;
        y1 = y;
        out[i] = y;
    }
    out
}

pub fn hann_window(n: usize) -> Vec<f64> {
    if n <= 1 {
        return vec![1.0; n];
    }
    let denom = (n - 1) as f64;
    (0..n)
        .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f64 / denom).cos()))
        .collect()
}

pub fn male_speech(dur: f64, f0: f64, seed: u64) -> (Vec<f32>, Vec<usize>) {
    let mut rng = Rng::new(seed);
    let n = (SR_F * dur) as usize;
    let mut out = vec![0.0f64; n];
    let mut t = (0.30 * SR_F) as usize;
    let end_guard = (0.60 * SR_F) as usize;
    let mut onsets = Vec::new();
    let mut k = 0usize;

    while t + end_guard < n {
        let seg = (rng.uniform(0.25, 0.45) * SR_F) as usize;
        if t + seg >= n {
            break;
        }
        let mod_hz = rng.uniform(1.5, 3.0);
        let mod_ph = rng.uniform(0.0, 6.0);
        let contour: Vec<f64> = (0..seg)
            .map(|i| {
                let tt = i as f64 / SR_F;
                f0 * (1.0 + 0.12 * (2.0 * PI * mod_hz * tt + mod_ph).sin())
            })
            .collect();
        let v = resonate(&glottal(&contour), &MALE_VOWELS[k % 4]);
        let vmax = v.iter().fold(0.0f64, |m, &x| m.max(x.abs())) + 1e-9;
        let seg_dur = (seg.saturating_sub(1)) as f64 / SR_F;
        for (i, &vi) in v.iter().enumerate() {
            let tt = i as f64 / SR_F;
            let env = 1.0f64.min((tt / 0.02).min((seg_dur - tt).max(0.0) / 0.04));
            out[t + i] += (vi / vmax) * 0.35 * env;
        }
        onsets.push(t);
        t += seg;

        if k % 3 == 2 {
            let s = (0.12 * SR_F) as usize;
            if t + s < n {
                let noise: Vec<f64> = (0..s).map(|_| rng.normal()).collect();
                let filt = resonate(&noise, &[(6500.0, 1500.0)]);
                let fmax = filt.iter().fold(0.0f64, |m, &x| m.max(x.abs())) + 1e-9;
                let win = hann_window(s);
                for i in 0..s {
                    out[t + i] += (filt[i] / fmax) * 0.12 * win[i];
                }
                t += s;
            }
        }
        t += (rng.uniform(0.15, 0.40) * SR_F) as usize;
        k += 1;
    }

    let floor_amp = 10.0f64.powf(-66.0 / 20.0);
    for s in &mut out {
        *s += floor_amp * rng.normal();
    }
    (out.into_iter().map(|v| v as f32).collect(), onsets)
}

pub fn speech(f0: f64, fscale: f64, dur: f64, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let n = (SR_F * dur) as usize;
    let mut out = vec![0.0f64; n];
    let mut t = (0.30 * SR_F) as usize;
    let end_guard = (0.60 * SR_F) as usize;
    let mut k = 0usize;

    while t + end_guard < n {
        let seg = (rng.uniform(0.25, 0.45) * SR_F) as usize;
        if t + seg >= n {
            break;
        }
        let mod_hz = rng.uniform(1.5, 3.0);
        let mod_ph = rng.uniform(0.0, 6.0);
        let contour: Vec<f64> = (0..seg)
            .map(|i| {
                let tt = i as f64 / SR_F;
                f0 * (1.0 + 0.12 * (2.0 * PI * mod_hz * tt + mod_ph).sin())
            })
            .collect();
        let forms: Vec<(f64, f64)> = MALE_VOWELS[k % 4]
            .iter()
            .map(|&(fc, bw)| (fc * fscale, bw * fscale))
            .collect();
        let v = resonate(&glottal(&contour), &forms);
        let vmax = v.iter().fold(0.0f64, |m, &x| m.max(x.abs())) + 1e-9;
        let seg_dur = (seg.saturating_sub(1)) as f64 / SR_F;
        for (i, &vi) in v.iter().enumerate() {
            let tt = i as f64 / SR_F;
            let env = 1.0f64.min((tt / 0.02).min((seg_dur - tt).max(0.0) / 0.04));
            out[t + i] += (vi / vmax) * 0.30 * env;
        }
        t += seg + (rng.uniform(0.15, 0.40) * SR_F) as usize;
        k += 1;
    }

    let floor_amp = 10.0f64.powf(-62.0 / 20.0);
    for s in &mut out {
        *s += floor_amp * rng.normal();
    }
    out.into_iter().map(|v| v as f32).collect()
}

// --------------------------------------------------------------------------- Preset Maps & Engine Runner

pub fn params_map(pairs: &[(&str, f64)]) -> BTreeMap<String, f64> {
    pairs.iter().map(|&(k, v)| (k.to_string(), v)).collect()
}

pub fn with_overrides(
    mut base: BTreeMap<String, f64>,
    overrides: &[(&str, f64)],
) -> BTreeMap<String, f64> {
    for &(k, v) in overrides {
        base.insert(k.to_string(), v);
    }
    base
}

pub fn flat_params() -> BTreeMap<String, f64> {
    params_map(&[
        ("formant", 1.0),
        ("pitch_mode", 0.0),
        ("body", 0.0),
        ("eq_pres", 0.0),
        ("eq_sib", 0.0),
        ("eq_air", 0.0),
        ("comp", 0.0),
        ("gate", -90.0),
        ("wet", 1.0),
        ("auto_formant", 0.0),
        ("auto_gate", 0.0),
        ("auto_level", 0.0),
        ("intonation", 1.0),
        ("warp", 0.0),
        ("light", 0.0),
        ("breath", 0.0),
        ("fric", 1.0),
    ])
}

pub fn fem_preset(name: &str) -> BTreeMap<String, f64> {
    match name {
        "light" => params_map(&[
            ("pitch_mode", 2.0),
            ("formant", 1.13),
            ("target_hz", 165.0),
            ("max_st", 6.0),
            ("body", -2.0),
            ("eq_pres", 1.0),
            ("eq_sib", 0.0),
            ("eq_air", 1.0),
            ("comp", 0.25),
            ("intonation", 1.15),
            ("warp", 0.50),
            ("light", 0.25),
            ("breath", 0.25),
            ("fric", 1.00),
        ]),
        "medium" => params_map(&[
            ("pitch_mode", 2.0),
            ("formant", 1.19),
            ("target_hz", 185.0),
            ("max_st", 8.0),
            ("body", -3.0),
            ("eq_pres", 1.5),
            ("eq_sib", -0.5),
            ("eq_air", 1.5),
            ("comp", 0.28),
            ("intonation", 1.25),
            ("warp", 0.50),
            ("light", 0.30),
            ("breath", 0.30),
            ("fric", 1.00),
        ]),
        "strong" => params_map(&[
            ("pitch_mode", 2.0),
            ("formant", 1.25),
            ("target_hz", 205.0),
            ("max_st", 10.0),
            ("body", -4.0),
            ("eq_pres", 2.0),
            ("eq_sib", -1.0),
            ("eq_air", 2.0),
            ("comp", 0.32),
            ("intonation", 1.30),
            ("warp", 0.50),
            ("light", 0.35),
            ("breath", 0.40),
            ("fric", 1.03),
        ]),
        _ => panic!("unknown preset {name}"),
    }
}

pub fn masc_medium_params() -> BTreeMap<String, f64> {
    params_map(&[
        ("voice_mode", 1.0),
        ("pitch_mode", 2.0),
        ("auto_formant", 1.0),
        ("auto_gate", 1.0),
        ("auto_level", 1.0),
        ("formant", 0.81),
        ("target_hz", 110.0),
        ("max_st", 9.0),
        ("body", 3.0),
        ("eq_pres", 0.5),
        ("eq_sib", -1.5),
        ("eq_air", -2.0),
        ("comp", 0.30),
        ("intonation", 0.78),
        ("warp", 0.50),
        ("light", 0.35),
        ("breath", 0.00),
        ("fric", 0.91),
    ])
}

/// Runs the in-process C11 engine offline WITHOUT trimming initial latency (matches CLI `--offline`).
pub fn run_offline(
    input: &[f32],
    params: &BTreeMap<String, f64>,
    low_latency: bool,
    sched: &[ScheduledParam],
) -> (Vec<f32>, OfflineStats) {
    let req = OfflineProcessRequest {
        input_f32: input.to_vec(),
        low_latency,
        f0_init: 0.0,
        timbre_init: 0.0,
        h12_init: None,
        conf_init: 0.0,
        params: params.iter().map(|(k, &v)| (k.clone(), v)).collect(),
        rvc_voice: String::new(),
        rvc_voice2: String::new(),
        rvc_vec: String::new(),
        rvc_fcpe: String::new(),
        rvc_index: String::new(),
    };
    process_offline_f32_ex(&req, sched, false, None).expect("process_offline_f32_ex failed")
}

// --------------------------------------------------------------------------- Fast Radix-2 FFT & DSP Metrics

fn fft_in_place(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let sign = if inverse { 1.0 } else { -1.0 };
    let mut len = 2usize;
    while len <= n {
        let ang = sign * 2.0 * PI / (len as f64);
        let wlen_r = ang.cos();
        let wlen_i = ang.sin();
        let half = len >> 1;
        let mut i = 0usize;
        while i < n {
            let mut wr = 1.0;
            let mut wi = 0.0;
            for k in 0..half {
                let u_r = re[i + k];
                let u_i = im[i + k];
                let v_r = re[i + k + half] * wr - im[i + k + half] * wi;
                let v_i = re[i + k + half] * wi + im[i + k + half] * wr;
                re[i + k] = u_r + v_r;
                im[i + k] = u_i + v_i;
                re[i + k + half] = u_r - v_r;
                im[i + k + half] = u_i - v_i;
                let nwr = wr * wlen_r - wi * wlen_i;
                wi = wr * wlen_i + wi * wlen_r;
                wr = nwr;
            }
            i += len;
        }
        len <<= 1;
    }
    if inverse {
        let inv_n = 1.0 / (n as f64);
        for i in 0..n {
            re[i] *= inv_n;
            im[i] *= inv_n;
        }
    }
}

/// Returns `(power_spectrum[0..=n_fft/2], freq_step_hz)` for a real signal (zero-padded to power of 2).
pub fn rfft_power(sig: &[f64]) -> (Vec<f64>, f64) {
    let n_fft = sig.len().next_power_of_two().max(2);
    let mut re = vec![0.0f64; n_fft];
    let mut im = vec![0.0f64; n_fft];
    re[..sig.len()].copy_from_slice(sig);
    fft_in_place(&mut re, &mut im, false);
    let n_bins = n_fft / 2 + 1;
    let pwr: Vec<f64> = (0..n_bins).map(|k| re[k] * re[k] + im[k] * im[k]).collect();
    (pwr, SR_F / n_fft as f64)
}

/// FFT-accelerated exact YIN F0 estimator (identical math to `offline_test.py::yin_f0`, ~50× faster).
pub fn yin_f0(seg: &[f32]) -> f64 {
    let w = 1200usize;
    let maxlag = SR / 60; // 800
    if seg.len() < w + maxlag {
        return 0.0;
    }
    let n_fft = (w + maxlag).next_power_of_two();
    let mut a_re = vec![0.0f64; n_fft];
    let mut a_im = vec![0.0f64; n_fft];
    let mut b_re = vec![0.0f64; n_fft];
    let mut b_im = vec![0.0f64; n_fft];

    let mut pref_sq = vec![0.0f64; w + maxlag + 1];
    for i in 0..(w + maxlag) {
        let v = seg[i] as f64;
        pref_sq[i + 1] = pref_sq[i] + v * v;
        b_re[i] = v;
        if i < w {
            a_re[i] = v;
        }
    }
    fft_in_place(&mut a_re, &mut a_im, false);
    fft_in_place(&mut b_re, &mut b_im, false);
    // Cross-correlation: IFFT(conj(FFT(a)) * FFT(b))[lag] = sum_{i=0..W-1} a[i] * b[i + lag]
    let mut c_re = vec![0.0f64; n_fft];
    let mut c_im = vec![0.0f64; n_fft];
    for k in 0..n_fft {
        c_re[k] = a_re[k] * b_re[k] + a_im[k] * b_im[k];
        c_im[k] = a_re[k] * b_im[k] - a_im[k] * b_re[k];
    }
    fft_in_place(&mut c_re, &mut c_im, true);

    let e0 = pref_sq[w];
    let mut cm = vec![0.0f64; maxlag - 1];
    let mut cum = 0.0f64;
    for lag in 1..maxlag {
        let e_lag = pref_sq[lag + w] - pref_sq[lag];
        let d = (e0 + e_lag - 2.0 * c_re[lag]).max(0.0);
        cum += d;
        cm[lag - 1] = if cum > 0.0 { d * (lag as f64) / cum } else { 1.0 };
    }
    let lo = SR / 550; // 87
    let mut t = match cm.iter().enumerate().skip(lo).find(|&(_, &v)| v < 0.15) {
        Some((idx, _)) => idx,
        None => return 0.0,
    };
    while t + 1 < cm.len() && cm[t + 1] < cm[t] {
        t += 1;
    }
    SR_F / (t as f64 + 1.0)
}

pub fn median_f0(y: &[f32], onsets: &[usize], lat: usize) -> f64 {
    let mut vals = Vec::new();
    let off = (0.08 * SR_F) as usize;
    for &o in onsets.iter().skip(3) {
        let s = o + lat + off;
        if s + 4000 < y.len() {
            let f = yin_f0(&y[s..s + 4000]);
            if f > 0.0 {
                vals.push(f);
            }
        }
    }
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let m = vals.len() / 2;
    if vals.len() % 2 == 1 {
        vals[m]
    } else {
        0.5 * (vals[m - 1] + vals[m])
    }
}

pub fn rms(sig: &[f32]) -> f64 {
    if sig.is_empty() {
        return 0.0;
    }
    let sum: f64 = sig.iter().map(|&v| (v as f64) * (v as f64)).sum();
    (sum / sig.len() as f64).sqrt()
}

pub fn corrcoef(a: &[f32], b: &[f32]) -> f64 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }
    let nf = n as f64;
    let ma: f64 = a[..n].iter().map(|&x| x as f64).sum::<f64>() / nf;
    let mb: f64 = b[..n].iter().map(|&x| x as f64).sum::<f64>() / nf;
    let mut num = 0.0;
    let mut da = 0.0;
    let mut db = 0.0;
    for i in 0..n {
        let xa = a[i] as f64 - ma;
        let xb = b[i] as f64 - mb;
        num += xa * xb;
        da += xa * xa;
        db += xb * xb;
    }
    if da <= 0.0 || db <= 0.0 {
        0.0
    } else {
        num / (da.sqrt() * db.sqrt())
    }
}

pub fn ac_rms(sig: &[f32]) -> f64 {
    let d: Vec<f64> = sig.iter().map(|&v| v as f64).collect();
    let (pwr, df) = rfft_power(&d);
    let s: f64 = pwr
        .iter()
        .enumerate()
        .filter(|&(k, _)| k as f64 * df >= 100.0)
        .map(|(_, &p)| p)
        .sum();
    s.sqrt()
}

pub fn spectral_centroid(sig: &[f32]) -> f64 {
    let slice = &sig[SR / 2..3 * SR / 2];
    let d: Vec<f64> = slice.iter().map(|&v| v as f64).collect();
    let (pwr, df) = rfft_power(&d);
    let mut num = 0.0;
    let mut den = 0.0;
    for (k, &p) in pwr.iter().enumerate() {
        let f = k as f64 * df;
        if (2000.0..=12000.0).contains(&f) {
            num += f * p;
            den += p;
        }
    }
    num / (den + 1e-12)
}

pub fn max_zero_run(sig: &[f32], thresh: f32) -> usize {
    let mut best = 0usize;
    let mut cur = 0usize;
    for &v in sig {
        if v.abs() < thresh {
            cur += 1;
            if cur > best {
                best = cur;
            }
        } else {
            cur = 0;
        }
    }
    best
}

pub fn median_f64(mut vals: Vec<f64>) -> f64 {
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let m = vals.len() / 2;
    if vals.len() % 2 == 1 {
        vals[m]
    } else {
        0.5 * (vals[m - 1] + vals[m])
    }
}

// --------------------------------------------------------------------------- Minimal ONNX Protobuf Builder (Opset 13)

fn pb_varint(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            out.push(b | 0x80);
        } else {
            out.push(b);
            return out;
        }
    }
}

fn pb_f_var(field: u32, v: u64) -> Vec<u8> {
    let mut out = pb_varint((field as u64) << 3);
    out.extend(pb_varint(v));
    out
}

fn pb_f_bytes(field: u32, b: &[u8]) -> Vec<u8> {
    let mut out = pb_varint(((field as u64) << 3) | 2);
    out.extend(pb_varint(b.len() as u64));
    out.extend_from_slice(b);
    out
}

enum OnnxDim<'a> {
    Val(i64),
    Param(&'a str),
}

fn pb_vi(name: &str, elem_type: u64, dims: &[OnnxDim<'_>]) -> Vec<u8> {
    let mut sh = Vec::new();
    for d in dims {
        let dim_msg = match d {
            OnnxDim::Val(v) => pb_f_var(1, *v as u64),
            OnnxDim::Param(s) => pb_f_bytes(2, s.as_bytes()),
        };
        sh.extend(pb_f_bytes(1, &dim_msg));
    }
    let mut tt = pb_f_var(1, elem_type);
    tt.extend(pb_f_bytes(2, &sh));
    let mut out = pb_f_bytes(1, name.as_bytes());
    out.extend(pb_f_bytes(2, &pb_f_bytes(1, &tt)));
    out
}

fn pb_tensor_i64(name: &str, vals: &[i64]) -> Vec<u8> {
    let mut out = pb_f_var(1, vals.len() as u64);
    out.extend(pb_f_var(2, 7)); // INT64
    for &v in vals {
        out.extend(pb_f_var(7, v as u64));
    }
    out.extend(pb_f_bytes(8, name.as_bytes()));
    out
}

fn pb_attr_ints(name: &str, vals: &[i64]) -> Vec<u8> {
    let mut out = pb_f_bytes(1, name.as_bytes());
    for &v in vals {
        out.extend(pb_f_var(8, v as u64));
    }
    out.extend(pb_f_var(20, 7)); // INTS
    out
}

fn pb_node(ins: &[&str], outs: &[&str], op: &str, attrs: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for &x in ins {
        out.extend(pb_f_bytes(1, x.as_bytes()));
    }
    for &x in outs {
        out.extend(pb_f_bytes(2, x.as_bytes()));
    }
    out.extend(pb_f_bytes(4, op.as_bytes()));
    for a in attrs {
        out.extend(pb_f_bytes(5, a));
    }
    out
}

fn pb_model(graph: &[u8]) -> Vec<u8> {
    let mut opset = pb_f_bytes(1, b"");
    opset.extend(pb_f_var(2, 13));
    let mut out = pb_f_var(1, 7); // ir_version = 7
    out.extend(pb_f_bytes(7, graph));
    out.extend(pb_f_bytes(8, &opset));
    out
}

pub fn build_synth_vec_onnx() -> Vec<u8> {
    let mut g = Vec::new();
    g.extend(pb_f_bytes(
        1,
        &pb_node(
            &["source"],
            &["pooled"],
            "AveragePool",
            &[
                pb_attr_ints("kernel_shape", &[320]),
                pb_attr_ints("strides", &[320]),
            ],
        ),
    ));
    g.extend(pb_f_bytes(
        1,
        &pb_node(
            &["pooled"],
            &["feats"],
            "Transpose",
            &[pb_attr_ints("perm", &[0, 2, 1])],
        ),
    ));
    g.extend(pb_f_bytes(2, b"synth_vec"));
    g.extend(pb_f_bytes(
        11,
        &pb_vi("source", 1, &[OnnxDim::Val(1), OnnxDim::Val(1), OnnxDim::Param("N")]),
    ));
    g.extend(pb_f_bytes(
        12,
        &pb_vi("feats", 1, &[OnnxDim::Val(1), OnnxDim::Param("T"), OnnxDim::Val(1)]),
    ));
    pb_model(&g)
}

pub fn build_synth_voice_onnx() -> Vec<u8> {
    let mut g = Vec::new();
    g.extend(pb_f_bytes(
        1,
        &pb_node(&["phone", "reps"], &["tiled"], "Tile", &[]),
    ));
    g.extend(pb_f_bytes(
        1,
        &pb_node(&["tiled", "out_sh"], &["audio"], "Reshape", &[]),
    ));
    g.extend(pb_f_bytes(2, b"synth_rvc"));
    g.extend(pb_f_bytes(5, &pb_tensor_i64("reps", &[1, 1, 480])));
    g.extend(pb_f_bytes(5, &pb_tensor_i64("out_sh", &[1, 1, -1])));
    g.extend(pb_f_bytes(
        11,
        &pb_vi("phone", 1, &[OnnxDim::Val(1), OnnxDim::Param("T"), OnnxDim::Val(1)]),
    ));
    g.extend(pb_f_bytes(
        11,
        &pb_vi("phone_lengths", 7, &[OnnxDim::Val(1)]),
    ));
    g.extend(pb_f_bytes(
        11,
        &pb_vi("pitch", 7, &[OnnxDim::Val(1), OnnxDim::Param("T")]),
    ));
    g.extend(pb_f_bytes(
        11,
        &pb_vi("pitchf", 1, &[OnnxDim::Val(1), OnnxDim::Param("T")]),
    ));
    g.extend(pb_f_bytes(11, &pb_vi("ds", 7, &[OnnxDim::Val(1)])));
    g.extend(pb_f_bytes(
        12,
        &pb_vi("audio", 1, &[OnnxDim::Val(1), OnnxDim::Val(1), OnnxDim::Param("S")]),
    ));
    pb_model(&g)
}

// --------------------------------------------------------------------------- Paths, ORT Lookup, TempDir RAII

pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

pub fn read_cargo_version() -> String {
    let txt = fs::read_to_string(repo_root().join("Cargo.toml")).expect("read Cargo.toml");
    for line in txt.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("version") {
            let rest = rest.trim_start();
            if let Some(rest) = rest.strip_prefix('=') {
                let rest = rest.trim();
                if let Some(ver) = rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                    return ver.to_string();
                }
            }
        }
    }
    panic!("version missing in Cargo.toml");
}

pub fn find_ort_lib() -> Option<PathBuf> {
    if let Ok(env_p) = std::env::var("N3K0_ORT_LIB") {
        let p = PathBuf::from(env_p.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    let root = repo_root();
    let cands: Vec<PathBuf> = if cfg!(windows) {
        vec![root.join("ort").join("onnxruntime.dll"), root.join("onnxruntime.dll")]
    } else {
        vec![
            root.join("ort").join("libonnxruntime.so.1"),
            root.join("ort").join("libonnxruntime.so"),
            PathBuf::from("/usr/lib/libonnxruntime.so.1"),
            PathBuf::from("/usr/lib64/libonnxruntime.so.1"),
        ]
    };
    cands.into_iter().find(|c| c.is_file())
}

pub fn require_or_skip_ort() -> Option<PathBuf> {
    static INIT: Once = Once::new();
    let lib = find_ort_lib();
    if let Some(ref p) = lib {
        INIT.call_once(|| {
            if let Some(s) = p.to_str() {
                set_ort_lib_hint(s);
            }
        });
        return lib;
    }
    if std::env::var("N3K0_REQUIRE_ORT").as_deref() == Ok("1") {
        panic!("N3K0_REQUIRE_ORT=1 but no local ONNX Runtime shared library was found");
    }
    None
}

pub fn find_workspace_bin(name: &str) -> Option<PathBuf> {
    let fname = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let root = repo_root();
    let mut cands = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(deps_dir) = exe.parent() {
            if let Some(profile_dir) = deps_dir.parent() {
                cands.push(profile_dir.join(&fname));
            }
        }
    }
    cands.push(root.join("target").join("debug").join(&fname));
    cands.push(root.join("target").join("release").join(&fname));
    cands.push(root.join(&fname));
    cands.into_iter().find(|p| p.is_file())
}

pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(prefix: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("n3k0-test-{prefix}-{pid}-{id}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
