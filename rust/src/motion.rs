// SPDX-License-Identifier: GPL-3.0-or-later
//! Deterministic Rust spring physics, injectable animation clock, DSP satellite telemetry,
//! Voice Coach Vocal Sky constellation state, and transient Layer 3 optical FX.

#![allow(dead_code)]

pub mod tokens {
    include!(concat!(env!("OUT_DIR"), "/design_tokens.rs"));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpringPreset {
    Snappy,
    Bouncy,
    Smooth,
    Heavy,
}

impl SpringPreset {
    pub fn params(self) -> (f32, f32, f32) {
        match self {
            Self::Snappy => tokens::SPRING_SNAPPY,
            Self::Bouncy => tokens::SPRING_BOUNCY,
            Self::Smooth => tokens::SPRING_SMOOTH,
            Self::Heavy => tokens::SPRING_HEAVY,
        }
    }
}

/// Critically/under-damped second-order spring integrated with clamped <= 1/240s substeps.
#[derive(Debug, Clone, Copy)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub stiffness: f32,
    pub damping: f32,
    pub mass: f32,
}

impl Spring {
    pub fn new(initial: f32, preset: SpringPreset) -> Self {
        let (stiffness, damping, mass) = preset.params();
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
            stiffness,
            damping,
            mass,
        }
    }

    pub fn set_target(&mut self, target: f32) {
        if target.is_finite() {
            self.target = target;
        }
    }

    pub fn snap(&mut self, val: f32) {
        if val.is_finite() {
            self.value = val;
            self.target = val;
            self.velocity = 0.0;
        }
    }

    pub fn impulse(&mut self, dv: f32) {
        if dv.is_finite() {
            self.velocity += dv;
        }
    }

    pub fn is_settled(&self) -> bool {
        (self.value - self.target).abs() < 0.0008 && self.velocity.abs() < 0.002
    }

    pub fn step(&mut self, dt: f32) -> f32 {
        if !self.value.is_finite() || !self.velocity.is_finite() || !self.target.is_finite() {
            let safe_t = if self.target.is_finite() { self.target } else { 0.0 };
            self.value = safe_t;
            self.target = safe_t;
            self.velocity = 0.0;
            return self.value;
        }
        let clamped_dt = if dt.is_finite() { dt.clamp(0.0, 0.08) } else { 0.0 };
        if clamped_dt <= 0.0 || self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            return self.value;
        }
        let substeps = ((clamped_dt * 240.0).ceil() as u32).clamp(1, 20);
        let h = clamped_dt / substeps as f32;
        for _ in 0..substeps {
            let force = -self.stiffness * (self.value - self.target) - self.damping * self.velocity;
            let accel = force / self.mass;
            self.velocity += accel * h;
            self.value += self.velocity * h;
        }
        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
        }
        self.value
    }
}

/// Active audio pipeline module mapped 1:1 to a 3D tethered satellite orbiting the Vocal Core.
#[derive(Debug, Clone)]
pub struct DspSatellite {
    pub rgb: [f32; 3],
    pub activity: f32,    // 0.1..1.0 live activity/energy weight
    pub outward: bool,    // true = outward radiant filaments (e.g. FlashSR air / AEC active)
    pub warning: bool,    // true = coral flicker on stage warning
    pub phase_offset: f32,
}

/// A completed Voice Coach practice session plotted in the 1:1 Vocal Sky Observatory.
#[derive(Debug, Clone)]
pub struct VocalSkyStar {
    pub x: f32,          // normalized 0.06..0.94 (chronology)
    pub y: f32,          // normalized 0.12..0.88 (in-zone accuracy %)
    pub size: f32,       // 0.3..1.0 (practice duration)
    pub rgb: [f32; 3],
    pub cluster: u32,    // goal group for constellation lines
    pub highlighted: bool,
    pub dimmed: bool,
    pub is_record: bool, // Champagne Gold double-halo for Personal Best
}

/// Active Layer 3 transient GPU overlay FX (short-lived <= 1.2s, click-through).
#[derive(Debug, Clone, Copy)]
pub struct OverlayFxState {
    pub warp_active: bool,
    pub warp_progress: f32,
    pub warp_from: [f32; 2],
    pub warp_to: [f32; 2],
    pub warp_rgb: [f32; 3],

