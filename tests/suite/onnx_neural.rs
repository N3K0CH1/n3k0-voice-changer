//! Mid-stream mode switching & ONNX Runtime neural tests (Bark/VoiceMode, FlashSR, GTCRN
//! toggle + async-load zero-gap, and synthetic RVC v2 ONNX runtime load + infer).
//! All execute directly in-process via `n3k0_studio::engine_ffi` on both Linux and Windows.

use std::f64::consts::PI;
use std::fs;

use n3k0_studio::engine_ffi::{
    process_offline_f32_ex, test_gtcrn_async_zero_gap, OfflineProcessRequest, ScheduledParam,
};

use crate::common::*;

fn two_tone_2s() -> Vec<f32> {
    (0..SR * 2)
        .map(|i| {
            let t = i as f64 / SR_F;
            (0.20 * (2.0 * PI * 175.0 * t).sin() + 0.08 * (2.0 * PI * 525.0 * t).sin()) as f32
        })
        .collect()
}

#[test]
fn midstream_bark_and_voice_mode_zero_gap() {
    let sig = two_tone_2s();
    let params = params_map(&[
        ("auto_gate", 0.0),
        ("gate", -90.0),
        ("auto_level", 0.0),
        ("comp", 0.0),
        ("denoise_mode", 0.0),
        ("denoise", 0.0),
    ]);
    let sched = [
        ScheduledParam { at_sec: 0.5, key: "denoise".into(), val: 0.85 },
        ScheduledParam { at_sec: 1.0, key: "voice_mode".into(), val: 1.0 },
        ScheduledParam { at_sec: 1.4, key: "denoise".into(), val: 0.0 },
    ];
    let (y, _st) = run_offline(&sig, &params, false, &sched);
    assert!(y.iter().all(|v| v.is_finite()), "Bark/voice_mode switch produced non-finite output");
    let best = max_zero_run(&y[(0.4 * SR_F) as usize..(1.8 * SR_F) as usize], 1e-6);
    assert!(
        best < 32,
        "Bark/voice_mode mid-stream switch injected {best} consecutive zero samples"
    );
}

#[test]
fn midstream_flashsr_zero_gap() {
    if require_or_skip_ort().is_none() {
        eprintln!("SKIP local ONNX Runtime unavailable");
        return;
    }
    let sig = two_tone_2s();
    let params = params_map(&[
        ("pitch_mode", 0.0),
        ("auto_gate", 0.0),
        ("gate", -90.0),
        ("auto_level", 0.0),
        ("neural_polish", 0.0),
    ]);
    let sched = [
        ScheduledParam { at_sec: 0.6, key: "neural_polish".into(), val: 1.0 },
        ScheduledParam { at_sec: 1.3, key: "neural_polish".into(), val: 0.0 },
    ];
    let (y, st) = run_offline(&sig, &params, false, &sched);
    assert_eq!(st.np_ready, 1, "FlashSR Neural Polish did not initialize");
    assert_eq!(y.len(), SR * 2);
    assert!(y.iter().all(|v| v.is_finite()));
    let seg = &y[(0.4 * SR_F) as usize..(1.8 * SR_F) as usize];
    assert!(rms(seg) > 0.02, "FlashSR output RMS too low: {:.4}", rms(seg));
    let best = max_zero_run(seg, 1e-6);
    assert!(best < 32, "FlashSR mid-stream switch injected {best} consecutive zero samples");
}

#[test]
fn midstream_gtcrn_toggle_and_async_load_zero_gap() {
    if require_or_skip_ort().is_none() {
        eprintln!("SKIP local ONNX Runtime unavailable");
        return;
    }
    assert!(
        repo_root().join("assets/models/gtcrn_simple.onnx").is_file(),
        "bundled assets/models/gtcrn_simple.onnx missing"
    );

    // 1. Mid-stream denoise toggle 0.0 -> 1.0 -> 0.0
    let mut rng = Rng::new(7);
    let sig: Vec<f32> = (0..SR * 2)
        .map(|i| {
            let t = i as f64 / SR_F;
            (0.18 * (2.0 * PI * 180.0 * t).sin()
                + 0.08 * (2.0 * PI * 540.0 * t).sin()
                + 0.015 * rng.normal()) as f32
        })
        .collect();
    let params = with_overrides(
        flat_params(),
        &[("denoise_mode", 1.0), ("denoise", 0.0)],
    );
    let sched = [
        ScheduledParam { at_sec: 0.8, key: "denoise".into(), val: 1.0 },
        ScheduledParam { at_sec: 1.4, key: "denoise".into(), val: 0.0 },
    ];
    let (y, st) = run_offline(&sig, &params, false, &sched);
    assert_eq!(st.gtcrn_ready, 1, "GTCRN Neural Denoiser did not initialize");
    assert!(y.iter().all(|v| v.is_finite()));
    let best = max_zero_run(&y[(0.6 * SR_F) as usize..(1.8 * SR_F) as usize], 1e-6);
    assert!(best < 32, "GTCRN mid-stream toggle injected {best} consecutive zero samples");

    // 2. Cross-platform in-process async-load completion transition (Bark DSP -> GTCRN mid-stream)
    let res = test_gtcrn_async_zero_gap()
        .expect("gtcrn async zero-gap hook failed")
        .expect("ORT/GTCRN expected available");
    let (max_zero, active) = res;
    assert!(active, "GTCRN did not activate after mid-stream async load");
    assert!(
        max_zero < 32,
        "GTCRN async load mid-stream switch injected {max_zero} consecutive zero samples"
    );
}

