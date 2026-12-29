// SPDX-License-Identifier: GPL-3.0-or-later
//! OpenGL ES 3.0 3-layer Vocal Prism texture binding, software fallback, satellites,
//! pitch-ribbon resampling, and throttled 20 Hz tiny-skia HiDPI chart rendering.

use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image};

use crate::charts::{render_resonance_bar_hidpi, render_vocal_weight_hidpi, ChainStage};
use crate::config::{DENOISE_GTCRN, PITCH_OFF};
use crate::domain::coach::COACH_BANDS;
use crate::domain::telemetry::resample_pitch_ribbon;
use crate::gpu_renderer::borrowed_gl_image;
use crate::motion::{scene_static_visual_key, DspSatellite};
use crate::software_canvas::{
    render_core_software, render_pitch_ribbon_software, render_vocal_sky_software,
};
use crate::{
    MobileCoach, MobileLab, MobileOptical, MobileShell, MobileStage, MobileStudio, MobileWindow,
    Theme,
};

use super::state::MobileCtrl;

impl MobileCtrl {
    pub(crate) fn update_satellites(&mut self) {
        use crate::motion::tokens;
        let dark = self.cfg.surface_theme != "porcelain";
        let hc = self.cfg.high_contrast;
        let sats = &mut self.motion.scene.satellites;
        sats.clear();
        sats.push(DspSatellite {
            rgb: if hc {
                if dark { tokens::HC_DARK_GOLD } else { tokens::HC_LIGHT_CTA_B }
            } else if dark {
                tokens::PURPLE_DARK
            } else {
                tokens::PURPLE_LIGHT
            },
            phase_offset: 0.0,
            activity: if self.live { 0.85 } else { 0.25 },
            outward: false,
            warning: false,
        });
        if self.cfg.denoise > 0.01 {
            sats.push(DspSatellite {
                rgb: if hc {
                    if dark { tokens::HC_DARK_CYAN } else { tokens::HC_LIGHT_CYAN }
                } else if dark {
                    tokens::CYAN_DARK
                } else {
                    tokens::CYAN_LIGHT
                },
                phase_offset: 1.5,
                activity: self.cfg.denoise as f32,
                outward: false,
                warning: false,
            });
        }
        if self.cfg.neural_polish
            && !self.cfg.rvc_enable
            && !self.bt_sco_active
            && !self.thermal_stepped_down
        {
            sats.push(DspSatellite {
                rgb: if hc {
                    if dark { tokens::HC_DARK_ACCENT_A } else { tokens::HC_LIGHT_ACCENT_B }
                } else if dark {
                    tokens::FEM_C_DARK
                } else {
                    tokens::FEM_C_LIGHT
                },
                phase_offset: 3.1,
                activity: 0.80,
                outward: true,
                warning: false,
            });
        }
        if self.cfg.rvc_enable && !self.thermal_stepped_down {
            sats.push(DspSatellite {
                rgb: if hc {
                    if dark { tokens::HC_DARK_EMERALD } else { tokens::HC_LIGHT_EMERALD }
                } else if dark {
                    tokens::EMERALD_DARK
                } else {
                    tokens::EMERALD_LIGHT
                },
                phase_offset: 4.5,
                activity: 0.90,
                outward: true,
                warning: false,
            });
        }
    }

    pub(crate) fn sync_pitch_ribbon_samples(&mut self) {
        let (lo_hz, hi_hz, _) = COACH_BANDS[self.coach_goal];
        resample_pitch_ribbon(
            &self.pitch_chart.points,
            self.pitch_chart.span_s,
            self.pitch_chart.target_hz,
            (lo_hz, hi_hz),
            &mut self.motion.scene,
        );
    }

