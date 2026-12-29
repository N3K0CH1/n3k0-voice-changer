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
        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            return self.value;
        }
        if clamped_dt <= 0.0 {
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
    pub sky_corner_frac: f32,
    pub ribbon_aspect: f32,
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
            sky_corner_frac: 19.0 / 154.0,
            ribbon_aspect: 5.8,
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
        "fem" => 7,
        "masc" => 8,
        _ => 0, // auto / auto_vocal
    }
}

#[inline]
fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

#[inline]
fn lerp_rgb(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        lerp_f32(a[0], b[0], t),
        lerp_f32(a[1], b[1], t),
        lerp_f32(a[2], b[2], t),
    ]
}

/// Single CPU-resolved 3-stop spectrum SSOT backed directly by `tokens.toml` (`design_tokens.rs`).
/// Consumed identically by all 4 OpenGL shaders (`u_ca/u_cb/u_cc`) and `software_canvas.rs`,
/// eliminating per-pixel GLSL branching and any drift between `auto` and explicit `fem`/`masc`.
pub fn resolve_spectrum_rgb(scene: &VocalSceneState) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let d = scene.dark_blend.clamp(0.0, 1.0);
    if scene.high_contrast {
        let a = lerp_rgb(tokens::HC_LIGHT_ACCENT_A, tokens::HC_DARK_ACCENT_A, d);
        let b = lerp_rgb(tokens::HC_LIGHT_ACCENT_B, tokens::HC_DARK_ACCENT_B, d);
        let c = lerp_rgb([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], d);
        return (a, b, c);
    }
    match scene.accent_index {
        1 => (
            lerp_rgb(tokens::PRISM_A_LIGHT, tokens::PRISM_A_DARK, d),
            lerp_rgb(tokens::PRISM_B_LIGHT, tokens::PRISM_B_DARK, d),
            lerp_rgb(tokens::PRISM_C_LIGHT, tokens::PRISM_C_DARK, d),
        ),
        2 => (
            lerp_rgb(tokens::AURORA_A_LIGHT, tokens::AURORA_A_DARK, d),
            lerp_rgb(tokens::AURORA_B_LIGHT, tokens::AURORA_B_DARK, d),
            lerp_rgb(tokens::AURORA_C_LIGHT, tokens::AURORA_C_DARK, d),
        ),
        3 => (
            lerp_rgb(tokens::EMBER_A_LIGHT, tokens::EMBER_A_DARK, d),
            lerp_rgb(tokens::EMBER_B_LIGHT, tokens::EMBER_B_DARK, d),
            lerp_rgb(tokens::EMBER_C_LIGHT, tokens::EMBER_C_DARK, d),
        ),
        4 => (
            lerp_rgb(tokens::MINT_A_LIGHT, tokens::MINT_A_DARK, d),
            lerp_rgb(tokens::MINT_B_LIGHT, tokens::MINT_B_DARK, d),
            lerp_rgb(tokens::MINT_C_LIGHT, tokens::MINT_C_DARK, d),
        ),
        5 => (
            lerp_rgb(tokens::MONO_A_LIGHT, tokens::MONO_A_DARK, d),
            lerp_rgb(tokens::MONO_B_LIGHT, tokens::MONO_B_DARK, d),
            lerp_rgb(tokens::MONO_C_LIGHT, tokens::MONO_C_DARK, d),
        ),
        6 => (scene.custom_rgb_a, scene.custom_rgb_b, scene.custom_rgb_c),
        7 => (
            lerp_rgb(tokens::FEM_A_LIGHT, tokens::FEM_A_DARK, d),
            lerp_rgb(tokens::FEM_B_LIGHT, tokens::FEM_B_DARK, d),
            lerp_rgb(tokens::FEM_C_LIGHT, tokens::FEM_C_DARK, d),
        ),
        8 => (
            lerp_rgb(tokens::MASC_A_LIGHT, tokens::MASC_A_DARK, d),
            lerp_rgb(tokens::MASC_B_LIGHT, tokens::MASC_B_DARK, d),
            lerp_rgb(tokens::MASC_C_LIGHT, tokens::MASC_C_DARK, d),
        ),
        _ => {
            let m = scene.mode_blend.clamp(0.0, 1.0);
            let fa = lerp_rgb(tokens::FEM_A_LIGHT, tokens::FEM_A_DARK, d);
            let fb = lerp_rgb(tokens::FEM_B_LIGHT, tokens::FEM_B_DARK, d);
            let fc = lerp_rgb(tokens::FEM_C_LIGHT, tokens::FEM_C_DARK, d);
            let ma = lerp_rgb(tokens::MASC_A_LIGHT, tokens::MASC_A_DARK, d);
            let mb = lerp_rgb(tokens::MASC_B_LIGHT, tokens::MASC_B_DARK, d);
            let mc = lerp_rgb(tokens::MASC_C_LIGHT, tokens::MASC_C_DARK, d);
            (lerp_rgb(fa, ma, m), lerp_rgb(fb, mb, m), lerp_rgb(fc, mc, m))
        }
    }
}

