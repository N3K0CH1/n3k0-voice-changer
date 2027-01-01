//! Optical Kinetic controller bridge:
//! - Deterministic `MotionEngine` stepping & strict 0-FPS idle freeze
//! - 3-layer OpenGL (`BorrowedOpenGLTextureBuilder`) & `tiny-skia` software canvas sync
//! - Live DSP Satellite builder + Voice Coach Vocal Sky constellation projector
//! - `Ctrl+K` Spotlight Command Palette fuzzy search & action executor
//! - Appearance Studio (Obsidian / Porcelain / OLED, 7 Energy Spectra, AAA High Contrast, Glow tiers)

use std::time::Instant;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::config::{AppConfig, DENOISE_GTCRN, MODE_FEM, MODE_MASC, PITCH_AUTO, PITCH_OFF};
use crate::gpu_renderer::borrowed_gl_image;
use crate::motion::{
    accent_name_to_index, glow_name_to_tier_scale, scene_core_fbo_key, scene_ribbon_fbo_key,
    scene_sky_fbo_key, scene_static_visual_key, tokens, DspSatellite, VocalSkyStar,
};
use crate::software_canvas::{
    render_core_software, render_pitch_ribbon_software, render_vocal_sky_software,
};
use crate::theme::{ensure_custom_accent_contrast, parse_hex};

/// Minimum in-zone accuracy (%) required to award a Coach Personal Best trophy & gold star.
pub const COACH_PB_MIN_PCT: f64 = 60.0;

use super::core::{ActiveModal, ConfigUndoSnap, EngineState};
use super::state::{DirtyFlags, StudioController, ToastTone};
use super::{CommandRow, MainWindow, ModalState, OpticalState, ShellState, Theme};

/// Maps legacy `theme_name` (used by `--theme` CLI & legacy System dropdown) onto the
/// orthogonal Optical Kinetic fields (`surface_theme`, `energy_spectrum`, `high_contrast`)
/// while always persisting a canonical `THEME_CHOICES` ID into `cfg.theme_name`.
pub fn sync_optical_from_legacy_theme(cfg: &mut AppConfig, tid: &str) {
    match tid.to_ascii_lowercase().as_str() {
        "daylight" | "porcelain" | "light" => {
            cfg.theme_name = "daylight".into();
            cfg.surface_theme = "porcelain".into();
            cfg.energy_spectrum = "auto".into();
            cfg.high_contrast = false;
        }
        "oled" => {
            cfg.theme_name = "oled".into();
            cfg.surface_theme = "oled".into();
            cfg.energy_spectrum = "auto".into();
            cfg.high_contrast = false;
        }
        "high_contrast" | "hc_dark" | "high_contrast_dark" => {
            cfg.theme_name = "high_contrast".into();
            cfg.surface_theme = "obsidian".into();
            cfg.high_contrast = true;
        }
        "hc_light" | "high_contrast_light" => {
            cfg.theme_name = "high_contrast".into();
            cfg.surface_theme = "porcelain".into();
            cfg.high_contrast = true;
        }
        "abyss" => {
            cfg.theme_name = "abyss".into();
            cfg.surface_theme = "obsidian".into();
            cfg.energy_spectrum = "prism".into();
            cfg.high_contrast = false;
        }
        "custom" => {
            cfg.theme_name = "custom".into();
            cfg.energy_spectrum = "custom".into();
            cfg.high_contrast = false;
        }
        "auto" => {
            cfg.theme_name = "auto".into();
            cfg.surface_theme = "obsidian".into();
            cfg.energy_spectrum = "auto".into();
            cfg.high_contrast = false;
        }
        _ => {
            cfg.theme_name = "midnight".into();
            cfg.surface_theme = "obsidian".into();
            cfg.energy_spectrum = "auto".into();
            cfg.high_contrast = false;
        }
    }
}

pub(crate) fn sync_optical_theme_to_global(
    th: Theme<'_>,
    cfg: &AppConfig,
    mode_blend: f32,
    error_blend: f32,
) {
    let dark = cfg.surface_theme != "porcelain";
    let is_oled = cfg.surface_theme == "oled";
    th.set_dark_mode(dark);
    th.set_is_oled(is_oled);
    th.set_high_contrast(cfg.high_contrast);
    th.set_accent_variant(SharedString::from(cfg.energy_spectrum.as_str()));
    th.set_glow_intensity(SharedString::from(cfg.glow_intensity.as_str()));
    th.set_compact_density(cfg.compact_density);
    th.set_voice_mode(cfg.voice_mode);
    th.set_mode_blend(mode_blend);
    th.set_error_blend(error_blend);
    if let Some(c) = parse_hex(&cfg.custom_accent_fem) {
        th.set_custom_accent_a(ensure_custom_accent_contrast(c, !dark).to_slint());
    }
    if let Some(c) = parse_hex(&cfg.custom_accent_masc) {
        th.set_custom_accent_b(ensure_custom_accent_contrast(c, !dark).to_slint());
    }
}

fn rgbf_contrasted(hex: &str, dark: bool, fallback: [f32; 3]) -> [f32; 3] {
    parse_hex(hex)
        .map(|c| {
            let adj = ensure_custom_accent_contrast(c, !dark);
            [adj.r as f32 / 255.0, adj.g as f32 / 255.0, adj.b as f32 / 255.0]
        })
        .unwrap_or(fallback)
}

use crate::domain::telemetry::f0_to_norm;

impl StudioController {
    /// Syncs Appearance Studio config fields into `MotionEngine`, `Theme`, and `OpticalState`.
    pub fn sync_optical_appearance(&mut self, win: &MainWindow, snap_springs: bool) {
        let dark = self.cfg.surface_theme != "porcelain";
        let is_oled = self.cfg.surface_theme == "oled";
        let masc = self.cfg.voice_mode == MODE_MASC;

        if snap_springs {
            self.motion.snap_dark_mode(dark);
            self.motion.snap_voice_mode(masc);
        } else {
            self.motion.set_dark_mode(dark);
            self.motion.set_voice_mode(masc);
        }

        let (tier, glow_scale) =
            glow_name_to_tier_scale(&self.cfg.glow_intensity, self.cfg.high_contrast || self.cfg.reduced_motion);
        self.motion.scene.high_contrast = self.cfg.high_contrast;
        self.motion.scene.is_oled = is_oled;
        self.motion.scene.effects_tier = tier;
        self.motion.scene.glow_scale = glow_scale;
        if tier == 0 || self.cfg.high_contrast {
            self.motion.clear_overlay_fx();
        }

        // Spectrum mapping: unified through `motion::resolve_spectrum_rgb` (zero auto vs fem/masc drift!)
        if self.cfg.energy_spectrum == "auto_vocal" {
            self.cfg.energy_spectrum = "auto".into();
        }
        let spec = self.cfg.energy_spectrum.as_str();
        self.motion.scene.accent_index = match spec {
            "custom" => {
                let ca = rgbf_contrasted(
                    &self.cfg.custom_accent_fem,
                    dark,
                    if dark { tokens::FEM_A_DARK } else { tokens::FEM_A_LIGHT },
                );
                let cb = rgbf_contrasted(
                    &self.cfg.custom_accent_masc,
                    dark,
                    if dark { tokens::MASC_A_DARK } else { tokens::MASC_A_LIGHT },
                );
                let primary = if masc { cb } else { ca };
                let secondary = if masc { ca } else { cb };
                self.motion.scene.custom_rgb_a = primary;
                self.motion.scene.custom_rgb_b = secondary;
                self.motion.scene.custom_rgb_c = [
                    0.5 * (primary[0] + secondary[0]),
                    0.5 * (primary[1] + secondary[1]),
                    0.5 * (primary[2] + secondary[2]),
                ];
                6
            }
            other => accent_name_to_index(other),
        };

        sync_optical_theme_to_global(
            win.global::<Theme>(),
            &self.cfg,
            self.motion.scene.mode_blend,
            self.motion.scene.error_blend,
        );
        if let Some(ref hud) = self.hud_win {
            sync_optical_theme_to_global(
                hud.global::<Theme>(),
                &self.cfg,
                self.motion.scene.mode_blend,
                self.motion.scene.error_blend,
            );
        }

        let op = win.global::<OpticalState>();
        op.set_surface_theme(SharedString::from(self.cfg.surface_theme.as_str()));
        op.set_energy_spectrum(SharedString::from(self.cfg.energy_spectrum.as_str()));
        op.set_high_contrast(self.cfg.high_contrast);
        op.set_glow_intensity(SharedString::from(self.cfg.glow_intensity.as_str()));
        op.set_compact_density(self.cfg.compact_density);
        op.set_frameless_chrome(self.cfg.frameless_chrome);
        op.set_horizon_compact(self.cfg.horizon_compact);
        op.set_coach_sky_visible(self.cfg.coach_sky_visible);

        self.motion.wake();
        self.wake_ui();
    }

