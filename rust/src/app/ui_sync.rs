//! Granular `DirtyFlags`-driven UI sync, idle-gated HiDPI chart rasterization,
//! theme application, tray/HUD sync, and lazy `/status` JSON builder.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use serde_json::{json, Value};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::charts::{
    render_hsv_hue_bar_hidpi, render_hsv_sv_box_hidpi, render_level_meter_hidpi, render_logo_hidpi,
    render_power_button_hidpi, render_resonance_bar_hidpi, render_vocal_weight_hidpi,
};
use crate::config::{
    format_param, pitch_word, preset_by_name, presets_for, timbre_word, virtual_mic_desc,
    APP_NAME, DENOISE_GTCRN, IS_WIN, MODE_MASC, PITCH_AUTO, PITCH_FIXED, PITCH_OFF, VERSION,
};
use crate::engine_ffi::FullTelemetry;
use crate::integrations::TrayState;
use crate::theme::{parse_hex, resolve_palette, Rgba, ThemePalette, THEME_CHOICES};

use super::core::{ActiveModal, EngineState};
use super::state::{DirtyFlags, StudioController};
use super::{MainWindow, Theme};

fn len_px(l: f32, fallback: u32, min_v: u32) -> u32 {
    if l.is_finite() && l >= 1.0 {
        (l.round() as u32).max(min_v)
    } else {
        fallback.max(min_v)
    }
}

pub(crate) fn apply_theme_to_global(th: Theme<'_>, p: &ThemePalette, reduced_motion: bool) {
    th.set_bg(p.bg_top.to_slint());
    th.set_bg_alt(p.bg_bottom.to_slint());
    th.set_rail_bg(p.rail_bg.to_slint());
    th.set_card(p.card_bg.to_slint());
    th.set_card_2(p.surface.to_slint());
    th.set_modal_bg(p.popup.to_slint());
    th.set_input(p.well.to_slint());
    let border_hi = if p.high_contrast {
        p.card_border
    } else if p.is_light {
        Rgba::rgba(15, 23, 42, 96)
    } else {
        p.surface_hi
    };
    th.set_border(p.card_border.to_slint());
    th.set_border_hi(border_hi.to_slint());
    th.set_text(p.text.to_slint());
    th.set_muted(p.muted.to_slint());
    th.set_faint(p.faint.to_slint());
    th.set_accent(p.accent.to_slint());
    th.set_accent_hi(p.accent_hi.to_slint());
    th.set_accent_lo(p.accent.with_alpha_f(if p.is_light { 0.14 } else { 0.24 }).to_slint());
    th.set_pink(p.accent2.to_slint());
    th.set_pink_hi(p.accent2_hi.to_slint());
    th.set_on_accent(p.on_accent.to_slint());
    th.set_green(p.green.to_slint());
    th.set_amber(p.amber.to_slint());
    th.set_red(p.red.to_slint());
    th.set_cyan(p.input_col.to_slint());
    th.set_notice_bg(if p.is_light {
        Rgba::rgb(254, 243, 199).to_slint()
    } else {
        Rgba::rgb(38, 27, 18).to_slint()
    });
    th.set_notice_border(p.amber.with_alpha_f(0.55).to_slint());
    th.set_badge_bg(p.surface.to_slint());
    th.set_live_badge_bg(p.green.with_alpha_f(if p.is_light { 0.16 } else { 0.18 }).to_slint());
    let (danger_bg, danger_fg, amber_bg, amber_fg) = if p.is_light {
        (
            Rgba::rgb(254, 226, 226).to_slint(),
            Rgba::rgb(153, 27, 27).to_slint(),
            Rgba::rgb(254, 243, 199).to_slint(),
            Rgba::rgb(146, 64, 14).to_slint(),
        )
    } else {
        (
            Rgba::rgb(58, 21, 30).to_slint(),
            Rgba::rgb(254, 202, 202).to_slint(),
            Rgba::rgb(53, 36, 16).to_slint(),
            Rgba::rgb(253, 230, 138).to_slint(),
        )
    };
    th.set_danger_bg(danger_bg);
    th.set_danger_fg(danger_fg);
    th.set_amber_bg(amber_bg);
    th.set_amber_fg(amber_fg);
    th.set_is_light(p.is_light);
    th.set_reduced_motion(reduced_motion);
}

impl StudioController {
    /// Initialize compile-time version labels from `config::VERSION` (Cargo workspace SSOT).
    pub fn sync_initial_static_labels(&self, win: &MainWindow) {
        win.set_version_label(SharedString::from(format!("v{VERSION}")));
        win.set_update_text(SharedString::from(format!("Running {APP_NAME} v{VERSION}")));
    }

    pub fn apply_theme(&mut self, win: &MainWindow) {
        self.pal = resolve_palette(
            &self.cfg.theme_name,
            self.cfg.voice_mode,
            &self.cfg.custom_accent_fem,
            &self.cfg.custom_accent_masc,
        );
        let p = &self.pal;
        apply_theme_to_global(win.global::<Theme>(), p, self.cfg.reduced_motion);
        if let Some(ref hud) = self.hud_win {
            apply_theme_to_global(hud.global::<Theme>(), p, self.cfg.reduced_motion);
        }

        let dpr = win.window().scale_factor().max(1.0);
        win.set_logo_img(render_logo_hidpi(64, dpr, p));
        win.set_pitch_in_color(p.input_col.to_slint());
        win.set_pitch_out_color(p.accent2_hi.to_slint());

        if let Some(c) = parse_hex(&self.cfg.custom_accent_fem) {
            win.set_fem_accent_swatch(c.to_slint());
        }
        if let Some(c) = parse_hex(&self.cfg.custom_accent_masc) {
            win.set_masc_accent_swatch(c.to_slint());
        }

        let theme_labels: Vec<SharedString> = THEME_CHOICES
            .iter()
            .map(|(_, l)| SharedString::from(*l))
            .collect();
        win.set_sys_theme_labels(ModelRc::new(VecModel::from(theme_labels)));
        let tidx = THEME_CHOICES
            .iter()
            .position(|(id, _)| *id == self.cfg.theme_name)
            .unwrap_or(0) as i32;
        win.set_sys_theme_idx(tidx);

        self.sync_toasts(win);
        self.dirty.set(DirtyFlags::STATUS | DirtyFlags::RVC | DirtyFlags::ALL_CHARTS | DirtyFlags::HUD);
        self.sync_dirty(win);
    }

