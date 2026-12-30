//! Offline verification of the C11 DSP engine (alignment, pitch, formants, gate, dropouts).
//! Runs every scenario directly in-process in parallel across all CPU cores.

use std::f64::consts::PI;

use n3k0_studio::engine_ffi::ScheduledParam;

use crate::common::*;

fn check_transparency(is_speech: bool, low_latency: bool) {
    let mut rng = Rng::new(if is_speech { 101 } else { 202 } + if low_latency { 10 } else { 0 });
    let noise: Vec<f32> = (0..SR * 4).map(|_| (0.1 * rng.normal()) as f32).collect();
    let params = if is_speech {
        with_overrides(flat_params(), &[("pitch_mode", 1.0), ("pitch_st", 0.0)])
    } else {
        flat_params()
    };
    let (y, st) = run_offline(&noise, &params, low_latency, &[]);
    let lat = st.initial_latency_samples as usize;
    let lat_ms = lat as f64 * 1000.0 / SR_F;
    let a = &noise[SR..3 * SR];
    let b = &y[SR + lat..3 * SR + lat];
    let c = corrcoef(a, b);

    let win = hann_window(a.len());
    let aw: Vec<f64> = a.iter().zip(win.iter()).map(|(&x, &w)| x as f64 * w).collect();
    let bw: Vec<f64> = b.iter().zip(win.iter()).map(|(&x, &w)| x as f64 * w).collect();
    let (pa, df) = rfft_power(&aw);
    let (pb, _) = rfft_power(&bw);

    let bands = [(100.0, 1000.0), (1000.0, 4000.0), (4000.0, 6000.0), (6000.0, 12000.0)];
    for (lo, hi) in bands {
        let mut sa = 0.0;
        let mut sb = 0.0;
        for (k, (&va, &vb)) in pa.iter().zip(pb.iter()).enumerate() {
            let f = k as f64 * df;
            if f >= lo && f < hi {
                sa += va;
                sb += vb;
            }
        }
        let gain_db = 10.0 * (sb / sa.max(1e-24)).log10();
        assert!(
            gain_db.abs() < 1.5,
            "transparency band [{lo},{hi}] Hz gain {gain_db:.2} dB exceeded +-1.5 dB (speech={is_speech}, ll={low_latency})"
        );
    }

    assert_eq!(st.underflows_dry, 0, "dry underflows > 0");
    assert_eq!(st.ps_underflows, 0, "psola underflows > 0");
    assert!(lat_ms + 16.0 <= 150.0, "end-to-end latency {:.1} ms > 150 ms", lat_ms + 16.0);
    if is_speech {
        assert_eq!(st.backend, 1, "expected PSOLA backend (1)");
        assert!(lat_ms + 16.0 <= 125.0, "PSOLA end-to-end latency {:.1} ms > 125 ms", lat_ms + 16.0);
    } else {
        assert_eq!(st.backend, 0, "expected cepstral backend (0)");
        assert!(c > 0.95, "singing/CEP correlation {c:.4} <= 0.95");
        assert!(lat_ms + 16.0 <= 60.0, "CEP end-to-end latency {:.1} ms > 60 ms", lat_ms + 16.0);
    }
}

#[test]
fn transparency_singing_cep_ll0() {
    check_transparency(false, false);
}

#[test]
fn transparency_singing_cep_ll1() {
    check_transparency(false, true);
}

#[test]
fn transparency_speech_psola_ll0() {
    check_transparency(true, false);
}

#[test]
fn transparency_speech_psola_ll1() {
    check_transparency(true, true);
}

fn check_preset(name: &str) {
    let (x, onsets) = male_speech(8.0, 112.0, 1);
    let sets = fem_preset(name);
    let target_hz = sets["target_hz"];
    let (y, st) = run_offline(&x, &sets, false, &[]);
    let f0_out = median_f0(&y, &onsets, st.initial_latency_samples as usize);
    let peak = y.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
    let peak_cap = 10.0f32.powf(-0.5 / 20.0) + 1e-4;

    assert_eq!(st.underflows_dry, 0, "[{name}] dry underflows");
    assert_eq!(st.ps_underflows, 0, "[{name}] psola underflows");
    assert_eq!(st.backend, 1, "[{name}] expected PSOLA backend");
    let err_st = (12.0 * (f0_out / target_hz).log2()).abs();
    assert!(
        err_st < 1.0,
        "[{name}] output F0 {f0_out:.1} Hz drifted {err_st:.2} st from target {target_hz:.1} Hz"
    );
    assert!(peak <= peak_cap, "[{name}] peak {peak:.4} exceeded -0.5 dBFS ceiling");
}