    /// Rebuilds orbiting 3D DSP satellites & Vocal Sky stars from current engine & coach state.
    pub fn refresh_optical_scene_data(&mut self, win: &MainWindow) {
        let live = self.engine_state.is_live();
        let dark = self.cfg.surface_theme != "porcelain";
        let hc = self.cfg.high_contrast;
        self.motion.scene.satellites.clear();
        let sats = &mut self.motion.scene.satellites;
        let mut sat_labels: [&str; 6] = [""; 6];
        let mut sat_label_len: usize = 0;
        let mut push_label = |lbl: &'static str| {
            if sat_label_len < sat_labels.len() {
                sat_labels[sat_label_len] = lbl;
                sat_label_len += 1;
            }
        };

        // Primary voice transform module
        if self.cfg.seedvc_enable {
            sats.push(DspSatellite {
                rgb: if hc {
                    if dark { tokens::HC_DARK_EMERALD } else { tokens::HC_LIGHT_EMERALD }
                } else if dark {
                    tokens::EMERALD_DARK
                } else {
                    tokens::EMERALD_LIGHT
                },
                activity: if live { 0.96 } else { 0.35 },
                outward: false,
                warning: self.persona_lib.load_error,
                phase_offset: 0.0,
            });
            push_label("Seed-VC v2");
        } else if self.cfg.meanvc_enable {
            sats.push(DspSatellite {
                rgb: if hc {
                    if dark { tokens::HC_DARK_CYAN } else { tokens::HC_LIGHT_CYAN }
                } else if dark {
                    tokens::CYAN_DARK
                } else {
                    tokens::CYAN_LIGHT
                },
                activity: if live { 0.95 } else { 0.35 },
                outward: false,
                warning: self.persona_lib.load_error,
                phase_offset: 0.0,
            });
            push_label("MeanVC2 Zero-Shot");
        } else if self.cfg.rvc_enable {
            sats.push(DspSatellite {
                rgb: if hc {
                    if dark { tokens::HC_DARK_CYAN } else { tokens::HC_LIGHT_CYAN }
                } else if dark {
                    tokens::CYAN_DARK
                } else {
                    tokens::CYAN_LIGHT
                },
                activity: if live { 0.95 } else { 0.35 },
                outward: false,
                warning: self.persona_lib.load_error,
                phase_offset: 0.0,
            });
            push_label("Persona RVC v2");
        } else if self.cfg.pcnsf_enable {
            sats.push(DspSatellite {
                rgb: if hc {
                    if dark { tokens::HC_DARK_ACCENT_A } else { tokens::HC_LIGHT_ACCENT_B }
                } else if dark {
                    tokens::FEM_C_DARK
                } else {
                    tokens::FEM_C_LIGHT
                },
                activity: if live { 0.94 } else { 0.34 },
                outward: false,
                warning: false,
                phase_offset: 0.0,
            });
            push_label("PC-NSF-HiFiGAN 44k");
        } else if self.cfg.pitch_mode == PITCH_OFF {
            sats.push(DspSatellite {
                rgb: if hc {
                    if dark { tokens::HC_DARK_PURPLE } else { tokens::HC_LIGHT_PURPLE }
                } else if dark {
                    tokens::PURPLE_DARK
                } else {
                    tokens::PURPLE_LIGHT
                },
                activity: if live { 0.85 } else { 0.30 },
                outward: false,
                warning: false,
                phase_offset: 0.0,
            });
            push_label("True-Env Cepstral");
        } else {
            sats.push(DspSatellite {
                rgb: if hc {
                    if dark { tokens::HC_DARK_GOLD } else { tokens::HC_LIGHT_CTA_B }
                } else if self.cfg.voice_mode == MODE_MASC {
                    if dark { tokens::MASC_B_DARK } else { tokens::MASC_B_LIGHT }
                } else if dark {
                    tokens::FEM_B_DARK
                } else {
                    tokens::FEM_B_LIGHT
                },
                activity: if live { 0.92 } else { 0.32 },
                outward: false,
                warning: false,
                phase_offset: 0.0,
            });
            push_label("HNM-PSOLA");
        }

        // Neural Polish FlashSR (radiant outward filaments!)
        if self.cfg.neural_polish && !self.cfg.rvc_enable && !self.cfg.pcnsf_enable {
            sats.push(DspSatellite {
                rgb: if hc {
                    if dark { tokens::HC_DARK_ACCENT_A } else { tokens::HC_LIGHT_ACCENT_B }
                } else if dark {
                    tokens::FEM_C_DARK
                } else {
                    tokens::FEM_C_LIGHT
                },
                activity: if live { 0.88 } else { 0.30 },
                outward: true,
                warning: self.np_warned,
                phase_offset: 1.25,
            });
            push_label("FlashSR 48k");
        }

        // Denoiser (GTCRN / Bark)
        if self.cfg.denoise >= 0.02 {
            sats.push(DspSatellite {
                rgb: if hc {
                    if dark { tokens::HC_DARK_EMERALD } else { tokens::HC_LIGHT_EMERALD }
                } else if dark {
                    tokens::EMERALD_DARK
                } else {
                    tokens::EMERALD_LIGHT
                },
                activity: (0.45 + 0.55 * self.cfg.denoise as f32).clamp(0.25, 1.0),
                outward: false,
                warning: false,
                phase_offset: 2.4,
            });
            push_label(if self.cfg.denoise_mode == DENOISE_GTCRN {
                "GTCRN AI"
            } else {
                "Bark Denoise"
            });
        }

        // Echo Cancel AEC3
        if self.cfg.echo_cancel {
            sats.push(DspSatellite {
                rgb: if hc {
                    if dark { tokens::HC_DARK_AMBER } else { tokens::HC_LIGHT_AMBER }
                } else if dark {
                    tokens::AMBER_DARK
                } else {
                    tokens::AMBER_LIGHT
                },
                activity: if live { 0.72 } else { 0.25 },
                outward: true,
                warning: self.aec_bad_mon_warned,
                phase_offset: 3.6,
            });
            push_label("AEC3");
        }

        // Adaptive Voice Profiler / Auto-Formant
        if self.cfg.auto_formant && !self.cfg.any_persona_enabled() {
            sats.push(DspSatellite {
                rgb: if hc {
                    if dark { tokens::HC_DARK_ACCENT_A } else { tokens::HC_LIGHT_ACCENT_A }
                } else if dark {
                    tokens::PRISM_A_DARK
                } else {
                    tokens::PRISM_A_LIGHT
                },
                activity: if live { 0.75 } else { 0.25 },
                outward: false,
                warning: false,
                phase_offset: 4.8,
            });
            push_label("Auto-Formant");
        }

