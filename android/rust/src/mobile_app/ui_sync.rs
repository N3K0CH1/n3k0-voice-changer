// SPDX-License-Identifier: GPL-3.0-or-later
//! Slint UI synchronization: Optical Theme polarity, Shell/Stage/Studio/Routing/Coach/Persona,
//! and Foreground Notification state mirroring.

use std::path::{Path, PathBuf};

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::config::{DENOISE_GTCRN, MODE_MASC, VERSION};
use crate::domain::coach::{project_vocal_sky_stars, COACH_PB_MIN_PCT, PASSAGES};
use crate::domain::rvc::{find_sibling_index, is_contentvec_filename, RvcState};
use crate::jni_bridge;
use crate::motion::{accent_name_to_index, glow_name_to_tier_scale};
use crate::theme::{ensure_custom_accent_contrast, parse_hex, resolve_optical_palette};
use crate::{
    MobileAppearance, MobileCoach, MobileCoachEntry, MobileOptical, MobilePersona,
    MobilePersonaRow, MobileRouting, MobileShell, MobileStage, MobileStudio, MobileWindow, Theme,
};

use super::state::{rgbf_contrasted, MobileCtrl};

impl MobileCtrl {
    pub(crate) fn apply_theme(&mut self, win: &MobileWindow) {
        self.palette = resolve_optical_palette(
            &self.cfg.surface_theme,
            &self.cfg.energy_spectrum,
            self.cfg.high_contrast,
            self.cfg.voice_mode,
            &self.cfg.custom_accent_fem,
            &self.cfg.custom_accent_masc,
        );
        let is_dark = !self.palette.is_light;
        jni_bridge::set_system_bar_appearance(!is_dark);

        self.motion.snap_dark_mode(is_dark);
        self.motion.set_voice_mode(self.cfg.voice_mode == MODE_MASC);
        self.motion.scene.high_contrast = self.cfg.high_contrast;
        self.motion.scene.is_oled = self.cfg.surface_theme == "oled";
        self.motion.scene.accent_index = accent_name_to_index(&self.cfg.energy_spectrum);
        let eff_glow_name = if self.cfg.reduced_motion {
            "none"
        } else {
            self.cfg.glow_intensity.as_str()
        };
        let (eff_tier, eff_glow) = glow_name_to_tier_scale(eff_glow_name, self.cfg.high_contrast);
        self.motion.scene.effects_tier = eff_tier;
        self.motion.scene.glow_scale = eff_glow;

        let custom_fem = rgbf_contrasted(&self.cfg.custom_accent_fem, is_dark, [0.65, 0.55, 0.98]);
        let custom_masc =
            rgbf_contrasted(&self.cfg.custom_accent_masc, is_dark, [0.22, 0.74, 0.97]);
        let (custom_a, custom_b) = if self.cfg.voice_mode == MODE_MASC {
            (custom_masc, custom_fem)
        } else {
            (custom_fem, custom_masc)
        };
        let custom_c = [
            (custom_a[0] + custom_b[0]) * 0.5,
            (custom_a[1] + custom_b[1]) * 0.5,
            (custom_a[2] + custom_b[2]) * 0.5,
        ];
        self.motion.scene.custom_rgb_a = custom_a;
        self.motion.scene.custom_rgb_b = custom_b;
        self.motion.scene.custom_rgb_c = custom_c;

        let active_gpu = self
            .gpu_shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_gpu;
        let th = win.global::<Theme>();
        th.set_dark_mode(is_dark);
        th.set_is_oled(self.cfg.surface_theme == "oled");
        th.set_high_contrast(self.cfg.high_contrast);
        th.set_reduced_motion(self.cfg.reduced_motion || self.cfg.glow_intensity == "none");
        th.set_accent_variant(self.cfg.energy_spectrum.clone().into());
        th.set_glow_intensity(eff_glow_name.into());
        th.set_voice_mode(self.cfg.voice_mode);
        th.set_mode_blend(self.motion.scene.mode_blend);
        th.set_error_blend(self.motion.scene.error_blend);
        th.set_gpu_atmosphere_active(self.gpu_atmosphere_should_be_active(active_gpu));
        if let Some(c) = parse_hex(&self.cfg.custom_accent_fem) {
            th.set_custom_accent_a(ensure_custom_accent_contrast(c, !is_dark).to_slint());
        }
        if let Some(c) = parse_hex(&self.cfg.custom_accent_masc) {
            th.set_custom_accent_b(ensure_custom_accent_contrast(c, !is_dark).to_slint());
        }
        th.set_cta_primary(self.palette.accent.to_slint());
        th.set_cta_secondary(self.palette.accent2.to_slint());
        th.set_text_on_accent(self.palette.on_accent.to_slint());

        win.global::<MobileShell>().set_is_light(!is_dark);

        let ap = win.global::<MobileAppearance>();
        ap.set_surface_theme(self.cfg.surface_theme.clone().into());
        ap.set_energy_spectrum(self.cfg.energy_spectrum.clone().into());
        ap.set_high_contrast(self.cfg.high_contrast);
        ap.set_glow_intensity(eff_glow_name.into());
        let active_custom_hex = if self.cfg.voice_mode == MODE_MASC {
            &self.cfg.custom_accent_masc
        } else {
            &self.cfg.custom_accent_fem
        };
        ap.set_custom_accent_hex(active_custom_hex.to_ascii_lowercase().into());

        self.update_satellites();
        self.sync_coach_ui(win);
        self.mark_charts_dirty();
        self.motion.wake();
        win.window().request_redraw();
    }