    /// 4-point diffraction star comet flying from Coach / Test Lab into Vocal Sky or Rail badge.
    pub comet_active: bool,
    pub comet_progress: f32,
    pub comet_from: [f32; 2],
    pub comet_to: [f32; 2],
    pub comet_rgb: [f32; 3],

    /// Molten Champagne Gold dual refraction shockwave + 32 star-glint sparks.
    pub gold_burst_active: bool,
    pub gold_burst_progress: f32,
    pub gold_burst_origin: [f32; 2],

    /// Circular portal ripple (Engine ignition / drag-drop import / share code).
    pub portal_active: bool,
    pub portal_progress: f32,
    pub portal_origin: [f32; 2],

    /// Magnetic cursor field during file drag-and-drop.
    pub magnetic_drag: f32,
    pub cursor_norm: [f32; 2],
}

impl Default for OverlayFxState {
    fn default() -> Self {
        Self {
            warp_active: false,
            warp_progress: 0.0,
            warp_from: [0.5, 0.12],
            warp_to: [0.30, 0.48],
            warp_rgb: tokens::FEM_B_DARK,
            comet_active: false,
            comet_progress: 0.0,
            comet_from: [0.55, 0.45],
            comet_to: [0.032, 0.42],
            comet_rgb: tokens::FEM_B_DARK,
            gold_burst_active: false,
            gold_burst_progress: 0.0,
            gold_burst_origin: [0.14, 0.20],
            portal_active: false,
            portal_progress: 0.0,
            portal_origin: [0.14, 0.20],
            magnetic_drag: 0.0,
            cursor_norm: [0.5, 0.5],
        }
    }
}

/// Complete visual frame state shared between Rust controller, spring engine, and 3-layer GPU pipeline.
#[derive(Debug, Clone)]
pub struct VocalSceneState {
    pub time_secs: f32,
    // Monotonically integrated dynamic-rate shader/orbit phases (prevents t * rate(t) whipsaw in long sessions)
    pub atmo_phase: f32,
    pub core_bezel_phase: f32,
    pub core_spin_phase: f32,
    pub core_gyroid_phase: f32,
    pub sat_orbit_phases: [f32; 8],
    pub sky_neb_phase: f32,
    pub sky_sweep_phase: f32,
    pub sky_star_phase: f32,
    pub sky_pulse_phase: f32,
    pub dark_mode: bool,
    pub is_oled: bool,
    pub high_contrast: bool,
    /// Spectrum index: 0=AutoVocal, 1=Prism, 2=Aurora, 3=Ember, 4=Mint, 5=Mono, 6=Custom
    pub accent_index: u32,
    pub custom_rgb_a: [f32; 3],
    pub custom_rgb_b: [f32; 3],
    pub custom_rgb_c: [f32; 3],
    /// 0=None, 1=Subtle, 2=Vivid, 3=Ultra
    pub effects_tier: u32,
    pub glow_scale: f32,

    pub engine_live: bool,
    pub focus_mode: bool,
    pub calibrating: bool,
    pub calib_progress: f32,
    pub muted: bool,

    // Spring-smoothed optical & acoustic channels
    pub energy_norm: f32,       // 0.0 (silent/idle) .. 1.0 (clear speech) .. 1.3 (loud)
    pub pitch_norm: f32,        // 0.0 (80 Hz) .. 1.0 (320 Hz)
    pub target_norm: f32,       // normalized target pitch line (0.0..1.0)
    pub corridor_lo: f32,       // target corridor bottom (0..1)
    pub corridor_hi: f32,       // target corridor top (0..1)
    pub voiced_blend: f32,      // 0..1 voiced speech
    pub mode_blend: f32,        // 0.0 Feminine .. 1.0 Masculine
    pub dark_blend: f32,        // 0.0 Porcelain .. 1.0 Obsidian
    pub frost_amount: f32,      // 0..1 A/B bypass crystalline freeze
    pub gold_flare: f32,        // 0..1 scarce Champagne Gold (Coach PB / 10s streak / 4/4 Calib)
    pub focus_blend: f32,       // 0..1 Focus Mode aquarium blend
    pub has_error: bool,
    pub error_blend: f32,       // 0..1 full-chrome crimson alert wash
    pub error_agitation: f32,   // 0..1 bounded off-center hectic orb darting