#[test]
fn preset_light_on_male_speech() {
    check_preset("light");
}

#[test]
fn preset_medium_on_male_speech() {
    check_preset("medium");
}

#[test]
fn preset_strong_on_male_speech() {
    check_preset("strong");
}

#[test]
fn fixed_plus5_semitones() {
    let (x, onsets) = male_speech(8.0, 112.0, 1);
    let sets = with_overrides(
        fem_preset("medium"),
        &[("pitch_mode", 1.0), ("pitch_st", 5.0), ("intonation", 1.0)],
    );
    let (y, st) = run_offline(&x, &sets, false, &[]);
    let f_in = median_f0(&x, &onsets, 0);
    let f_fix = median_f0(&y, &onsets, st.initial_latency_samples as usize);
    let expected = f_in * 2.0f64.powf(5.0 / 12.0);
    let err_st = (12.0 * (f_fix / expected).log2()).abs();
    assert!(
        err_st < 0.5,
        "fixed +5 st output {f_fix:.1} Hz vs expected {expected:.1} Hz (err {err_st:.2} st)"
    );
}

#[test]
fn deep_78hz_voice_psola_budget() {
    let (xd, _od) = male_speech(6.0, 78.0, 11);
    let sets = with_overrides(fem_preset("strong"), &[("pitch_mode", 1.0), ("pitch_st", 10.0)]);
    for ll in [false, true] {
        let (_y, st) = run_offline(&xd, &sets, ll, &[]);
        assert_eq!(st.ps_underflows, 0, "deep 78 Hz voice ll={ll} had PSOLA underflows");
    }
}

#[test]
fn midstream_backend_switching() {
    let (x, _) = male_speech(8.0, 112.0, 1);
    let sets = with_overrides(fem_preset("medium"), &[("pitch_mode", 1.0), ("pitch_st", 6.0)]);
    let sched = [
        ScheduledParam { at_sec: 2.0, key: "pitch_mode".into(), val: 0.0 },
        ScheduledParam { at_sec: 4.5, key: "pitch_mode".into(), val: 2.0 },
        ScheduledParam { at_sec: 6.5, key: "pitch_mode".into(), val: 0.0 },
    ];
    let (y, st) = run_offline(&x, &sets, false, &sched);
    assert_eq!(st.backend, 0, "final backend should be cepstral (0)");
    assert!(y.iter().all(|v| v.is_finite()), "NaN/Inf in backend-switch output");
    assert!(st.latencies_count >= 2, "expected >= 2 distinct latencies seen, got {}", st.latencies_count);
    assert_eq!(st.underflows_dry, 0);
    assert_eq!(st.ps_underflows, 0);
}

#[test]
fn cola_rms_pin_and_sinc_tier3() {
    let (x, _) = male_speech(8.0, 112.0, 1);
    let cola_sets = with_overrides(
        flat_params(),
        &[
            ("pitch_mode", 1.0),
            ("pitch_st", 6.0),
            ("formant", 1.19),
            ("auto_formant", 0.0),
            ("auto_level", 0.0),
            ("comp", 0.0),
            ("intonation", 1.0),
        ],
    );
    let (yc, stc) = run_offline(&x, &cola_sets, false, &[]);
    let latc = stc.initial_latency_samples as usize;
    let a_c = &x[SR / 2..(3.5 * SR_F) as usize];
    let b_c = &yc[SR / 2 + latc..(3.5 * SR_F) as usize + latc];
    let rms_ratio = rms(b_c) / (rms(a_c) + 1e-12);
    assert!(
        (0.74..=0.90).contains(&rms_ratio),
        "COLA +6 st F=1.19 RMS ratio {rms_ratio:.3} outside 0.74..=0.90"
    );
    assert_eq!(stc.ps_underflows, 0);

    let (y4, st4) = run_offline(&x, &with_overrides(cola_sets, &[("formant", 1.40)]), false, &[]);
    let peak4 = y4.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
    let peak_cap = 10.0f32.powf(-0.5 / 20.0) + 1e-4;
    assert!(y4.iter().all(|v| v.is_finite()), "tier 3 F=1.40 produced non-finite samples");
    assert!(peak4 > 0.05 && peak4 <= peak_cap, "tier 3 F=1.40 peak {peak4:.3} out of range");
    assert_eq!(st4.ps_underflows, 0);
}