    pub(crate) fn sync_foreground_notification(&self) {
        let target = if self.routing.bridge_connected {
            if self.routing.call_mode_enabled {
                "Discord + Calls"
            } else if self.routing.all_apps_mode {
                "All Apps"
            } else {
                &self.routing.target_apps_summary
            }
        } else {
            "Headphone Monitor"
        };
        let vmode = if self.cfg.voice_mode == MODE_MASC {
            "Masculine"
        } else {
            "Feminine"
        };
        let emode = if self.cfg.rvc_enable && !self.thermal_stepped_down {
            "Persona"
        } else if self.cfg.neural_polish && !self.bt_sco_active && !self.thermal_stepped_down {
            "Hybrid"
        } else {
            "Pure DSP"
        };
        let summary = format!(
            "{} · {} {} · {} ({:.2}×)",
            target, vmode, emode, self.cfg.preset, self.cfg.formant
        );
        jni_bridge::set_last_live_is_bridge(self.live && self.routing.bridge_connected);
        jni_bridge::update_foreground_state(
            self.live,
            self.effective_bypass(),
            self.muted,
            &summary,
        );
    }

    pub(crate) fn sync_shell(&mut self, win: &MobileWindow) {
        let sh = win.global::<MobileShell>();
        sh.set_version_label(format!("v{VERSION}").into());
        sh.set_engine_state(if self.live { "live" } else { "stopped" }.into());
        let emode = if self.cfg.rvc_enable {
            2
        } else if self.cfg.neural_polish {
            1
        } else {
            0
        };
        sh.set_engine_mode(emode);
        sh.set_voice_mode(self.cfg.voice_mode);
        sh.set_bypassed(self.effective_bypass());
        sh.set_muted(self.muted);
        sh.set_monitor_on(self.monitor_on);
        sh.set_headphones_connected(self.headphones_connected);
        sh.set_routing_tier(self.routing.detected_tier);
        sh.set_virtual_mic_active(self.routing.bridge_connected && self.live);
        let rbadge = if self.routing.bridge_connected {
            let tier = if self.routing.detected_tier == 2 {
                "Shizuku Virtual Mic"
            } else {
                "Wireless Virtual Mic"
            };
            if self.live {
                format!(
                    "{tier} → {}",
                    if self.routing.all_apps_mode {
                        "All Apps"
                    } else {
                        &self.routing.target_apps_summary
                    }
                )
            } else {
                format!("{tier} Ready · Tap Go Live")
            }
        } else {
            "Standalone · Tap to set up Virtual Mic".into()
        };
        sh.set_routing_badge(rbadge.into());
        sh.set_bt_sco_badge(if self.bt_sco_active {
            "Bluetooth SCO 16 kHz active — resampling to 48 kHz & pausing FlashSR to save battery"
                .into()
        } else {
            SharedString::default()
        });
        sh.set_thermal_badge(if self.thermal_stepped_down {
            "High device temperature — stepped down to Pure DSP for glitch-free audio".into()
        } else {
            SharedString::default()
        });

        let st = win.global::<MobileStage>();
        st.set_active_preset(self.cfg.preset.clone().into());
        st.set_pitch_mode(self.cfg.pitch_mode);
        let dmode = if self.cfg.denoise <= 0.01 {
            0
        } else if self.cfg.denoise_mode == DENOISE_GTCRN {
            2
        } else {
            1
        };
        st.set_denoise_mode(dmode);
        st.set_formant(self.cfg.formant as f32);
        st.set_target_hz(self.cfg.target_hz as f32);
        st.set_pitch_st(self.cfg.pitch_st as f32);
        st.set_auto_formant(self.cfg.auto_formant);
        st.set_pitch_window(self.cfg.pitch_window_s);

        if !self.live {
            if self.cfg.f0_est > 50.0 {
                st.set_profile_f0(format!("{:.0} Hz", self.cfg.f0_est).into());
                st.set_profile_f0_prog(self.cfg.profile_conf.clamp(0.0, 1.0) as f32);
                st.set_profile_f0_sub(
                    if self.cfg.profile_conf >= 0.9 {
                        "saved baseline"
                    } else {
                        "learning…"
                    }
                    .into(),
                );
            } else {
                st.set_profile_f0("— Hz".into());
                st.set_profile_f0_prog(0.0);
                st.set_profile_f0_sub("speak to learn".into());
            }
            if self.cfg.timbre_est > 500.0 {
                st.set_profile_timbre(format!("{:.0} Hz", self.cfg.timbre_est).into());
                st.set_profile_timbre_prog(self.cfg.profile_conf.clamp(0.0, 1.0) as f32);
                st.set_profile_timbre_sub(
                    if self.cfg.profile_conf >= 0.9 {
                        "4/4"
                    } else {
                        "…"
                    }
                    .into(),
                );
            } else {
                st.set_profile_timbre("— Hz".into());
                st.set_profile_timbre_prog(0.0);
                st.set_profile_timbre_sub("0/4".into());
            }
            st.set_profile_applied("+0.0 st".into());
        }

        let su = win.global::<MobileStudio>();
        su.set_body(self.cfg.body as f32);
        su.set_eq_pres(self.cfg.eq_pres as f32);
        su.set_eq_sib(self.cfg.eq_sib as f32);
        su.set_eq_air(self.cfg.eq_air as f32);
        su.set_breath(self.cfg.breath as f32);
        su.set_light(self.cfg.light as f32);
        su.set_fric(self.cfg.fric as f32);
        su.set_denoise(self.cfg.denoise as f32);
        su.set_gate_db(self.cfg.gate as f32);
        su.set_comp(self.cfg.comp as f32);
        su.set_auto_gate(self.cfg.auto_gate);
        su.set_auto_level(self.cfg.auto_level);
        su.set_low_latency(self.cfg.low_latency);
        su.set_flashsr_on(self.cfg.neural_polish && !self.cfg.rvc_enable);

        let rt = win.global::<MobileRouting>();
        rt.set_detected_tier(self.routing.detected_tier);
        rt.set_shizuku_installed(self.routing.shizuku_installed);
        rt.set_shizuku_running(self.routing.shizuku_running);
        rt.set_shizuku_authorized(self.routing.shizuku_authorized);
        rt.set_wireless_paired(self.routing.wireless_paired);
        rt.set_write_secure_granted(self.routing.write_secure_granted);
        rt.set_bridge_connected(self.routing.bridge_connected);
        rt.set_boot_auto_start(self.routing.boot_auto_start);
        rt.set_all_apps_mode(self.routing.all_apps_mode);
        rt.set_target_apps_summary(self.routing.target_apps_summary.clone().into());
        rt.set_wizard_step(self.routing.wizard_step);
        rt.set_wizard_status(self.routing.wizard_status.clone().into());
        rt.set_oem_hint(self.routing.oem_hint.clone().into());
        rt.set_pairing_code_busy(self.routing.pairing_busy);
        rt.set_floating_orb_enabled(self.routing.floating_orb_enabled);
        rt.set_overlay_permission_granted(self.routing.overlay_granted);
        rt.set_battery_unrestricted(self.routing.battery_unrestricted);
        rt.set_call_hal_probed(self.routing.call_hal_probed);
        rt.set_call_hal_supported(self.routing.call_hal_supported);
        rt.set_call_hal_summary(self.routing.call_hal_summary.clone().into());
        rt.set_call_mode_enabled(self.routing.call_mode_enabled);
        rt.set_monitor_volume(self.cfg.mon_gain as f32);

        let opt = win.global::<MobileOptical>();
        opt.set_hero_subtitle(
            if self.live {
                if self.routing.bridge_connected {
                    format!(
                        "Routing → {} · Tap orb to Stop",
                        if self.routing.all_apps_mode {
                            "All Apps"
                        } else {
                            &self.routing.target_apps_summary
                        }
                    )
                } else {
                    "Live on local headphones · Tap orb to Stop".into()
                }
            } else {
                "Tap orb to Go Live · Tap Focus for Aquarium".into()
            }
            .into(),
        );

        self.sync_coach_ui(win);
        self.sync_persona_ui(win);
    }

