//! Granular `DirtyFlags`-driven UI sync, idle-gated HiDPI chart rasterization,
//! theme application, tray/HUD sync, and lazy `/status` JSON builder.
//! All UI updates target exported Slint domain globals (`ShellState`, `StageState`,
//! `StudioState`, `PersonaState`, `CoachState`, `LabState`, `SystemState`, `ModalState`).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use n3k0_ipc::StatusSnapshot;
use serde_json::Value;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::charts::{
    render_hsv_hue_bar_hidpi, render_hsv_sv_box_hidpi, render_level_meter_hidpi,
    render_resonance_bar_hidpi, render_vocal_weight_hidpi,
};
use crate::config::{
    format_param, pitch_word, preset_by_name, presets_for, slider_meta, timbre_word,
    virtual_mic_desc, APP_NAME, DENOISE_GTCRN, IS_WIN, MODE_MASC, PITCH_AUTO, PITCH_FIXED,
    PITCH_OFF, VERSION,
};
use crate::engine_ffi::FullTelemetry;
use crate::integrations::TrayState;
use crate::theme::{parse_hex, resolve_optical_palette, ThemePalette, THEME_CHOICES};

use super::core::{ActiveModal, EngineState};
use super::state::{DirtyFlags, StudioController};
use super::{
    CoachState, LabState, MainWindow, ModalState, PersonaState, ShellState, SliderParam,
    StageState, StudioState, SystemState, Theme,
};

fn len_px(l: f32, fallback: u32, min_v: u32) -> u32 {
    if l.is_finite() && l >= 1.0 {
        (l.round() as u32).max(min_v)
    } else {
        fallback.max(min_v)
    }
}

/// Constructs a Slint `SliderParam` pulling min/max/step/origin/formatting from `config::ALL_SLIDER_PARAMS` SSOT.
pub(crate) fn slider_param_for(key: &str, value: f64, default_val: Option<f64>) -> SliderParam {
    let meta = slider_meta(key).expect("slider_meta must exist for slider key");
    SliderParam {
        value: value as f32,
        text: SharedString::from(format_param(key, value)),
        default_val: default_val.unwrap_or(meta.default) as f32,
        minimum: meta.min as f32,
        maximum: meta.max as f32,
        step: meta.step as f32,
        has_origin: meta.origin.is_some(),
        origin: meta.origin.unwrap_or(0.0) as f32,
        has_default_mark: default_val.is_some(),
    }
}

/// Constructs the Slint `SliderParam` for Mini-HUD opacity (45%..100%).
pub(crate) fn hud_opacity_slider(value: f64) -> SliderParam {
    SliderParam {
        value: value as f32,
        text: SharedString::from(format!("{:.0}%", value * 100.0)),
        default_val: 0.92,
        minimum: 0.45,
        maximum: 1.0,
        step: 0.05,
        has_origin: false,
        origin: 0.0,
        has_default_mark: false,
    }
}

pub(crate) fn apply_theme_to_global(th: Theme<'_>, p: &ThemePalette, reduced_motion: bool) {
    th.set_cta_primary(p.accent.to_slint());
    th.set_cta_secondary(p.accent2.to_slint());
    th.set_text_on_accent(p.on_accent.to_slint());
    th.set_reduced_motion(reduced_motion);
}

impl StudioController {
    /// Initialize compile-time version labels from `config::VERSION` (Cargo workspace SSOT).
    pub fn sync_initial_static_labels(&self, win: &MainWindow) {
        win.global::<ShellState>()
            .set_version_label(SharedString::from(format!("v{VERSION}")));
        win.global::<SystemState>()
            .set_update_text(SharedString::from(format!("Running {APP_NAME} v{VERSION}")));
    }

    pub fn apply_theme(&mut self, win: &MainWindow) {
        self.pal = resolve_optical_palette(
            &self.cfg.surface_theme,
            &self.cfg.energy_spectrum,
            self.cfg.high_contrast,
            self.cfg.voice_mode,
            &self.cfg.custom_accent_fem,
            &self.cfg.custom_accent_masc,
        );
        self.sync_optical_appearance(win, false);
        let p = &self.pal;
        apply_theme_to_global(win.global::<Theme>(), p, self.cfg.reduced_motion);
        if let Some(ref hud) = self.hud_win {
            apply_theme_to_global(hud.global::<Theme>(), p, self.cfg.reduced_motion);
        }

        let st = win.global::<StageState>();
        st.set_pitch_in_color(p.input_col.to_slint());
        st.set_pitch_out_color(p.accent2_hi.to_slint());

        let sys = win.global::<SystemState>();
        if let Some(c) = parse_hex(&self.cfg.custom_accent_fem) {
            sys.set_fem_accent_swatch(c.to_slint());
        }
        if let Some(c) = parse_hex(&self.cfg.custom_accent_masc) {
            sys.set_masc_accent_swatch(c.to_slint());
        }

        let theme_labels: Vec<SharedString> = THEME_CHOICES
            .iter()
            .map(|(_, l)| SharedString::from(*l))
            .collect();
        sys.set_theme_labels(ModelRc::new(VecModel::from(theme_labels)));
        let tidx = THEME_CHOICES
            .iter()
            .position(|(id, _)| *id == self.cfg.theme_name)
            .unwrap_or(0) as i32;
        sys.set_theme_idx(tidx);

        self.sync_toasts(win);
        self.dirty
            .set(DirtyFlags::STATUS | DirtyFlags::RVC | DirtyFlags::ALL_CHARTS | DirtyFlags::HUD);
        self.sync_dirty(win);
        self.step_motion_and_gpu(win, false);
    }

