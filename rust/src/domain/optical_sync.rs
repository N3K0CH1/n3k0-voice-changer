// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared optical appearance sync & single-source runtime engine parameter builder.

use crate::config::{AppConfig, MODE_MASC};
use crate::motion::{accent_name_to_index, glow_name_to_tier_scale, MotionEngine};
use crate::theme::{ensure_custom_accent_contrast, parse_hex};

/// Parses a hex color, ensures WCAG AA contrast against the current surface polarity,
/// and converts to normalized linear-ish `[r, g, b]` floats for GPU shaders.
pub fn rgbf_contrasted(hex: &str, is_dark: bool, fallback: [f32; 3]) -> [f32; 3] {
    if let Some(c) = parse_hex(hex) {
        let safe = ensure_custom_accent_contrast(c, !is_dark);
        [
            safe.r as f32 / 255.0,
            safe.g as f32 / 255.0,
            safe.b as f32 / 255.0,
        ]
    } else {
        fallback
    }
}

/// Synchronizes all `MotionEngine` optical appearance uniforms (surface polarity,
/// high-contrast, OLED, accent spectrum, effects tier, glow scale, and custom Fem/Masc RGB).
pub fn apply_optical_scene_appearance(
    cfg: &AppConfig,
    is_dark: bool,
    snap_dark: bool,
    motion: &mut MotionEngine,
) {
    if snap_dark {
        motion.snap_dark_mode(is_dark);
    } else {
        motion.set_dark_mode(is_dark);
    }
    motion.set_voice_mode(cfg.voice_mode == MODE_MASC);
    motion.scene.high_contrast = cfg.high_contrast;
    motion.scene.is_oled = cfg.surface_theme == "oled";
    motion.scene.accent_index = accent_name_to_index(&cfg.energy_spectrum);

    let (eff_tier, eff_glow) =
        glow_name_to_tier_scale(&cfg.glow_intensity, cfg.high_contrast || cfg.reduced_motion);
    motion.scene.effects_tier = eff_tier;
    motion.scene.glow_scale = eff_glow;

    let custom_fem = rgbf_contrasted(&cfg.custom_accent_fem, is_dark, [0.65, 0.55, 0.98]);
    let custom_masc = rgbf_contrasted(&cfg.custom_accent_masc, is_dark, [0.22, 0.74, 0.97]);
    let (custom_a, custom_b) = if cfg.voice_mode == MODE_MASC {
        (custom_masc, custom_fem)
    } else {
        (custom_fem, custom_masc)
    };
    motion.scene.custom_rgb_a = custom_a;
    motion.scene.custom_rgb_b = custom_b;
    motion.scene.custom_rgb_c = [
        (custom_a[0] + custom_b[0]) * 0.5,
        (custom_a[1] + custom_b[1]) * 0.5,
        (custom_a[2] + custom_b[2]) * 0.5,
    ];
}

/// Runtime safety/session overrides applied cleanly on top of `AppConfig::engine_param_pairs`
/// with zero duplicate keys.
#[derive(Debug, Clone, Copy)]
pub struct RuntimeParamOverrides {
    pub bypass: bool,
    pub mute: bool,
    pub spectrum: bool,
    pub mon_enable: bool,
    pub mon_gain_db: f64,
    pub bt_sco_active: bool,
    pub thermal_stepped_down: bool,
    pub force_target_hz: Option<f64>,
}

/// Builds a deduplicated, safety-gated parameter list for starting or re-syncing the C11 engine.
pub fn build_runtime_engine_params(
    cfg: &AppConfig,
    ov: RuntimeParamOverrides,
) -> Vec<(String, f64)> {
    let mut out = cfg.engine_param_pairs(ov.bypass, ov.mute, ov.spectrum);
    let set_or_push = |list: &mut Vec<(String, f64)>, key: &str, val: f64| {
        if let Some((_, existing)) = list.iter_mut().find(|(k, _)| k == key) {
            *existing = val;
        } else {
            list.push((key.to_string(), val));
        }
    };

    set_or_push(&mut out, "mon_enable", if ov.mon_enable { 1.0 } else { 0.0 });
    set_or_push(&mut out, "mon_gain", ov.mon_gain_db);
    let eff_svc = cfg.seedvc_enable && !ov.thermal_stepped_down;
    let eff_mvc = cfg.meanvc_enable && !eff_svc && !ov.thermal_stepped_down;
    let eff_rvc = cfg.rvc_enable && !eff_svc && !eff_mvc && !ov.thermal_stepped_down;
    let eff_pcnsf = cfg.pcnsf_enable && !eff_svc && !eff_mvc && !eff_rvc && !ov.thermal_stepped_down;
    let eff_np = cfg.neural_polish
        && !eff_rvc
        && !eff_pcnsf
        && !ov.bt_sco_active
        && !ov.thermal_stepped_down;
    set_or_push(&mut out, "seedvc_enable", if eff_svc { 1.0 } else { 0.0 });
    set_or_push(&mut out, "meanvc_enable", if eff_mvc { 1.0 } else { 0.0 });
    set_or_push(&mut out, "rvc_enable", if eff_rvc { 1.0 } else { 0.0 });
    set_or_push(&mut out, "pcnsf_enable", if eff_pcnsf { 1.0 } else { 0.0 });
    set_or_push(&mut out, "neural_polish", if eff_np { 1.0 } else { 0.0 });
    if let Some(hz) = ov.force_target_hz {
        set_or_push(&mut out, "target_hz", hz);
    }
    out
}
