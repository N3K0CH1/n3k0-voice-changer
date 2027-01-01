// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared cross-platform `n3k0://` preset share-code builder & strict allowlisted importer.

use crate::config::{AppConfig, ModeProfile, MODE_FEM, MODE_MASC, PRESET_KEYS};

/// Builds a canonical cross-platform `n3k0://` share-code JSON payload exporting ALL 14
/// voice-shaping `PRESET_KEYS` plus `voice_mode`, `pitch_mode`, and `auto_formant`.
pub fn build_preset_share_payload(cfg: &AppConfig, display_name: &str) -> serde_json::Value {
    let mut params = serde_json::Map::new();
    for &k in PRESET_KEYS {
        params.insert(k.to_string(), serde_json::json!(cfg.get_param(k)));
    }
    serde_json::json!({
        "name": display_name,
        "voice_mode": cfg.voice_mode,
        "pitch_mode": cfg.pitch_mode,
        "auto_formant": cfg.auto_formant,
        "params": params,
    })
}

/// Validates and applies a decoded `n3k0://` share-code JSON object into `cfg`.
///
/// Security & coherence guarantees:
/// - Strictly allowlists `params` keys against `PRESET_KEYS` (never mutates hardware gain,
///   monitor enable, noise gate, RVC paths, or network/OSC/HTTP settings).
/// - Saves/restores `cfg.mode_profiles` cleanly if `voice_mode` changes.
/// - Preserves `cfg.preset` as a valid built-in preset name (`Light`/`Medium`/`Strong`),
///   returning the sanitized display label for toast/UI feedback.
pub fn apply_preset_share_value(
    cfg: &mut AppConfig,
    val: &serde_json::Value,
) -> Result<String, &'static str> {
    if !val.is_object() {
        return Err("Invalid n3k0:// share code");
    }

    let mut valid_params: Vec<(&str, f64)> = Vec::new();
    if let Some(raw_params) = val.get("params") {
        let obj = raw_params
            .as_object()
            .ok_or("Share code contains an invalid params object")?;
        for (k, v) in obj {
            if PRESET_KEYS.contains(&k.as_str()) {
                let fv = v
                    .as_f64()
                    .filter(|x| x.is_finite())
                    .ok_or("Share code contains an invalid preset parameter")?;
                valid_params.push((k.as_str(), fv));
            }
        }
    }

    let vm_opt = match val.get("voice_mode") {
        Some(raw) => {
            let vm = raw
                .as_i64()
                .ok_or("Share code contains an invalid voice_mode")?;
            if vm != MODE_FEM as i64 && vm != MODE_MASC as i64 {
                return Err("Share code contains an invalid voice_mode");
            }
            Some(vm)
        }
        None => None,
    };
    let pm_opt = match val.get("pitch_mode") {
        Some(raw) => {
            let pm = raw
                .as_i64()
                .ok_or("Share code contains an invalid pitch_mode")?;
            if !(0..=2).contains(&pm) {
                return Err("Share code contains an invalid pitch_mode");
            }
            Some(pm)
        }
        None => None,
    };
    let af_opt = match val.get("auto_formant") {
        Some(raw) => Some(
            raw.as_bool()
                .ok_or("Share code contains an invalid auto_formant")?,
        ),
        None => None,
    };

    if valid_params.is_empty() && vm_opt.is_none() && pm_opt.is_none() && af_opt.is_none() {
        return Err("Share code contains no valid preset parameters");
    }

    if let Some(vm) = vm_opt {
        let next_mode = if vm == MODE_MASC as i64 {
            MODE_MASC
        } else {
            MODE_FEM
        };
        if next_mode != cfg.voice_mode {
            let old_key = if cfg.voice_mode == MODE_MASC { "1" } else { "0" };
            let new_key = if next_mode == MODE_MASC { "1" } else { "0" };
            cfg.mode_profiles
                .insert(old_key.to_string(), ModeProfile::capture(cfg).to_json());
            cfg.voice_mode = next_mode;
            if let Some(saved) = cfg
                .mode_profiles
                .get(new_key)
                .and_then(ModeProfile::from_json)
            {
                if let Some(p) = saved.preset {
                    cfg.preset = p;
                }
                if let Some(pm) = saved.pitch_mode {
                    cfg.pitch_mode = pm.as_i32();
                }
                if let Some(af) = saved.auto_formant {
                    cfg.auto_formant = af;
                }
                if let Some(ac) = saved.auto_cep {
                    cfg.auto_cep = ac;
                }
                for (k, v) in saved.params {
                    cfg.set_param(&k, v);
                }
            } else {
                cfg.apply_preset_def(crate::config::preset_by_name(next_mode, &cfg.preset));
            }
        }
    }

    if let Some(pm) = pm_opt {
        cfg.pitch_mode = pm as i32;
    }
    if let Some(af) = af_opt {
        cfg.auto_formant = af;
    }
    for (k, fv) in valid_params {
        cfg.set_param(k, fv);
    }

    let label: String = val
        .get("name")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().chars().take(32).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Shared Preset".to_string());
    Ok(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_preset_share_rejects_i64_truncation_bypass_and_keeps_cfg_unchanged() {
        let mut cfg = AppConfig {
            voice_mode: MODE_FEM,
            pitch_mode: 1,
            ..AppConfig::default()
        };
        let orig_pitch = cfg.get_param("pitch_st");

        // 4294967297 == (1 << 32) + 1: would truncate to 1 (MODE_MASC) under `as i32`
        let bad_vm = serde_json::json!({
            "name": "EvilVM",
            "voice_mode": 4_294_967_297_i64,
            "params": { "pitch_st": 5.0 }
        });
        assert!(apply_preset_share_value(&mut cfg, &bad_vm).is_err());
        assert_eq!(cfg.voice_mode, MODE_FEM);
        assert_eq!(cfg.get_param("pitch_st"), orig_pitch);

        // 4294967296 == (1 << 32): would truncate to 0 under `as i32`
        let bad_pm = serde_json::json!({
            "name": "EvilPM",
            "pitch_mode": 4_294_967_296_i64,
            "params": { "pitch_st": 5.0 }
        });
        assert!(apply_preset_share_value(&mut cfg, &bad_pm).is_err());
        assert_eq!(cfg.pitch_mode, 1);
        assert_eq!(cfg.get_param("pitch_st"), orig_pitch);

        // Wrong-type / overflowing known fields alongside valid params must return Err & leave cfg intact
        let bad_cases = [
            serde_json::json!({ "voice_mode": u64::MAX, "params": { "pitch_st": 5.0 } }),
            serde_json::json!({ "voice_mode": 1.5, "params": { "pitch_st": 5.0 } }),
            serde_json::json!({ "voice_mode": "1", "params": { "pitch_st": 5.0 } }),
            serde_json::json!({ "voice_mode": null, "params": { "pitch_st": 5.0 } }),
            serde_json::json!({ "pitch_mode": u64::MAX, "params": { "pitch_st": 5.0 } }),
            serde_json::json!({ "pitch_mode": 1.5, "params": { "pitch_st": 5.0 } }),
            serde_json::json!({ "pitch_mode": "2", "params": { "pitch_st": 5.0 } }),
            serde_json::json!({ "pitch_mode": null, "params": { "pitch_st": 5.0 } }),
            serde_json::json!({ "auto_formant": 1, "params": { "pitch_st": 5.0 } }),
            serde_json::json!({ "auto_formant": "true", "params": { "pitch_st": 5.0 } }),
            serde_json::json!({ "auto_formant": null, "params": { "pitch_st": 5.0 } }),
            serde_json::json!({ "voice_mode": 1, "params": { "pitch_st": "x" } }),
            serde_json::json!({ "voice_mode": 1, "params": { "formant": null } }),
            serde_json::json!({ "voice_mode": 1, "params": "not_an_object" }),
        ];
        for bad in &bad_cases {
            assert!(
                apply_preset_share_value(&mut cfg, bad).is_err(),
                "expected Err for malformed share payload: {bad}"
            );
            assert_eq!(cfg.voice_mode, MODE_FEM);
            assert_eq!(cfg.pitch_mode, 1);
            assert_eq!(cfg.get_param("pitch_st"), orig_pitch);
        }

        // Out-of-range non-finite JSON number fails cleanly at JSON parse without mutating cfg
        assert!(serde_json::from_str::<serde_json::Value>(r#"{"params":{"pitch_st":1e999}}"#).is_err());
        assert_eq!(cfg.get_param("pitch_st"), orig_pitch);

        // Valid values still apply cleanly
        let good = serde_json::json!({
            "name": "Clean",
            "voice_mode": 1,
            "pitch_mode": 2,
            "params": { "pitch_st": -3.5 }
        });
        assert_eq!(apply_preset_share_value(&mut cfg, &good).unwrap(), "Clean");
        assert_eq!(cfg.voice_mode, MODE_MASC);
        assert_eq!(cfg.pitch_mode, 2);
        assert!((cfg.get_param("pitch_st") - (-3.5)).abs() < 1e-6);
    }
}