    /// Granular dirty-driven UI sync: only updates property groups that actually changed!
    pub fn sync_dirty(&mut self, win: &MainWindow) {
        if self.dirty.take(DirtyFlags::PRESETS) {
            self.sync_preset_defaults(win);
            self.sync_custom_presets_ui(win);
        }
        let param_bits = self.dirty.take_mask(DirtyFlags::PARAMS);
        if param_bits != 0 {
            self.sync_params_ui(win, param_bits);
        }
        if self.dirty.take(DirtyFlags::STATUS) {
            self.sync_status_hero(win);
        }
        if self.dirty.take(DirtyFlags::PROFILE) {
            self.sync_profile_display(win);
        }
        if self.dirty.take(DirtyFlags::RVC) {
            self.sync_rvc_status_ui(win);
        }
        if self.dirty.take(DirtyFlags::COACH) {
            self.sync_coach_notice(win);
            self.sync_coach_history_ui(win);
        }
        if self.dirty.take(DirtyFlags::HUD) {
            self.sync_hud();
        }
        if self.dirty.take(DirtyFlags::TRAY) {
            self.sync_tray();
        }
        self.render_dirty_charts(win, false);
    }

    pub fn sync_ui(&mut self, win: &MainWindow) {
        self.dirty.set(DirtyFlags::ALL_UI);
        self.sync_dirty(win);
    }

    pub fn sync_preset_defaults(&self, win: &MainWindow) {
        let def = preset_by_name(self.cfg.voice_mode, &self.cfg.preset);
        let get = |k: &str| -> f32 {
            def.values
                .iter()
                .find(|(pk, _)| *pk == k)
                .map(|(_, v)| *v as f32)
                .unwrap_or(0.0)
        };
        win.set_def_formant(get("formant"));
        win.set_def_target_hz(get("target_hz"));
        win.set_def_pitch_st(get("pitch_st"));
        win.set_def_body(get("body"));
        win.set_def_eq_pres(get("eq_pres"));
        win.set_def_eq_sib(get("eq_sib"));
        win.set_def_eq_air(get("eq_air"));
        win.set_def_intonation(get("intonation"));
        win.set_def_warp(get("warp"));
        win.set_def_light(get("light"));
        win.set_def_breath(get("breath"));
        win.set_def_fric(get("fric"));
        win.set_def_max_st(get("max_st"));
        win.set_def_comp(get("comp"));
    }