    pub orb_center: [f32; 2],   // DPI-exact normalized [0..1] top-left center of active Vocal Core
    pub sky_active: bool,       // true while Coach Vocal Sky observatory is open
    pub sky_aspect: f32,
    pub cursor_parallax: [f32; 2],

    pub satellites: Vec<DspSatellite>,
    /// 60 normalized output pitch samples (0..1, <=0 unvoiced) for GPU Pitch Ribbon
    pub pitch_out_samples: Vec<f32>,
    /// 60 normalized input pitch samples (0..1, <=0 unvoiced) for subtle raw voice trace
    pub pitch_in_samples: Vec<f32>,
    pub sky_stars: Vec<VocalSkyStar>,
    pub overlay: OverlayFxState,
}

impl Default for VocalSceneState {
    fn default() -> Self {
        Self {
            time_secs: 0.0,
            atmo_phase: 0.0,
            core_bezel_phase: 0.0,
            core_spin_phase: 0.0,
            core_gyroid_phase: 0.0,
            sat_orbit_phases: [0.0; 8],
            sky_neb_phase: 0.0,
            sky_sweep_phase: 0.0,
            sky_star_phase: 0.0,
            sky_pulse_phase: 0.0,
            dark_mode: true,
            is_oled: false,
            high_contrast: false,
            accent_index: 0,
            custom_rgb_a: tokens::FEM_A_DARK,
            custom_rgb_b: tokens::FEM_B_DARK,
            custom_rgb_c: tokens::FEM_C_DARK,
            effects_tier: 2,
            glow_scale: 1.0,
            engine_live: false,
            focus_mode: false,
            calibrating: false,
            calib_progress: 0.0,
            muted: false,
            energy_norm: 0.0,
            pitch_norm: 0.55,
            target_norm: 0.54,
            corridor_lo: 0.49,
            corridor_hi: 0.72,
            voiced_blend: 0.0,
            mode_blend: 0.0,
            dark_blend: 1.0,
            frost_amount: 0.0,
            gold_flare: 0.0,
            focus_blend: 0.0,
            has_error: false,
            error_blend: 0.0,
            error_agitation: 0.0,
            orb_center: [0.135, 0.215],
            sky_active: false,
            sky_aspect: 4.8,
            cursor_parallax: [0.0, 0.0],
            satellites: Vec::new(),
            pitch_out_samples: vec![0.0; 60],
            pitch_in_samples: vec![0.0; 60],
            sky_stars: Vec::new(),
            overlay: OverlayFxState::default(),
        }
    }
}

pub const ERROR_AGITATION_BURST_SECS: f32 = 8.0;

pub fn accent_name_to_index(name: &str) -> u32 {
    match name {
        "prism" => 1,
        "aurora" => 2,
        "ember" => 3,
        "mint" => 4,
        "mono" => 5,
        "custom" => 6,
        _ => 0, // auto_vocal
    }
}

pub fn glow_name_to_tier_scale(name: &str, high_contrast: bool) -> (u32, f32) {
    if high_contrast {
        return (0, 0.0);
    }
    match name {
        "none" => (0, 0.0),
        "subtle" => (1, 0.45),
        "ultra" => (3, 1.45),
        _ => (2, 1.0), // vivid
    }
}

/// Deterministic spring motion engine driving all smooth transitions, GPU states, and 0 Hz idle freeze.
#[derive(Debug, Clone)]
pub struct MotionEngine {
    pub scene: VocalSceneState,
    energy_spring: Spring,
    pitch_spring: Spring,
    voiced_spring: Spring,
    mode_spring: Spring,
    dark_spring: Spring,
    frost_spring: Spring,
    gold_spring: Spring,
    focus_spring: Spring,
    error_spring: Spring,
    cursor_x_spring: Spring,
    cursor_y_spring: Spring,
    drag_spring: Spring,
    elapsed_secs_f64: f64,
    atmo_phase_f64: f64,
    core_bezel_phase_f64: f64,
    core_spin_phase_f64: f64,
    core_gyroid_phase_f64: f64,
    sat_orbit_phases_f64: [f64; 8],
    sky_neb_phase_f64: f64,
    sky_sweep_phase_f64: f64,
    sky_star_phase_f64: f64,
    sky_pulse_phase_f64: f64,
    idle_secs: f32,
    error_agitation_secs: f32,
}