#[inline]
fn q_f32(v: f32) -> i32 {
    if v.is_finite() {
        (v.clamp(-10000.0, 10000.0) * 1000.0).round() as i32
    } else {
        0
    }
}

#[inline]
fn q_rgb(c: [f32; 3]) -> [i32; 3] {
    [q_f32(c[0]), q_f32(c[1]), q_f32(c[2])]
}

#[derive(Hash)]
struct SceneStaticVisualKey {
    dark_mode: bool,
    is_oled: bool,
    high_contrast: bool,
    engine_live: bool,
    focus_mode: bool,
    calibrating: bool,
    muted: bool,
    has_error: bool,
    sky_vis: bool,
    desired_sky_px: (u32, u32),
    accent_index: u32,
    effects_tier: u32,
    glow_scale: i32,
    spec_a: [i32; 3],
    spec_b: [i32; 3],
    spec_c: [i32; 3],
    energy_norm: i32,
    pitch_norm: i32,
    voiced_blend: i32,
    target_norm: i32,
    corridor_lo: i32,
    corridor_hi: i32,
    mode_blend: i32,
    dark_blend: i32,
    frost_amount: i32,
    gold_flare: i32,
    focus_blend: i32,
    error_blend: i32,
    error_agitation: i32,
    calib_progress: i32,
    orb_center: [i32; 2],
    cursor_parallax: [i32; 2],
    magnetic_drag: i32,
    cursor_norm: [i32; 2],
    overlay_flags: u8,
}

/// Complete derived visual state hash (non-phase state) for detecting changes while idle-frozen.
pub fn scene_static_visual_key(
    scene: &VocalSceneState,
    sky_vis: bool,
    desired_sky_px: (u32, u32),
) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let (sa, sb, sc) = resolve_spectrum_rgb(scene);
    let fx = &scene.overlay;
    let overlay_flags = (fx.warp_active as u8)
        | ((fx.comet_active as u8) << 1)
        | ((fx.gold_burst_active as u8) << 2)
        | ((fx.portal_active as u8) << 3);
    let key = SceneStaticVisualKey {
        dark_mode: scene.dark_mode,
        is_oled: scene.is_oled,
        high_contrast: scene.high_contrast,
        engine_live: scene.engine_live,
        focus_mode: scene.focus_mode,
        calibrating: scene.calibrating,
        muted: scene.muted,
        has_error: scene.has_error,
        sky_vis,
        desired_sky_px: if sky_vis { desired_sky_px } else { (0, 0) },
        accent_index: scene.accent_index,
        effects_tier: scene.effects_tier,
        glow_scale: q_f32(scene.glow_scale),
        spec_a: q_rgb(sa),
        spec_b: q_rgb(sb),
        spec_c: q_rgb(sc),
        energy_norm: q_f32(scene.energy_norm),
        pitch_norm: q_f32(scene.pitch_norm),
        voiced_blend: q_f32(scene.voiced_blend),
        target_norm: q_f32(scene.target_norm),
        corridor_lo: q_f32(scene.corridor_lo),
        corridor_hi: q_f32(scene.corridor_hi),
        mode_blend: q_f32(scene.mode_blend),
        dark_blend: q_f32(scene.dark_blend),
        frost_amount: q_f32(scene.frost_amount),
        gold_flare: q_f32(scene.gold_flare),
        focus_blend: q_f32(scene.focus_blend),
        error_blend: q_f32(scene.error_blend),
        error_agitation: q_f32(scene.error_agitation),
        calib_progress: q_f32(scene.calib_progress),
        orb_center: [q_f32(scene.orb_center[0]), q_f32(scene.orb_center[1])],
        cursor_parallax: [q_f32(scene.cursor_parallax[0]), q_f32(scene.cursor_parallax[1])],
        magnetic_drag: q_f32(fx.magnetic_drag),
        cursor_norm: [q_f32(fx.cursor_norm[0]), q_f32(fx.cursor_norm[1])],
        overlay_flags,
    };
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    scene.satellites.len().hash(&mut h);
    for sat in &scene.satellites {
        q_rgb(sat.rgb).hash(&mut h);
        q_f32(sat.activity).hash(&mut h);
        q_f32(sat.phase_offset).hash(&mut h);
        sat.outward.hash(&mut h);
        sat.warning.hash(&mut h);
    }
    for &v in &scene.pitch_out_samples {
        q_f32(v).hash(&mut h);
    }
    for &v in &scene.pitch_in_samples {
        q_f32(v).hash(&mut h);
    }
    if sky_vis {
        scene.sky_stars.len().hash(&mut h);
        for st in &scene.sky_stars {
            (q_f32(st.x), q_f32(st.y), q_f32(st.size)).hash(&mut h);
            q_rgb(st.rgb).hash(&mut h);
            (st.cluster, st.highlighted, st.dimmed, st.is_record).hash(&mut h);
        }
    }
    h.finish()
}