    fn sync_params_ui(&mut self, win: &MainWindow, bits: u32) {
        let masc = self.cfg.voice_mode == MODE_MASC;
        if (bits & DirtyFlags::PARAMS_SHELL) != 0 {
            win.set_is_windows(IS_WIN);
            win.set_voice_mode(self.cfg.voice_mode);
            win.set_app_subtitle(SharedString::from(if masc {
                "Masculine voice studio"
            } else {
                "Feminine voice studio"
            }));
            win.set_engine_mode(if self.cfg.rvc_enable {
                2
            } else if self.cfg.neural_polish {
                1
            } else {
                0
            });
            win.set_monitor_on(self.cfg.mon_enable);
            win.set_bypassed(self.bypass);
            win.set_muted(self.muted);
            win.set_hud_visible(self.hud_is_open());
            win.set_compact_mode(self.cfg.compact_mode);
            win.set_simple_mode(self.cfg.simple_mode);
            win.set_active_workspace(self.cfg.last_workspace);

            let plist = presets_for(self.cfg.voice_mode);
            win.set_preset_name(SharedString::from(self.cfg.preset.as_str()));
            win.set_light_desc(SharedString::from(plist[0].desc));
            win.set_medium_desc(SharedString::from(plist[1].desc));
            win.set_strong_desc(SharedString::from(plist[2].desc));
        }

        if (bits & (DirtyFlags::PARAMS_SHELL | DirtyFlags::PARAMS_STAGE_DSP | DirtyFlags::PARAMS_STUDIO_TONE)) != 0 {
            win.set_preset_modified(self.cfg.is_preset_modified());
            win.set_can_undo(self.undo.can_undo());
            win.set_can_redo(self.undo.can_redo());
        }

        // Stage & Pitch / Core DSP params
        if (bits & DirtyFlags::PARAMS_STAGE_DSP) != 0 {
            win.set_pitch_mode(self.cfg.pitch_mode);
            win.set_adapt_enabled(self.cfg.auto_formant);
            win.set_formant_val(self.cfg.formant as f32);
            win.set_formant_txt(SharedString::from(format_param("formant", self.cfg.formant)));
            win.set_target_hz_val(self.cfg.target_hz as f32);
            win.set_target_hz_txt(SharedString::from(format_param("target_hz", self.cfg.target_hz)));
            win.set_pitch_st_val(self.cfg.pitch_st as f32);
            win.set_pitch_st_txt(SharedString::from(format_param("pitch_st", self.cfg.pitch_st)));
            win.set_denoise_mode(self.cfg.denoise_mode);
            win.set_denoise_val(self.cfg.denoise as f32);
            win.set_denoise_txt(SharedString::from(format_param("denoise", self.cfg.denoise)));
            win.set_neural_polish(self.cfg.neural_polish);
            win.set_auto_gate(self.cfg.auto_gate);
            win.set_gate_val(self.cfg.gate as f32);
            win.set_gate_txt(SharedString::from(format_param("gate", self.cfg.gate)));
            win.set_auto_level(self.cfg.auto_level);
            win.set_comp_val(self.cfg.comp as f32);
            win.set_comp_txt(SharedString::from(format_param("comp", self.cfg.comp)));
            win.set_input_gain_val(self.cfg.input_gain as f32);
            win.set_input_gain_txt(SharedString::from(format_param("input_gain", self.cfg.input_gain)));
            win.set_makeup_val(self.cfg.makeup as f32);
            win.set_makeup_txt(SharedString::from(format_param("makeup", self.cfg.makeup)));
            win.set_wet_val(self.cfg.wet as f32);
            win.set_wet_txt(SharedString::from(format_param("wet", self.cfg.wet)));
            self.sync_pitch_hint(win);
            self.sync_stage_denoise(win);
            self.sync_signal_chain_idle();
        }

        // Studio EQ & Resonance Character params
        if (bits & DirtyFlags::PARAMS_STUDIO_TONE) != 0 {
            win.set_body_val(self.cfg.body as f32);
            win.set_body_txt(SharedString::from(format_param("body", self.cfg.body)));
            win.set_eq_pres_val(self.cfg.eq_pres as f32);
            win.set_eq_pres_txt(SharedString::from(format_param("eq_pres", self.cfg.eq_pres)));
            win.set_eq_sib_val(self.cfg.eq_sib as f32);
            win.set_eq_sib_txt(SharedString::from(format_param("eq_sib", self.cfg.eq_sib)));
            win.set_eq_air_val(self.cfg.eq_air as f32);
            win.set_eq_air_txt(SharedString::from(format_param("eq_air", self.cfg.eq_air)));

            win.set_intonation_val(self.cfg.intonation as f32);
            win.set_intonation_txt(SharedString::from(format_param("intonation", self.cfg.intonation)));
            win.set_warp_val(self.cfg.warp as f32);
            win.set_warp_txt(SharedString::from(format_param("warp", self.cfg.warp)));
            win.set_warp_label(SharedString::from(if masc {
                "Male resonance shape"
            } else {
                "Female resonance shape"
            }));
            win.set_light_val(self.cfg.light as f32);
            win.set_light_txt(SharedString::from(format_param("light", self.cfg.light)));
            win.set_light_label(SharedString::from(if masc {
                "Heavier voice weight"
            } else {
                "Lighter voice weight"
            }));
            win.set_breath_val(self.cfg.breath as f32);
            win.set_breath_txt(SharedString::from(format_param("breath", self.cfg.breath)));
            win.set_fric_val(self.cfg.fric as f32);
            win.set_fric_txt(SharedString::from(format_param("fric", self.cfg.fric)));
            win.set_max_st_val(self.cfg.max_st as f32);
            win.set_max_st_txt(SharedString::from(format_param("max_st", self.cfg.max_st)));
            win.set_auto_cep(self.cfg.auto_cep);
            win.set_hnm_val(self.cfg.hnm as f32);
            win.set_hnm_txt(SharedString::from(format_param("hnm", self.cfg.hnm)));
            self.sync_eq_from_cfg();
            self.sync_pitch_hint(win);
        }

        // Persona params
        if (bits & DirtyFlags::PARAMS_RVC) != 0 {
            win.set_rvc_enable(self.cfg.rvc_enable);
            win.set_rvc_auto_pitch(self.cfg.rvc_auto_pitch);
            win.set_rvc_pitch_st_val(self.cfg.rvc_pitch_st as f32);
            win.set_rvc_pitch_st_txt(SharedString::from(format!("{:+.0} st", self.cfg.rvc_pitch_st)));
            win.set_rvc_target_hz_val(self.cfg.rvc_target_hz as f32);
            win.set_rvc_target_hz_txt(SharedString::from(format!("{:.0} Hz", self.cfg.rvc_target_hz)));
            win.set_rvc_protect_val(self.cfg.rvc_protect as f32);
            win.set_rvc_protect_txt(SharedString::from(format!("{:.2}", self.cfg.rvc_protect)));
            win.set_rvc_index_rate_val(self.cfg.rvc_index_rate as f32);
            win.set_rvc_index_rate_txt(SharedString::from(format!("{:.0}%", self.cfg.rvc_index_rate * 100.0)));
            win.set_rvc_rms_mix_val(self.cfg.rvc_rms_mix as f32);
            win.set_rvc_rms_mix_txt(SharedString::from(format!("{:.0}%", self.cfg.rvc_rms_mix * 100.0)));
            win.set_rvc_morph_val(self.cfg.rvc_morph as f32);
            win.set_rvc_morph_txt(SharedString::from(format!("{:.0}%", self.cfg.rvc_morph * 100.0)));
            win.set_rvc_compute_ep(self.cfg.rvc_ep);
            let cidx = match self.cfg.rvc_chunk_ms {
                80 => 0,
                120 => 1,
                240 => 3,
                _ => 2,
            };
            win.set_rvc_chunk_idx(cidx);
            win.set_rvc_speaker_id(self.cfg.rvc_sid);
            self.sync_pitch_hint(win);
            self.sync_signal_chain_idle();
        }

        // Coach & Lab
        if (bits & DirtyFlags::PARAMS_COACH_LAB) != 0 {
            win.set_coach_goal_idx(self.coach.goal_idx as i32);
            win.set_coach_auto_bypass(self.coach.auto_bypass);
            win.set_coach_passage_idx(self.coach.passage_idx as i32);
            win.set_coach_passage_text(SharedString::from(super::state::PASSAGES[self.coach.passage_idx].1));
            win.set_lab_record_seconds(self.cfg.record_seconds);
            if !self.recording_active {
                win.set_lab_rec_btn_text(SharedString::from(format!("Record {} s", self.cfg.record_seconds)));
            }
        }

        // System
        if (bits & DirtyFlags::PARAMS_SYSTEM) != 0 {
            win.set_mon_gain_val(self.cfg.mon_gain as f32);
            win.set_mon_gain_txt(SharedString::from(format_param("mon_gain", self.cfg.mon_gain)));
            win.set_low_latency(self.cfg.low_latency);
            win.set_echo_cancel(self.cfg.echo_cancel);
            win.set_set_default_mic(self.cfg.set_default_mic);
            win.set_reduced_motion(self.cfg.reduced_motion);
            win.set_hud_opacity_val(self.cfg.hud_opacity as f32);
            win.set_hud_opacity_txt(SharedString::from(format!("{:.0}%", self.cfg.hud_opacity * 100.0)));
            win.set_hud_clickthrough(self.cfg.hud_clickthrough);
            win.set_autostart(self.cfg.autostart);
            win.set_tray_enable(self.cfg.tray);
            win.set_close_to_tray(self.cfg.close_to_tray);
            win.set_global_hotkeys(self.cfg.global_hotkeys);
            win.set_osc_enable(self.cfg.osc_enable);
            win.set_osc_port(self.cfg.osc_port as i32);
            win.set_api_enable(self.cfg.ws_enable);
            win.set_api_port(self.cfg.ws_port as i32);
            self.sync_signal_chain_idle();
        }

        if !self.engine_state.is_live()
            && (bits & (DirtyFlags::PARAMS_STAGE_DSP | DirtyFlags::PARAMS_RVC | DirtyFlags::PARAMS_SYSTEM | DirtyFlags::PARAMS_SHELL)) != 0
        {
            win.set_dock_lat_text(SharedString::from(format!(
                "≈ {}",
                self.estimated_idle_latency_str()
            )));
        }
    }