        // Resample pitch history in-place onto 60 uniform timestamps (zero 60 Hz heap allocations!)
        self.motion.scene.pitch_out_samples.resize(60, 0.0);
        self.motion.scene.pitch_in_samples.resize(60, 0.0);
        self.motion.scene.pitch_out_samples.fill(0.0);
        self.motion.scene.pitch_in_samples.fill(0.0);
        let pts = &self.pitch_graph.points;
        if !pts.is_empty() {
            const MAX_GAP_S: f64 = 0.28;
            let now = Instant::now();
            let span_s = self.pitch_graph.span_s.max(2.0);
            let near_tol = (span_s / 118.0).clamp(0.04, 0.16);
            let n_pts = pts.len();
            let age_at = |idx: usize| -> f64 { now.saturating_duration_since(pts[idx].0).as_secs_f64() };
            let val_at = |idx: usize, is_out: bool| -> f64 {
                let v = if is_out { pts[idx].2 } else { pts[idx].1 };
                if v.is_finite() && v > 50.0 { v } else { 0.0 }
            };
            let mut hi = 0usize;
            for i in 0..60 {
                let target_age = span_s * (1.0 - i as f64 / 59.0);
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
                        self.motion.scene.pitch_out_samples[i] = norm;
                    } else {
                        self.motion.scene.pitch_in_samples[i] = norm;
                    }
                }
            }
        }
        self.motion.scene.target_norm = self
            .pitch_graph
            .target_hz
            .map(f0_to_norm)
            .unwrap_or(0.0);
        let (lo_hz, hi_hz, _) = self.coach.band();
        self.motion.scene.corridor_lo = f0_to_norm(lo_hz);
        self.motion.scene.corridor_hi = f0_to_norm(hi_hz);

        // Project Voice Coach history into the 1:1 Vocal Sky Observatory starfield (dirty-gated!)
        self.rebuild_vocal_sky_stars(win);

        // Populate live OpticalState labels & Virtual Mic Route Shield (cached to avoid 60 Hz allocs)
        let op = win.global::<OpticalState>();
        let sat_joined = sat_labels[..sat_label_len].join(" · ");
        if sat_joined != self.last_sat_text {
            self.last_sat_text = sat_joined;
            op.set_active_satellites_text(SharedString::from(self.last_sat_text.as_str()));
        }
        let eng_pill = if self.cfg.seedvc_enable {
            "Seed-VC v2"
        } else if self.cfg.meanvc_enable {
            "MeanVC2 Zero-Shot"
        } else if self.cfg.rvc_enable {
            "Persona RVC v2"
        } else if self.cfg.pcnsf_enable {
            "Hybrid PC-NSF 44k"
        } else if self.cfg.neural_polish {
            "Hybrid FlashSR"
        } else {
            "Pure DSP"
        };
        if eng_pill != self.optical.last_engine_pill {
            self.optical.last_engine_pill = eng_pill;
            op.set_live_engine_pill(SharedString::from(eng_pill));
        }

        let f_out = if live && !self.muted {
            self.effective_output_f0(&self.last_tel)
        } else {
            0.0
        };
        let pitch_key: i32 = if live && self.muted {
            -2
        } else if live && f_out > 50.0 {
            f_out.round() as i32
        } else if live {
            -1
        } else {
            -3
        };
        if pitch_key != self.optical.last_pitch_key {
            self.optical.last_pitch_key = pitch_key;
            self.optical.last_pitch_text = match pitch_key {
                -2 => "Muted".to_string(),
                -1 => "Listening".to_string(),
                -3 => "— Hz".to_string(),
                hz => format!("{hz} Hz"),
            };
            op.set_live_pitch_text(SharedString::from(self.optical.last_pitch_text.as_str()));
        }

        let cur_st = if self.cfg.rvc_enable {
            if self.cfg.rvc_auto_pitch {
                if self.last_tel.f0_est_hz > 40.0 {
                    (12.0 * (self.cfg.rvc_target_hz / self.last_tel.f0_est_hz).log2())
                        .clamp(-24.0, 24.0)
                } else {
                    0.0
                }
            } else {
                self.cfg.rvc_pitch_st
            }
        } else if self.cfg.pitch_mode == PITCH_OFF {
            0.0
        } else if live {
            self.last_tel.cur_st
        } else if self.cfg.pitch_mode == PITCH_AUTO {
            0.0
        } else {
            self.cfg.pitch_st
        };
        let eff_formant = if live && self.last_tel.formant_cur > 0.2 {
            self.last_tel.formant_cur
        } else {
            self.cfg.formant
        };
        let shift_sig: (u8, i32, i32) = if self.cfg.seedvc_enable {
            (1, self.cfg.seedvc_chunk_ms, 0)
        } else if self.cfg.meanvc_enable {
            (2, self.cfg.meanvc_preset, 0)
        } else if self.cfg.rvc_enable {
            if !live && self.cfg.rvc_auto_pitch {
                (3, self.cfg.rvc_target_hz.round() as i32, 0)
            } else {
                (4, (cur_st * 10.0).round() as i32, 0)
            }
        } else if !live && self.cfg.pitch_mode == PITCH_AUTO {
            (5, self.cfg.target_hz.round() as i32, (self.cfg.formant * 100.0).round() as i32)
        } else {
            (6, (cur_st * 10.0).round() as i32, (eff_formant * 100.0).round() as i32)
        };
        if shift_sig != self.optical.last_shift_sig {
            self.optical.last_shift_sig = shift_sig;
            self.optical.last_shift_text = match shift_sig.0 {
                1 => format!("Zero-Shot · BigVGAN v2 ({} ms)", self.cfg.seedvc_chunk_ms),
                2 => format!(
                    "Zero-Shot · MeanVC2 ({})",
                    if self.cfg.meanvc_preset == 1 { "40 ms" } else { "120 ms" }
                ),
                3 => format!("Auto {:.0} Hz · Neural", self.cfg.rvc_target_hz),
                4 => format!("{cur_st:+.1} st · Neural"),
                5 => format!("Auto {:.0} Hz · {:.2}×", self.cfg.target_hz, self.cfg.formant),
                _ => format!("{cur_st:+.1} st · {:.2}×", eff_formant),
            };
            op.set_live_shift_text(SharedString::from(self.optical.last_shift_text.as_str()));
        }

        let f_zone = if self.coach.active {
            self.last_tel.f0_hz
        } else {
            f_out
        };
        let in_zone = live && !self.muted && f_zone >= lo_hz && f_zone <= hi_hz;
        op.set_live_in_zone(in_zone);
        let vowel_lbl: &str = if live && self.muted {
            "Muted"
        } else if live {
            crate::domain::telemetry::classify_vowel_label(self.last_tel.f1_hz, self.last_tel.f2_hz)
        } else {
            "Standby"
        };
        if vowel_lbl != self.optical.last_vowel_text {
            self.optical.last_vowel_text.clear();
            self.optical.last_vowel_text.push_str(vowel_lbl);
            op.set_live_vowel_text(SharedString::from(vowel_lbl));
        }

        // Virtual Mic Routing Shield pill
        let (shield_lbl, shield_tone) = compute_route_shield(
            self.devices.vbcable_missing,
            self.devices.vbcable_output_disabled,
            self.engine_state,
            self.devices.last_error_is_vbcable,
            self.connected_apps.first().map(String::as_str),
            live,
        );
        if shield_lbl != self.optical.last_shield_label {
            self.optical.last_shield_label = shield_lbl;
            op.set_route_shield_label(SharedString::from(self.optical.last_shield_label.as_str()));
        }
        if shield_tone != self.optical.last_shield_tone {
            self.optical.last_shield_tone = shield_tone.to_string();
            op.set_route_shield_tone(SharedString::from(shield_tone));
        }
    }

    pub fn rebuild_vocal_sky_stars(&mut self, win: &MainWindow) {
        let dark = self.cfg.surface_theme != "porcelain";
        let hc = self.cfg.high_contrast;
        let streak_s = self
            .optical.best_in_zone_streak_s
            .max(self.optical.live_in_zone_streak_s)
            .max(if self.demo_mode { 14.2 } else { 0.0 });
        let sky_sig = {
            use std::collections::hash_map::DefaultHasher;
            use std::hash::{Hash, Hasher};
            let mut h = DefaultHasher::new();
            self.cfg.coach_history.len().hash(&mut h);
            for sess in self.cfg.coach_history.iter().rev().take(36) {
                sess.date.hash(&mut h);
                sess.goal.hash(&mut h);
                sess.seconds.hash(&mut h);
                (sess.in_zone_pct.round() as i32).hash(&mut h);
            }
            self.demo_mode.hash(&mut h);
            dark.hash(&mut h);
            hc.hash(&mut h);
            ((streak_s * 10.0).round() as i32).hash(&mut h);
            h.finish()
        };
        if self.optical.last_sky_stars_hash == Some(sky_sig) {
            return;
        }
        self.optical.last_sky_stars_hash = Some(sky_sig);

        self.motion.scene.sky_stars.clear();
        let mut best_zone = 0.0_f64;
        let mut total_sec = 0.0_f64;

        let hist = &self.cfg.coach_history;
        let count = hist.len();
        let mut best_idx = None;
        for (i, sess) in hist.iter().enumerate() {
            if sess.in_zone_pct > best_zone {
                best_zone = sess.in_zone_pct;
                best_idx = Some(i);
            }
            total_sec += sess.seconds as f64;
        }

        let star_rgb = |rec: bool, cl: u32| -> [f32; 3] {
            if hc {
                return if dark {
                    if rec { tokens::HC_DARK_GOLD } else { tokens::HC_DARK_ACCENT_A }
                } else if rec {
                    tokens::HC_LIGHT_GOLD
                } else {
                    tokens::HC_LIGHT_ACCENT_A
                };
            }
            if dark {
                if rec {
                    tokens::GOLD_DARK
                } else if cl == 2 {
                    tokens::MASC_B_DARK
                } else if cl == 1 {
                    tokens::CYAN_DARK
                } else {
                    tokens::FEM_B_DARK
                }
            } else if rec {
                tokens::GOLD_LIGHT
            } else if cl == 2 {
                tokens::MASC_B_LIGHT
            } else if cl == 1 {
                tokens::CYAN_LIGHT
            } else {
                tokens::FEM_B_LIGHT
            }
        };

        if hist.is_empty() && self.demo_mode {
            let demo_pts: &[(f32, f32, f32, u32, bool)] = &[
                (0.09, 0.55, 0.55, 0, false),
                (0.18, 0.50, 0.65, 0, false),
                (0.27, 0.47, 0.60, 0, false),
                (0.38, 0.41, 0.78, 0, false),
                (0.48, 0.44, 0.58, 1, false),
                (0.58, 0.38, 0.80, 0, false),
                (0.68, 0.35, 0.72, 0, false),
                (0.78, 0.32, 0.85, 0, false),
                (0.89, 0.29, 0.96, 0, true),
            ];
            for &(x, y, sz, cl, rec) in demo_pts.iter() {
                self.motion.scene.sky_stars.push(VocalSkyStar {
                    x,
                    y,
                    size: sz,
                    rgb: star_rgb(rec, cl),
                    cluster: cl,
                    highlighted: false,
                    dimmed: false,
                    is_record: rec,
                });
            }
            best_zone = 91.0;
            total_sec = 27.0 * 60.0;
        } else {
            let start = hist.len().saturating_sub(36);
            let slice = &hist[start..];
            let n = slice.len().max(1);
            for (i, sess) in slice.iter().enumerate() {
                let x = if n == 1 {
                    0.50
                } else {
                    0.08 + (i as f32 / (n - 1) as f32) * 0.84
                };
                let pct = sess.in_zone_pct.clamp(0.0, 100.0) as f32 / 100.0;
                let y = (0.56 - pct * 0.27).clamp(0.29, 0.56);
                let sz = (0.35_f32 + (sess.seconds as f32 / 300.0).min(0.65)).clamp(0.35, 1.0);
                let cl = if sess.goal.contains("Masculine") {
                    2
                } else if sess.goal.contains("Androgynous") {
                    1
                } else {
                    0
                };
                let orig_i = start + i;
                let is_rec = best_idx == Some(orig_i) && best_zone >= COACH_PB_MIN_PCT;
                self.motion.scene.sky_stars.push(VocalSkyStar {
                    x,
                    y,
                    size: sz,
                    rgb: star_rgb(is_rec, cl),
                    cluster: cl,
                    highlighted: false,
                    dimmed: false,
                    is_record: is_rec,
                });
            }
        }

        let op = win.global::<OpticalState>();
        op.set_coach_best_zone_text(SharedString::from(if best_zone > 0.5 {
            format!("{best_zone:.0}%")
        } else {
            "—".into()
        }));
        op.set_coach_best_streak_text(SharedString::from(if streak_s >= 0.5 {
            format!("{streak_s:.1} s")
        } else {
            "—".into()
        }));
        let mins = (total_sec / 60.0).round() as i32;
        op.set_coach_total_time_text(SharedString::from(if mins > 0 {
            format!("{mins} min")
        } else {
            "0 min".into()
        }));
        op.set_coach_sessions_count(if hist.is_empty() && self.demo_mode {
            9
        } else {
            count as i32
        });
    }

    /// Uploads current `MotionEngine` scene to `GpuSharedState` and binds zero-copy OpenGL FBO
    /// textures onto `OpticalState`. Shared by production `step_motion_and_gpu` and `render_gpu_showcase`.
    /// Returns `(active_gpu, bound_changed, desired_sky_px)`.
    pub fn sync_gpu_bindings(
        &mut self,
        win: &MainWindow,
        force_software: bool,
        upload_scene: bool,
    ) -> (bool, bool, (u32, u32)) {
        let dpr = win.window().scale_factor().max(1.0);
        let sky_vis = win.get_sky_visible();
        let sky_w = win.get_sky_logical_w().max(320.0);
        let sky_h = win.get_sky_logical_h().max(72.0);
        self.motion.scene.sky_corner_frac = (19.0 / sky_h.max(40.0)).clamp(0.0, 0.5);
        let rib_w_log = win.get_ribbon_logical_w().max(160.0);
        let rib_h_log = win.get_ribbon_logical_h().max(44.0);
        self.motion.scene.ribbon_aspect = (rib_w_log / rib_h_log).clamp(2.2, 18.0);
        let desired_sky_px = (
            (sky_w * dpr).round().clamp(320.0, 3840.0) as u32,
            (sky_h * dpr).round().clamp(72.0, 1024.0) as u32,
        );

        let (epoch, core_t, rib_t, sky_t, active_gpu) = {
            let mut g = self.gpu_shared.lock().unwrap_or_else(|e| e.into_inner());
            if upload_scene && g.active_gpu && !force_software {
                g.scene = std::sync::Arc::new(self.motion.scene.clone());
            }
            g.render_sky = sky_vis;
            g.sky_desired_size = desired_sky_px;
            (g.gl_epoch, g.core_tex, g.ribbon_tex, g.sky_tex, g.active_gpu)
        };

        let op = win.global::<OpticalState>();
        let th = win.global::<Theme>();

        if active_gpu && !force_software {
            let epoch_changed = epoch != self.optical.bound_gl_epoch;
            let mut bound_changed = epoch_changed;
            if epoch_changed {
                self.optical.bound_gl_epoch = epoch;
                self.optical.bound_core_tex = 0;
                self.optical.bound_ribbon_tex = 0;
                self.optical.bound_sky_tex = 0;
            }
            if let Some(ct) = core_t {
                if ct.0 != self.optical.bound_core_tex {
                    if let Some(img) = borrowed_gl_image(ct) {
                        op.set_core_image(img);
                        self.optical.bound_core_tex = ct.0;
                        bound_changed = true;
                    }
                }
            }
            if let Some(rt) = rib_t {
                if rt.0 != self.optical.bound_ribbon_tex {
                    if let Some(img) = borrowed_gl_image(rt) {
                        op.set_pitch_ribbon_image(img);
                        self.optical.bound_ribbon_tex = rt.0;
                        bound_changed = true;
                    }
                }
            }
            if let Some(st) = sky_t {
                if st.0 != self.optical.bound_sky_tex {
                    if let Some(img) = borrowed_gl_image(st) {
                        op.set_vocal_sky_image(img);
                        self.optical.bound_sky_tex = st.0;
                        bound_changed = true;
                        let mut g = self.gpu_shared.lock().unwrap_or_else(|e| e.into_inner());
                        g.bound_sky_tex_id = st.0;
                    }
                }
            }
            let atmo_on = !self.motion.scene.high_contrast
                && !self.motion.scene.is_oled
                && self.motion.scene.effects_tier >= 1;
            th.set_gpu_atmosphere_active(atmo_on);
            (true, bound_changed, desired_sky_px)
        } else {
            if !force_software {
                self.optical.bound_gl_epoch = epoch;
            }
            self.optical.bound_core_tex = 0;
            self.optical.bound_ribbon_tex = 0;
            self.optical.bound_sky_tex = 0;
            th.set_gpu_atmosphere_active(false);
            (false, false, desired_sky_px)
        }
    }

    /// Advances `MotionEngine` physics, syncs GPU `GpuSharedState` (or software fallback canvases),
    /// and binds zero-copy `BorrowedOpenGLTexture`s onto `OpticalState` whenever ready.
    pub fn step_motion_and_gpu(&mut self, win: &MainWindow, force_software: bool) {
        if !force_software {
            let (epoch, active_gpu) = {
                let g = self.gpu_shared.lock().unwrap_or_else(|e| e.into_inner());
                (g.gl_epoch, g.active_gpu)
            };
            if epoch != self.optical.bound_gl_epoch && !active_gpu {
                // GL context tore down (e.g. tray hide / device reset): clear stale BorrowedOpenGLTexture handles immediately
                // and sync bound_gl_epoch so idle freeze never spins on a non-GL fallback.
                self.optical.bound_gl_epoch = epoch;
                self.optical.bound_core_tex = 0;
                self.optical.bound_ribbon_tex = 0;
                self.optical.bound_sky_tex = 0;
                let op = win.global::<OpticalState>();
                op.set_core_image(slint::Image::default());
                op.set_pitch_ribbon_image(slint::Image::default());
                op.set_vocal_sky_image(slint::Image::default());
                win.global::<Theme>().set_gpu_atmosphere_active(false);
            }
        }
        if !force_software && (!self.window_visible || self.window_occluded || self.window_minimized) {
            return;
        }
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.optical.last_motion_at)
            .as_secs_f32()
            .clamp(0.001, 0.05);
        self.optical.last_motion_at = now;

        let live = self.engine_state.is_live();
        let f_out = if live {
            self.effective_output_f0(&self.last_tel)
        } else {
            0.0
        };
        let voiced = live && !self.muted && f_out > 50.0;
        let rms = if live && !self.muted {
            self.out_meter.rms_db as f32
        } else {
            -90.0
        };

        self.motion
            .set_voice_telemetry(live, rms, f_out as f32, voiced);
        self.motion.set_bypass_frost(live && self.bypass);
        self.motion.set_focus_mode(self.optical.focus_mode);
        self.motion.set_error_alert(self.engine_state == EngineState::Error);
        if !win.global::<OpticalState>().get_drag_portal_active()
            && !win.global::<ShellState>().get_drop_hover()
            && self.motion.scene.overlay.magnetic_drag > 0.001
        {
            self.motion.set_dragging(false);
        }
        self.motion.scene.muted = self.muted;
        self.motion.scene.calibrating = self.calib.active;
        self.motion.scene.calib_progress = if self.calib.active {
            (self.calib.phase as f32 * 0.35 + win.global::<ModalState>().get_cal_pitch_prog() * 0.65)
                .clamp(0.0, 1.0)
        } else {
            0.0
        };

        // Track continuous natural-voice in-zone streak during active Voice Coach practice
        // (scoring natural input `f_in` — matching Coach's own scoring — so shifted Stage output
        // never pollutes Coach PB metrics or awards false Champagne Gold streaks).
        let (lo_hz, hi_hz, _) = self.coach.band();
        let f_in = self.last_tel.f0_hz;
        if self.coach.active && live && !self.muted && voiced && f_in >= lo_hz && f_in <= hi_hz {
            self.optical.live_in_zone_streak_s += dt;
            if self.optical.live_in_zone_streak_s > self.optical.best_in_zone_streak_s {
                self.optical.best_in_zone_streak_s = self.optical.live_in_zone_streak_s;
            }
        } else if !self.coach.active || !live || self.muted {
            self.optical.live_in_zone_streak_s = 0.0;
        } else {
            self.optical.live_in_zone_streak_s = (self.optical.live_in_zone_streak_s - dt * 2.5).max(0.0);
        }
        let gold_streak = self.optical.live_in_zone_streak_s >= 10.0;
        self.motion.set_gold_streak(gold_streak);

        // DPI-exact optical FX centers from Slint layout
        let ox = win.get_orb_center_x();
        let oy = win.get_orb_center_y();
        self.motion.set_orb_center([ox, oy]);
        let sky_vis = win.get_sky_visible();
        let sky_w = win.get_sky_logical_w().max(320.0);
        let sky_h = win.get_sky_logical_h().max(72.0);
        self.motion.set_sky_view(sky_vis, sky_w / sky_h);

        // Re-render Stage Pitch Monitor automatically as the 220ms Horizon collapse/expand animates
        if self.cfg.last_workspace == 0 && !self.cfg.compact_mode {
            let raw_w = win.get_stage_pitch_w();
            let raw_h = win.get_stage_pitch_h();
            if raw_w.is_finite() && raw_w >= 1.0 && raw_h.is_finite() && raw_h >= 1.0 {
                let pw = (raw_w.round() as u32).max(200);
                let ph = (raw_h.round() as u32).max(84);
                if self.last_stage_pitch_px != (pw, ph) {
                    self.dirty.set(DirtyFlags::CHART_PITCH);
                    self.sync_dirty(win);
                }
            }
        }

        self.refresh_optical_scene_data(win);
        self.motion.step(dt);

        // Reflect smooth spring outputs back into Slint Theme & OpticalState
        let th = win.global::<Theme>();
        th.set_mode_blend(self.motion.scene.mode_blend);
        th.set_error_blend(self.motion.scene.error_blend);
        if let Some(ref hud) = self.hud_win {
            let hth = hud.global::<Theme>();
            hth.set_mode_blend(self.motion.scene.mode_blend);
            hth.set_error_blend(self.motion.scene.error_blend);
        }

        let op = win.global::<OpticalState>();
        op.set_live_streak_gold(gold_streak);
        let streak_lbl = if self.optical.live_in_zone_streak_s >= 3.0 {
            if gold_streak {
                format!("⚡ {:.0}s gold streak", self.optical.live_in_zone_streak_s)
            } else {
                format!("{:.0}s in zone", self.optical.live_in_zone_streak_s)
            }
        } else {
            String::new()
        };
        if streak_lbl != self.optical.last_streak_text {
            self.optical.last_streak_text = streak_lbl;
            op.set_live_streak_text(SharedString::from(self.optical.last_streak_text.as_str()));
        }

        // Sync GPU SharedState & bind zero-copy FBO textures when OpenGL is active
        let sky_idle_only = self.motion.is_sky_idle_only();
        let animated_due = if !self.motion.is_idle_frozen() {
            if sky_idle_only {
                let due = now.saturating_duration_since(self.optical.last_sw_draw_at)
                    >= std::time::Duration::from_millis(80);
                if due {
                    self.optical.last_sw_draw_at = now;
                }
                due
            } else if self.motion.scene.effects_tier == 1 && !self.motion.has_unsettled_springs() {
                self.optical.subtle_frame_odd = !self.optical.subtle_frame_odd;
                self.optical.subtle_frame_odd
            } else {
                true
            }
        } else {
            false
        };
        let dpr = win.window().scale_factor().max(1.0);
        let desired_sky_px_pre = (
            (sky_w * dpr).round().clamp(320.0, 3840.0) as u32,
            (sky_h * dpr).round().clamp(72.0, 1024.0) as u32,
        );
        let scene_fp_pre = scene_static_visual_key(&self.motion.scene, sky_vis, desired_sky_px_pre);
        let upload_scene = animated_due
            || scene_fp_pre != self.optical.last_gpu_scene_fp
            || self.optical.bound_gl_epoch == 0;
        let (active_gpu, bound_changed, desired_sky_px) =
            self.sync_gpu_bindings(win, force_software, upload_scene);

        if active_gpu {
            self.optical.last_sw_core_key = None;
            self.optical.last_sw_ribbon_key = None;
            self.optical.last_sw_sky_key = None;
            let scene_fp = if desired_sky_px == desired_sky_px_pre {
                scene_fp_pre
            } else {
                scene_static_visual_key(&self.motion.scene, sky_vis, desired_sky_px)
            };
            let scene_changed = scene_fp != self.optical.last_gpu_scene_fp;
            self.optical.last_gpu_scene_fp = scene_fp;
            if self.window_visible
                && !self.window_occluded
                && !self.window_minimized
                && (animated_due || scene_changed || bound_changed)
            {
                win.window().request_redraw();
            }
        } else {
            // High-craft tiny-skia software canvases — throttle redraws to ~25 Hz (40 ms) to halve CPU load on SW-GL/VMs
            let sw_due = force_software
                || self.optical.last_sw_core_key.is_none()
                || now.saturating_duration_since(self.optical.last_sw_draw_at)
                    >= std::time::Duration::from_millis(40);
            if sw_due {
                self.optical.last_sw_draw_at = now;
                let core_px = ((256.0 * dpr).round() as u32).clamp(256, 512);
                let core_key = (scene_core_fbo_key(&self.motion.scene), core_px);
                if force_software || self.optical.last_sw_core_key != Some(core_key) {
                    op.set_core_image(render_core_software(&self.motion.scene, core_px));
                    self.optical.last_sw_core_key = Some(core_key);
                }
                let rib_w = (win.get_ribbon_logical_w().max(160.0) * dpr.min(1.5))
                    .round()
                    .clamp(200.0, 1440.0) as u32;
                let rib_h = (win.get_ribbon_logical_h().max(44.0) * dpr.min(1.5))
                    .round()
                    .clamp(56.0, 240.0) as u32;
                let rib_key = (scene_ribbon_fbo_key(&self.motion.scene), rib_w, rib_h);
                if force_software || self.optical.last_sw_ribbon_key != Some(rib_key) {
                    op.set_pitch_ribbon_image(render_pitch_ribbon_software(
                        &self.motion.scene,
                        rib_w,
                        rib_h,
                    ));
                    self.optical.last_sw_ribbon_key = Some(rib_key);
                }
                if sky_vis || force_software {
                    let sw = (sky_w * dpr.min(1.5)).round().clamp(320.0, 1600.0) as u32;
                    let sh = (sky_h * dpr.min(1.5)).round().clamp(72.0, 420.0) as u32;
                    let sky_key = (scene_sky_fbo_key(&self.motion.scene, sw, sh), sw, sh);
                    if force_software || self.optical.last_sw_sky_key != Some(sky_key) {
                        op.set_vocal_sky_image(render_vocal_sky_software(&self.motion.scene, sw, sh));
                        self.optical.last_sw_sky_key = Some(sky_key);
                    }
                }
            }
        }
    }

    // ========================================================================
    // Appearance Studio Setters & Smooth Surface Toggle
    // ========================================================================

    pub fn set_surface_theme(&mut self, win: &MainWindow, surface: &str) {
        let s = match surface {
            "porcelain" | "light" => "porcelain",
            "oled" => "oled",
            _ => "obsidian",
        };
        self.cfg.surface_theme = s.to_string();
        if !self.cfg.high_contrast && self.cfg.energy_spectrum != "custom" {
            self.cfg.theme_name = match s {
                "porcelain" => "daylight".into(),
                "oled" => "oled".into(),
                _ => "midnight".into(),
            };
        }
        self.apply_theme(win);
        self.mark_dirty();
    }

    pub fn toggle_theme_surface(&mut self, win: &MainWindow) {
        let next = if self.cfg.surface_theme == "porcelain" {
            "obsidian"
        } else {
            "porcelain"
        };
        self.set_surface_theme(win, next);
    }

    pub fn set_energy_spectrum(&mut self, win: &MainWindow, spec: &str) {
        let clean = match spec {
            "fem" | "masc" | "prism" | "aurora" | "ember" | "mint" | "mono" | "custom" => spec,
            _ => "auto",
        };
        self.cfg.energy_spectrum = clean.to_string();
        if !self.cfg.high_contrast {
            self.cfg.theme_name = if clean == "custom" {
                "custom".into()
            } else {
                match self.cfg.surface_theme.as_str() {
                    "porcelain" => "daylight".into(),
                    "oled" => "oled".into(),
                    _ => "midnight".into(),
                }
            };
        }
        self.apply_theme(win);
        self.mark_dirty();
    }

    pub fn set_high_contrast(&mut self, win: &MainWindow, hc: bool) {
        self.cfg.high_contrast = hc;
        self.cfg.theme_name = if hc {
            "high_contrast".into()
        } else if self.cfg.energy_spectrum == "custom" {
            "custom".into()
        } else {
            match self.cfg.surface_theme.as_str() {
                "porcelain" => "daylight".into(),
                "oled" => "oled".into(),
                _ => "midnight".into(),
            }
        };
        self.apply_theme(win);
        self.mark_dirty();
    }

    pub fn set_glow_intensity(&mut self, win: &MainWindow, glow: &str) {
        let clean = match glow {
            "none" | "subtle" | "ultra" => glow,
            _ => "vivid",
        };
        self.cfg.glow_intensity = clean.to_string();
        self.cfg.reduced_motion = clean == "none";
        self.dirty.set(DirtyFlags::PARAMS_SYSTEM);
        self.apply_theme(win);
        self.mark_dirty();
    }

    pub fn set_compact_density(&mut self, win: &MainWindow, compact: bool) {
        self.cfg.compact_density = compact;
        self.sync_optical_appearance(win, false);
        self.mark_dirty();
    }

    pub fn toggle_focus_mode(&mut self, win: &MainWindow) {
        if !self.optical.focus_mode {
            if self.active_modal != ActiveModal::None {
                return;
            }
            if self.cfg.compact_mode {
                self.toggle_compact(win);
            }
        }
        self.optical.focus_mode = !self.optical.focus_mode;
        win.global::<OpticalState>().set_focus_mode(self.optical.focus_mode);
        self.motion.set_focus_mode(self.optical.focus_mode);
        self.motion.wake();
        self.step_motion_and_gpu(win, false);
        self.wake_ui();
    }

    pub fn toggle_horizon_compact(&mut self, win: &MainWindow) {
        self.cfg.horizon_compact = !self.cfg.horizon_compact;
        win.global::<OpticalState>()
            .set_horizon_compact(self.cfg.horizon_compact);
        self.dirty
            .set(DirtyFlags::CHART_PITCH | DirtyFlags::CHART_RES | DirtyFlags::CHART_CHAIN);
        self.sync_dirty(win);
        self.motion.wake();
        self.wake_ui();
        self.mark_dirty();
    }

    pub fn toggle_coach_sky(&mut self, win: &MainWindow) {
        self.cfg.coach_sky_visible = !self.cfg.coach_sky_visible;
        win.global::<OpticalState>()
            .set_coach_sky_visible(self.cfg.coach_sky_visible);
        self.dirty.set(DirtyFlags::CHART_COACH);
        self.sync_dirty(win);
        self.step_motion_and_gpu(win, false);
        if !self.motion.is_idle_frozen() {
            self.wake_ui();
        }
        self.mark_dirty();
    }

    // ========================================================================
    // Ctrl+K Spotlight Command Palette
    // ========================================================================

    pub fn open_command_palette(&mut self, win: &MainWindow) {
        self.optical.command_query.clear();
        let op = win.global::<OpticalState>();
        op.set_command_query("".into());
        op.set_command_selected_index(0);
        self.refresh_command_palette(win, "");
        op.set_command_palette_open(true);
    }

    pub fn refresh_command_palette(&mut self, win: &MainWindow, query: &str) {
        self.optical.command_query = query.to_string();
        let q = query.trim().to_ascii_lowercase();
        let tokens_q: Vec<&str> = q.split_whitespace().collect();

        let mut all: Vec<CommandRow> = Vec::new();
        let mut cursor_y: f32 = 8.0; // cmd-list top padding
        let mut prev_group = String::new();
        let mut push = |id: &str, group: &str, title: &str, badge: &str, sc: &str, active: bool| {
            if !tokens_q.is_empty() {
                let hay = format!("{group} {title} {badge} {id}").to_ascii_lowercase();
                if !tokens_q.iter().all(|tok| hay.contains(tok)) {
                    return;
                }
            }
            let idx = all.len();
            if idx > 0 {
                cursor_y += 3.0; // cmd-list item spacing
            }
            if !group.is_empty() && (idx == 0 || prev_group != group) {
                cursor_y += if idx == 0 { 20.0 } else { 26.0 } + 3.0;
                prev_group.clear();
                prev_group.push_str(group);
            }
            let row_y = cursor_y;
            cursor_y += 35.0; // row height
            all.push(CommandRow {
                id: id.into(),
                group: group.into(),
                title: title.into(),
                badge: badge.into(),
                shortcut: sc.into(),
                active,
                y_px: row_y,
            });
        };

        // 1. Live Audio & Mode Actions
        push(
            "audio.toggle_power",
            "LIVE AUDIO",
            if self.engine_state.is_live() {
                "Stop Voice Changer Engine"
            } else {
                "Start Voice Changer Engine"
            },
            if self.engine_state.is_live() { "Live" } else { "Ready" },
            "Space",
            self.engine_state.is_live(),
        );
        push(
            "audio.toggle_focus",
            "LIVE AUDIO",
            "Toggle Focus / Acoustic Aquarium Mode",
            "Aquarium",
            "F",
            self.optical.focus_mode,
        );
        push(
            "audio.mode_fem",
            "LIVE AUDIO",
            "Switch to Feminine Voice Mode",
            "♀ Fem",
            "G",
            self.cfg.voice_mode == MODE_FEM,
        );
        push(
            "audio.mode_masc",
            "LIVE AUDIO",
            "Switch to Masculine Voice Mode",
            "♂ Masc",
            "G",
            self.cfg.voice_mode == MODE_MASC,
        );
        push(
            "audio.monitor",
            "LIVE AUDIO",
            "Toggle Headphone Monitor",
            "",
            "M",
            self.cfg.mon_enable,
        );
        push(
            "audio.bypass",
            "LIVE AUDIO",
            "Toggle A/B Bypass (Dry Mic)",
            "",
            "B",
            self.bypass,
        );
        push(
            "audio.mute",
            "LIVE AUDIO",
            "Toggle Virtual Mic Mute",
            "",
            "U",
            self.muted,
        );
        push(
            "audio.hud",
            "LIVE AUDIO",
            "Toggle Floating Mini-HUD Capsule",
            "",
            "",
            self.hud_is_open(),
        );
        push(
            "audio.compact",
            "LIVE AUDIO",
            "Toggle Compact 440px Stage Mode",
            "",
            "",
            self.cfg.compact_mode,
        );

        // 2. Voice Presets (Built-in + Custom)
        for (name, sc) in [("Light", "1"), ("Medium", "2"), ("Strong", "3")] {
            push(
                &format!("preset.{name}"),
                "VOICE PRESETS",
                &format!("Apply {name} Preset"),
                if self.cfg.voice_mode == MODE_MASC { "Masc" } else { "Fem" },
                sc,
                self.cfg.preset == name && !self.cfg.is_preset_modified(),
            );
        }
        let custom_names = self.custom_names_cache.clone();
        for (i, cname) in custom_names.iter().enumerate() {
            push(
                &format!("custom_preset.{i}"),
                "VOICE PRESETS",
                &format!("Apply Custom Preset: {cname}"),
                "Custom",
                "",
                self.custom_preset_idx == i as i32,
            );
        }

        // 3. Workspaces
        let ws_items = [
            (0, "Live Stage", "Ctrl+1"),
            (1, "Voice Studio (EQ, Vowel Space & PC-NSF 44k)", "Ctrl+2"),
            (2, "Persona & Zero-Shot Neural Engines", "Ctrl+3"),
            (3, "Voice Coach & Vocal Sky Observatory", "Ctrl+4"),
            (4, "Test & Audition Lab", "Ctrl+5"),
            (5, "System & Appearance Studio", "Ctrl+6"),
        ];
        for (idx, title, sc) in ws_items {
            push(
                &format!("ws.{idx}"),
                "WORKSPACES",
                title,
                "",
                sc,
                self.cfg.last_workspace == idx,
            );
        }

        // 3b. Neural Engine Quick Toggles
        push(
            "neural.pcnsf",
            "NEURAL ENGINES",
            if self.cfg.pcnsf_enable {
                "Disable PC-NSF-HiFiGAN 44.1 kHz Hybrid Neural"
            } else {
                "Enable PC-NSF-HiFiGAN 44.1 kHz Hybrid Neural"
            },
            "44.1 kHz",
            "",
            self.cfg.pcnsf_enable,
        );
        push(
            "neural.meanvc",
            "NEURAL ENGINES",
            if self.cfg.meanvc_enable {
                "Disable MeanVC2 Zero-Shot Streaming"
            } else {
                "Enable MeanVC2 Zero-Shot Streaming"
            },
            "Zero-Shot",
            "",
            self.cfg.meanvc_enable,
        );
        push(
            "neural.seedvc",
            "NEURAL ENGINES",
            if self.cfg.seedvc_enable {
                "Disable Seed-VC v2 Ultra-Natural Streaming"
            } else {
                "Enable Seed-VC v2 Ultra-Natural Streaming"
            },
            "BigVGAN v2",
            "",
            self.cfg.seedvc_enable,
        );

        // 4. Persona Voices (live library — keep exact 1:1 indices with `self.persona_lib.voices`)
        let voices: Vec<(usize, String, bool)> = self
            .persona_lib.voices
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let name = p
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| format!("Voice {}", i + 1));
                let active = self.cfg.rvc_enable && p.to_string_lossy() == self.cfg.rvc_voice_path;
                (i, name, active)
            })
            .collect();
        for (i, vname, is_active) in voices {
            push(
                &format!("persona.{i}"),
                "PERSONA VOICES",
                &format!("Select Persona Voice: {vname}"),
                "RVC v2",
                "",
                is_active,
            );
        }

        // 5. Appearance Studio
        push(
            "theme.toggle",
            "APPEARANCE",
            "Toggle Obsidian Dark / Porcelain Light",
            if self.cfg.surface_theme == "porcelain" { "Porcelain" } else { "Obsidian" },
            "Ctrl+T",
            false,
        );
        for (sid, label) in [
            ("obsidian", "Surface: Obsidian Studio (Dark)"),
            ("porcelain", "Surface: Porcelain Paper (Sunlit Light)"),
            ("oled", "Surface: Pure OLED Black"),
        ] {
            push(
                &format!("surface.{sid}"),
                "APPEARANCE",
                label,
                "",
                "",
                self.cfg.surface_theme == sid,
            );
        }
        push(
            "theme.hc",
            "APPEARANCE",
            "Toggle High Contrast Mode (WCAG AAA)",
            "AAA",
            "",
            self.cfg.high_contrast,
        );
        for (sp, label) in [
            ("auto", "Spectrum: Auto Vocal (Fem ↔ Masc)"),
            ("prism", "Spectrum: Aether Prism (Cyan → Indigo → Orchid)"),
            ("aurora", "Spectrum: Aurora (Emerald → Cyan → Indigo)"),
            ("ember", "Spectrum: Ember (Rose → Orchid → Sunset)"),
            ("mint", "Spectrum: Mint (Teal → Sky → Emerald)"),
            ("mono", "Spectrum: Monochrome Studio"),
        ] {
            push(
                &format!("spectrum.{sp}"),
                "APPEARANCE",
                label,
                "",
                "",
                self.cfg.energy_spectrum == sp,
            );
        }
        for (g, label) in [
            ("none", "Glow Intensity: None (0 FPS Static)"),
            ("subtle", "Glow Intensity: Subtle (30 FPS)"),
            ("vivid", "Glow Intensity: Vivid (60 FPS)"),
            ("ultra", "Glow Intensity: Ultra (60 FPS Luminous)"),
        ] {
            push(
                &format!("glow.{g}"),
                "APPEARANCE",
                label,
                "",
                "",
                self.cfg.glow_intensity == g,
            );
        }

        // 6. Studio Tools
        push("tool.calibrate", "STUDIO TOOLS", "Calibrate My Voice Profile", "", "", false);
        push("tool.wizard", "STUDIO TOOLS", "Open First-Run Setup Wizard", "", "", false);
        push("tool.diag", "STUDIO TOOLS", "Open Audio Diagnostics Report", "", "", false);
        push("tool.obs", "STUDIO TOOLS", "Copy OBS Browser Overlay URL", "OBS", "", false);
        push("tool.undo", "STUDIO TOOLS", "Undo Last Parameter Change", "", "Ctrl+Z", false);
        push("tool.redo", "STUDIO TOOLS", "Redo Parameter Change", "", "Ctrl+Y", false);

        win.global::<OpticalState>()
            .set_command_items(ModelRc::new(VecModel::from(all)));
    }

    pub fn execute_command(&mut self, win: &MainWindow, cmd_id: &str) {
        win.global::<OpticalState>().set_command_palette_open(false);
        if let Some(ws_s) = cmd_id.strip_prefix("ws.") {
            if let Ok(idx) = ws_s.parse::<i32>() {
                if self.optical.focus_mode {
                    self.toggle_focus_mode(win);
                }
                self.switch_workspace(win, idx);
            }
            return;
        }
        if let Some(p) = cmd_id.strip_prefix("preset.") {
            self.apply_preset(win, p);
            return;
        }
        if let Some(cs) = cmd_id.strip_prefix("custom_preset.") {
            if let Ok(idx) = cs.parse::<i32>() {
                if let Some(name) = self.custom_names_cache.get(idx as usize).cloned() {
                    let mkey = self.cfg.voice_mode.to_string();
                    if let Some(snap) = self
                        .cfg
                        .custom_presets
                        .get(&mkey)
                        .and_then(|m| m.get(&name))
                        .cloned()
                    {
                        let before = ConfigUndoSnap::capture(&self.cfg);
                        for (k, &v) in &snap {
                            self.cfg.set_param(k, v);
                        }
                        let after = ConfigUndoSnap::capture(&self.cfg);
                        self.push_undo_snapshot(before, after, win);
                        self.set_custom_preset_sel(win, idx);
                        self.push_all_params_to_engine();
                        self.dirty.set(DirtyFlags::ALL);
                        self.sync_dirty(win);
                        if !self.engine_state.is_live() {
                            self.step_motion_and_gpu(win, false);
                        }
                        self.refresh_status_snapshot();
                        self.mark_dirty();
                    }
                }
            }
            return;
        }
        if let Some(ps) = cmd_id.strip_prefix("persona.") {
            if let Ok(idx) = ps.parse::<i32>() {
                if self.optical.focus_mode {
                    self.toggle_focus_mode(win);
                }
                if self.select_rvc_voice(win, idx) {
                    self.cfg.persona_engine = 0;
                    let _ = self.set_rvc_enabled(win, true, true);
                    self.switch_workspace(win, 2);
                }
            }
            return;
        }
        if let Some(sf) = cmd_id.strip_prefix("surface.") {
            self.set_surface_theme(win, sf);
            return;
        }
        if let Some(sp) = cmd_id.strip_prefix("spectrum.") {
            self.set_energy_spectrum(win, sp);
            return;
        }
        if let Some(gl) = cmd_id.strip_prefix("glow.") {
            self.set_glow_intensity(win, gl);
            return;
        }

        match cmd_id {
            "audio.toggle_power" => {
                let _ = self.handle_control_cmd(win, "toggle");
            }
            "audio.toggle_focus" => self.toggle_focus_mode(win),
            "audio.mode_fem" => self.switch_voice_mode(win, MODE_FEM),
            "audio.mode_masc" => self.switch_voice_mode(win, MODE_MASC),
            "audio.monitor" => {
                let next = !self.cfg.mon_enable;
                self.set_monitor(win, next);
            }
            "audio.bypass" => {
                let next = !self.bypass;
                self.set_bypass(win, next, true);
            }
            "audio.mute" => {
                let next = !self.muted;
                self.set_mute(win, next);
            }
            "audio.hud" => self.toggle_hud(win),
            "audio.compact" => self.toggle_compact(win),
            "neural.pcnsf" => {
                let next = !self.cfg.pcnsf_enable;
                let _ = self.set_pcnsf_enabled(win, next, true);
            }
            "neural.meanvc" => {
                let next = !self.cfg.meanvc_enable;
                let _ = self.set_meanvc_enabled(win, next, true);
            }
            "neural.seedvc" => {
                let next = !self.cfg.seedvc_enable;
                let _ = self.set_seedvc_enabled(win, next, true);
            }
            "theme.toggle" => self.toggle_theme_surface(win),
            "theme.hc" => {
                let next = !self.cfg.high_contrast;
                self.set_high_contrast(win, next);
            }
            "tool.calibrate" => self.open_calibration(win),
            "tool.wizard" => self.open_setup_wizard(win),
            "tool.diag" => self.open_diagnostics(win),
            "tool.obs" => {
                let url = format!("http://127.0.0.1:{}/overlay", self.cfg.ws_port);
                self.host_clipboard_set(&url);
                if self.cfg.ws_enable {
                    self.push_toast(
                        win,
                        &format!("Copied OBS overlay URL: {url}"),
                        ToastTone::Green,
                        2500,
                    );
                } else {
                    self.push_toast(
                        win,
                        &format!("Copied OBS URL ({url}) — enable Local HTTP API in System → Integrations"),
                        ToastTone::Amber,
                        3600,
                    );
                }
            }
            "tool.undo" => self.undo(win),
            "tool.redo" => self.redo(win),
            _ => {}
        }
        let _ = win.global::<ShellState>();
    }
}