    /// Granular dirty-driven UI sync: only updates domain property groups that actually changed!
    /// Never calls `step_motion_and_gpu()` directly (preserving fixed-`dt` headless/showcase rendering).
    pub fn sync_dirty(&mut self, win: &MainWindow) {
        let mut param_bits = self.dirty.take_mask(DirtyFlags::PARAMS);
        if self.dirty.take(DirtyFlags::PRESETS) {
            self.sync_custom_presets_ui(win);
            param_bits |= DirtyFlags::PARAMS_STAGE_DSP | DirtyFlags::PARAMS_STUDIO_TONE;
        }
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

    /// Centralized post-mutation commit boundary called automatically by `run_ctrl()` and
    /// `process_ui_event()`. Flushes dirty UI/charts, optional stopped-engine optical/GPU
    /// scene updates, `/status` snapshot, undo buttons, and debounced config save in one pass.
    pub fn commit(&mut self, win: &MainWindow) {
        let save = self.dirty.take(DirtyFlags::CONFIG_SAVE);
        let undo = self.dirty.take(DirtyFlags::UNDO_BUTTONS);
        let status_snap = self.dirty.take(DirtyFlags::STATUS_SNAP);
        let opt_force = self.dirty.take(DirtyFlags::OPTICAL_FORCE_REDRAW);
        let opt_scene = self.dirty.take(DirtyFlags::OPTICAL_SCENE);
        if undo {
            self.sync_undo_buttons(win);
        }
        self.sync_dirty(win);
        if opt_force {
            self.step_motion_and_gpu(win, false);
            if self.gpu_shared.lock().map(|g| g.active_gpu).unwrap_or(false) {
                win.window().request_redraw();
            }
        } else if opt_scene && !self.engine_state.is_live() {
            self.step_motion_and_gpu(win, false);
        }
        if status_snap {
            self.refresh_status_snapshot();
        }
        if save {
            self.mark_dirty();
        }
    }

    pub fn sync_ui(&mut self, win: &MainWindow) {
        self.dirty.set(DirtyFlags::ALL_UI);
        self.sync_dirty(win);
    }

    fn sync_params_ui(&mut self, win: &MainWindow, bits: u64) {
        let masc = self.cfg.voice_mode == MODE_MASC;
        let def = preset_by_name(self.cfg.voice_mode, &self.cfg.preset);
        let def_of = |k: &str| -> Option<f64> {
            def.values.iter().find(|(pk, _)| *pk == k).map(|(_, v)| *v)
        };

        if (bits & DirtyFlags::PARAMS_SHELL) != 0 {
            win.global::<SystemState>().set_is_windows(IS_WIN);
            let sh = win.global::<ShellState>();
            sh.set_voice_mode(self.cfg.voice_mode);
            sh.set_app_subtitle(SharedString::from(if masc {
                "Masculine voice studio"
            } else {
                "Feminine voice studio"
            }));
            sh.set_engine_mode(self.cfg.engine_mode().as_i32());
            sh.set_monitor_on(self.cfg.mon_enable);
            sh.set_bypassed(self.bypass);
            sh.set_muted(self.muted);
            sh.set_hud_visible(self.hud_is_open());
            sh.set_compact_mode(self.cfg.compact_mode);
            sh.set_simple_mode(self.cfg.simple_mode);
            sh.set_active_workspace(self.cfg.last_workspace);

            let plist = presets_for(self.cfg.voice_mode);
            let st = win.global::<StageState>();
            st.set_preset_name(SharedString::from(self.cfg.preset.as_str()));
            st.set_light_desc(SharedString::from(plist[0].desc));
            st.set_medium_desc(SharedString::from(plist[1].desc));
            st.set_strong_desc(SharedString::from(plist[2].desc));
        }

        if (bits
            & (DirtyFlags::PARAMS_SHELL
                | DirtyFlags::PARAMS_STAGE_DSP
                | DirtyFlags::PARAMS_STUDIO_TONE))
            != 0
        {
            win.global::<StageState>()
                .set_preset_modified(self.cfg.is_preset_modified());
            let sh = win.global::<ShellState>();
            sh.set_can_undo(self.undo.can_undo());
            sh.set_can_redo(self.undo.can_redo());
        }

        // Stage & Pitch / Core DSP params
        if (bits & DirtyFlags::PARAMS_STAGE_DSP) != 0 {
            let st = win.global::<StageState>();
            st.set_pitch_mode(self.cfg.pitch_mode);
            st.set_adapt_enabled(self.cfg.auto_formant);
            st.set_formant(slider_param_for("formant", self.cfg.formant, def_of("formant")));
            st.set_target_hz(slider_param_for("target_hz", self.cfg.target_hz, def_of("target_hz")));
            st.set_pitch_st(slider_param_for("pitch_st", self.cfg.pitch_st, def_of("pitch_st")));

            let stu = win.global::<StudioState>();
            stu.set_denoise_mode(self.cfg.denoise_mode);
            stu.set_denoise(slider_param_for("denoise", self.cfg.denoise, None));
            stu.set_neural_polish(self.cfg.neural_polish);
            stu.set_pcnsf_enable(self.cfg.pcnsf_enable);
            stu.set_auto_gate(self.cfg.auto_gate);
            stu.set_gate(slider_param_for("gate", self.cfg.gate, None));
            stu.set_auto_level(self.cfg.auto_level);
            stu.set_comp(slider_param_for("comp", self.cfg.comp, def_of("comp")));
            stu.set_input_gain(slider_param_for("input_gain", self.cfg.input_gain, None));
            stu.set_makeup(slider_param_for("makeup", self.cfg.makeup, None));
            stu.set_wet(slider_param_for("wet", self.cfg.wet, None));

            self.sync_pitch_hint(win);
            self.sync_stage_denoise(win);
            self.sync_signal_chain_idle();
        }

        // Studio EQ & Resonance Character params
        if (bits & DirtyFlags::PARAMS_STUDIO_TONE) != 0 {
            let stu = win.global::<StudioState>();
            stu.set_body(slider_param_for("body", self.cfg.body, def_of("body")));
            stu.set_eq_pres(slider_param_for("eq_pres", self.cfg.eq_pres, def_of("eq_pres")));
            stu.set_eq_sib(slider_param_for("eq_sib", self.cfg.eq_sib, def_of("eq_sib")));
            stu.set_eq_air(slider_param_for("eq_air", self.cfg.eq_air, def_of("eq_air")));

            stu.set_intonation(slider_param_for(
                "intonation",
                self.cfg.intonation,
                def_of("intonation"),
            ));
            stu.set_warp(slider_param_for("warp", self.cfg.warp, def_of("warp")));
            stu.set_warp_label(SharedString::from(if masc {
                "Male resonance shape"
            } else {
                "Female resonance shape"
            }));
            stu.set_light(slider_param_for("light", self.cfg.light, def_of("light")));
            stu.set_light_label(SharedString::from(if masc {
                "Heavier voice weight"
            } else {
                "Lighter voice weight"
            }));
            stu.set_breath(slider_param_for("breath", self.cfg.breath, def_of("breath")));
            stu.set_fric(slider_param_for("fric", self.cfg.fric, def_of("fric")));
            stu.set_max_st(slider_param_for("max_st", self.cfg.max_st, def_of("max_st")));
            stu.set_auto_cep(self.cfg.auto_cep);
            stu.set_hnm(slider_param_for("hnm", self.cfg.hnm, None));
            self.sync_eq_from_cfg();
            self.sync_pitch_hint(win);
        }

        // Persona & Zero-Shot Neural params (all 8 continuous sliders pulled from `config::ALL_SLIDER_PARAMS` SSOT!)
        if (bits & DirtyFlags::PARAMS_RVC) != 0 {
            let per = win.global::<PersonaState>();
            per.set_persona_engine(self.cfg.persona_engine);
            per.set_any_persona_enable(self.cfg.any_persona_enabled());
            per.set_rvc_enable(self.cfg.rvc_enable);
            per.set_auto_pitch(self.cfg.rvc_auto_pitch);
            per.set_pitch_st(slider_param_for("rvc_pitch_st", self.cfg.rvc_pitch_st, None));
            per.set_target_hz(slider_param_for("rvc_target_hz", self.cfg.rvc_target_hz, None));
            per.set_protect(slider_param_for("rvc_protect", self.cfg.rvc_protect, None));
            per.set_index_rate(slider_param_for("rvc_index_rate", self.cfg.rvc_index_rate, None));
            per.set_rms_mix(slider_param_for("rvc_rms_mix", self.cfg.rvc_rms_mix, None));
            per.set_morph(slider_param_for("rvc_morph", self.cfg.rvc_morph, None));
            per.set_compute_ep(self.cfg.rvc_ep);
            let cidx = match self.cfg.rvc_chunk_ms {
                80 => 0,
                120 => 1,
                240 => 3,
                _ => 2,
            };
            per.set_chunk_idx(cidx);
            per.set_speaker_id(self.cfg.rvc_sid);
            per.set_meanvc_enable(self.cfg.meanvc_enable);
            per.set_meanvc_preset(self.cfg.meanvc_preset);
            per.set_meanvc_steps_idx((self.cfg.meanvc_steps - 2).clamp(0, 2));
            per.set_meanvc_morph(slider_param_for("meanvc_morph", self.cfg.meanvc_morph, None));
            per.set_seedvc_enable(self.cfg.seedvc_enable);
            per.set_seedvc_steps(self.cfg.seedvc_steps);
            per.set_seedvc_cfg(slider_param_for("seedvc_cfg", self.cfg.seedvc_cfg, Some(0.70)));
            let scidx = match self.cfg.seedvc_chunk_ms {
                ..=279 => 0,
                280..=359 => 1,
                360..=449 => 2,
                _ => 3,
            };
            per.set_seedvc_chunk_idx(scidx);
            per.set_ref_rec_active(self.persona_lib.ref_rec_active);
            self.sync_pitch_hint(win);
            self.sync_signal_chain_idle();
        }

        // Coach & Lab
        if (bits & DirtyFlags::PARAMS_COACH_LAB) != 0 {
            let co = win.global::<CoachState>();
            co.set_goal_idx(self.coach.goal_idx as i32);
            co.set_auto_bypass(self.coach.auto_bypass);
            co.set_passage_idx(self.coach.passage_idx as i32);
            co.set_passage_text(SharedString::from(
                super::state::PASSAGES[self.coach.passage_idx].1,
            ));
            let lab = win.global::<LabState>();
            lab.set_record_seconds(self.cfg.record_seconds);
            if !self.lab.recording_active {
                lab.set_rec_btn_text(SharedString::from(format!(
                    "Record {} s",
                    self.cfg.record_seconds
                )));
            }
        }

        // System
        if (bits & DirtyFlags::PARAMS_SYSTEM) != 0 {
            let sys = win.global::<SystemState>();
            sys.set_mon_gain(slider_param_for("mon_gain", self.cfg.mon_gain, None));
            sys.set_low_latency(self.cfg.low_latency);
            sys.set_echo_cancel(self.cfg.echo_cancel);
            sys.set_set_default_mic(self.cfg.set_default_mic);
            sys.set_hud_opacity(hud_opacity_slider(self.cfg.hud_opacity));
            sys.set_hud_clickthrough(self.cfg.hud_clickthrough);
            sys.set_autostart(self.cfg.autostart);
            sys.set_tray_enable(self.cfg.tray);
            sys.set_close_to_tray(self.cfg.close_to_tray);
            sys.set_global_hotkeys(self.cfg.global_hotkeys);
            sys.set_osc_enable(self.cfg.osc_enable);
            sys.set_osc_port(self.cfg.osc_port as i32);
            sys.set_api_enable(self.cfg.ws_enable);
            sys.set_api_port(self.cfg.ws_port as i32);
            self.sync_signal_chain_idle();
        }

        if !self.engine_state.is_live()
            && (bits
                & (DirtyFlags::PARAMS_STAGE_DSP
                    | DirtyFlags::PARAMS_RVC
                    | DirtyFlags::PARAMS_SYSTEM
                    | DirtyFlags::PARAMS_SHELL))
                != 0
        {
            win.global::<ShellState>()
                .set_dock_lat_text(SharedString::from(format!(
                    "≈ {}",
                    self.estimated_idle_latency_str()
                )));
        }
    }

    pub fn estimated_idle_latency_str(&self) -> String {
        let base_ms = if self.cfg.seedvc_enable {
            self.cfg.seedvc_chunk_ms + 104
        } else if self.cfg.meanvc_enable {
            if self.cfg.meanvc_preset == 1 { 225 } else { 415 }
        } else if self.cfg.rvc_enable {
            self.cfg.rvc_chunk_ms
        } else if self.cfg.pcnsf_enable {
            if self.cfg.low_latency { 87 } else { 110 }
        } else if self.cfg.pitch_mode == PITCH_OFF {
            if self.cfg.low_latency { 16 } else { 24 }
        } else if self.cfg.low_latency {
            70
        } else {
            85
        };
        let flashsr_allowed = !self.cfg.rvc_enable && !self.cfg.pcnsf_enable;
        let extra = if flashsr_allowed && self.cfg.neural_polish {
            30
        } else {
            0
        } + if self.cfg.echo_cancel { 10 } else { 0 }
            + if self.cfg.denoise >= 0.02 {
                if self.cfg.denoise_mode == DENOISE_GTCRN { 33 } else { 5 }
            } else {
                0
            };
        format!("{} ms", base_ms + extra)
    }

    pub fn sync_pitch_hint(&mut self, win: &MainWindow) {
        let hint = if self.cfg.seedvc_enable {
            "Seed-VC v2 Ultra-Natural active — voice & pitch adapt directly to your target reference clip."
                .to_string()
        } else if self.cfg.meanvc_enable {
            "MeanVC2 Zero-Shot active — voice & pitch adapt directly to your target reference clip."
                .to_string()
        } else if self.cfg.rvc_enable {
            if self.cfg.rvc_auto_pitch {
                format!(
                    "Persona Mode active — auto-matching pitch to ≈{:.0} Hz.",
                    self.cfg.rvc_target_hz
                )
            } else {
                format!(
                    "Persona Mode active — shifting pitch by {:+.0} semitones.",
                    self.cfg.rvc_pitch_st
                )
            }
        } else {
            match self.cfg.pitch_mode {
                PITCH_AUTO => format!(
                    "Average pitch moves to ≈{:.0} Hz (up to ±{:.1} st); natural intonation kept.",
                    self.cfg.target_hz, self.cfg.max_st
                ),
                PITCH_FIXED => format!("Pitch is always shifted by {:+.1} semitones.", self.cfg.pitch_st),
                _ => "Pitch stays untouched — pure timbre & formant shaping (ideal for singing).".to_string(),
            }
        };
        let st = win.global::<StageState>();
        st.set_pitch_hint(SharedString::from(hint));

        // Parity fix: hide target line in Persona manual pitch, show rvc_target_hz in Persona Auto-Pitch!
        let next_target = if self.cfg.seedvc_enable || self.cfg.meanvc_enable {
            None
        } else if self.cfg.rvc_enable {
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
        st.set_pitch_target_visible(next_target.is_some());
        let next_sing = !self.cfg.any_persona_enabled() && self.cfg.pitch_mode == PITCH_OFF;
        if self.pitch_graph.singing_grid != next_sing {
            self.pitch_graph.singing_grid = next_sing;
            self.dirty.set(DirtyFlags::CHART_PITCH);
        }
        let live = self.engine_state.is_live();
        let next_badge = if self.cfg.seedvc_enable {
            "Seed-VC v2"
        } else if self.cfg.meanvc_enable {
            "MeanVC2"
        } else if self.cfg.rvc_enable {
            "RVC v2"
        } else if self.cfg.pcnsf_enable || (live && self.last_tel.np_state == 2) {
            "PC-NSF 44k"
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
        win.global::<StageState>().set_stage_denoise_choice(choice);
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
        let slint_names: Vec<SharedString> =
            names.iter().map(|s| SharedString::from(s.as_str())).collect();
        let st = win.global::<StageState>();
        st.set_custom_preset_names(ModelRc::new(VecModel::from(slint_names)));
        let idx = self.custom_preset_idx;
        if idx < 0 || (idx as usize) >= self.custom_names_cache.len() {
            self.set_custom_preset_sel(win, -1);
        } else {
            st.set_has_custom_selected(true);
        }
    }

    pub fn sync_status_hero(&self, win: &MainWindow) {
        let p = &self.pal;
        let vm_name = if self.demo_mode || self.devices.vmic_display.is_empty() {
            virtual_mic_desc()
        } else {
            self.devices.vmic_display.clone()
        };
        let st = win.global::<StageState>();
        st.set_vmic_name(SharedString::from(vm_name));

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
        st.set_status_title(SharedString::from(title));
        st.set_status_color(col);
        st.set_status_desc(SharedString::from(desc));

        let apps_short = if self.connected_apps.is_empty() {
            String::new()
        } else {
            format!("Connected: {}", self.connected_apps.join(" · "))
        };
        st.set_connected_apps_short(SharedString::from(apps_short));
        win.global::<SystemState>()
            .set_connected_apps_text(SharedString::from(if self.connected_apps.is_empty() {
                if self.engine_state.is_live() {
                    "Connected apps: ready (select virtual mic in Discord / OBS / VRChat)"
                        .to_string()
                } else {
                    "Connected apps: waiting for live session…".to_string()
                }
            } else {
                format!("Connected apps: {}", self.connected_apps.join(", "))
            }));
    }

    pub fn sync_eq_from_cfg(&mut self) {
        let next_gains = [self.cfg.body, self.cfg.eq_pres, self.cfg.eq_sib, self.cfg.eq_air];
        let next_fsr = self.cfg.neural_polish && !self.cfg.rvc_enable && !self.cfg.pcnsf_enable;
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
        let lat_est = if self.cfg.seedvc_enable {
            format!("{} ms", self.cfg.seedvc_chunk_ms + 104)
        } else if self.cfg.meanvc_enable {
            if self.cfg.meanvc_preset == 1 { "225 ms" } else { "415 ms" }.to_string()
        } else if self.cfg.rvc_enable {
            format!("{} ms", self.cfg.rvc_chunk_ms)
        } else if self.cfg.pcnsf_enable {
            if self.cfg.low_latency { "87 ms" } else { "110 ms" }.to_string()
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
            st[3].label = if self.cfg.seedvc_enable {
                "Seed-VC v2".into()
            } else if self.cfg.meanvc_enable {
                "MeanVC2".into()
            } else if self.cfg.rvc_enable {
                "RVC v2".into()
            } else if self.cfg.pcnsf_enable || (live && self.last_tel.np_state == 2) {
                "PC-NSF 44k".into()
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

            let any_persona = self.cfg.any_persona_enabled();
            st[4].active = live && !any_persona;
            st[4].sub = if any_persona { "bypass" } else { "EQ + SF" }.into();

            st[5].active = live;
            st[5].sub = if !live {
                "ready".into()
            } else if self.last_tel.gate_gain > 0.2 {
                "open".into()
            } else {
                "closed".into()
            };

            let np_on = self.cfg.neural_polish && !self.cfg.rvc_enable && !self.cfg.pcnsf_enable;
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

        let st = win.global::<StageState>();
        let pitch_paused =
            self.cfg.pitch_mode != PITCH_AUTO && !(self.cfg.rvc_enable && self.cfg.rvc_auto_pitch);
        if pitch_paused {
            st.set_prof_pitch_val(SharedString::from(if f0_est > 0.0 {
                format!("{f0_est:.0} Hz")
            } else {
                "—".into()
            }));
            st.set_prof_pitch_sub(SharedString::from(if self.cfg.pitch_mode == PITCH_FIXED {
                "paused in Fixed shift".to_string()
            } else {
                "paused in Off · singing".to_string()
            }));
            st.set_prof_pitch_prog(if f0_est > 0.0 { 1.0 } else { 0.0 });
            st.set_prof_pitch_locked(f0_est > 0.0);
        } else if f0_est > 0.0 {
            st.set_prof_pitch_val(SharedString::from(format!("{f0_est:.0} Hz")));
            let pprog = if live { self.last_tel.pprog } else { 1.0 };
            let sub = if pprog >= 0.99 || !live {
                pitch_word(f0_est).to_string()
            } else {
                format!("{} · {:.0}%", pitch_word(f0_est), pprog * 100.0)
            };
            st.set_prof_pitch_sub(SharedString::from(sub));
            st.set_prof_pitch_prog(pprog as f32);
            st.set_prof_pitch_locked(pprog >= 0.99 || !live);
        } else {
            st.set_prof_pitch_val("—".into());
            let pct = if live {
                (self.last_tel.pprog * 100.0).round() as i32
            } else {
                0
            };
            st.set_prof_pitch_sub(SharedString::from(format!("learning… {pct}%")));
            st.set_prof_pitch_prog(if live { self.last_tel.pprog as f32 } else { 0.0 });
            st.set_prof_pitch_locked(false);
        }

        if !self.cfg.auto_formant {
            st.set_prof_timbre_val(SharedString::from(if tim_est > 0.0 {
                format!("{tim_est:.0} Hz")
            } else {
                "—".into()
            }));
            st.set_prof_timbre_sub("adapt off (manual timbre)".into());
            st.set_prof_timbre_prog(if tim_est > 0.0 { 1.0 } else { 0.0 });
            st.set_prof_timbre_locked(false);
        } else if tim_est > 0.0 {
            st.set_prof_timbre_val(SharedString::from(format!("{tim_est:.0} Hz")));
            let vb = if live { self.last_tel.vbins } else { 4 };
            let tprog = if live {
                self.last_tel.tprog.max((vb as f64) / 4.0)
            } else {
                1.0
            };
            st.set_prof_timbre_sub(SharedString::from(format!(
                "{} · {}/4 vowels",
                timbre_word(tim_est),
                vb.clamp(0, 4)
            )));
            st.set_prof_timbre_prog(tprog as f32);
            st.set_prof_timbre_locked(vb >= 4 || !live);
        } else {
            st.set_prof_timbre_val("—".into());
            let vb = if live { self.last_tel.vbins.clamp(0, 4) } else { 0 };
            st.set_prof_timbre_sub(SharedString::from(format!("learning… {vb}/4 vowels")));
            st.set_prof_timbre_prog((vb as f32) / 4.0);
            st.set_prof_timbre_locked(false);
        }

        if live && self.last_tel.rvc_state == 1 {
            if self.cfg.seedvc_enable {
                st.set_prof_applied_val("Zero-Shot".into());
                st.set_prof_applied_sub("Seed-VC v2 · BigVGAN v2".into());
            } else if self.cfg.meanvc_enable {
                st.set_prof_applied_val("Zero-Shot".into());
                st.set_prof_applied_sub("MeanVC2 · neural timbre".into());
            } else {
                let st_val = if self.cfg.rvc_auto_pitch {
                    if self.last_tel.f0_est_hz > 40.0 {
                        (12.0 * (self.cfg.rvc_target_hz / self.last_tel.f0_est_hz).log2())
                            .clamp(-24.0, 24.0)
                    } else {
                        0.0
                    }
                } else {
                    self.cfg.rvc_pitch_st
                };
                st.set_prof_applied_val(SharedString::from(format!("{st_val:+.1} st")));
                st.set_prof_applied_sub("Persona RVC v2 · neural timbre".into());
            }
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
            st.set_prof_applied_val(SharedString::from(format!("{cur_st:+.1} st")));
            st.set_prof_applied_sub(SharedString::from(format!(
                "pitch shift · timbre {cur_fmt:.2}×"
            )));
        }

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
        if !force_all && (!self.window_visible || self.window_occluded || self.window_minimized) {
            return;
        }
        if !self.dirty.any_chart() {
            return;
        }

        let p = &self.pal;
        let dpr = win.window().scale_factor().max(1.0);
        let live = self.engine_state.is_live();
        let ws = self.cfg.last_workspace;

        if self.dirty.take(DirtyFlags::CHART_DOCK) {
            let in_db = if live { self.mic_meter.rms_db } else { -90.0 };
            let in_pk = if live { self.mic_meter.peak_hold_db } else { -90.0 };
            let out_db = if live && !self.muted {
                self.out_meter.rms_db
            } else {
                -90.0
            };
            let out_pk = if live && !self.muted {
                self.out_meter.peak_hold_db
            } else {
                -90.0
            };
            let gate_mark = if live {
                Some(self.last_tel.gthr_db)
            } else {
                Some(self.cfg.gate)
            };
            let mic_w = len_px(
                win.get_dock_mic_w(),
                if self.cfg.compact_mode { 76 } else { 170 },
                60,
            );
            let out_w = len_px(
                win.get_dock_out_w(),
                if self.cfg.compact_mode { 76 } else { 170 },
                60,
            );

            let sh = win.global::<ShellState>();
            sh.set_dock_mic_meter_img(render_level_meter_hidpi(
                mic_w,
                18,
                dpr,
                in_db,
                in_pk,
                self.mic_meter.clipped,
                gate_mark,
                true,
                p.input_col,
                p.input_hi,
                p,
            ));
            sh.set_dock_out_meter_img(render_level_meter_hidpi(
                out_w,
                18,
                dpr,
                out_db,
                out_pk,
                self.out_meter.clipped,
                None,
                false,
                if p.high_contrast { p.accent_hi } else { p.accent },
                if p.high_contrast { p.accent2_hi } else { p.accent2 },
                p,
            ));
            sh.set_dock_mic_db(SharedString::from(if in_db > -85.0 {
                format!("{in_db:.0} dB")
            } else {
                "—".into()
            }));
            sh.set_dock_out_db(SharedString::from(if out_db > -85.0 {
                format!("{out_db:.0} dB")
            } else {
                "—".into()
            }));
        }

        if ws == 0 && !self.cfg.compact_mode {
            let st = win.global::<StageState>();
            if self.dirty.take(DirtyFlags::CHART_PITCH) {
                let pw = len_px(win.get_stage_pitch_w(), 620, 200);
                let ph = len_px(win.get_stage_pitch_h(), 200, 84);
                st.set_pitch_graph_img(self.pitch_graph.render_hidpi(pw, ph, dpr, p));
            }
            if self.dirty.take(DirtyFlags::CHART_RES) {
                let rw = len_px(win.get_stage_res_w(), 620, 200);
                let rh = len_px(win.get_stage_res_h(), 30, 24);
                let tim = if live && self.last_tel.timbre_est > 0.0 {
                    self.last_tel.timbre_est
                } else {
                    self.cfg.timbre_est
                };
                st.set_resonance_bar_img(render_resonance_bar_hidpi(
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
                st.set_signal_chain_img(self.signal_chain.render_hidpi(cw, ch, dpr, p));
            }
        }

        if ws == 1 && !self.cfg.compact_mode {
            let stu = win.global::<StudioState>();
            if self.dirty.take(DirtyFlags::CHART_STUDIO_EQ) {
                let eq_w = len_px(win.get_studio_eq_w(), 560, 160);
                let eq_h = len_px(win.get_studio_eq_h(), 205, 140);
                stu.set_eq_canvas_img(self.eq_canvas.render_hidpi(eq_w, eq_h, dpr, p));
            }
            if self.dirty.take(DirtyFlags::CHART_STUDIO_VOWEL) {
                let vw_w = len_px(win.get_studio_vowel_w(), 380, 140);
                let vw_h = len_px(win.get_studio_vowel_h(), 155, 95);
                stu.set_vowel_space_img(self.vowel_space.render_hidpi(vw_w, vw_h, dpr, p));
            }
            if self.dirty.take(DirtyFlags::CHART_STUDIO_WEIGHT) {
                let vw_w = len_px(win.get_studio_vowel_w(), 380, 140);
                let wt_w = len_px(win.get_studio_weight_w(), vw_w, 140);
                let wt_h = len_px(win.get_studio_weight_h(), 44, 36);
                stu.set_vocal_weight_img(render_vocal_weight_hidpi(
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
            let co = win.global::<CoachState>();
            if self.dirty.take(DirtyFlags::CHART_COACH_PITCH) {
                let cp_w = len_px(win.get_coach_pitch_w(), 560, 160);
                let cp_h = len_px(win.get_coach_pitch_h(), 200, 96);
                co.set_pitch_corridor_img(self.coach_pitch_graph.render_hidpi(cp_w, cp_h, dpr, p));
            }
            if self.dirty.take(DirtyFlags::CHART_COACH_VOWEL) {
                let cv_w = len_px(win.get_coach_vowel_w(), 380, 140);
                let cv_h = len_px(win.get_coach_vowel_h(), 150, 95);
                co.set_vowel_space_img(self.coach_vowel_space.render_hidpi(cv_w, cv_h, dpr, p));
            }
            if self.dirty.take(DirtyFlags::CHART_COACH_WEIGHT) {
                let cv_w = len_px(win.get_coach_vowel_w(), 380, 140);
                let cw_w = len_px(win.get_coach_weight_w(), cv_w, 140);
                let cw_h = len_px(win.get_coach_weight_h(), 44, 36);
                co.set_vocal_weight_img(render_vocal_weight_hidpi(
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
            win.global::<LabState>()
                .set_waveform_img(self.waveform.render_hidpi(ww, wh, dpr, p));
        }

        if self.calib.active && self.dirty.take(DirtyFlags::CHART_CALIB) {
            let in_db = if live { self.mic_meter.rms_db } else { -90.0 };
            let in_pk = if live { self.mic_meter.peak_hold_db } else { -90.0 };
            let cal_w = len_px(win.get_cal_meter_w(), 520, 120);
            win.global::<ModalState>()
                .set_cal_meter_img(render_level_meter_hidpi(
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
            let (h, s, v) = self.accent_picker.hsv;
            let ms = win.global::<ModalState>();
            ms.set_accent_sv_img(render_hsv_sv_box_hidpi(404, 136, dpr, h, s, v));
            ms.set_accent_hue_img(render_hsv_hue_bar_hidpi(404, 20, dpr, h));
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
            // MeanVC2 (16 kHz) and Seed-VC v2 (22.05 kHz) are zero-shot engines — never multiply
            // input F0 by stale RVC semitone offsets!
            if tel.rvc_sr == 16000 || tel.rvc_sr == 22050 {
                return tel.f0_hz;
            }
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

    /// Returns the active display preset name (custom preset if selected, else built-in preset).
    pub fn active_preset_display_name(&self) -> String {
        if self.custom_preset_idx >= 0 {
            if let Some(name) = self
                .custom_names_cache
                .get(self.custom_preset_idx as usize)
            {
                if !name.is_empty() {
                    return name.clone();
                }
            }
        }
        self.cfg.preset.clone()
    }

    pub fn build_status_value(&self) -> Value {
        let live = self.engine_state.is_live();
        let f0_in = if live { self.last_tel.f0_hz } else { 0.0 };
        let f0_out = if live {
            self.effective_output_f0(&self.last_tel)
        } else {
            0.0
        };
        let flashsr = self.cfg.neural_polish && !self.cfg.rvc_enable && !self.cfg.pcnsf_enable;
        let engine = if self.cfg.seedvc_enable {
            "Seed-VC v2"
        } else if self.cfg.meanvc_enable {
            "MeanVC2"
        } else if self.cfg.rvc_enable {
            "RVC v2"
        } else if self.cfg.pcnsf_enable {
            "PC-NSF"
        } else if flashsr {
            "Hybrid"
        } else {
            "Pure DSP"
        };
        StatusSnapshot {
            version: VERSION.to_string(),
            state: self.engine_state.as_str().to_string(),
            live,
            mode: if self.cfg.voice_mode == MODE_MASC {
                "Masculine".to_string()
            } else {
                "Feminine".to_string()
            },
            preset: self.active_preset_display_name(),
            bypass: self.bypass,
            muted: self.muted,
            monitor: self.cfg.mon_enable,
            flashsr,
            pcnsf: self.cfg.pcnsf_enable && !self.cfg.any_persona_enabled(),
            persona: self.cfg.any_persona_enabled(),
            engine: engine.to_string(),
            f0_in,
            f0_out,
            lat_ms: if live { self.last_tel.lat_ms } else { 0.0 },
            connected_apps: self.connected_apps.clone(),
        }
        .to_json_value()
    }

    pub fn refresh_status_snapshot(&self) {
        if self.hub.ipc_server.is_none() && self.hub.api_server.as_ref().is_none_or(|a| a.port() == 0) {
            return;
        }
        if let Ok(mut g) = self.hub.status_snap.lock() {
            *g = self.build_status_value();
        }
    }

    pub fn sync_tray(&mut self) {
        let hud_open = self.hud_is_open();
        let preset_name = self.active_preset_display_name();
        if let Some(ref mut tr) = self.hub.tray {
            tr.update(TrayState {
                live: self.engine_state.is_live(),
                bypass: self.bypass,
                muted: self.muted,
                monitor: self.cfg.mon_enable,
                masc: self.cfg.voice_mode == MODE_MASC,
                hud_visible: hud_open,
                preset: preset_name,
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
        let tag = if self.cfg.seedvc_enable {
            " · Seed-VC v2"
        } else if self.cfg.meanvc_enable {
            " · MeanVC2"
        } else if self.cfg.rvc_enable {
            " · Persona"
        } else if self.cfg.pcnsf_enable {
            " · PC-NSF"
        } else if self.cfg.neural_polish {
            " · Hybrid"
        } else {
            ""
        };
        let preset_disp = self.active_preset_display_name();
        hud.set_hud_opacity(self.cfg.hud_opacity as f32);
        hud.set_title_text(SharedString::from(format!("{mode_s} · {preset_disp}{tag}")));
        hud.set_preset_name(SharedString::from(preset_disp.as_str()));
        hud.set_muted(self.muted);
        hud.set_bypassed(self.bypass);
        hud.set_monitor_on(self.cfg.mon_enable);

        if !self.window_visible || self.window_occluded || self.window_minimized {
            let hth = hud.global::<Theme>();
            hth.set_mode_blend(if self.cfg.voice_mode == MODE_MASC { 1.0 } else { 0.0 });
            hth.set_error_blend(if self.engine_state == EngineState::Error { 1.0 } else { 0.0 });
        }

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