    pub(crate) fn sync_coach_ui(&mut self, win: &MobileWindow) {
        let co = win.global::<MobileCoach>();
        co.set_active(self.coach_active);
        co.set_goal_idx(self.coach_goal as i32);
        co.set_auto_bypass(self.coach_auto_bypass);
        co.set_passage_idx(self.coach_passage as i32);
        co.set_passage_text(PASSAGES[self.coach_passage % PASSAGES.len()].into());

        let mut best_pct = 0.0f64;
        let mut total_s = 0u32;
        for s in &self.cfg.coach_history {
            if s.in_zone_pct > best_pct {
                best_pct = s.in_zone_pct;
            }
            total_s = total_s.saturating_add(s.seconds);
        }

        // Project newest 12 sessions left -> right via shared `domain::coach::project_vocal_sky_stars`
        let hist_len = self.cfg.coach_history.len();
        let is_dark = self.cfg.surface_theme != "porcelain";
        let rev_recent: Vec<_> = self.cfg.coach_history.iter().rev().take(12).cloned().collect();
        self.motion.scene.sky_stars =
            project_vocal_sky_stars(&rev_recent, 12, -1, is_dark, self.cfg.high_contrast);

        let rows: Vec<MobileCoachEntry> = self
            .cfg
            .coach_history
            .iter()
            .rev()
            .take(12)
            .map(|s| MobileCoachEntry {
                date: s.date.clone().into(),
                summary: format!(
                    "{}: {:.0}% in zone · {:.0} Hz",
                    s.goal, s.in_zone_pct, s.avg_f0
                )
                .into(),
            })
            .collect();

        co.set_best_pct_text(format!("{best_pct:.0}%").into());
        co.set_best_is_pb(best_pct >= COACH_PB_MIN_PCT);
        co.set_longest_streak_text(format!("{:.1} s", self.coach_best_streak_s).into());
        co.set_total_practice_text(
            format!("{}m · {}×", (total_s + 30) / 60, hist_len).into(),
        );
        co.set_history(ModelRc::new(VecModel::from(rows)));
    }