impl Default for MotionEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl MotionEngine {
    pub fn new() -> Self {
        Self {
            scene: VocalSceneState::default(),
            energy_spring: Spring::new(0.0, SpringPreset::Snappy),
            pitch_spring: Spring::new(0.55, SpringPreset::Smooth),
            voiced_spring: Spring::new(0.0, SpringPreset::Snappy),
            mode_spring: Spring::new(0.0, SpringPreset::Smooth),
            dark_spring: Spring::new(1.0, SpringPreset::Smooth),
            frost_spring: Spring::new(0.0, SpringPreset::Smooth),
            gold_spring: Spring::new(0.0, SpringPreset::Bouncy),
            focus_spring: Spring::new(0.0, SpringPreset::Heavy),
            error_spring: Spring::new(0.0, SpringPreset::Smooth),
            cursor_x_spring: Spring::new(0.0, SpringPreset::Smooth),
            cursor_y_spring: Spring::new(0.0, SpringPreset::Smooth),
            drag_spring: Spring::new(0.0, SpringPreset::Snappy),
            elapsed_secs_f64: 0.0,
            atmo_phase_f64: 0.0,
            core_bezel_phase_f64: 0.0,
            core_spin_phase_f64: 0.0,
            core_gyroid_phase_f64: 0.0,
            sat_orbit_phases_f64: [0.0; 8],
            sky_neb_phase_f64: 0.0,
            sky_sweep_phase_f64: 0.0,
            sky_star_phase_f64: 0.0,
            sky_pulse_phase_f64: 0.0,
            idle_secs: 0.0,
            error_agitation_secs: 0.0,
        }
    }

    pub fn set_voice_telemetry(&mut self, live: bool, rms_db: f32, pitch_hz: f32, voiced: bool) {
        self.scene.engine_live = live;
        if !live {
            self.energy_spring.set_target(0.0);
            self.voiced_spring.set_target(0.0);
            return;
        }
        // Map -58 dB .. -6 dB -> 0.0 .. 1.15
        let norm_e = if rms_db.is_finite() {
            ((rms_db + 58.0) / 48.0).clamp(0.08, 1.25)
        } else {
            0.08
        };
        self.energy_spring.set_target(norm_e);
        self.voiced_spring.set_target(if voiced { 1.0 } else { 0.0 });
        if voiced && pitch_hz.is_finite() && pitch_hz > 50.0 {
            // Log pitch mapping 70..360 Hz -> 0..1
            let pnorm = ((pitch_hz.clamp(70.0, 360.0).ln() - 70.0f32.ln())
                / (360.0f32.ln() - 70.0f32.ln()))
            .clamp(0.0, 1.0);
            self.pitch_spring.set_target(pnorm);
        }
        self.idle_secs = 0.0;
    }

    pub fn set_voice_mode(&mut self, masculine: bool) {
        let target = if masculine { 1.0 } else { 0.0 };
        if (self.mode_spring.target - target).abs() > 0.01 {
            self.mode_spring.set_target(target);
            self.idle_secs = 0.0;
        }
    }

    pub fn snap_voice_mode(&mut self, masculine: bool) {
        let v = if masculine { 1.0 } else { 0.0 };
        self.scene.mode_blend = v;
        self.mode_spring.snap(v);
    }

    pub fn set_dark_mode(&mut self, dark: bool) {
        if self.scene.dark_mode != dark {
            self.scene.dark_mode = dark;
            self.dark_spring.set_target(if dark { 1.0 } else { 0.0 });
            self.idle_secs = 0.0;
        }
    }

    pub fn snap_dark_mode(&mut self, dark: bool) {
        let v = if dark { 1.0 } else { 0.0 };
        self.scene.dark_mode = dark;
        self.scene.dark_blend = v;
        self.dark_spring.snap(v);
    }

    pub fn set_bypass_frost(&mut self, bypassed: bool) {
        let target = if bypassed { 1.0 } else { 0.0 };
        if (self.frost_spring.target - target).abs() > 0.01 {
            self.frost_spring.set_target(target);
            self.idle_secs = 0.0;
        }
    }

    pub fn set_focus_mode(&mut self, focus: bool) {
        if self.scene.focus_mode != focus {
            self.scene.focus_mode = focus;
            self.focus_spring.set_target(if focus { 1.0 } else { 0.0 });
            self.idle_secs = 0.0;
        }
    }

