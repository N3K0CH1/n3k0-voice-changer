//! Speaker-adaptation checks: timbre & pitch tracking across voices, falsetto immunity,
//! sustained vowel bias resistance, 1-octave speaker swap, and masculine mode calibration.

use std::f64::consts::PI;

use crate::common::*;

fn adapt_medium() -> std::collections::BTreeMap<String, f64> {
    with_overrides(
        fem_preset("medium"),
        &[("auto_formant", 1.0), ("auto_gate", 1.0), ("auto_level", 1.0)],
    )
}

#[test]
fn adapt_male_and_female_timbre_ratio() {
    let med = adapt_medium();
    let (ym, im) = run_offline(&speech(105.0, 1.0, 12.0, 3), &med, false, &[]);
    let (yf, iff) = run_offline(&speech(205.0, 1.17, 12.0, 3), &med, false, &[]);

    assert!(ym.iter().all(|v| v.is_finite()) && yf.iter().all(|v| v.is_finite()));
    assert_eq!(im.underflows_dry, 0);
    assert_eq!(im.ps_underflows, 0);
    assert_eq!(iff.underflows_dry, 0);
    assert_eq!(iff.ps_underflows, 0);

    let ratio = iff.timbre / im.timbre;
    assert!(
        (ratio - 1.17).abs() < 0.08,
        "female/male timbre ratio {ratio:.3} outside 1.17 +- 0.08 (male={}, female={})",
        im.timbre,
        iff.timbre
    );
    assert!(
        iff.formant < im.formant,
        "female formant {:.3} should be < male formant {:.3}",
        iff.formant,
        im.formant
    );
    assert!(
        iff.shift_st < 0.5,
        "female speaker shift {:.2} st should be < 0.5 st",
        iff.shift_st
    );
}

#[test]
fn adapt_deep_male_90hz() {
    let (y, st) = run_offline(&speech(90.0, 0.92, 12.0, 3), &adapt_medium(), false, &[]);
    assert!(y.iter().all(|v| v.is_finite()));
    assert_eq!(st.underflows_dry, 0);
    assert_eq!(st.ps_underflows, 0);
    assert!(st.f0_est > 70.0 && st.f0_est < 120.0, "unexpected deep male f0_est {:.1}", st.f0_est);
}

#[test]
fn adapt_high_female_255hz_regression() {
    let (_yh, ih) = run_offline(&speech(255.0, 1.17, 12.0, 3), &adapt_medium(), false, &[]);
    assert!(
        ih.timbre > 1350.0,
        "high female 255 Hz timbre collapsed to {:.1} Hz (expected > 1350)",
        ih.timbre
    );
    assert!(
        ih.formant < 1.10,
        "high female 255 Hz formant {:.3} >= 1.10",
        ih.formant
    );
}

#[test]
fn adapt_sustained_u_vowel_drift() {
    let med = adapt_medium();
    let base_sp = speech(105.0, 1.0, 6.0, 7);
    let mut rng = Rng::new(11);
    let n_u = SR * 4;
    let contour: Vec<f64> = (0..n_u)
        .map(|i| 105.0 * (1.0 + 0.04 * (2.0 * PI * 2.0 * i as f64 / SR_F).sin()))
        .collect();
    let raw_u = resonate(&glottal(&contour), &MALE_VOWELS[2]);
    let umax = raw_u.iter().fold(0.0f64, |m, &v| m.max(v.abs())) + 1e-9;
    let floor = 10.0f64.powf(-62.0 / 20.0);
    let u_wav: Vec<f32> = raw_u
        .iter()
        .map(|&v| (v / umax * 0.3 + floor * rng.normal()) as f32)
        .collect();

    let mut combined = base_sp.clone();
    combined.extend_from_slice(&u_wav);

    let (_, ib) = run_offline(&base_sp, &med, false, &[]);
    let (_, iu) = run_offline(&combined, &med, false, &[]);
    let drift_pct = 100.0 * (iu.timbre - ib.timbre).abs() / ib.timbre;
    assert!(
        drift_pct < 4.0,
        "sustained /u/ drifted timbre by {drift_pct:.2}% (base={}, after={})",
        ib.timbre,
        iu.timbre
    );
    assert_eq!(iu.spk_sw, 0, "sustained /u/ falsely triggered speaker swap");
}

#[test]
fn adapt_falsetto_burst_immunity() {
    let mut x = speech(105.0, 1.0, 5.0, 5);
    x.extend_from_slice(&speech(220.0, 1.0, 1.2, 9));
    x.extend_from_slice(&speech(105.0, 1.0, 4.0, 13));
    let (_, ifal) = run_offline(&x, &adapt_medium(), false, &[]);
    assert_eq!(ifal.spk_sw, 0, "falsetto burst falsely reset speaker profile");
    assert!(
        ifal.f0_est < 130.0,
        "falsetto burst pulled f0_est to {:.1} Hz",
        ifal.f0_est
    );
}

#[test]
fn adapt_speaker_swap_male_to_female() {
    let mut x = speech(105.0, 1.0, 6.0, 21);
    x.extend_from_slice(&speech(210.0, 1.17, 6.0, 22));
    let (_, isw) = run_offline(&x, &adapt_medium(), false, &[]);
    assert!(isw.spk_sw >= 1, "M->F 1-octave swap was not detected (spk_sw={})", isw.spk_sw);
    assert!(isw.f0_est > 180.0, "post-swap f0_est {:.1} Hz <= 180", isw.f0_est);
    assert!(isw.formant < 1.10, "post-swap formant {:.3} >= 1.10", isw.formant);
}

#[test]
fn adapt_masculine_mode_female_vs_male() {
    let masc = masc_medium_params();
    let (ymf, imf) = run_offline(&speech(205.0, 1.17, 12.0, 3), &masc, false, &[]);
    let (ymm, imm) = run_offline(&speech(105.0, 1.0, 12.0, 3), &masc, false, &[]);

    assert!(ymf.iter().all(|v| v.is_finite()) && ymm.iter().all(|v| v.is_finite()));
    assert_eq!(imf.underflows_dry, 0);
    assert_eq!(imf.ps_underflows, 0);
    assert_eq!(imm.underflows_dry, 0);
    assert_eq!(imm.ps_underflows, 0);

    assert!(imf.shift_st < -6.0, "masc female shift {:.2} st >= -6.0", imf.shift_st);
    assert!(imf.formant < 0.86, "masc female formant {:.3} >= 0.86", imf.formant);
    assert!(imm.shift_st > -0.5, "masc male shift {:.2} st <= -0.5", imm.shift_st);
    assert!(
        imm.formant > imf.formant + 0.08,
        "masc male formant {:.3} should exceed female {:.3} + 0.08",
        imm.formant,
        imf.formant
    );
}