    pub fn estimated_idle_latency_str(&self) -> String {
        let base_ms = if self.cfg.rvc_enable {
            self.cfg.rvc_chunk_ms
        } else if self.cfg.pitch_mode == PITCH_OFF {
            if self.cfg.low_latency { 16 } else { 24 }
        } else if self.cfg.low_latency {
            70
        } else {
            85
        };
        let extra = if !self.cfg.rvc_enable && self.cfg.neural_polish { 40 } else { 0 }
            + if self.cfg.echo_cancel { 10 } else { 0 }
            + if self.cfg.denoise >= 0.02 {
                if self.cfg.denoise_mode == DENOISE_GTCRN { 27 } else { 5 }
            } else {
                0
            };
        format!("{} ms", base_ms + extra)
    }

    pub fn sync_pitch_hint(&mut self, win: &MainWindow) {
        let hint = match self.cfg.pitch_mode {
            PITCH_AUTO => format!(
                "Average pitch moves to ≈{:.0} Hz (up to ±{:.1} st); natural intonation kept.",
                self.cfg.target_hz, self.cfg.max_st
            ),
            PITCH_FIXED => format!("Pitch is always shifted by {:+.1} semitones.", self.cfg.pitch_st),
            _ => "Pitch stays untouched — pure timbre & formant shaping (ideal for singing).".to_string(),
        };
        win.set_pitch_hint(SharedString::from(hint));

        // Parity fix: hide target line in Persona manual pitch, show rvc_target_hz in Persona Auto-Pitch!
        let next_target = if self.cfg.rvc_enable {
            if self.cfg.rvc_auto_pitch {
                Some(self.cfg.rvc_target_hz)
            } else {
                None
            }
        } else if self.cfg.pitch_mode == PITCH_AUTO {
            Some(self.cfg.target_hz)
        } else {
            None
        };
        if self.pitch_graph.target_hz != next_target {
            self.pitch_graph.target_hz = next_target;
            self.dirty.set(DirtyFlags::CHART_PITCH);
        }
        win.set_pitch_target_visible(next_target.is_some());
        let next_sing = !self.cfg.rvc_enable && self.cfg.pitch_mode == PITCH_OFF;
        if self.pitch_graph.singing_grid != next_sing {
            self.pitch_graph.singing_grid = next_sing;
            self.dirty.set(DirtyFlags::CHART_PITCH);
        }
        let live = self.engine_state.is_live();
        let next_badge = if self.cfg.rvc_enable {
            "RVC v2"
        } else if self.cfg.pitch_mode == PITCH_OFF || (live && self.last_tel.backend == 0) {
            "TRUE-ENV CEP"
        } else {
            "HNM-PSOLA"
        };
        if self.pitch_graph.backend_badge != next_badge {
            self.pitch_graph.backend_badge = next_badge.to_string();
            self.dirty.set(DirtyFlags::CHART_PITCH);
        }
    }

    pub fn sync_stage_denoise(&self, win: &MainWindow) {
        let choice = if self.cfg.denoise < 0.02 {
            0
        } else if self.cfg.denoise_mode == DENOISE_GTCRN {
            2
        } else {
            1
        };
        win.set_stage_denoise_choice(choice);
    }

    pub fn sync_custom_presets_ui(&mut self, win: &MainWindow) {
        let mkey = self.cfg.voice_mode.to_string();
        let names: Vec<String> = self
            .cfg
            .custom_presets
            .get(&mkey)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        self.custom_names_cache = names.clone();
        let slint_names: Vec<SharedString> = names.iter().map(|s| SharedString::from(s.as_str())).collect();
        win.set_custom_preset_names(ModelRc::new(VecModel::from(slint_names)));
        let idx = self.custom_preset_idx;
        if idx < 0 || (idx as usize) >= self.custom_names_cache.len() {
            self.set_custom_preset_sel(win, -1);
        } else {
            win.set_has_custom_selected(true);
        }
    }