    pub fn set_error_alert(&mut self, active: bool) {
        if self.scene.has_error != active {
            self.scene.has_error = active;
            self.error_spring.set_target(if active { 1.0 } else { 0.0 });
            self.error_agitation_secs = if active { ERROR_AGITATION_BURST_SECS } else { 0.0 };
            self.idle_secs = 0.0;
        }
    }

    pub fn snap_error_alert(&mut self, active: bool) {
        let v = if active { 1.0 } else { 0.0 };
        self.scene.has_error = active;
        self.scene.error_blend = v;
        self.scene.error_agitation = v;
        self.error_spring.snap(v);
        self.error_agitation_secs = if active { ERROR_AGITATION_BURST_SECS } else { 0.0 };
    }

    pub fn set_orb_center(&mut self, center: [f32; 2]) {
        if center[0].is_finite() && center[1].is_finite() {
            let clamped = [center[0].clamp(0.01, 0.99), center[1].clamp(0.01, 0.99)];
            self.scene.orb_center = clamped;
            if self.scene.overlay.gold_burst_active {
                self.scene.overlay.gold_burst_origin = clamped;
            }
        }
    }

    pub fn set_cursor(&mut self, nx: f32, ny: f32) {
        if !nx.is_finite() || !ny.is_finite() {
            return;
        }
        if self.scene.effects_tier == 0 || self.scene.high_contrast {
            self.cursor_x_spring.snap(0.0);
            self.cursor_y_spring.snap(0.0);
            self.scene.cursor_parallax = [0.0, 0.0];
            return;
        }
        let cx = nx.clamp(0.0, 1.0);
        let cy = ny.clamp(0.0, 1.0);
        self.scene.overlay.cursor_norm = [cx, cy];
        self.cursor_x_spring.set_target((cx - 0.5) * 2.0);
        self.cursor_y_spring.set_target((cy - 0.5) * 2.0);
        self.idle_secs = 0.0;
    }

    pub fn set_dragging(&mut self, dragging: bool) {
        self.drag_spring.set_target(if dragging { 1.0 } else { 0.0 });
        if dragging {
            self.idle_secs = 0.0;
        }
    }

    pub fn set_sky_view(&mut self, active: bool, aspect: f32) {
        self.scene.sky_active = active;
        if aspect.is_finite() && aspect > 0.5 {
            self.scene.sky_aspect = aspect.clamp(1.5, 10.0);
        }
        if active {
            self.idle_secs = 0.0;
        }
    }

    pub fn clear_overlay_fx(&mut self) {
        self.scene.overlay.warp_active = false;
        self.scene.overlay.warp_progress = 0.0;
        self.scene.overlay.comet_active = false;
        self.scene.overlay.comet_progress = 0.0;
        self.scene.overlay.gold_burst_active = false;
        self.scene.overlay.gold_burst_progress = 0.0;
        self.scene.overlay.portal_active = false;
        self.scene.overlay.portal_progress = 0.0;
        self.cursor_x_spring.snap(0.0);
        self.cursor_y_spring.snap(0.0);
        self.scene.cursor_parallax = [0.0, 0.0];
        self.error_agitation_secs = 0.0;
        self.scene.error_agitation = 0.0;
    }

    pub fn trigger_portal(&mut self, origin: [f32; 2]) {
        if self.scene.effects_tier == 0 || self.scene.high_contrast {
            return;
        }
        self.scene.overlay.portal_active = true;
        self.scene.overlay.portal_progress = 0.0;
        self.scene.overlay.portal_origin = origin;
        self.idle_secs = 0.0;
    }

    pub fn trigger_warp(&mut self, from: [f32; 2], to: [f32; 2], rgb: [f32; 3]) {
        if self.scene.effects_tier == 0 || self.scene.high_contrast {
            return;
        }
        self.scene.overlay.warp_active = true;
        self.scene.overlay.warp_progress = 0.0;
        self.scene.overlay.warp_from = from;
        self.scene.overlay.warp_to = to;
        self.scene.overlay.warp_rgb = rgb;
        self.idle_secs = 0.0;
    }

    pub fn trigger_star_comet(&mut self, from: [f32; 2], to: [f32; 2], rgb: [f32; 3]) {
        if self.scene.effects_tier == 0 || self.scene.high_contrast {
            return;
        }
        self.scene.overlay.comet_active = true;
        self.scene.overlay.comet_progress = 0.0;
        self.scene.overlay.comet_from = from;
        self.scene.overlay.comet_to = to;
        self.scene.overlay.comet_rgb = rgb;
        self.idle_secs = 0.0;
    }