    pub(crate) fn rebind_gpu_textures_if_needed(&mut self, win: &MobileWindow) {
        let (active_gpu, gl_epoch, core_tex, ribbon_tex, sky_tex) = {
            let g = self.gpu_shared.lock().unwrap_or_else(|e| e.into_inner());
            (g.active_gpu, g.gl_epoch, g.core_tex, g.ribbon_tex, g.sky_tex)
        };
        let opt = win.global::<MobileOptical>();
        if !active_gpu {
            win.global::<Theme>().set_gpu_atmosphere_active(false);
            if self.bound_gl_epoch != gl_epoch || self.bound_sky_tex_id != 0 {
                opt.set_core_image(Image::default());
                opt.set_ribbon_image(Image::default());
                opt.set_sky_image(Image::default());
                self.bound_gl_epoch = gl_epoch;
                self.bound_sky_tex_id = 0;
                self.last_sw_scene_fp = 0;
                if let Ok(mut g) = self.gpu_shared.lock() {
                    g.bound_sky_tex_id = 0;
                }
            }
            return;
        }
        win.global::<Theme>()
            .set_gpu_atmosphere_active(self.gpu_atmosphere_should_be_active(true));
        let mut sky_id_changed = false;
        if gl_epoch != self.bound_gl_epoch {
            self.bound_gl_epoch = gl_epoch;
            if let Some(img) = core_tex.and_then(borrowed_gl_image) {
                opt.set_core_image(img);
            }
            if let Some(img) = ribbon_tex.and_then(borrowed_gl_image) {
                opt.set_ribbon_image(img);
            }
            if let Some((id, w, h)) = sky_tex {
                self.bound_sky_tex_id = id;
                sky_id_changed = true;
                if let Some(img) = borrowed_gl_image((id, w, h)) {
                    opt.set_sky_image(img);
                }
            }
        } else if let Some((id, w, h)) = sky_tex {
            if id != self.bound_sky_tex_id {
                self.bound_sky_tex_id = id;
                sky_id_changed = true;
                if let Some(img) = borrowed_gl_image((id, w, h)) {
                    opt.set_sky_image(img);
                }
            }
        }
        if sky_id_changed {
            let mut g = self.gpu_shared.lock().unwrap_or_else(|e| e.into_inner());
            g.bound_sky_tex_id = self.bound_sky_tex_id;
        }
    }