    pub fn sync_status_hero(&self, win: &MainWindow) {
        let p = &self.pal;
        let vm_name = if self.demo_mode || self.vmic_display.is_empty() {
            virtual_mic_desc()
        } else {
            self.vmic_display.clone()
        };
        win.set_vmic_name(SharedString::from(vm_name));

        let (title, col, desc) = match self.engine_state {
            EngineState::Live if self.muted => (
                "Muted",
                p.red.to_slint(),
                "Virtual mic is outputting silence. Click Mute (U) to unmute.",
            ),
            EngineState::Live if self.bypass => (
                "Bypassed",
                p.amber.to_slint(),
                "Passing through your original voice cleanly (A/B comparison).",
            ),
            EngineState::Live => (
                "Live",
                p.green.to_slint(),
                "Select the virtual mic in Discord, OBS, your browser…",
            ),
            EngineState::Starting => (
                "Starting…",
                p.amber.to_slint(),
                "Initializing live audio stream and virtual mic…",
            ),
            EngineState::Reconnecting => (
                "Reconnecting…",
                p.amber.to_slint(),
                "Audio device lost — re-linking automatically…",
            ),
            EngineState::Error => (
                "Audio Error",
                p.red.to_slint(),
                "Could not start audio stream. Check Microphone in System.",
            ),
            EngineState::Stopped | EngineState::Stopping => (
                "Ready",
                p.text.to_slint(),
                "Press the power button (Space) to go live.",
            ),
        };
        win.set_status_title(SharedString::from(title));
        win.set_status_color(col);
        win.set_status_desc(SharedString::from(desc));

        let apps_short = if self.connected_apps.is_empty() {
            String::new()
        } else {
            format!("Connected: {}", self.connected_apps.join(" · "))
        };
        win.set_connected_apps_short(SharedString::from(apps_short));
        win.set_sys_connected_apps_text(SharedString::from(if self.connected_apps.is_empty() {
            if self.engine_state.is_live() {
                "Connected apps: ready (select virtual mic in Discord / OBS / VRChat)".to_string()
            } else {
                "Connected apps: waiting for live session…".to_string()
            }
        } else {
            format!("Connected apps: {}", self.connected_apps.join(", "))
        }));
    }

    pub fn sync_eq_from_cfg(&mut self) {
        let next_gains = [self.cfg.body, self.cfg.eq_pres, self.cfg.eq_sib, self.cfg.eq_air];
        let next_fsr = self.cfg.neural_polish && !self.cfg.rvc_enable;
        if self.eq_canvas.gains != next_gains || self.eq_canvas.flashsr_on != next_fsr {
            self.eq_canvas.gains = next_gains;
            self.eq_canvas.flashsr_on = next_fsr;
            self.dirty.set(DirtyFlags::CHART_STUDIO_EQ);
        }
    }

    pub fn sync_signal_chain_idle(&mut self) {
        let live = self.engine_state.is_live();
        self.signal_chain.bypassed = self.bypass;
        self.signal_chain.muted = self.muted;
        let lat_est = if self.cfg.rvc_enable {
            format!("{} ms", self.cfg.rvc_chunk_ms)
        } else if self.cfg.pitch_mode == PITCH_OFF {
            if self.cfg.low_latency { "16 ms" } else { "24 ms" }.to_string()
        } else if self.cfg.low_latency {
            "70 ms".to_string()
        } else {
            "85 ms".to_string()
        };

        let st = &mut self.signal_chain.stages;
        if st.len() == 8 {
            st[0].active = live;
            st[0].sub = "48kHz".into();

            st[1].active = live && self.cfg.echo_cancel;
            st[1].sub = if self.cfg.echo_cancel { "AEC3" } else { "off" }.into();

            let dn_on = self.cfg.denoise >= 0.02;
            st[2].active = live && dn_on;
            st[2].sub = if !dn_on {
                "off".into()
            } else if self.cfg.denoise_mode == DENOISE_GTCRN {
                "GTCRN".into()
            } else {
                "Bark".into()
            };

            st[3].active = live;
            // Fixed stale "RubberBand" label -> TRUE-ENV CEP (reacting to both PITCH_OFF and auto-cepstral backend == 0!)
            st[3].label = if self.cfg.rvc_enable {
                "RVC v2".into()
            } else if self.cfg.pitch_mode == PITCH_OFF || (live && self.last_tel.backend == 0) {
                "TRUE-ENV CEP".into()
            } else {
                "HNM-PSOLA".into()
            };
            st[3].sub = if live && self.last_tel.lat_ms > 1.0 {
                format!("{:.0} ms", self.last_tel.lat_ms)
            } else {
                lat_est
            };

            st[4].active = live && !self.cfg.rvc_enable;
            st[4].sub = if self.cfg.rvc_enable { "bypass" } else { "EQ + SF" }.into();

            st[5].active = live;
            st[5].sub = if !live {
                "ready".into()
            } else if self.last_tel.gate_gain > 0.2 {
                "open".into()
            } else {
                "closed".into()
            };

            let np_on = self.cfg.neural_polish && !self.cfg.rvc_enable;
            st[6].active = live && np_on;
            st[6].sub = if np_on { "48 kHz" } else { "off" }.into();

            st[7].active = live && !self.muted;
            st[7].sub = if self.muted {
                "muted".into()
            } else if !self.connected_apps.is_empty() {
                format!("{} app(s)", self.connected_apps.len())
            } else if live {
                "live".into()
            } else {
                "ready".into()
            };
        }

        // Hash displayed signal chain state so we ONLY re-render when something actually changed!
        let mut h = DefaultHasher::new();
        self.signal_chain.bypassed.hash(&mut h);
        self.signal_chain.muted.hash(&mut h);
        self.signal_chain.hover.hash(&mut h);
        for s in &self.signal_chain.stages {
            s.active.hash(&mut h);
            s.label.hash(&mut h);
            s.sub.hash(&mut h);
        }
        let sig = h.finish();
        if sig != self.last_chain_sig {
            self.last_chain_sig = sig;
            self.dirty.set(DirtyFlags::CHART_CHAIN);
        }
    }