#[test]
fn masculine_downward_shift() {
    let (xf, of) = male_speech(6.0, 210.0, 19);
    let sets = with_overrides(
        flat_params(),
        &[
            ("voice_mode", 1.0),
            ("pitch_mode", 1.0),
            ("pitch_st", -9.0),
            ("formant", 0.81),
            ("warp", 0.5),
            ("light", 0.35),
            ("body", 3.0),
            ("fric", 0.91),
        ],
    );
    let (ym, st) = run_offline(&xf, &sets, false, &[]);
    let f_in = median_f0(&xf, &of, 0);
    let f_out = median_f0(&ym, &of, st.initial_latency_samples as usize);
    let expected = f_in * 2.0f64.powf(-9.0 / 12.0);
    assert!(ym.iter().all(|v| v.is_finite()));
    assert_eq!(st.underflows_dry, 0);
    assert_eq!(st.ps_underflows, 0);
    let err_st = (12.0 * (f_out / expected).log2()).abs();
    assert!(
        err_st < 1.0,
        "masculine -9 st output {f_out:.1} Hz vs expected {expected:.1} Hz (err {err_st:.2} st)"
    );
}

#[test]
fn gate_lookahead_speech_and_cepstral_plus_soprano() {
    let (x, onsets) = male_speech(8.0, 112.0, 1);
    let win15 = (0.015 * SR_F) as usize;

    // Speech gate lookahead
    let (y, st) = run_offline(&x, &with_overrides(flat_params(), &[("gate", -50.0)]), false, &[]);
    let lat = st.initial_latency_samples as usize;
    let ratios: Vec<f64> = onsets
        .iter()
        .skip(1)
        .filter(|&&o| o + lat + win15 <= y.len())
        .map(|&o| rms(&y[o + lat..o + lat + win15]) / (rms(&x[o..o + win15]) + 1e-12))
        .collect();
    let sil = &y[lat + (0.05 * SR_F) as usize..lat + (0.25 * SR_F) as usize];
    let sil_db = 20.0 * (rms(sil) + 1e-12).log10();
    assert!(median_f64(ratios) > 0.7, "speech gate onset clipped");
    assert!(sil_db < -80.0, "silence level {sil_db:.1} dBFS >= -80 dBFS");

    // Cepstral gate lookahead + 520 Hz soprano stability
    let (ycg, stcg) = run_offline(
        &x,
        &with_overrides(flat_params(), &[("pitch_mode", 0.0), ("formant", 1.19), ("gate", -50.0)]),
        false,
        &[],
    );
    let lat_cg = stcg.initial_latency_samples as usize;
    let ratios_cg: Vec<f64> = onsets
        .iter()
        .skip(1)
        .filter(|&&o| o + lat_cg + win15 <= ycg.len())
        .map(|&o| rms(&ycg[o + lat_cg..o + lat_cg + win15]) / (rms(&x[o..o + win15]) + 1e-12))
        .collect();
    assert!(median_f64(ratios_cg) > 0.7, "cepstral gate onset clipped");

    let (xsop, _) = male_speech(2.5, 520.0, 29);
    let (ysop, stsop) = run_offline(
        &xsop,
        &with_overrides(
            flat_params(),
            &[
                ("pitch_mode", 0.0),
                ("formant", 1.19),
                ("warp", 0.5),
                ("light", 0.3),
                ("breath", 0.3),
            ],
        ),
        false,
        &[],
    );
    let sop_lat = stsop.initial_latency_samples as usize;
    assert!(ysop.iter().all(|v| v.is_finite()), "520 Hz soprano produced NaN/Inf");
    let sop_db = 20.0
        * ((ac_rms(&ysop[SR / 2 + sop_lat..2 * SR + sop_lat]) + 1e-9)
            / (ac_rms(&xsop[SR / 2..2 * SR]) + 1e-9))
            .log10();
    assert!(sop_db.abs() < 6.0, "520 Hz soprano AC gain drift {sop_db:+.1} dB >= 6 dB");
}