    pub fn trigger_gold_milestone(&mut self, origin: [f32; 2]) {
        if self.scene.effects_tier == 0 || self.scene.high_contrast {
            return;
        }
        self.gold_spring.snap(1.0);
        self.gold_spring.set_target(0.0);
        self.gold_spring.impulse(1.6);
        self.scene.overlay.gold_burst_active = true;
        self.scene.overlay.gold_burst_progress = 0.0;
        self.scene.overlay.gold_burst_origin = origin;
        self.idle_secs = 0.0;
    }

    pub fn set_gold_streak(&mut self, active: bool) {
        let target = if active { 0.72 } else { 0.0 };
        if (self.gold_spring.target - target).abs() > 0.02 {
            self.gold_spring.set_target(target);
            self.idle_secs = 0.0;
        }
    }

    pub fn wake(&mut self) {
        self.idle_secs = 0.0;
    }

    pub fn has_unsettled_springs(&self) -> bool {
        !(self.energy_spring.is_settled()
            && self.pitch_spring.is_settled()
            && self.voiced_spring.is_settled()
            && self.mode_spring.is_settled()
            && self.dark_spring.is_settled()
            && self.frost_spring.is_settled()
            && self.gold_spring.is_settled()
            && self.focus_spring.is_settled()
            && self.error_spring.is_settled()
            && self.cursor_x_spring.is_settled()
            && self.cursor_y_spring.is_settled()
            && self.drag_spring.is_settled())
    }

    /// Strict 0 FPS idle freeze when engine is stopped, springs settled, and idle > 3s.
    pub fn is_idle_frozen(&self) -> bool {
        let springs_settled = !self.has_unsettled_springs();
        if self.scene.effects_tier == 0 {
            return springs_settled && !self.scene.engine_live && !self.scene.calibrating;
        }
        let error_agitating =
            self.scene.has_error && self.error_agitation_secs > 0.0 && !self.scene.high_contrast;
        let any_fx = self.scene.overlay.warp_active
            || self.scene.overlay.comet_active
            || self.scene.overlay.gold_burst_active
            || self.scene.overlay.portal_active
            || self.scene.engine_live
            || self.scene.calibrating
            || self.scene.focus_mode
            || error_agitating
            || (self.scene.sky_active && !self.scene.high_contrast);
        if any_fx {
            return false;
        }
        springs_settled && self.idle_secs > 3.0
    }