    pub fn sync_profile_display(&mut self, win: &MainWindow) {
        let live = self.engine_state.is_live();
        let f0_est = if live && self.last_tel.f0_est_hz > 0.0 {
            self.last_tel.f0_est_hz
        } else {
            self.cfg.f0_est
        };
        let tim_est = if live && self.last_tel.timbre_est > 0.0 {
            self.last_tel.timbre_est
        } else {
            self.cfg.timbre_est
        };

        let pitch_paused = self.cfg.pitch_mode != PITCH_AUTO
            && !(self.cfg.rvc_enable && self.cfg.rvc_auto_pitch);
        if pitch_paused {
            win.set_prof_pitch_val(SharedString::from(if f0_est > 0.0 {
                format!("{f0_est:.0} Hz")
            } else {
                "—".into()
            }));
            win.set_prof_pitch_sub(SharedString::from(if self.cfg.pitch_mode == PITCH_FIXED {
                "paused in Fixed shift".to_string()
            } else {
                "paused in Off · singing".to_string()
            }));
            win.set_prof_pitch_prog(if f0_est > 0.0 { 1.0 } else { 0.0 });
            win.set_prof_pitch_locked(f0_est > 0.0);
        } else if f0_est > 0.0 {
            win.set_prof_pitch_val(SharedString::from(format!("{f0_est:.0} Hz")));
            let pprog = if live { self.last_tel.pprog } else { 1.0 };
            let sub = if pprog >= 0.99 || !live {
                pitch_word(f0_est).to_string()
            } else {
                format!("{} · {:.0}%", pitch_word(f0_est), pprog * 100.0)
            };
            win.set_prof_pitch_sub(SharedString::from(sub));
            win.set_prof_pitch_prog(pprog as f32);
            win.set_prof_pitch_locked(pprog >= 0.99 || !live);
        } else {
            win.set_prof_pitch_val("—".into());
            let pct = if live { (self.last_tel.pprog * 100.0).round() as i32 } else { 0 };
            win.set_prof_pitch_sub(SharedString::from(format!("learning… {pct}%")));
            win.set_prof_pitch_prog(if live { self.last_tel.pprog as f32 } else { 0.0 });
            win.set_prof_pitch_locked(false);
        }

        if !self.cfg.auto_formant {
            win.set_prof_timbre_val(SharedString::from(if tim_est > 0.0 {
                format!("{tim_est:.0} Hz")
            } else {
                "—".into()
            }));
            win.set_prof_timbre_sub("adapt off (manual timbre)".into());
            win.set_prof_timbre_prog(if tim_est > 0.0 { 1.0 } else { 0.0 });
            win.set_prof_timbre_locked(false);
        } else if tim_est > 0.0 {
            win.set_prof_timbre_val(SharedString::from(format!("{tim_est:.0} Hz")));
            let vb = if live { self.last_tel.vbins } else { 4 };
            let tprog = if live { self.last_tel.tprog.max((vb as f64) / 4.0) } else { 1.0 };
            win.set_prof_timbre_sub(SharedString::from(format!(
                "{} · {}/4 vowels",
                timbre_word(tim_est),
                vb.clamp(0, 4)
            )));
            win.set_prof_timbre_prog(tprog as f32);
            win.set_prof_timbre_locked(vb >= 4 || !live);
        } else {
            win.set_prof_timbre_val("—".into());
            let vb = if live { self.last_tel.vbins.clamp(0, 4) } else { 0 };
            win.set_prof_timbre_sub(SharedString::from(format!("learning… {vb}/4 vowels")));
            win.set_prof_timbre_prog((vb as f32) / 4.0);
            win.set_prof_timbre_locked(false);
        }

        if live && self.last_tel.rvc_state == 1 {
            let st = if self.cfg.rvc_auto_pitch {
                if self.last_tel.f0_est_hz > 40.0 {
                    (12.0 * (self.cfg.rvc_target_hz / self.last_tel.f0_est_hz).log2()).clamp(-24.0, 24.0)
                } else {
                    0.0
                }
            } else {
                self.cfg.rvc_pitch_st
            };
            win.set_prof_applied_val(SharedString::from(format!("{st:+.1} st")));
            win.set_prof_applied_sub("Persona RVC v2 · neural timbre".into());
        } else {
            let cur_st = if self.cfg.pitch_mode == PITCH_OFF {
                0.0
            } else if live {
                self.last_tel.cur_st
            } else if self.cfg.pitch_mode == PITCH_FIXED {
                self.cfg.pitch_st
            } else {
                0.0
            };
            let cur_fmt = if live && self.last_tel.formant_cur > 0.2 {
                self.last_tel.formant_cur
            } else {
                self.cfg.formant
            };
            win.set_prof_applied_val(SharedString::from(format!("{cur_st:+.1} st")));
            win.set_prof_applied_sub(SharedString::from(format!(
                "pitch shift · timbre {cur_fmt:.2}×"
            )));
        }

        // Check if resonance bar inputs changed
        let mut rh = DefaultHasher::new();
        tim_est.round().to_bits().hash(&mut rh);
        self.last_tel.f1_hz.round().to_bits().hash(&mut rh);
        self.last_tel.f2_hz.round().to_bits().hash(&mut rh);
        let rsig = rh.finish();
        if rsig != self.last_res_sig {
            self.last_res_sig = rsig;
            self.dirty.set(DirtyFlags::CHART_RES);
        }
    }

