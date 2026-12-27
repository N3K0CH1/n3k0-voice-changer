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

    let valid_params: Vec<(&str, f64)> = val
        .get("params")
        .and_then(|v| v.as_object())
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| {
                    if PRESET_KEYS.contains(&k.as_str()) {
                        v.as_f64()
                            .filter(|x| x.is_finite())
                            .map(|fv| (k.as_str(), fv))
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let vm_opt = val.get("voice_mode").and_then(|x| x.as_i64());
    let pm_opt = val.get("pitch_mode").and_then(|x| x.as_i64());
    let af_opt = val.get("auto_formant").and_then(|x| x.as_bool());

    if valid_params.is_empty() && vm_opt.is_none() && pm_opt.is_none() && af_opt.is_none() {
        return Err("Share code contains no valid preset parameters");
    }

    if let Some(vm) = vm_opt {
        let next_mode = if vm as i32 == MODE_MASC {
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
        cfg.pitch_mode = (pm as i32).clamp(0, 2);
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