pub(crate) fn compute_route_shield(
    vbcable_missing: bool,
    vbcable_output_disabled: bool,
    engine_state: EngineState,
    last_error_is_vbcable: bool,
    connected_app: Option<&str>,
    live: bool,
) -> (String, &'static str) {
    if vbcable_missing {
        ("Install Virtual Mic".to_string(), "amber")
    } else if engine_state == EngineState::Error && !last_error_is_vbcable {
        ("Audio Error".to_string(), "rose")
    } else if vbcable_output_disabled {
        ("Enable CABLE Output".to_string(), "amber")
    } else if engine_state == EngineState::Error {
        ("Audio Error".to_string(), "rose")
    } else if let Some(app) = connected_app {
        (format!("Live · {app}"), "emerald")
    } else if live {
        ("Virtual Mic Live".to_string(), "emerald")
    } else {
        ("Virtual Mic Ready".to_string(), "indigo")
    }
}

#[cfg(test)]
mod route_shield_tests {
    use super::*;

    #[test]
    fn route_shield_precedence_distinguishes_disabled_vbcable_and_audio_errors() {
        assert_eq!(
            compute_route_shield(true, false, EngineState::Error, false, None, false),
            ("Install Virtual Mic".to_string(), "amber")
        );
        // Unrelated audio error while CABLE Output is disabled surfaces as rose Audio Error
        assert_eq!(
            compute_route_shield(false, true, EngineState::Error, false, None, false),
            ("Audio Error".to_string(), "rose")
        );
        // VB-Cable-caused disabled error surfaces actionable amber Enable CABLE Output
        assert_eq!(
            compute_route_shield(false, true, EngineState::Error, true, None, false),
            ("Enable CABLE Output".to_string(), "amber")
        );
        // Live session with flags cleared renders emerald Virtual Mic Live
        assert_eq!(
            compute_route_shield(false, false, EngineState::Live, false, None, true),
            ("Virtual Mic Live".to_string(), "emerald")
        );
        assert_eq!(
            compute_route_shield(false, false, EngineState::Live, false, Some("Discord"), true),
            ("Live · Discord".to_string(), "emerald")
        );
    }
}