    /// Idle-gated HiDPI chart renderer using exact Slint container dimensions!
    pub fn render_dirty_charts(&mut self, win: &MainWindow, force_all: bool) {
        if force_all {
            self.dirty.set(DirtyFlags::ALL_CHARTS);
        }
        if !force_all && (!self.window_visible || self.window_occluded) {
            return;
        }
        if !self.dirty.any_chart() {
            return;
        }

        let p = &self.pal;
        let dpr = win.window().scale_factor().max(1.0);
        let live = self.engine_state.is_live();
        let ws = self.cfg.last_workspace;

        if self.dirty.take(DirtyFlags::CHART_POWER) {
            win.set_power_img(render_power_button_hidpi(
                88,
                dpr,
                self.engine_state.as_str(),
                self.power_phase,
                self.power_level,
                self.power_hover,
                self.cfg.reduced_motion,
                p,
            ));
        }

        if self.dirty.take(DirtyFlags::CHART_DOCK) {
            let in_db = if live { self.mic_meter.rms_db } else { -90.0 };
            let in_pk = if live { self.mic_meter.peak_hold_db } else { -90.0 };
            let out_db = if live && !self.muted { self.out_meter.rms_db } else { -90.0 };
            let out_pk = if live && !self.muted { self.out_meter.peak_hold_db } else { -90.0 };
            let gate_mark = if live {
                Some(self.last_tel.gthr_db)
            } else {
                Some(self.cfg.gate)
            };
            let mic_w = len_px(win.get_dock_mic_w(), if self.cfg.compact_mode { 76 } else { 170 }, 60);
            let out_w = len_px(win.get_dock_out_w(), if self.cfg.compact_mode { 76 } else { 170 }, 60);

            win.set_dock_mic_meter_img(render_level_meter_hidpi(
                mic_w,
                18,
                dpr,
                in_db,
                in_pk,
                self.mic_meter.clipped,
                gate_mark,
                true, // Draggable yellow noise-gate triangle enabled!
                p.input_col,
                p.input_hi,
                p,
            ));
            win.set_dock_out_meter_img(render_level_meter_hidpi(
                out_w,
                18,
                dpr,
                out_db,
                out_pk,
                self.out_meter.clipped,
                None,
                false,
                p.accent,
                p.accent2,
                p,
            ));
            win.set_dock_mic_db(SharedString::from(if in_db > -85.0 {
                format!("{in_db:.0} dB")
            } else {
                "—".into()
            }));
            win.set_dock_out_db(SharedString::from(if out_db > -85.0 {
                format!("{out_db:.0} dB")
            } else {
                "—".into()
            }));
        }

        if ws == 0 && !self.cfg.compact_mode {
            if self.dirty.take(DirtyFlags::CHART_PITCH) {
                let pw = len_px(win.get_stage_pitch_w(), 620, 200);
                let ph = len_px(win.get_stage_pitch_h(), 200, 120);
                win.set_pitch_graph_img(self.pitch_graph.render_hidpi(pw, ph, dpr, p));
            }
            if self.dirty.take(DirtyFlags::CHART_RES) {
                let rw = len_px(win.get_stage_res_w(), 620, 200);
                let rh = len_px(win.get_stage_res_h(), 30, 24);
                let tim = if live && self.last_tel.timbre_est > 0.0 {
                    self.last_tel.timbre_est
                } else {
                    self.cfg.timbre_est
                };
                win.set_resonance_bar_img(render_resonance_bar_hidpi(
                    rw,
                    rh,
                    dpr,
                    tim,
                    self.last_tel.f1_hz,
                    self.last_tel.f2_hz,
                    p,
                ));
            }
            if self.dirty.take(DirtyFlags::CHART_CHAIN) {
                let cw = len_px(win.get_stage_chain_w(), 620, 240);
                let ch = len_px(win.get_stage_chain_h(), 54, 46);
                win.set_signal_chain_img(self.signal_chain.render_hidpi(cw, ch, dpr, p));
            }
        }

        if ws == 1 && !self.cfg.compact_mode {
            if self.dirty.take(DirtyFlags::CHART_STUDIO_EQ) {
                let eq_w = len_px(win.get_studio_eq_w(), 560, 160);
                let eq_h = len_px(win.get_studio_eq_h(), 205, 140);
                win.set_eq_canvas_img(self.eq_canvas.render_hidpi(eq_w, eq_h, dpr, p));
            }
            if self.dirty.take(DirtyFlags::CHART_STUDIO_VOWEL) {
                let vw_w = len_px(win.get_studio_vowel_w(), 380, 140);
                let vw_h = len_px(win.get_studio_vowel_h(), 155, 95);
                win.set_vowel_space_img(self.vowel_space.render_hidpi(vw_w, vw_h, dpr, p));
            }
            if self.dirty.take(DirtyFlags::CHART_STUDIO_WEIGHT) {
                let vw_w = len_px(win.get_studio_vowel_w(), 380, 140);
                let wt_w = len_px(win.get_studio_weight_w(), vw_w, 140);
                let wt_h = len_px(win.get_studio_weight_h(), 44, 36);
                win.set_vocal_weight_img(render_vocal_weight_hidpi(
                    wt_w,
                    wt_h,
                    dpr,
                    self.last_tel.h12_ema,
                    self.last_tel.h1_boost_db,
                    live && self.last_tel.h12_ema.is_finite() && self.last_tel.h12_ema != 0.0,
                    true,
                    p,
                ));
            }
        }

        if ws == 3 && !self.cfg.compact_mode {
            if self.dirty.take(DirtyFlags::CHART_COACH_PITCH) {
                let cp_w = len_px(win.get_coach_pitch_w(), 560, 160);
                let cp_h = len_px(win.get_coach_pitch_h(), 200, 130);
                win.set_coach_pitch_img(self.coach_pitch_graph.render_hidpi(cp_w, cp_h, dpr, p));
            }
            if self.dirty.take(DirtyFlags::CHART_COACH_VOWEL) {
                let cv_w = len_px(win.get_coach_vowel_w(), 380, 140);
                let cv_h = len_px(win.get_coach_vowel_h(), 150, 95);
                win.set_coach_vowel_img(self.coach_vowel_space.render_hidpi(cv_w, cv_h, dpr, p));
            }
            if self.dirty.take(DirtyFlags::CHART_COACH_WEIGHT) {
                let cv_w = len_px(win.get_coach_vowel_w(), 380, 140);
                let cw_w = len_px(win.get_coach_weight_w(), cv_w, 140);
                let cw_h = len_px(win.get_coach_weight_h(), 44, 36);
                win.set_coach_weight_img(render_vocal_weight_hidpi(
                    cw_w,
                    cw_h,
                    dpr,
                    self.last_tel.h12_ema,
                    0.0,
                    live && self.last_tel.h12_ema.is_finite() && self.last_tel.h12_ema != 0.0,
                    false,
                    p,
                ));
            }
        }

        if ws == 4 && !self.cfg.compact_mode && self.dirty.take(DirtyFlags::CHART_WAVE) {
            let ww = len_px(win.get_lab_wave_w(), 900, 200);
            let wh = len_px(win.get_lab_wave_h(), 118, 96);
            win.set_lab_waveform_img(self.waveform.render_hidpi(ww, wh, dpr, p));
        }

        if self.calib.active && self.dirty.take(DirtyFlags::CHART_CALIB) {
            let in_db = if live { self.mic_meter.rms_db } else { -90.0 };
            let in_pk = if live { self.mic_meter.peak_hold_db } else { -90.0 };
            let cal_w = len_px(win.get_cal_meter_w(), 520, 120);
            win.set_cal_meter_img(render_level_meter_hidpi(
                cal_w,
                18,
                dpr,
                in_db,
                in_pk,
                self.mic_meter.clipped,
                None,
                false,
                p.input_col,
                p.input_hi,
                p,
            ));
        }

        if self.active_modal == ActiveModal::Accent && self.dirty.take(DirtyFlags::CHART_ACCENT) {
            let (h, s, v) = self.accent_hsv;
            win.set_accent_sv_img(render_hsv_sv_box_hidpi(404, 136, dpr, h, s, v));
            win.set_accent_hue_img(render_hsv_hue_bar_hidpi(404, 20, dpr, h));
        }
    }