    pub fn step(&mut self, dt: f32) {
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.08) } else { 0.0 };

        self.scene.energy_norm = self.energy_spring.step(dt).clamp(0.0, 1.35);
        self.scene.pitch_norm = self.pitch_spring.step(dt).clamp(0.0, 1.0);
        self.scene.voiced_blend = self.voiced_spring.step(dt).clamp(0.0, 1.0);
        self.scene.mode_blend = self.mode_spring.step(dt).clamp(0.0, 1.0);
        self.scene.dark_blend = self.dark_spring.step(dt).clamp(0.0, 1.0);
        self.scene.frost_amount = self.frost_spring.step(dt).clamp(0.0, 1.0);
        self.scene.gold_flare = self.gold_spring.step(dt).clamp(0.0, 1.25);
        self.scene.focus_blend = self.focus_spring.step(dt).clamp(0.0, 1.0);
        self.scene.error_blend = self.error_spring.step(dt).clamp(0.0, 1.0);
        self.scene.cursor_parallax = [
            self.cursor_x_spring.step(dt).clamp(-1.0, 1.0),
            self.cursor_y_spring.step(dt).clamp(-1.0, 1.0),
        ];
        self.scene.overlay.magnetic_drag = self.drag_spring.step(dt).clamp(0.0, 1.0);

        if self.scene.effects_tier > 0 && !self.scene.high_contrast {
            let dt64 = dt as f64;
            let e = self.scene.energy_norm as f64;
            let err = self.scene.error_blend as f64;
            let frost = self.scene.frost_amount as f64;
            let tau = std::f64::consts::TAU;

            self.elapsed_secs_f64 = (self.elapsed_secs_f64 + dt64) % 3600.0;
            self.scene.time_secs = self.elapsed_secs_f64 as f32;

            self.atmo_phase_f64 = (self.atmo_phase_f64 + dt64 * (0.14 + e * 0.14)).rem_euclid(8192.0);
            self.scene.atmo_phase = self.atmo_phase_f64 as f32;

            self.core_bezel_phase_f64 =
                (self.core_bezel_phase_f64 + dt64 * (0.06 + e * 0.16 + err * 0.22)).rem_euclid(1.0);
            self.scene.core_bezel_phase = self.core_bezel_phase_f64 as f32;

            let spin_period = tau / 0.13;
            self.core_spin_phase_f64 = (self.core_spin_phase_f64
                + dt64 * (0.45 + e * 1.18 + err * 1.55) * (1.0 - 0.85 * frost))
                .rem_euclid(spin_period);
            self.scene.core_spin_phase = self.core_spin_phase_f64 as f32;

            self.core_gyroid_phase_f64 = (self.core_gyroid_phase_f64
                + dt64 * (0.62 + e * 0.90 + err * 1.35) * (1.0 - 0.82 * frost))
                .rem_euclid(100.0 * tau);
            self.scene.core_gyroid_phase = self.core_gyroid_phase_f64 as f32;

            for i in 0..8 {
                let speed = 0.62 + e * 0.82 + (i as f64) * 0.15;
                self.sat_orbit_phases_f64[i] =
                    (self.sat_orbit_phases_f64[i] + dt64 * speed).rem_euclid(tau);
                self.scene.sat_orbit_phases[i] = self.sat_orbit_phases_f64[i] as f32;
            }

            self.sky_neb_phase_f64 = (self.sky_neb_phase_f64
                + dt64 * (0.16 + e * 0.18) * (1.0 - 0.85 * frost))
                .rem_euclid(8192.0);
            self.scene.sky_neb_phase = self.sky_neb_phase_f64 as f32;

            self.sky_sweep_phase_f64 =
                (self.sky_sweep_phase_f64 + dt64 * (0.60 + e * 0.55) / tau).rem_euclid(1.0);
            self.scene.sky_sweep_phase = self.sky_sweep_phase_f64 as f32;

            let star_mult = (1.0 + e * 1.8) * (1.0 - frost) + 0.12 * frost;
            self.sky_star_phase_f64 =
                (self.sky_star_phase_f64 + dt64 * star_mult).rem_euclid(8192.0);
            self.scene.sky_star_phase = self.sky_star_phase_f64 as f32;

            self.sky_pulse_phase_f64 =
                (self.sky_pulse_phase_f64 + dt64 * (0.50 + e * 0.65)).rem_euclid(1.0);
            self.scene.sky_pulse_phase = self.sky_pulse_phase_f64 as f32;
        }

        if self.scene.has_error
            && self.error_agitation_secs > 0.0
            && self.scene.effects_tier > 0
            && !self.scene.high_contrast
        {
            self.error_agitation_secs = (self.error_agitation_secs - dt).max(0.0);
            let fade = (self.error_agitation_secs / 1.5).clamp(0.0, 1.0);
            self.scene.error_agitation = self.scene.error_blend * fade;
        } else {
            self.scene.error_agitation = 0.0;
        }

        // Advance short-lived Layer 3 FX
        let fx = &mut self.scene.overlay;
        if fx.warp_active {
            fx.warp_progress += dt / 0.42;
            if fx.warp_progress >= 1.0 {
                fx.warp_active = false;
                fx.warp_progress = 0.0;
            }
        }
        if fx.comet_active {
            fx.comet_progress += dt / 0.82;
            if fx.comet_progress >= 1.0 {
                fx.comet_active = false;
                fx.comet_progress = 0.0;
            }
        }
        if fx.gold_burst_active {
            fx.gold_burst_progress += dt / 1.15;
            if fx.gold_burst_progress >= 1.0 {
                fx.gold_burst_active = false;
                fx.gold_burst_progress = 0.0;
            }
        }
        if fx.portal_active {
            fx.portal_progress += dt / 0.58;
            if fx.portal_progress >= 1.0 {
                fx.portal_active = false;
                fx.portal_progress = 0.0;
            }
        }

        if !self.scene.engine_live && !self.scene.calibrating && !self.has_unsettled_springs() {
            self.idle_secs += dt;
        } else {
            self.idle_secs = 0.0;
        }
    }
}