    pub(crate) fn sync_persona_ui(&self, win: &MobileWindow) {
        let pe = win.global::<MobilePersona>();
        let vec_ready = self.resolve_contentvec_path().is_some();
        pe.set_contentvec_ready(vec_ready);
        pe.set_active_voice(self.cfg.rvc_voice_path.clone().into());
        pe.set_active_index(self.cfg.rvc_index_path.clone().into());
        pe.set_ep_pref(self.cfg.rvc_ep);
        pe.set_rvc_pitch_st(self.cfg.rvc_pitch_st as f32);
        pe.set_rvc_target_hz(self.cfg.rvc_target_hz as f32);
        pe.set_rvc_index_rate(self.cfg.rvc_index_rate as f32);
        pe.set_rvc_protect(self.cfg.rvc_protect as f32);
        pe.set_rvc_rms_mix(self.cfg.rvc_rms_mix as f32);
        pe.set_rvc_auto_pitch(self.cfg.rvc_auto_pitch);

        // Typed RvcState matching C11 SSOT (`-1=Error, 0=Off, 1=Active, 2=Loaded, 3=Loading`)!
        let rvc_st = RvcState::from(self.last_tel.rvc_state);
        let (st_txt, st_det) = if self.cfg.rvc_voice_path.is_empty() {
            (
                "No Persona model selected".to_string(),
                "Import an RVC v2 .onnx voice model (ContentVec + SwiftF0 supported)".to_string(),
            )
        } else {
            let vname = Path::new(&self.cfg.rvc_voice_path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Voice");
            if !vec_ready {
                (
                    format!("{vname} · Needs ContentVec"),
                    "Download or import ContentVec v2 (vec-768-layer-12.onnx) to enable RVC inference"
                        .into(),
                )
            } else if self.live && self.cfg.rvc_enable {
                match rvc_st {
                    RvcState::Loading => (
                        format!("Loading {vname}…"),
                        "Initializing ONNX Runtime session on device".into(),
                    ),
                    RvcState::Active => (
                        format!("Persona Active · {vname}"),
                        format!("Running RVC v2 ({} Hz)", self.last_tel.rvc_sr.max(40_000)),
                    ),
                    RvcState::Loaded => (
                        format!("Persona Loaded · {vname}"),
                        "Model ready in RAM — speak to synthesize".into(),
                    ),
                    RvcState::Error => (
                        format!("Load Failed · {vname}"),
                        "Check voice .onnx & ContentVec compatibility".into(),
                    ),
                    RvcState::Off => (
                        format!("Selected · {vname}"),
                        "Ready for live RVC v2 Persona synthesis".into(),
                    ),
                }
            } else {
                (
                    format!("Ready · {vname}"),
                    if self.cfg.rvc_index_path.is_empty() {
                        "Tap Go Live on Stage to speak with this voice".into()
                    } else {
                        "FAISS .index attached · Tap Go Live to activate".into()
                    },
                )
            }
        };
        pe.set_status_text(st_txt.into());
        pe.set_status_detail(st_det.into());

        let mut rows = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.paths.rvc_voices_dir) {
            let mut files: Vec<PathBuf> = rd
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("onnx"))
                        && !is_contentvec_filename(p)
                })
                .collect();
            files.sort();
            for p in files {
                let name = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Voice")
                    .to_string();
                let pstr = p.to_string_lossy().into_owned();
                let has_idx = find_sibling_index(&p).is_some()
                    || (pstr == self.cfg.rvc_voice_path && !self.cfg.rvc_index_path.is_empty());
                rows.push(MobilePersonaRow {
                    name: name.into(),
                    active: pstr == self.cfg.rvc_voice_path,
                    path: pstr.into(),
                    has_index: has_idx,
                });
            }
        }
        pe.set_voices(ModelRc::new(VecModel::from(rows)));
    }
}