#[test]
fn rvc_synthetic_onnx_runtime_load_infer() {
    if require_or_skip_ort().is_none() {
        eprintln!("SKIP local ONNX Runtime unavailable");
        return;
    }
    let td = TempDir::new("rvc-onnx");
    let vec_p = td.path().join("synth_vec.onnx");
    let voice_p = td.path().join("synth_voice.onnx");
    fs::write(&vec_p, build_synth_vec_onnx()).expect("write synth_vec.onnx");
    fs::write(&voice_p, build_synth_voice_onnx()).expect("write synth_voice.onnx");

    let input: Vec<f32> = (0..SR)
        .map(|i| (0.25 * (2.0 * PI * 190.0 * i as f64 / SR_F).sin()) as f32)
        .collect();
    let req = OfflineProcessRequest {
        input_f32: input,
        low_latency: false,
        f0_init: 0.0,
        timbre_init: 0.0,
        h12_init: None,
        conf_init: 0.0,
        params: vec![
            ("rvc_enable".into(), 1.0),
            ("rvc_chunk_ms".into(), 160.0),
            ("auto_gate".into(), 0.0),
            ("gate".into(), -90.0),
        ],
        rvc_voice: voice_p.to_string_lossy().into_owned(),
        rvc_voice2: String::new(),
        rvc_vec: vec_p.to_string_lossy().into_owned(),
        rvc_fcpe: String::new(),
        rvc_index: String::new(),
    };
    let (y, st) = process_offline_f32_ex(&req, &[], false, None).expect("RVC offline failed");
    assert_eq!(st.rvc_ready, 1, "synthetic RVC Persona failed to load");
    assert_eq!(st.rvc_sr, 48_000, "unexpected synthetic RVC sample rate {}", st.rvc_sr);
    assert_eq!(y.len(), SR);
    assert!(y.iter().all(|v| v.is_finite()), "RVC output contains NaN/Inf");
    let peak = y.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
    assert!(peak > 1e-4, "RVC output is silent (peak={peak})");
}

#[test]
fn rvc_pure_dsp_offline_skips_rvc_load() {
    let td = TempDir::new("rvc-pure-dsp-skip");
    let vec_p = td.path().join("synth_vec.onnx");
    let voice_p = td.path().join("synth_voice.onnx");
    fs::write(&vec_p, build_synth_vec_onnx()).expect("write synth_vec.onnx");
    fs::write(&voice_p, build_synth_voice_onnx()).expect("write synth_voice.onnx");

    let input: Vec<f32> = (0..SR / 2)
        .map(|i| (0.25 * (2.0 * PI * 190.0 * i as f64 / SR_F).sin()) as f32)
        .collect();
    let req = OfflineProcessRequest {
        input_f32: input,
        low_latency: false,
        f0_init: 0.0,
        timbre_init: 0.0,
        h12_init: None,
        conf_init: 0.0,
        params: vec![
            ("rvc_enable".into(), 0.0),
            ("auto_gate".into(), 0.0),
            ("gate".into(), -90.0),
        ],
        // Even with non-empty paths passed, Pure DSP (rvc_enable=0) must NOT initialize RVC!
        rvc_voice: voice_p.to_string_lossy().into_owned(),
        rvc_voice2: String::new(),
        rvc_vec: vec_p.to_string_lossy().into_owned(),
        rvc_fcpe: String::new(),
        rvc_index: String::new(),
    };
    let (y, st) = process_offline_f32_ex(&req, &[], false, None).expect("Pure DSP offline failed");
    assert_eq!(st.rvc_ready, 0, "Pure DSP offline unexpectedly initialized RVC");
    assert_eq!(y.len(), SR / 2);
    assert!(y.iter().all(|v| v.is_finite()), "Pure DSP output contains NaN/Inf");
}