    pub fn effective_output_f0(&self, tel: &FullTelemetry) -> f64 {
        if tel.f0_hz <= 0.0 || !tel.f0_hz.is_finite() {
            return 0.0;
        }
        if self.bypass {
            return tel.f0_hz;
        }
        if tel.rvc_state == 1 {
            let st = if self.cfg.rvc_auto_pitch {
                if tel.f0_est_hz > 40.0 {
                    (12.0 * (self.cfg.rvc_target_hz / tel.f0_est_hz).log2()).clamp(-24.0, 24.0)
                } else {
                    0.0
                }
            } else {
                self.cfg.rvc_pitch_st
            };
            return tel.f0_hz * 2.0_f64.powf(st / 12.0);
        }
        if self.cfg.pitch_mode == PITCH_OFF {
            return tel.f0_hz;
        }
        let total_st = tel.cur_st + tel.contour_st;
        tel.f0_hz * 2.0_f64.powf(total_st / 12.0)
    }

    pub fn build_status_value(&self) -> Value {
        let live = self.engine_state.is_live();
        let f0_in = if live { self.last_tel.f0_hz } else { 0.0 };
        let f0_out = if live {
            self.effective_output_f0(&self.last_tel)
        } else {
            0.0
        };
        json!({
            "version": VERSION,
            "state": self.engine_state.as_str(),
            "live": live,
            "mode": if self.cfg.voice_mode == MODE_MASC { "Masculine" } else { "Feminine" },
            "preset": self.cfg.preset,
            "bypass": self.bypass,
            "muted": self.muted,
            "monitor": self.cfg.mon_enable,
            "flashsr": self.cfg.neural_polish && !self.cfg.rvc_enable,
            "persona": self.cfg.rvc_enable,
            "f0_in": f0_in,
            "f0_out": f0_out,
            "lat_ms": if live { self.last_tel.lat_ms } else { 0.0 },
            "connected_apps": self.connected_apps,
        })
    }

    pub fn refresh_status_snapshot(&self) {
        if self.ipc_server.is_none() && self.api_server.as_ref().is_none_or(|a| a.port() == 0) {
            return;
        }
        if let Ok(mut g) = self.status_snap.lock() {
            *g = self.build_status_value();
        }
    }

    pub fn sync_tray(&mut self) {
        let hud_open = self.hud_is_open();
        if let Some(ref mut tr) = self.tray {
            tr.update(TrayState {
                live: self.engine_state.is_live(),
                bypass: self.bypass,
                muted: self.muted,
                monitor: self.cfg.mon_enable,
                masc: self.cfg.voice_mode == MODE_MASC,
                hud_visible: hud_open,
                preset: self.cfg.preset.clone(),
                error: self.engine_state == EngineState::Error,
            });
        }
    }

    pub fn sync_hud(&self) {
        let Some(ref hud) = self.hud_win else {
            return;
        };
        let live = self.engine_state.is_live();
        let mode_s = if self.cfg.voice_mode == MODE_MASC {
            "Masculine"
        } else {
            "Feminine"
        };
        let tag = if self.cfg.rvc_enable {
            " · Persona"
        } else if self.cfg.neural_polish {
            " · Hybrid"
        } else {
            ""
        };
        hud.set_hud_opacity(self.cfg.hud_opacity as f32);
        hud.set_title_text(SharedString::from(format!("{mode_s} · {}{tag}", self.cfg.preset)));
        hud.set_preset_name(SharedString::from(self.cfg.preset.as_str()));
        hud.set_muted(self.muted);
        hud.set_bypassed(self.bypass);
        hud.set_monitor_on(self.cfg.mon_enable);

        let p = &self.pal;
        let dot = if self.muted || self.engine_state == EngineState::Error {
            p.red.to_slint()
        } else if self.bypass
            || matches!(
                self.engine_state,
                EngineState::Starting | EngineState::Reconnecting
            )
        {
            p.amber.to_slint()
        } else if live {
            p.green.to_slint()
        } else {
            p.faint.to_slint()
        };
        hud.set_dot_color(dot);

        let f0_out = if live {
            self.effective_output_f0(&self.last_tel)
        } else {
            0.0
        };
        let sub = if self.muted {
            "Muted".to_string()
        } else if self.engine_state == EngineState::Starting {
            "Starting…".to_string()
        } else if self.engine_state == EngineState::Reconnecting {
            "Reconnecting…".to_string()
        } else if self.engine_state == EngineState::Error {
            "Engine error".to_string()
        } else if live && self.bypass {
            "Bypassed (original voice)".to_string()
        } else if live {
            let hz_s = if f0_out > 0.0 {
                format!("{f0_out:.0} Hz")
            } else {
                "silent".to_string()
            };
            format!("{hz_s} · {:.0} ms", self.last_tel.lat_ms)
        } else {
            "Stopped".to_string()
        };
        hud.set_sub_text(SharedString::from(sub));

        let out_frac = if live && !self.muted {
            ((self.out_meter.rms_db + 70.0) / 70.0).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        hud.set_out_level_frac(out_frac);
    }
}