    pub(crate) fn sync_gpu_and_charts(&mut self, win: &MobileWindow) {
        let active_tab = win.global::<MobileShell>().get_active_tab();
        let focus = win.global::<MobileShell>().get_focus_mode();
        let render_sky = active_tab == 3 && !focus;
        let dpr = win.window().scale_factor().clamp(1.0, 3.0);

        let sky_w_log = win.get_coach_sky_w().max(260.0);
        let sky_h_log = win.get_coach_sky_h().max(72.0);
        let sky_aspect = (sky_w_log / sky_h_log).clamp(1.5, 28.0);
        self.motion.scene.sky_corner_frac = (11.0 / sky_h_log.max(40.0)).clamp(0.02, 0.48);
        self.motion.scene.orb_center = [
            win.get_orb_center_x().clamp(0.05, 0.95),
            win.get_orb_center_y().clamp(0.05, 0.95),
        ];
        let (rib_w, rib_h) = if focus {
            (
                win.get_focus_ribbon_w().max(180.0),
                win.get_focus_ribbon_h().max(40.0),
            )
        } else {
            (
                win.get_stage_ribbon_w().max(240.0),
                win.get_stage_ribbon_h().max(40.0),
            )
        };
        self.motion.scene.ribbon_aspect = (rib_w / rib_h).clamp(2.5, 16.0);
        self.motion.set_sky_view(render_sky, sky_aspect);

        let sky_w_px = ((sky_w_log * dpr).round() as u32).clamp(320, 1600);
        let sky_h_px = ((sky_h_log * dpr).round() as u32).clamp(72, 600);

        let th = win.global::<Theme>();
        th.set_mode_blend(self.motion.scene.mode_blend);
        th.set_error_blend(self.motion.scene.error_blend);

        let now = Instant::now();
        let sky_idle_only = self.motion.is_sky_idle_only();
        let animated_due = if !self.motion.is_idle_frozen() {
            if sky_idle_only {
                let due = now.saturating_duration_since(self.last_sw_draw_at)
                    >= Duration::from_millis(80);
                if due {
                    self.last_sw_draw_at = now;
                }
                due
            } else {
                true
            }
        } else {
            false
        };
        let gpu_fp =
            scene_static_visual_key(&self.motion.scene, render_sky, (sky_w_px, sky_h_px));
        let fp_changed = gpu_fp != self.last_gpu_scene_fp;
        let upload_scene = animated_due || fp_changed || self.bound_gl_epoch == 0;

        let active_gpu = {
            let mut g = self.gpu_shared.lock().unwrap_or_else(|e| e.into_inner());
            if upload_scene && g.active_gpu {
                g.scene = std::sync::Arc::new(self.motion.scene.clone());
            }
            g.render_sky = render_sky;
            g.sky_desired_size = (sky_w_px, sky_h_px);
            g.active_gpu
        };

        let opt = win.global::<MobileOptical>();
        self.rebind_gpu_textures_if_needed(win);

        if active_gpu {
            self.last_gpu_scene_fp = gpu_fp;
            if animated_due || fp_changed {
                win.window().request_redraw();
            }
        } else {
            let sw_sky_w = ((sky_w_log * dpr.min(1.5)).round() as u32).clamp(320, 960);
            let sw_sky_h = ((sky_h_log * dpr.min(1.5)).round() as u32).clamp(72, 320);
            let sw_fp = scene_static_visual_key(&self.motion.scene, render_sky, (sw_sky_w, sw_sky_h));
            let sw_due = sw_fp != self.last_sw_scene_fp
                || (!self.motion.is_idle_frozen()
                    && now.saturating_duration_since(self.last_sw_draw_at)
                        >= Duration::from_millis(40));
            if sw_due {
                self.last_sw_draw_at = now;
                self.last_sw_scene_fp = sw_fp;
                opt.set_core_image(render_core_software(&self.motion.scene, 256));
                opt.set_ribbon_image(render_pitch_ribbon_software(&self.motion.scene, 640, 108));
                if render_sky {
                    opt.set_sky_image(render_vocal_sky_software(&self.motion.scene, sw_sky_w, sw_sky_h));
                }
            }
        }

        if self.last_chart_ms.elapsed() < Duration::from_millis(50) {
            return;
        }
        let sys_subtab = if active_tab == 4 {
            win.global::<MobileShell>().get_system_subtab()
        } else {
            -1
        };
        if active_tab == 4 && sys_subtab != 1 {
            // Test Lab subtab hidden — zero waveform rasterization when on Routing or Appearance!
            return;
        }

        let (dim_a, dim_b, dim_c, dim_d) = match active_tab {
            0 => (
                (win.get_stage_pitch_w().max(260.0) as u32).min(900),
                (win.get_stage_pitch_h().max(120.0) as u32).min(360),
                (win.get_stage_res_w().max(260.0) as u32).min(900),
                (win.get_stage_res_h().max(24.0) as u32).min(48),
            ),
            1 => (
                (win.get_studio_eq_w().max(260.0) as u32).min(900),
                (win.get_studio_eq_h().max(120.0) as u32).min(360),
                (win.get_studio_vowel_w().max(260.0) as u32).min(900),
                (win.get_studio_chain_w().max(260.0) as u32).min(900),
            ),
            3 => (
                (win.get_coach_corridor_w().max(260.0) as u32).min(900),
                (win.get_coach_corridor_h().max(120.0) as u32).min(360),
                0,
                0,
            ),
            4 => (
                (win.get_lab_wave_w().max(260.0) as u32).min(900),
                (win.get_lab_wave_h().max(80.0) as u32).min(240),
                0,
                0,
            ),
            _ => return,
        };
        let layout_key = (active_tab, sys_subtab, dim_a, dim_b, dim_c, dim_d);
        let layout_changed = layout_key != self.last_chart_layout;
        let active_anim = self.live
            || self.lab_playing_wet
            || self.lab_playing_dry
            || self.eq_chart.drag_idx >= 0;
        if !self.charts_dirty && !layout_changed && !active_anim {
            // Strict 0 Hz idle Skia rasterization when stopped, clean, and unchanged!
            return;
        }
        self.last_chart_ms = Instant::now();
        self.last_chart_layout = layout_key;
        self.charts_dirty = false;

        match active_tab {
            0 => {
                let (pw, ph, rw, rh) = (dim_a, dim_b, dim_c, dim_d);
                let st = win.global::<MobileStage>();
                st.set_pitch_chart(self.pitch_chart.render_hidpi(pw, ph, dpr, &self.palette));
                st.set_resonance_bar(render_resonance_bar_hidpi(
                    rw,
                    rh,
                    dpr,
                    self.last_tel.timbre_est,
                    self.last_tel.f1_hz,
                    self.last_tel.f2_hz,
                    &self.palette,
                ));
            }
            1 => {
                let su = win.global::<MobileStudio>();
                let (ew, eh) = (dim_a, dim_b);
                let flashsr_eff = self.cfg.neural_polish
                    && !self.cfg.rvc_enable
                    && !self.bt_sco_active
                    && !self.thermal_stepped_down;
                let rvc_eff = self.cfg.rvc_enable && !self.thermal_stepped_down;
                self.eq_chart.flashsr_on = flashsr_eff;
                su.set_eq_chart(self.eq_chart.render_hidpi(ew, eh, dpr, &self.palette));
                let vw = dim_c;
                let vh = (win.get_studio_vowel_h().max(120.0) as u32).min(360);
                su.set_vowel_chart(self.vowel_chart.render_hidpi(vw, vh, dpr, &self.palette));
                let ww = (win.get_studio_weight_w().max(240.0) as u32).min(900);
                let wh = (win.get_studio_weight_h().max(42.0) as u32).min(64);
                let h12_valid = self.live
                    && self.last_tel.tprog > 0.0
                    && self.last_tel.h12_ema.is_finite()
                    && self.last_tel.h12_ema != 0.0
                    && self.last_tel.h12_ema.abs() < 40.0;
                su.set_weight_bar(render_vocal_weight_hidpi(
                    ww,
                    wh,
                    dpr,
                    if h12_valid { self.last_tel.h12_ema } else { 0.0 },
                    self.last_tel.h1_boost_db,
                    h12_valid && self.live,
                    !self.effective_bypass(),
                    &self.palette,
                ));
                let cw = dim_d;
                let ch = (win.get_studio_chain_h().max(48.0) as u32).min(120);
                if self.chain_chart.stages.len() != 5 {
                    self.chain_chart.stages = vec![
                        ChainStage { id: "mic", label: "Mic".into(), sub: String::new(), active: false, accent: false },
                        ChainStage { id: "denoise", label: "Denoise".into(), sub: String::new(), active: false, accent: false },
                        ChainStage { id: "engine", label: String::new(), sub: String::new(), active: false, accent: true },
                        ChainStage { id: "polish", label: "FlashSR".into(), sub: String::new(), active: false, accent: false },
                        ChainStage { id: "out", label: String::new(), sub: String::new(), active: false, accent: true },
                    ];
                }
                let eff_byp = self.effective_bypass();
                let st = &mut self.chain_chart.stages;
                st[0].sub.clear();
                st[0].sub.push_str(if self.bt_sco_active { "16k SCO" } else { "48kHz" });
                st[0].active = self.live;
                st[1].sub.clear();
                st[1].sub.push_str(if self.cfg.denoise <= 0.01 {
                    "off"
                } else if self.cfg.denoise_mode == DENOISE_GTCRN {
                    "GTCRN"
                } else {
                    "Bark"
                });
                st[1].active = self.cfg.denoise > 0.01;
                st[2].label.clear();
                st[2].label.push_str(if rvc_eff {
                    "RVC v2"
                } else if self.cfg.pitch_mode == PITCH_OFF {
                    "Cepstral"
                } else {
                    "PSOLA"
                });
                st[2].sub = format!("{:.0}ms", self.last_tel.lat_ms);
                st[2].active = self.live && !eff_byp;
                st[3].sub.clear();
                st[3].sub.push_str(if flashsr_eff { "48k air" } else { "off" });
                st[3].active = flashsr_eff;
                st[4].label.clear();
                st[4].label.push_str(if self.routing.bridge_connected { "VMic" } else { "Mon" });
                st[4].sub.clear();
                st[4].sub.push_str(if self.routing.bridge_connected { "Discord" } else { "Local" });
                st[4].active = self.live;
                self.chain_chart.bypassed = self.effective_bypass();
                self.chain_chart.muted = self.effective_mute();
                su.set_chain_chart(self.chain_chart.render_hidpi(cw, ch, dpr, &self.palette));
            }
            3 => {
                let (cw, ch) = (dim_a, dim_b);
                win.global::<MobileCoach>()
                    .set_corridor_chart(self.coach_chart.render_hidpi(cw, ch, dpr, &self.palette));
                let vw = cw;
                let vh = 158u32;
                win.global::<MobileStudio>()
                    .set_vowel_chart(self.vowel_chart.render_hidpi(vw, vh, dpr, &self.palette));
            }
            4 => {
                let (ww, wh) = (dim_a, dim_b);
                win.global::<MobileLab>()
                    .set_waveform_chart(self.wave_chart.render_hidpi(ww, wh, dpr, &self.palette));
            }
            _ => {}
        }
    }
}