#[test]
fn mains_60hz_hum_rejection() {
    let (xf, _) = male_speech(6.0, 215.0, 31);
    let xf_hum: Vec<f32> = xf
        .iter()
        .enumerate()
        .map(|(i, &s)| s + (0.08 * (2.0 * PI * 60.0 * i as f64 / SR_F).sin()) as f32)
        .collect();
    let (_y, st) = run_offline(&xf_hum, &fem_preset("medium"), false, &[]);
    assert!(st.f0_est > 180.0, "60 Hz hum pulled f0_est down to {:.1} Hz", st.f0_est);
    assert!(st.shift_st < 0.5, "60 Hz hum caused spurious shift {:.2} st", st.shift_st);
}

#[test]
fn source_filter_voiced_and_sibilant_lift() {
    let (x, _) = male_speech(8.0, 112.0, 1);
    let (_y_sf, st_sf) = run_offline(&x, &fem_preset("medium"), false, &[]);
    assert!(st_sf.sf_voiced > 0.2, "sf_voiced {:.3} <= 0.2", st_sf.sf_voiced);

    let mut rng = Rng::new(77);
    let raw: Vec<f64> = (0..SR * 2).map(|_| rng.normal()).collect();
    let filt = resonate(&raw, &[(5500.0, 1400.0)]);
    let fmax = filt.iter().fold(0.0f64, |m, &v| m.max(v.abs())) + 1e-9;
    let sib: Vec<f32> = filt.iter().map(|&v| (v / fmax * 0.2) as f32).collect();

    let (y_s0, _) = run_offline(&sib, &with_overrides(flat_params(), &[("fric", 1.0)]), false, &[]);
    let (y_s1, st_s1) =
        run_offline(&sib, &with_overrides(flat_params(), &[("fric", 1.15)]), false, &[]);
    let c0 = spectral_centroid(&y_s0);
    let c1 = spectral_centroid(&y_s1);
    assert!(st_s1.sf_fric > 0.5, "sf_fric {:.3} <= 0.5", st_s1.sf_fric);
    assert!(
        c1 > c0 + 250.0,
        "sibilant centroid shift too small: {c0:.0} -> {c1:.0} Hz"
    );
}

#[test]
fn dry_mix_respects_noise_gate_while_bypass_passes_raw() {
    let mut rng = Rng::new(404);
    // Steady -55 dBFS background noise floor, well below a -35 dB noise gate
    let noise: Vec<f32> = (0..SR * 2).map(|_| (0.0018 * rng.normal()) as f32).collect();
    let in_db = 20.0 * (rms(&noise[SR / 2..3 * SR / 2]) + 1e-12).log10();
    assert!(in_db > -60.0 && in_db < -50.0, "unexpected input noise floor {in_db:.1} dBFS");

    // wet=0.0 with closed gate must remain gated silent (no dry noise leak!)
    let (y0, st0) = run_offline(
        &noise,
        &with_overrides(flat_params(), &[("wet", 0.0), ("gate", -35.0), ("bypass", 0.0)]),
        false,
        &[],
    );
    let lat0 = st0.initial_latency_samples as usize;
    let y0_db = 20.0 * (rms(&y0[SR / 2 + lat0..3 * SR / 2 + lat0]) + 1e-12).log10();
    assert!(
        y0_db < -75.0,
        "wet=0.0 leaked ungated dry noise: {y0_db:.1} dBFS (input {in_db:.1} dBFS)"
    );

    // wet=0.5 with closed gate must also remain gated silent
    let (y5, st5) = run_offline(
        &noise,
        &with_overrides(flat_params(), &[("wet", 0.5), ("gate", -35.0), ("bypass", 0.0)]),
        false,
        &[],
    );
    let lat5 = st5.initial_latency_samples as usize;
    let y5_db = 20.0 * (rms(&y5[SR / 2 + lat5..3 * SR / 2 + lat5]) + 1e-12).log10();
    assert!(
        y5_db < -75.0,
        "wet=0.5 leaked ungated dry noise: {y5_db:.1} dBFS (input {in_db:.1} dBFS)"
    );

    // A/B bypass=1.0 must still pass the raw ungated dry signal cleanly
    let (yb, stb) = run_offline(
        &noise,
        &with_overrides(flat_params(), &[("wet", 0.0), ("gate", -35.0), ("bypass", 1.0)]),
        false,
        &[],
    );
    let latb = stb.initial_latency_samples as usize;
    let yb_db = 20.0 * (rms(&yb[SR / 2 + latb..3 * SR / 2 + latb]) + 1e-12).log10();
    assert!(
        (yb_db - in_db).abs() < 3.0,
        "A/B bypass attenuated raw dry audio: {yb_db:.1} dBFS vs input {in_db:.1} dBFS"
    );
}