/// Complete hash of inputs consumed by `vocal_core.frag` (for skipping unchanged FBO raymarching).
pub fn scene_core_fbo_key(scene: &VocalSceneState) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let (sa, sb, sc) = resolve_spectrum_rgb(scene);
    let mut h = DefaultHasher::new();
    q_f32(scene.time_secs).hash(&mut h);
    q_f32(scene.core_bezel_phase).hash(&mut h);
    q_f32(scene.core_spin_phase).hash(&mut h);
    q_f32(scene.core_gyroid_phase).hash(&mut h);
    q_f32(scene.energy_norm).hash(&mut h);
    q_f32(scene.dark_blend).hash(&mut h);
    q_f32(scene.mode_blend).hash(&mut h);
    scene.high_contrast.hash(&mut h);
    q_f32(scene.gold_flare).hash(&mut h);
    q_f32(scene.frost_amount).hash(&mut h);
    scene.calibrating.hash(&mut h);
    q_f32(scene.calib_progress).hash(&mut h);
    scene.muted.hash(&mut h);
    q_f32(scene.error_blend).hash(&mut h);
    q_f32(scene.error_agitation).hash(&mut h);
    (q_rgb(sa), q_rgb(sb), q_rgb(sc)).hash(&mut h);
    scene.satellites.len().hash(&mut h);
    for (i, sat) in scene.satellites.iter().take(8).enumerate() {
        q_f32(scene.sat_orbit_phases[i]).hash(&mut h);
        q_f32(sat.phase_offset).hash(&mut h);
        q_f32(sat.activity).hash(&mut h);
        q_rgb(sat.rgb).hash(&mut h);
        (sat.outward, sat.warning).hash(&mut h);
    }
    h.finish()
}

/// Complete hash of inputs consumed by `pitch_ribbon.frag` (for skipping unchanged FBO redraws).
pub fn scene_ribbon_fbo_key(scene: &VocalSceneState) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let (sa, sb, sc) = resolve_spectrum_rgb(scene);
    let mut h = DefaultHasher::new();
    let has_voiced = scene.pitch_out_samples.iter().any(|&v| v > 0.008);
    if has_voiced && !scene.high_contrast {
        q_f32(scene.time_secs).hash(&mut h);
    }
    q_f32(scene.dark_blend).hash(&mut h);
    q_f32(scene.mode_blend).hash(&mut h);
    scene.high_contrast.hash(&mut h);
    q_f32(scene.gold_flare).hash(&mut h);
    q_f32(scene.error_blend).hash(&mut h);
    q_f32(scene.target_norm).hash(&mut h);
    q_f32(scene.corridor_lo).hash(&mut h);
    q_f32(scene.corridor_hi).hash(&mut h);
    q_f32(scene.ribbon_aspect).hash(&mut h);
    (q_rgb(sa), q_rgb(sb), q_rgb(sc)).hash(&mut h);
    for &v in &scene.pitch_out_samples {
        q_f32(v).hash(&mut h);
    }
    for &v in &scene.pitch_in_samples {
        q_f32(v).hash(&mut h);
    }
    h.finish()
}

