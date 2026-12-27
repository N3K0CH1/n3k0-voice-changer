// SPDX-License-Identifier: GPL-3.0-or-later
//! Platform-neutral, Slint-free domain logic shared by Desktop (`n3k0_studio`) and
//! Android (`n3k0_android`): typed RVC state decoding, effective output F0 calculation,
//! pitch-ribbon resampling, preset share codes, Voice Coach constants & Vocal Sky star
//! projection, and runtime optical/engine parameter builders.

pub mod coach;
pub mod optical_sync;
pub mod rvc;
pub mod share;
pub mod telemetry;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppConfig, MODE_FEM, MODE_MASC, PITCH_AUTO, PITCH_OFF, PRESET_KEYS};
    use crate::engine_ffi::FullTelemetry;

    #[test]
    fn rvc_state_matches_c11_ssot_enum() {
        assert_eq!(rvc::RvcState::from(-1), rvc::RvcState::Error);
        assert_eq!(rvc::RvcState::from(0), rvc::RvcState::Off);
        assert_eq!(rvc::RvcState::from(1), rvc::RvcState::Active);
        assert_eq!(rvc::RvcState::from(2), rvc::RvcState::Loaded);
        assert_eq!(rvc::RvcState::from(3), rvc::RvcState::Loading);
        assert_eq!(rvc::RvcState::from(99), rvc::RvcState::Off);
    }

    #[test]
    fn contentvec_filename_matches_chrome_renames() {
        assert!(rvc::is_contentvec_filename(std::path::Path::new("vec-768-layer-12.onnx")));
        assert!(rvc::is_contentvec_filename(std::path::Path::new("vec-768-layer-12 (1).onnx")));
        assert!(rvc::is_contentvec_filename(std::path::Path::new("ContentVec.ONNX")));
        assert!(rvc::is_contentvec_filename(std::path::Path::new("hubert_base.onnx")));
        assert!(!rvc::is_contentvec_filename(std::path::Path::new("anime_voice_v2.onnx")));
        assert!(!rvc::is_contentvec_filename(std::path::Path::new("vec-768.index")));
    }

    #[test]
    fn effective_output_f0_handles_bypass_mute_rvc_and_pitchoff() {
        let mut cfg = AppConfig::default();
        let mut tel = FullTelemetry {
            f0_hz: 120.0,
            gate_gain: 1.0,
            cur_st: 12.0,
            contour_st: 0.0,
            rvc_state: 0,
            ..Default::default()
        };
        // Normal voiced +12 st -> 240 Hz
        assert!((telemetry::effective_output_f0(&cfg, &tel, false, false) - 240.0).abs() < 1e-3);
        // Muted -> 0 Hz
        assert_eq!(telemetry::effective_output_f0(&cfg, &tel, false, true), 0.0);
        // Bypass -> natural 120 Hz
        assert!((telemetry::effective_output_f0(&cfg, &tel, true, false) - 120.0).abs() < 1e-3);
        // Pitch off -> natural 120 Hz
        cfg.pitch_mode = PITCH_OFF;
        assert!((telemetry::effective_output_f0(&cfg, &tel, false, false) - 120.0).abs() < 1e-3);
        // RVC active with +7 st manual transpose -> 120 * 2^(7/12)
        cfg.pitch_mode = PITCH_AUTO;
        cfg.rvc_enable = true;
        cfg.rvc_auto_pitch = false;
        cfg.rvc_pitch_st = 7.0;
        tel.rvc_state = 1;
        let expected_rvc = 120.0 * 2.0_f64.powf(7.0 / 12.0);
        assert!((telemetry::effective_output_f0(&cfg, &tel, false, false) - expected_rvc).abs() < 0.2);
    }

    #[test]
    fn share_code_roundtrips_all_preset_keys_and_blocks_hardware_keys() {
        let src = AppConfig {
            voice_mode: MODE_MASC,
            formant: 0.82,
            target_hz: 114.0,
            max_st: 9.5,
            comp: 0.34,
            intonation: 0.78,
            warp: 0.62,
            pitch_mode: PITCH_AUTO,
            auto_formant: false,
            ..Default::default()
        };
        let payload = share::build_preset_share_payload(&src, "Deep Radio");
        let params_obj = payload["params"].as_object().unwrap();
        for &k in PRESET_KEYS {
            assert!(params_obj.contains_key(k), "missing PRESET_KEY {k} in share payload");
        }

        // Inject forbidden hardware/safety keys & arbitrary preset name
        let mut tampered = payload.clone();
        tampered["params"]["input_gain"] = serde_json::json!(24.0);
        tampered["params"]["mon_enable"] = serde_json::json!(1.0);
        tampered["params"]["gate"] = serde_json::json!(-80.0);

        let mut dst = AppConfig {
            voice_mode: MODE_FEM,
            preset: "Medium".into(),
            ..Default::default()
        };
        let orig_in_gain = dst.input_gain;
        let orig_gate = dst.gate;
        let name = share::apply_preset_share_value(&mut dst, &tampered).expect("valid share");
        assert_eq!(name, "Deep Radio");
        assert_eq!(dst.voice_mode, MODE_MASC);
        assert!((dst.formant - 0.82).abs() < 1e-6);
        assert!((dst.max_st - 9.5).abs() < 1e-6);
        assert!((dst.comp - 0.34).abs() < 1e-6);
        assert!((dst.intonation - 0.78).abs() < 1e-6);
        assert!((dst.warp - 0.62).abs() < 1e-6);
        assert!(!dst.auto_formant);
        // Hardware keys untouched, built-in preset name preserved valid
        assert!((dst.input_gain - orig_in_gain).abs() < 1e-6);
        assert!((dst.gate - orig_gate).abs() < 1e-6);
        assert_eq!(dst.preset, "Medium");
    }

    #[test]
    fn share_code_encode_decode_roundtrip_and_cross_mode_partial_fallback() {
        let src = AppConfig {
            voice_mode: MODE_MASC,
            formant: 0.84,
            target_hz: 112.0,
            ..Default::default()
        };
        let payload = share::build_preset_share_payload(&src, "Warm Baritone");
        let encoded = crate::config::encode_share_code(&payload).expect("encode share code");
        assert!(encoded.starts_with("n3k0://preset/"));
        let decoded = crate::config::decode_share_code(&encoded).expect("decode share code");
        let mut dst = AppConfig::default();
        let label = share::apply_preset_share_value(&mut dst, &decoded).expect("apply decoded");
        assert_eq!(label, "Warm Baritone");
        assert_eq!(dst.voice_mode, MODE_MASC);
        assert!((dst.formant - 0.84).abs() < 1e-6);
        assert!((dst.target_hz - 112.0).abs() < 1e-6);

        // Partial cross-mode share code (only voice_mode=Masc + body override, empty mode_profiles)
        // must load Masc Medium defaults instead of carrying over Feminine formant/target_hz!
        let mut fem = AppConfig::default(); // Feminine Medium (formant ~1.19, target_hz ~185)
        assert!(fem.mode_profiles.is_empty());
        let partial = serde_json::json!({
            "name": "Partial Masc",
            "voice_mode": MODE_MASC,
            "params": { "body": 2.5 }
        });
        let plabel = share::apply_preset_share_value(&mut fem, &partial).expect("apply partial");
        assert_eq!(plabel, "Partial Masc");
        assert_eq!(fem.voice_mode, MODE_MASC);
        assert!(fem.formant < 1.0, "expected Masc default formant < 1.0, got {}", fem.formant);
        assert!(fem.target_hz < 150.0, "expected Masc default target_hz < 150, got {}", fem.target_hz);
        assert!((fem.body - 2.5).abs() < 1e-6);

        // Coach history cap SSOT parity
        assert_eq!(coach::COACH_HISTORY_CAP, 60);
    }

    #[test]
    fn runtime_engine_params_have_no_duplicate_keys() {
        let cfg = AppConfig {
            neural_polish: true,
            rvc_enable: true,
            ..Default::default()
        };
        let params = optical_sync::build_runtime_engine_params(
            &cfg,
            optical_sync::RuntimeParamOverrides {
                bypass: true,
                mute: false,
                spectrum: true,
                mon_enable: true,
                mon_gain_db: -6.0,
                bt_sco_active: true,
                thermal_stepped_down: false,
                force_target_hz: None,
            },
        );
        let mut seen = std::collections::HashSet::new();
        for (k, _) in &params {
            assert!(seen.insert(k.clone()), "duplicate engine param key: {k}");
        }
        // BT SCO disables FlashSR
        let np = params.iter().find(|(k, _)| k == "neural_polish").unwrap().1;
        assert_eq!(np, 0.0);
        let byp = params.iter().find(|(k, _)| k == "bypass").unwrap().1;
        assert_eq!(byp, 1.0);
    }
}