/// Complete hash of inputs consumed by `vocal_sky.frag` (for skipping unchanged FBO redraws).
pub fn scene_sky_fbo_key(scene: &VocalSceneState, sky_w: u32, sky_h: u32) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let (sa, sb, sc) = resolve_spectrum_rgb(scene);
    let mut h = DefaultHasher::new();
    (sky_w, sky_h).hash(&mut h);
    q_f32(scene.sky_aspect).hash(&mut h);
    q_f32(scene.sky_corner_frac).hash(&mut h);
    q_f32(scene.time_secs).hash(&mut h);
    q_f32(scene.sky_neb_phase).hash(&mut h);
    q_f32(scene.sky_sweep_phase).hash(&mut h);
    q_f32(scene.sky_star_phase).hash(&mut h);
    q_f32(scene.sky_pulse_phase).hash(&mut h);
    q_f32(scene.dark_blend).hash(&mut h);
    q_f32(scene.mode_blend).hash(&mut h);
    scene.high_contrast.hash(&mut h);
    (q_rgb(sa), q_rgb(sb), q_rgb(sc)).hash(&mut h);
    q_f32(scene.energy_norm).hash(&mut h);
    q_f32(scene.gold_flare).hash(&mut h);
    q_f32(scene.error_blend).hash(&mut h);
    q_f32(scene.frost_amount).hash(&mut h);
    (q_f32(scene.cursor_parallax[0]), q_f32(scene.cursor_parallax[1])).hash(&mut h);
    scene.sky_stars.len().hash(&mut h);
    for st in scene.sky_stars.iter().take(48) {
        (q_f32(st.x), q_f32(st.y), q_f32(st.size), st.cluster).hash(&mut h);
        q_rgb(st.rgb).hash(&mut h);
        (st.highlighted, st.dimmed, st.is_record).hash(&mut h);
    }
    h.finish()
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
    gold_burst_tracks_orb: bool,
    gold_streak_active: bool,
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
            gold_burst_tracks_orb: true,
            gold_streak_active: false,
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
            if self.scene.overlay.gold_burst_active && self.gold_burst_tracks_orb {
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
        if self.scene.effects_tier == 0 || self.scene.high_contrast {
            self.drag_spring.snap(0.0);
            self.scene.overlay.magnetic_drag = 0.0;
            return;
        }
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
        self.drag_spring.snap(0.0);
        self.scene.overlay.magnetic_drag = 0.0;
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
        self.gold_spring
            .set_target(if self.gold_streak_active { 0.72 } else { 0.0 });
        self.gold_spring.impulse(1.6);
        self.scene.overlay.gold_burst_active = true;
        self.scene.overlay.gold_burst_progress = 0.0;
        self.scene.overlay.gold_burst_origin = origin;
        self.gold_burst_tracks_orb = (origin[0] - self.scene.orb_center[0]).abs() < 0.02
            && (origin[1] - self.scene.orb_center[1]).abs() < 0.02;
        self.idle_secs = 0.0;
    }

    pub fn set_gold_streak(&mut self, active: bool) {
        self.gold_streak_active = active;
        let target = if active { 0.72 } else { 0.0 };
        if (self.gold_spring.target - target).abs() > 0.02 {
            self.gold_spring.set_target(target);
            self.idle_secs = 0.0;
        }
    }

    pub fn has_active_error_agitation(&self) -> bool {
        self.scene.has_error
            && self.error_agitation_secs > 0.0
            && self.scene.effects_tier > 0
            && !self.scene.high_contrast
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
    /// Returns true while any short-lived Layer 3 overlay effect (mode warp, star comet,
    /// gold milestone burst, or drag portal) is actively animating.
    pub fn has_active_overlay_fx(&self) -> bool {
        if self.scene.effects_tier == 0 || self.scene.high_contrast {
            return false;
        }
        self.scene.overlay.warp_active
            || self.scene.overlay.comet_active
            || self.scene.overlay.gold_burst_active
            || self.scene.overlay.portal_active
            || self.scene.overlay.magnetic_drag > 0.02
    }

    pub fn is_idle_frozen(&self) -> bool {
        let springs_settled = !self.has_unsettled_springs();
        if self.scene.effects_tier == 0 || self.scene.high_contrast {
            return springs_settled && !self.scene.engine_live && !self.scene.calibrating;
        }
        let error_agitating = self.has_active_error_agitation();
        let any_fx = self.scene.overlay.warp_active
            || self.scene.overlay.comet_active
            || self.scene.overlay.gold_burst_active
            || self.scene.overlay.portal_active
            || self.scene.overlay.magnetic_drag > 0.02
            || self.scene.engine_live
            || self.scene.calibrating
            || self.scene.focus_mode
            || error_agitating
            || self.scene.sky_active;
        if any_fx {
            return false;
        }
        springs_settled && self.idle_secs > 3.0
    }

    /// True when ONLY the ambient Vocal Sky is keeping animation alive (stopped, settled, idle > 3s).
    /// Callers can safely throttle GPU redraws to ~12 Hz for graceful starlight at 1/5th idle power.
    pub fn is_sky_idle_only(&self) -> bool {
        self.scene.sky_active
            && !self.scene.high_contrast
            && self.scene.effects_tier >= 1
            && !self.scene.engine_live
            && !self.scene.calibrating
            && !self.scene.focus_mode
            && !self.has_unsettled_springs()
            && !self.has_active_error_agitation()
            && !self.has_active_overlay_fx()
            && self.idle_secs > 3.0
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_recovers_from_nan_and_inf_cleanly() {
        let mut s = Spring::new(0.5, SpringPreset::Snappy);
        s.set_target(f32::NAN);
        s.set_target(f32::INFINITY);
        assert!((s.target - 0.5).abs() < 1e-6);

        s.snap(f32::NEG_INFINITY);
        assert!((s.value - 0.5).abs() < 1e-6);

        s.impulse(f32::NAN);
        assert_eq!(s.velocity, 0.0);

        // Poison internal fields directly and verify deterministic self-healing
        s.value = f32::NAN;
        s.velocity = f32::INFINITY;
        s.target = 0.75;
        let out = s.step(1.0 / 60.0);
        assert!(out.is_finite() && (out - 0.75).abs() < 1e-6);
        assert!(s.velocity.is_finite());

        s.target = f32::NAN;
        let out2 = s.step(f32::NAN);
        assert!(out2.is_finite() && out2 == 0.0);

        // Zero, negative, or NaN dt on an unsettled spring must be a no-op (never teleport!)
        let mut u = Spring::new(0.0, SpringPreset::Snappy);
        u.set_target(1.0);
        assert_eq!(u.step(0.0), 0.0);
        assert_eq!(u.step(-0.016), 0.0);
        assert_eq!(u.step(f32::NAN), 0.0);
        assert!(!u.is_settled());
    }

    #[test]
    fn motion_200k_frame_phase_monotonicity_and_smooth_wrap() {
        let mut m = MotionEngine::new();
        m.scene.effects_tier = 2;
        m.scene.high_contrast = false;
        m.set_voice_telemetry(true, -18.0, 200.0, true);

        let dt = 1.0_f32 / 60.0;
        let tau = std::f32::consts::TAU;
        let spin_period = tau / 0.13;
        let gyroid_period = 100.0 * tau;

        let mut prev_bezel = m.scene.core_bezel_phase;
        let mut prev_spin = m.scene.core_spin_phase;
        let mut prev_gyroid = m.scene.core_gyroid_phase;
        let mut prev_sat0 = m.scene.sat_orbit_phases[0];
        let mut prev_atmo = m.scene.atmo_phase;
        let mut prev_sweep = m.scene.sky_sweep_phase;
        let mut bezel_wraps = 0u32;
        let mut sat0_wraps = 0u32;

        // 200,000 frames (~55.5 minutes @ 60 Hz) with abrupt energy/error/frost swings
        for frame in 0..200_000u32 {
            if frame % 1000 == 0 {
                let loud = (frame / 1000) % 2 == 0;
                m.set_voice_telemetry(true, if loud { -8.0 } else { -55.0 }, 190.0, loud);
                m.set_bypass_frost((frame / 3000) % 3 == 2);
                m.set_error_alert((frame / 5000) % 4 == 3);
            }
            m.step(dt);

            let check_forward = |prev: f32, cur: f32, period: f32, max_step: f32, name: &str| -> bool {
                assert!(cur.is_finite() && cur >= 0.0 && cur < period + 1e-4, "{name} out of range: {cur}");
                let mut delta = cur - prev;
                let wrapped = delta < 0.0;
                if wrapped {
                    delta += period;
                }
                assert!(
                    delta >= -1e-5 && delta <= max_step,
                    "{name} jumped/reversed at frame {frame}: prev={prev} cur={cur} delta={delta} max={max_step}"
                );
                wrapped
            };

            if check_forward(prev_bezel, m.scene.core_bezel_phase, 1.0, 0.05, "core_bezel_phase") {
                bezel_wraps += 1;
            }
            check_forward(prev_spin, m.scene.core_spin_phase, spin_period, 0.25, "core_spin_phase");
            check_forward(prev_gyroid, m.scene.core_gyroid_phase, gyroid_period, 0.25, "core_gyroid_phase");
            if check_forward(prev_sat0, m.scene.sat_orbit_phases[0], tau, 0.15, "sat_orbit_phases[0]") {
                sat0_wraps += 1;
            }
            check_forward(prev_atmo, m.scene.atmo_phase, 8192.0, 0.05, "atmo_phase");
            check_forward(prev_sweep, m.scene.sky_sweep_phase, 1.0, 0.05, "sky_sweep_phase");

            prev_bezel = m.scene.core_bezel_phase;
            prev_spin = m.scene.core_spin_phase;
            prev_gyroid = m.scene.core_gyroid_phase;
            prev_sat0 = m.scene.sat_orbit_phases[0];
            prev_atmo = m.scene.atmo_phase;
            prev_sweep = m.scene.sky_sweep_phase;
        }
        assert!(bezel_wraps > 100, "expected many smooth bezel wraps, got {bezel_wraps}");
        assert!(sat0_wraps > 100, "expected many smooth orbit wraps, got {sat0_wraps}");
    }

    #[test]
    fn is_idle_frozen_complete_matrix() {
        let mut m = MotionEngine::new();
        m.scene.effects_tier = 2;
        m.scene.high_contrast = false;
        let settle = |eng: &mut MotionEngine, secs: f32| {
            let steps = (secs * 60.0).ceil() as usize;
            for _ in 0..steps {
                eng.step(1.0 / 60.0);
            }
        };

        // 1. Fresh stopped engine freezes only after > 3s idle
        settle(&mut m, 2.0);
        assert!(!m.is_idle_frozen(), "should stay active before 3s idle window");
        settle(&mut m, 1.5);
        assert!(m.is_idle_frozen(), "must freeze at 0 FPS after > 3s idle");

        // 2. Active drag hover (`magnetic_drag > 0.02`) must NOT freeze even after > 3s!
        m.set_dragging(true);
        settle(&mut m, 4.0);
        assert!(m.scene.overlay.magnetic_drag > 0.9);
        assert!(!m.is_idle_frozen(), "magnetic_drag must prevent idle freeze while dragging");
        m.set_dragging(false);
        settle(&mut m, 4.0);
        assert!(m.is_idle_frozen(), "must re-freeze after drag ends and settles");

        // 3. Error agitation keeps alive during burst, then freezes once agitation decays
        m.set_error_alert(true);
        settle(&mut m, 1.0);
        assert!(!m.is_idle_frozen(), "error agitation burst must keep orb animating");
        settle(&mut m, ERROR_AGITATION_BURST_SECS + 3.5);
        assert!(m.is_idle_frozen(), "must freeze once error agitation finishes");
        m.set_error_alert(false);
        settle(&mut m, 4.0);

        // 4. Vocal Sky active prevents freeze normally, but freezes under High Contrast
        m.set_sky_view(true, 4.0);
        settle(&mut m, 4.0);
        assert!(!m.is_idle_frozen(), "active Vocal Sky should stay gently animated");
        m.scene.high_contrast = true;
        assert!(m.is_idle_frozen(), "High Contrast disables Vocal Sky motion and freezes");
        m.scene.high_contrast = false;
        m.set_sky_view(false, 4.0);

        // 5. effects_tier == 0 freezes immediately once springs settle (no 3s wait)
        m.scene.effects_tier = 0;
        m.wake();
        assert!(m.is_idle_frozen(), "effects_tier=0 must freeze immediately when settled");

        // 6. Live engine, Focus Mode, or transient overlay FX prevent freeze;
        //    High Contrast Focus Mode MUST freeze immediately when settled!
        m.scene.effects_tier = 2;
        m.set_focus_mode(true);
        settle(&mut m, 4.0);
        assert!(!m.is_idle_frozen(), "Focus Mode keeps ambient aquarium alive");
        m.scene.high_contrast = true;
        assert!(m.is_idle_frozen(), "High Contrast Focus Mode must freeze when settled");
        m.scene.high_contrast = false;
        m.set_focus_mode(false);
        settle(&mut m, 4.0);
        assert!(m.is_idle_frozen());

        // 7. Gold streak stays sustained across trigger_gold_milestone, and custom origin is preserved across set_orb_center
        m.set_orb_center([0.14, 0.21]);
        m.set_gold_streak(true);
        m.trigger_gold_milestone([0.87, 0.19]);
        m.set_orb_center([0.50, 0.50]);
        assert!((m.scene.overlay.gold_burst_origin[0] - 0.87).abs() < 1e-5, "custom gold_burst_origin must not be overwritten by set_orb_center");
        settle(&mut m, 2.0);
        assert!(m.scene.gold_flare > 0.65, "active gold streak must survive milestone burst");
        m.set_gold_streak(false);
        settle(&mut m, 4.0);
        assert!(m.is_idle_frozen());

        m.trigger_portal([0.5, 0.5]);
        assert!(!m.is_idle_frozen(), "active portal FX prevents idle freeze");
        settle(&mut m, 4.0);
        assert!(m.is_idle_frozen());
    }

    #[test]
    fn resolve_spectrum_rgb_auto_matches_explicit_fem_and_masc() {
        for dark_blend in [0.0_f32, 1.0_f32] {
            let mut auto_fem = VocalSceneState {
                dark_blend,
                mode_blend: 0.0,
                accent_index: accent_name_to_index("auto"),
                ..Default::default()
            };
            let explicit_fem = VocalSceneState {
                accent_index: accent_name_to_index("fem"),
                ..auto_fem.clone()
            };
            let r_auto_f = resolve_spectrum_rgb(&auto_fem);
            let r_expl_f = resolve_spectrum_rgb(&explicit_fem);
            for c in 0..3 {
                assert!((r_auto_f.0[c] - r_expl_f.0[c]).abs() < 1e-5);
                assert!((r_auto_f.1[c] - r_expl_f.1[c]).abs() < 1e-5);
                assert!((r_auto_f.2[c] - r_expl_f.2[c]).abs() < 1e-5);
            }

            auto_fem.mode_blend = 1.0;
            let explicit_masc = VocalSceneState {
                accent_index: accent_name_to_index("masc"),
                ..auto_fem.clone()
            };
            let r_auto_m = resolve_spectrum_rgb(&auto_fem);
            let r_expl_m = resolve_spectrum_rgb(&explicit_masc);
            for c in 0..3 {
                assert!((r_auto_m.0[c] - r_expl_m.0[c]).abs() < 1e-5);
                assert!((r_auto_m.1[c] - r_expl_m.1[c]).abs() < 1e-5);
                assert!((r_auto_m.2[c] - r_expl_m.2[c]).abs() < 1e-5);
            }
        }
    }
}
