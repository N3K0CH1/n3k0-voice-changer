// SPDX-License-Identifier: GPL-3.0-or-later
//! 3-Layer OpenGL GPU Rendering Pipeline for N3K0 Voice Changer (`Slint 1.19` + `renderer-femtovg`):
//! - **Layer 1 (`BeforeRendering`)**: Full-window voice-reactive optical caustic atmosphere
//!   (Obsidian Studio dark with 1.5% film grain / Porcelain Paper sunlit prism caustics + watercolor
//!   wash in light), consuming CPU-resolved `tokens.toml` spectra via `u_ca/u_cb/u_cc`.
//! - **Layer 2 (Offscreen GL FBOs -> `BorrowedOpenGLTextureBuilder`)**: Zero-copy straight-RGBA GPU
//!   `slint::Image`s for the raymarched **Vocal Core**, **Live Pitch Ribbon**, and **Vocal Sky**,
//!   with dirty-key skipping so unchanged FBOs never waste GPU cycles on unrelated UI hovers.
//! - **Layer 3 (`AfterRendering`)**: Click-through transient GPU optical FX + optional exact
//!   `glReadPixels` frame capture.

#![allow(dead_code)]

mod gl_state;
mod targets;

use std::ffi::CStr;
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};

use glow::HasContext;
use slint::{GraphicsAPI, RenderingState};

use crate::motion::{
    resolve_spectrum_rgb, scene_core_fbo_key, scene_ribbon_fbo_key, scene_sky_fbo_key,
    VocalSceneState,
};

use gl_state::{compile_program, SavedGlState};
use targets::{
    AtmoUniforms, CoreUniforms, OffscreenTarget, OverlayUniforms, RibbonUniforms, SkyUniforms,
};

pub use targets::borrowed_gl_image;

/// External GLSL shader sources compiled via `include_str!` (validated offline by `naga` tests).
pub mod shaders {
    pub const FULLSCREEN_VS: &str = include_str!("shaders/fullscreen.vert");
    pub const ATMOSPHERE_FS: &str = include_str!("shaders/atmosphere.frag");
    pub const VOCAL_CORE_FS: &str = include_str!("shaders/vocal_core.frag");
    pub const PITCH_RIBBON_FS: &str = include_str!("shaders/pitch_ribbon.frag");
    pub const VOCAL_SKY_FS: &str = include_str!("shaders/vocal_sky.frag");
    pub const OVERLAY_FS: &str = include_str!("shaders/overlay.frag");
}

pub type FrameCaptureCallback = Box<dyn FnMut(u32, u32, Vec<u8>) + Send + 'static>;

pub struct GpuSharedState {
    pub scene: Arc<VocalSceneState>,
    pub renderer_name: String,
    pub core_tex: Option<(u32, u32, u32)>,
    pub ribbon_tex: Option<(u32, u32, u32)>,
    pub sky_tex: Option<(u32, u32, u32)>,
    pub bound_sky_tex_id: u32,
    pub core_fbo_size: u32,
    pub sky_desired_size: (u32, u32),
    pub render_sky: bool,
    pub gl_epoch: u64,
    pub active_gpu: bool,
    pub capture_next_frame: Option<FrameCaptureCallback>,
    pub frame_count: u64,
}

impl Default for GpuSharedState {
    fn default() -> Self {
        Self {
            scene: Arc::new(VocalSceneState::default()),
            renderer_name: String::new(),
            core_tex: None,
            ribbon_tex: None,
            sky_tex: None,
            bound_sky_tex_id: 0,
            core_fbo_size: 512,
            sky_desired_size: (1200, 250),
            render_sky: false,
            gl_epoch: 0,
            active_gpu: false,
            capture_next_frame: None,
            frame_count: 0,
        }
    }
}

struct GlResources {
    gl: glow::Context,
    vao: glow::VertexArray,
    prog_atmosphere: glow::Program,
    prog_core: glow::Program,
    prog_ribbon: glow::Program,
    prog_sky: glow::Program,
    prog_overlay: glow::Program,
    u_atmo: AtmoUniforms,
    u_core: CoreUniforms,
    u_ribbon: RibbonUniforms,
    u_sky: SkyUniforms,
    u_overlay: OverlayUniforms,
    core_target: OffscreenTarget,
    ribbon_target: OffscreenTarget,
    sky_target: OffscreenTarget,
    last_core_key: Option<u64>,
    last_ribbon_key: Option<u64>,
    last_sky_key: Option<u64>,
    max_tex_size: u32,
    retired_targets: Vec<(u8, OffscreenTarget)>,
}

fn compute_satellites_uniforms(scene: &VocalSceneState) -> (i32, [f32; 32], [f32; 32]) {
    let mut pos = [0.0f32; 32];
    let mut col = [0.0f32; 32];
    let count = scene.satellites.len().min(8);
    for (i, sat) in scene.satellites.iter().take(8).enumerate() {
        let ang = scene.sat_orbit_phases[i] + sat.phase_offset;
        let orbit_rx = 0.60 + (i % 3) as f32 * 0.055;
        let orbit_ry = orbit_rx * 0.44;
        let tilt = (i as f32 - 2.0) * 0.40;
        let lx = ang.cos() * orbit_rx;
        let ly = ang.sin() * orbit_ry;
        pos[i * 4] = lx * tilt.cos() - ly * tilt.sin();
        pos[i * 4 + 1] = lx * tilt.sin() + ly * tilt.cos();
        pos[i * 4 + 2] = ang.sin();
        pos[i * 4 + 3] = 0.036 + sat.activity.clamp(0.05, 1.0) * 0.038;
        col[i * 4] = sat.rgb[0];
        col[i * 4 + 1] = sat.rgb[1];
        col[i * 4 + 2] = sat.rgb[2];
        col[i * 4 + 3] = if sat.warning {
            2.0
        } else if sat.outward {
            1.0
        } else {
            0.0
        };
    }
    (count as i32, pos, col)
}

unsafe fn render_dirty_fbo_canvases(
    res: &mut GlResources,
    scene: &VocalSceneState,
    render_sky: bool,
) {
    let core_key = scene_core_fbo_key(scene);
    let ribbon_key = scene_ribbon_fbo_key(scene);
    let sky_key = render_sky
        .then(|| scene_sky_fbo_key(scene, res.sky_target.width, res.sky_target.height));

    let draw_core = res.last_core_key != Some(core_key);
    let draw_ribbon = res.last_ribbon_key != Some(ribbon_key);
    let draw_sky = sky_key.is_some() && res.last_sky_key != sky_key;
    if !draw_core && !draw_ribbon && !draw_sky {
        return;
    }

    let (ca, cb, cc) = resolve_spectrum_rgb(scene);
    let gl = &res.gl;
    unsafe {
        gl.disable(glow::DEPTH_TEST);
        gl.disable(glow::CULL_FACE);
        gl.disable(glow::SCISSOR_TEST);
        gl.disable(glow::STENCIL_TEST);
        gl.disable(glow::BLEND);
        gl.color_mask(true, true, true, true);
        gl.bind_vertex_array(Some(res.vao));

        // 1. Vocal Core FBO
        if draw_core {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(res.core_target.fbo));
            gl.viewport(
                0,
                0,
                res.core_target.width as i32,
                res.core_target.height as i32,
            );
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.use_program(Some(res.prog_core));
            let uc = &res.u_core;
            gl.uniform_1_f32(uc.u_time.as_ref(), scene.time_secs);
            gl.uniform_1_f32(uc.u_bezel_phase.as_ref(), scene.core_bezel_phase);
            gl.uniform_1_f32(uc.u_spin_phase.as_ref(), scene.core_spin_phase);
            gl.uniform_1_f32(uc.u_gyroid_phase.as_ref(), scene.core_gyroid_phase);
            gl.uniform_1_f32(uc.u_energy.as_ref(), scene.energy_norm);
            gl.uniform_1_f32(uc.u_dark.as_ref(), scene.dark_blend);
            gl.uniform_1_f32(uc.u_hc.as_ref(), if scene.high_contrast { 1.0 } else { 0.0 });
            gl.uniform_1_f32(uc.u_record.as_ref(), scene.gold_flare);
            gl.uniform_1_f32(uc.u_frost.as_ref(), scene.frost_amount);
            gl.uniform_1_f32(uc.u_calib.as_ref(), if scene.calibrating { 1.0 } else { 0.0 });
            gl.uniform_1_f32(uc.u_calib_prog.as_ref(), scene.calib_progress);
            gl.uniform_1_f32(uc.u_muted.as_ref(), if scene.muted { 1.0 } else { 0.0 });
            gl.uniform_1_f32(uc.u_error.as_ref(), scene.error_blend);
            gl.uniform_1_f32(uc.u_error_agitation.as_ref(), scene.error_agitation);
            gl.uniform_3_f32(uc.u_ca.as_ref(), ca[0], ca[1], ca[2]);
            gl.uniform_3_f32(uc.u_cb.as_ref(), cb[0], cb[1], cb[2]);
            gl.uniform_3_f32(uc.u_cc.as_ref(), cc[0], cc[1], cc[2]);
            let (sat_cnt, sat_pos, sat_col) = compute_satellites_uniforms(scene);
            gl.uniform_1_i32(uc.u_sat_count.as_ref(), sat_cnt);
            gl.uniform_4_f32_slice(uc.u_sat_pos.as_ref(), &sat_pos);
            gl.uniform_4_f32_slice(uc.u_sat_col.as_ref(), &sat_col);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            res.last_core_key = Some(core_key);
        }

        // 2. Pitch Ribbon FBO
        if draw_ribbon {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(res.ribbon_target.fbo));
            gl.viewport(
                0,
                0,
                res.ribbon_target.width as i32,
                res.ribbon_target.height as i32,
            );
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.use_program(Some(res.prog_ribbon));
            let ur = &res.u_ribbon;
            let mut out_s = [0.0f32; 60];
            let mut in_s = [0.0f32; 60];
            let out_len = scene.pitch_out_samples.len().max(1);
            let in_len = scene.pitch_in_samples.len().max(1);
            for i in 0..60 {
                if let Some(&v) = scene.pitch_out_samples.get(i * out_len / 60) {
                    out_s[i] = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
                }
                if let Some(&v) = scene.pitch_in_samples.get(i * in_len / 60) {
                    in_s[i] = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
                }
            }
            gl.uniform_1_f32(ur.u_time.as_ref(), scene.time_secs);
            gl.uniform_1_f32(ur.u_dark.as_ref(), scene.dark_blend);
            gl.uniform_1_f32(ur.u_mode.as_ref(), scene.mode_blend);
            gl.uniform_1_f32(ur.u_hc.as_ref(), if scene.high_contrast { 1.0 } else { 0.0 });
            gl.uniform_1_f32(ur.u_record.as_ref(), scene.gold_flare);
            gl.uniform_1_f32(ur.u_error.as_ref(), scene.error_blend);
            gl.uniform_1_f32(ur.u_target.as_ref(), scene.target_norm);
            gl.uniform_1_f32(ur.u_corr_lo.as_ref(), scene.corridor_lo);
            gl.uniform_1_f32(ur.u_corr_hi.as_ref(), scene.corridor_hi);
            gl.uniform_1_f32(ur.u_aspect.as_ref(), scene.ribbon_aspect.clamp(2.5, 16.0));
            gl.uniform_3_f32(ur.u_ca.as_ref(), ca[0], ca[1], ca[2]);
            gl.uniform_3_f32(ur.u_cb.as_ref(), cb[0], cb[1], cb[2]);
            gl.uniform_3_f32(ur.u_cc.as_ref(), cc[0], cc[1], cc[2]);
            gl.uniform_1_f32_slice(ur.u_samples.as_ref(), &out_s);
            gl.uniform_1_f32_slice(ur.u_in_samples.as_ref(), &in_s);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            res.last_ribbon_key = Some(ribbon_key);
        }

        // 3. Coach Vocal Sky Observatory FBO (on demand)
        if draw_sky {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(res.sky_target.fbo));
            gl.viewport(
                0,
                0,
                res.sky_target.width as i32,
                res.sky_target.height as i32,
            );
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.use_program(Some(res.prog_sky));
            let us = &res.u_sky;
            let scnt = scene.sky_stars.len().min(48);
            let mut spos = [0.0f32; 48 * 4];
            let mut scol = [0.0f32; 48 * 4];
            for (i, st) in scene.sky_stars.iter().take(48).enumerate() {
                spos[i * 4] = st.x;
                spos[i * 4 + 1] = 1.0 - st.y;
                spos[i * 4 + 2] = st.size;
                spos[i * 4 + 3] = if st.is_record { 1.0 } else { 0.0 };
                let rgb = st.rgb;
                scol[i * 4] = rgb[0];
                scol[i * 4 + 1] = rgb[1];
                scol[i * 4 + 2] = rgb[2];
                scol[i * 4 + 3] = if st.highlighted || st.is_record {
                    1.35
                } else if st.dimmed {
                    0.18
                } else {
                    1.0
                };
            }
            gl.uniform_2_f32(
                us.u_res.as_ref(),
                res.sky_target.width as f32,
                res.sky_target.height as f32,
            );
            gl.uniform_1_f32(us.u_aspect.as_ref(), scene.sky_aspect.clamp(1.5, 28.0));
            gl.uniform_1_f32(
                us.u_corner_frac.as_ref(),
                scene.sky_corner_frac.clamp(0.0, 0.5),
            );
            gl.uniform_1_f32(us.u_time.as_ref(), scene.time_secs);
            gl.uniform_1_f32(us.u_sky_neb_phase.as_ref(), scene.sky_neb_phase);
            gl.uniform_1_f32(us.u_sky_sweep_phase.as_ref(), scene.sky_sweep_phase);
            gl.uniform_1_f32(us.u_sky_star_phase.as_ref(), scene.sky_star_phase);
            gl.uniform_1_f32(us.u_sky_pulse_phase.as_ref(), scene.sky_pulse_phase);
            gl.uniform_1_f32(us.u_dark.as_ref(), scene.dark_blend);
            gl.uniform_1_f32(us.u_hc.as_ref(), if scene.high_contrast { 1.0 } else { 0.0 });
            gl.uniform_3_f32(us.u_ca.as_ref(), ca[0], ca[1], ca[2]);
            gl.uniform_3_f32(us.u_cb.as_ref(), cb[0], cb[1], cb[2]);
            gl.uniform_1_f32(us.u_energy.as_ref(), scene.energy_norm);
            gl.uniform_1_f32(us.u_record.as_ref(), scene.gold_flare);
            gl.uniform_1_f32(us.u_error.as_ref(), scene.error_blend);
            gl.uniform_2_f32(
                us.u_parallax.as_ref(),
                scene.cursor_parallax[0],
                scene.cursor_parallax[1],
            );
            gl.uniform_1_i32(us.u_star_count.as_ref(), scnt as i32);
            gl.uniform_4_f32_slice(us.u_star_pos.as_ref(), &spos);
            gl.uniform_4_f32_slice(us.u_star_col.as_ref(), &scol);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            res.last_sky_key = sky_key;
        }
    }
}

unsafe fn render_atmosphere_underlay(
    res: &GlResources,
    saved: &SavedGlState,
    scene: &VocalSceneState,
) {
    let (ca, cb, cc) = resolve_spectrum_rgb(scene);
    let gl = &res.gl;
    unsafe {
        let fbo = NonZeroU32::new(saved.draw_fbo as u32).map(glow::NativeFramebuffer);
        gl.bind_framebuffer(glow::FRAMEBUFFER, fbo);
        gl.viewport(
            saved.viewport[0],
            saved.viewport[1],
            saved.viewport[2],
            saved.viewport[3],
        );
        gl.disable(glow::DEPTH_TEST);
        gl.disable(glow::CULL_FACE);
        gl.disable(glow::SCISSOR_TEST);
        gl.disable(glow::STENCIL_TEST);
        gl.disable(glow::BLEND);
        gl.color_mask(true, true, true, true);
        gl.bind_vertex_array(Some(res.vao));
        gl.use_program(Some(res.prog_atmosphere));
        let ua = &res.u_atmo;
        gl.uniform_2_f32(
            ua.u_res.as_ref(),
            saved.viewport[2].max(1) as f32,
            saved.viewport[3].max(1) as f32,
        );
        gl.uniform_1_f32(ua.u_time.as_ref(), scene.time_secs);
        gl.uniform_1_f32(ua.u_atmo_phase.as_ref(), scene.atmo_phase);
        gl.uniform_1_f32(ua.u_energy.as_ref(), scene.energy_norm);
        gl.uniform_1_f32(ua.u_dark.as_ref(), scene.dark_blend);
        gl.uniform_1_f32(ua.u_record.as_ref(), scene.gold_flare);
        gl.uniform_1_f32(ua.u_frost.as_ref(), scene.frost_amount);
        gl.uniform_1_f32(ua.u_focus.as_ref(), scene.focus_blend);
        gl.uniform_1_f32(ua.u_error.as_ref(), scene.error_blend);
        gl.uniform_2_f32(
            ua.u_orb_center.as_ref(),
            scene.orb_center[0],
            scene.orb_center[1],
        );
        gl.uniform_2_f32(
            ua.u_parallax.as_ref(),
            scene.cursor_parallax[0],
            scene.cursor_parallax[1],
        );
        gl.uniform_2_f32(
            ua.u_mouse.as_ref(),
            scene.overlay.cursor_norm[0],
            scene.overlay.cursor_norm[1],
        );
        gl.uniform_1_f32(ua.u_glow.as_ref(), scene.glow_scale);
        gl.uniform_3_f32(ua.u_ca.as_ref(), ca[0], ca[1], ca[2]);
        gl.uniform_3_f32(ua.u_cb.as_ref(), cb[0], cb[1], cb[2]);
        gl.uniform_3_f32(ua.u_cc.as_ref(), cc[0], cc[1], cc[2]);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
    }
}

unsafe fn render_particle_overlay(
    res: &GlResources,
    saved: &SavedGlState,
    scene: &VocalSceneState,
) {
    let fx = &scene.overlay;
    if !fx.warp_active
        && !fx.comet_active
        && !fx.gold_burst_active
        && !fx.portal_active
        && fx.magnetic_drag <= 0.02
    {
        return;
    }
    let gl = &res.gl;
    unsafe {
        let fbo = NonZeroU32::new(saved.draw_fbo as u32).map(glow::NativeFramebuffer);
        gl.bind_framebuffer(glow::FRAMEBUFFER, fbo);
        gl.viewport(
            saved.viewport[0],
            saved.viewport[1],
            saved.viewport[2],
            saved.viewport[3],
        );
        gl.disable(glow::DEPTH_TEST);
        gl.disable(glow::CULL_FACE);
        gl.disable(glow::SCISSOR_TEST);
        gl.disable(glow::STENCIL_TEST);
        gl.enable(glow::BLEND);
        gl.color_mask(true, true, true, true);
        gl.blend_func_separate(
            glow::ONE,
            glow::ONE_MINUS_SRC_ALPHA,
            glow::ONE,
            glow::ONE_MINUS_SRC_ALPHA,
        );
        gl.bind_vertex_array(Some(res.vao));
        gl.use_program(Some(res.prog_overlay));
        let uo = &res.u_overlay;
        gl.uniform_2_f32(
            uo.u_res.as_ref(),
            saved.viewport[2].max(1) as f32,
            saved.viewport[3].max(1) as f32,
        );
        gl.uniform_1_f32(uo.u_time.as_ref(), scene.time_secs);
        gl.uniform_1_f32(uo.u_dark.as_ref(), scene.dark_blend);
        gl.uniform_1_f32(
            uo.u_warp_p.as_ref(),
            if fx.warp_active { fx.warp_progress } else { -1.0 },
        );
        gl.uniform_2_f32(uo.u_warp_from.as_ref(), fx.warp_from[0], fx.warp_from[1]);
        gl.uniform_2_f32(uo.u_warp_to.as_ref(), fx.warp_to[0], fx.warp_to[1]);
        gl.uniform_3_f32(
            uo.u_warp_rgb.as_ref(),
            fx.warp_rgb[0],
            fx.warp_rgb[1],
            fx.warp_rgb[2],
        );
        gl.uniform_1_f32(
            uo.u_sup_p.as_ref(),
            if fx.comet_active { fx.comet_progress } else { -1.0 },
        );
        gl.uniform_2_f32(uo.u_sup_from.as_ref(), fx.comet_from[0], fx.comet_from[1]);
        gl.uniform_2_f32(uo.u_sup_to.as_ref(), fx.comet_to[0], fx.comet_to[1]);
        gl.uniform_3_f32(
            uo.u_sup_rgb.as_ref(),
            fx.comet_rgb[0],
            fx.comet_rgb[1],
            fx.comet_rgb[2],
        );
        gl.uniform_1_f32(
            uo.u_rec_p.as_ref(),
            if fx.gold_burst_active {
                fx.gold_burst_progress
            } else {
                -1.0
            },
        );
        gl.uniform_2_f32(
            uo.u_rec_origin.as_ref(),
            fx.gold_burst_origin[0],
            fx.gold_burst_origin[1],
        );
        gl.uniform_1_f32(
            uo.u_port_p.as_ref(),
            if fx.portal_active {
                fx.portal_progress
            } else {
                -1.0
            },
        );
        gl.uniform_2_f32(
            uo.u_port_origin.as_ref(),
            fx.portal_origin[0],
            fx.portal_origin[1],
        );
        gl.uniform_1_f32(uo.u_drag.as_ref(), fx.magnetic_drag);
        gl.uniform_2_f32(uo.u_cursor.as_ref(), fx.cursor_norm[0], fx.cursor_norm[1]);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
    }
}

pub fn attach_gpu_renderer(
    window: &slint::Window,
    shared: Arc<Mutex<GpuSharedState>>,
) -> Result<(), slint::SetRenderingNotifierError> {
    attach_gpu_renderer_with_wake(window, shared, None)
}

pub fn attach_gpu_renderer_with_wake(
    window: &slint::Window,
    shared: Arc<Mutex<GpuSharedState>>,
    ui_wake: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Result<(), slint::SetRenderingNotifierError> {
    let mut resources: Option<GlResources> = None;

    window.set_rendering_notifier(move |state, graphics_api| match state {
        RenderingState::RenderingSetup => {
            if let GraphicsAPI::NativeOpenGL { get_proc_address } = graphics_api {
                let gl = unsafe {
                    glow::Context::from_loader_function(|s| {
                        let cstr = std::ffi::CString::new(s).unwrap_or_default();
                        get_proc_address(
                            CStr::from_bytes_with_nul(cstr.as_bytes_with_nul()).unwrap(),
                        )
                    })
                };
                let ver = gl.version();
                let gl_ok = if ver.is_embedded {
                    ver.major >= 3
                } else {
                    ver.major > 3 || (ver.major == 3 && ver.minor >= 3)
                };
                if !gl_ok {
                    eprintln!(
                        "[n3k0-gpu] OpenGL {}.{} ({}) below 3.3 / ES 3.0; using tiny-skia fallback",
                        ver.major, ver.minor, ver.vendor_info
                    );
                    return;
                }
                let (ver_str, renderer_str, max_tex_size) = unsafe {
                    (
                        gl.get_parameter_string(glow::VERSION),
                        gl.get_parameter_string(glow::RENDERER),
                        (gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE).max(256) as u32).min(4096),
                    )
                };
                let header = if ver.is_embedded || ver_str.starts_with("OpenGL ES") {
                    "#version 300 es\nprecision highp float;\n"
                } else {
                    "#version 330 core\n"
                };
                let saved = unsafe { SavedGlState::capture(&gl) };

                let mut vao = None;
                let mut prog_atmo = None;
                let mut prog_core = None;
                let mut prog_ribbon = None;
                let mut prog_sky = None;
                let mut prog_overlay = None;
                let mut core_target = None;
                let mut ribbon_target = None;
                let mut sky_target = None;

                let setup_res: Result<(), String> = (|| unsafe {
                    vao = Some(gl.create_vertex_array()?);
                    prog_atmo = Some(compile_program(
                        &gl,
                        header,
                        shaders::FULLSCREEN_VS,
                        shaders::ATMOSPHERE_FS,
                    )?);
                    prog_core = Some(compile_program(
                        &gl,
                        header,
                        shaders::FULLSCREEN_VS,
                        shaders::VOCAL_CORE_FS,
                    )?);
                    prog_ribbon = Some(compile_program(
                        &gl,
                        header,
                        shaders::FULLSCREEN_VS,
                        shaders::PITCH_RIBBON_FS,
                    )?);
                    prog_sky = Some(compile_program(
                        &gl,
                        header,
                        shaders::FULLSCREEN_VS,
                        shaders::VOCAL_SKY_FS,
                    )?);
                    prog_overlay = Some(compile_program(
                        &gl,
                        header,
                        shaders::FULLSCREEN_VS,
                        shaders::OVERLAY_FS,
                    )?);
                    let (core_sz, (sw, sh)) = {
                        let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                        (
                            g.core_fbo_size.clamp(256, max_tex_size.min(1024)),
                            (
                                g.sky_desired_size
                                    .0
                                    .clamp(320.min(max_tex_size), max_tex_size.min(3840)),
                                g.sky_desired_size
                                    .1
                                    .clamp(72.min(max_tex_size), max_tex_size.min(1024)),
                            ),
                        )
                    };
                    core_target = Some(OffscreenTarget::create(&gl, core_sz, core_sz)?);
                    ribbon_target = Some(OffscreenTarget::create(
                        &gl,
                        1280.min(max_tex_size),
                        220.min(max_tex_size),
                    )?);
                    sky_target = Some(OffscreenTarget::create(&gl, sw, sh)?);
                    Ok(())
                })();

                match setup_res {
                    Ok(()) => {
                        let pa = prog_atmo.unwrap();
                        let pc = prog_core.unwrap();
                        let pr = prog_ribbon.unwrap();
                        let ps = prog_sky.unwrap();
                        let po = prog_overlay.unwrap();
                        let (u_atmo, u_core, u_ribbon, u_sky, u_overlay) = unsafe {
                            (
                                AtmoUniforms {
                                    u_res: gl.get_uniform_location(pa, "u_res"),
                                    u_time: gl.get_uniform_location(pa, "u_time"),
                                    u_atmo_phase: gl.get_uniform_location(pa, "u_atmo_phase"),
                                    u_energy: gl.get_uniform_location(pa, "u_energy"),
                                    u_dark: gl.get_uniform_location(pa, "u_dark"),
                                    u_record: gl.get_uniform_location(pa, "u_record"),
                                    u_frost: gl.get_uniform_location(pa, "u_frost"),
                                    u_focus: gl.get_uniform_location(pa, "u_focus"),
                                    u_error: gl.get_uniform_location(pa, "u_error"),
                                    u_orb_center: gl.get_uniform_location(pa, "u_orb_center"),
                                    u_parallax: gl.get_uniform_location(pa, "u_parallax"),
                                    u_mouse: gl.get_uniform_location(pa, "u_mouse"),
                                    u_glow: gl.get_uniform_location(pa, "u_glow"),
                                    u_ca: gl.get_uniform_location(pa, "u_ca"),
                                    u_cb: gl.get_uniform_location(pa, "u_cb"),
                                    u_cc: gl.get_uniform_location(pa, "u_cc"),
                                },
                                CoreUniforms {
                                    u_time: gl.get_uniform_location(pc, "u_time"),
                                    u_bezel_phase: gl.get_uniform_location(pc, "u_bezel_phase"),
                                    u_spin_phase: gl.get_uniform_location(pc, "u_spin_phase"),
                                    u_gyroid_phase: gl.get_uniform_location(pc, "u_gyroid_phase"),
                                    u_energy: gl.get_uniform_location(pc, "u_energy"),
                                    u_dark: gl.get_uniform_location(pc, "u_dark"),
                                    u_hc: gl.get_uniform_location(pc, "u_hc"),
                                    u_record: gl.get_uniform_location(pc, "u_record"),
                                    u_frost: gl.get_uniform_location(pc, "u_frost"),
                                    u_calib: gl.get_uniform_location(pc, "u_calib"),
                                    u_calib_prog: gl.get_uniform_location(pc, "u_calib_prog"),
                                    u_muted: gl.get_uniform_location(pc, "u_muted"),
                                    u_error: gl.get_uniform_location(pc, "u_error"),
                                    u_error_agitation: gl
                                        .get_uniform_location(pc, "u_error_agitation"),
                                    u_ca: gl.get_uniform_location(pc, "u_ca"),
                                    u_cb: gl.get_uniform_location(pc, "u_cb"),
                                    u_cc: gl.get_uniform_location(pc, "u_cc"),
                                    u_sat_count: gl.get_uniform_location(pc, "u_sat_count"),
                                    u_sat_pos: gl.get_uniform_location(pc, "u_sat_pos"),
                                    u_sat_col: gl.get_uniform_location(pc, "u_sat_col"),
                                },
                                RibbonUniforms {
                                    u_time: gl.get_uniform_location(pr, "u_time"),
                                    u_dark: gl.get_uniform_location(pr, "u_dark"),
                                    u_mode: gl.get_uniform_location(pr, "u_mode"),
                                    u_hc: gl.get_uniform_location(pr, "u_hc"),
                                    u_record: gl.get_uniform_location(pr, "u_record"),
                                    u_error: gl.get_uniform_location(pr, "u_error"),
                                    u_target: gl.get_uniform_location(pr, "u_target"),
                                    u_corr_lo: gl.get_uniform_location(pr, "u_corr_lo"),
                                    u_corr_hi: gl.get_uniform_location(pr, "u_corr_hi"),
                                    u_aspect: gl.get_uniform_location(pr, "u_aspect"),
                                    u_ca: gl.get_uniform_location(pr, "u_ca"),
                                    u_cb: gl.get_uniform_location(pr, "u_cb"),
                                    u_cc: gl.get_uniform_location(pr, "u_cc"),
                                    u_samples: gl.get_uniform_location(pr, "u_samples"),
                                    u_in_samples: gl.get_uniform_location(pr, "u_in_samples"),
                                },
                                SkyUniforms {
                                    u_res: gl.get_uniform_location(ps, "u_res"),
                                    u_aspect: gl.get_uniform_location(ps, "u_aspect"),
                                    u_corner_frac: gl.get_uniform_location(ps, "u_corner_frac"),
                                    u_time: gl.get_uniform_location(ps, "u_time"),
                                    u_sky_neb_phase: gl.get_uniform_location(ps, "u_sky_neb_phase"),
                                    u_sky_sweep_phase: gl
                                        .get_uniform_location(ps, "u_sky_sweep_phase"),
                                    u_sky_star_phase: gl
                                        .get_uniform_location(ps, "u_sky_star_phase"),
                                    u_sky_pulse_phase: gl
                                        .get_uniform_location(ps, "u_sky_pulse_phase"),
                                    u_dark: gl.get_uniform_location(ps, "u_dark"),
                                    u_hc: gl.get_uniform_location(ps, "u_hc"),
                                    u_ca: gl.get_uniform_location(ps, "u_ca"),
                                    u_cb: gl.get_uniform_location(ps, "u_cb"),
                                    u_energy: gl.get_uniform_location(ps, "u_energy"),
                                    u_record: gl.get_uniform_location(ps, "u_record"),
                                    u_error: gl.get_uniform_location(ps, "u_error"),
                                    u_parallax: gl.get_uniform_location(ps, "u_parallax"),
                                    u_star_count: gl.get_uniform_location(ps, "u_star_count"),
                                    u_star_pos: gl.get_uniform_location(ps, "u_star_pos"),
                                    u_star_col: gl.get_uniform_location(ps, "u_star_col"),
                                },
                                OverlayUniforms {
                                    u_res: gl.get_uniform_location(po, "u_res"),
                                    u_time: gl.get_uniform_location(po, "u_time"),
                                    u_dark: gl.get_uniform_location(po, "u_dark"),
                                    u_warp_p: gl.get_uniform_location(po, "u_warp_p"),
                                    u_warp_from: gl.get_uniform_location(po, "u_warp_from"),
                                    u_warp_to: gl.get_uniform_location(po, "u_warp_to"),
                                    u_warp_rgb: gl.get_uniform_location(po, "u_warp_rgb"),
                                    u_sup_p: gl.get_uniform_location(po, "u_sup_p"),
                                    u_sup_from: gl.get_uniform_location(po, "u_sup_from"),
                                    u_sup_to: gl.get_uniform_location(po, "u_sup_to"),
                                    u_sup_rgb: gl.get_uniform_location(po, "u_sup_rgb"),
                                    u_rec_p: gl.get_uniform_location(po, "u_rec_p"),
                                    u_rec_origin: gl.get_uniform_location(po, "u_rec_origin"),
                                    u_port_p: gl.get_uniform_location(po, "u_port_p"),
                                    u_port_origin: gl.get_uniform_location(po, "u_port_origin"),
                                    u_drag: gl.get_uniform_location(po, "u_drag"),
                                    u_cursor: gl.get_uniform_location(po, "u_cursor"),
                                },
                            )
                        };
                        unsafe {
                            saved.restore(&gl);
                        }
                        let res = GlResources {
                            gl,
                            vao: vao.unwrap(),
                            prog_atmosphere: pa,
                            prog_core: pc,
                            prog_ribbon: pr,
                            prog_sky: ps,
                            prog_overlay: po,
                            u_atmo,
                            u_core,
                            u_ribbon,
                            u_sky,
                            u_overlay,
                            core_target: core_target.unwrap(),
                            ribbon_target: ribbon_target.unwrap(),
                            sky_target: sky_target.unwrap(),
                            last_core_key: None,
                            last_ribbon_key: None,
                            last_sky_key: None,
                            max_tex_size,
                            retired_targets: Vec::new(),
                        };
                        {
                            let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
                            g.renderer_name = renderer_str;
                            g.core_tex = Some(res.core_target.tex_descriptor());
                            g.ribbon_tex = Some(res.ribbon_target.tex_descriptor());
                            g.sky_tex = Some(res.sky_target.tex_descriptor());
                            g.gl_epoch = g.gl_epoch.wrapping_add(1);
                            g.frame_count = 0;
                            g.active_gpu = true;
                        }
                        if let Some(ref wake) = ui_wake {
                            wake();
                        }
                        resources = Some(res);
                    }
                    Err(err) => {
                        eprintln!(
                            "[n3k0-gpu] shader setup failed ({err}); using tiny-skia fallback"
                        );
                        unsafe {
                            if let Some(t) = sky_target {
                                t.destroy(&gl);
                            }
                            if let Some(t) = ribbon_target {
                                t.destroy(&gl);
                            }
                            if let Some(t) = core_target {
                                t.destroy(&gl);
                            }
                            if let Some(p) = prog_overlay {
                                gl.delete_program(p);
                            }
                            if let Some(p) = prog_sky {
                                gl.delete_program(p);
                            }
                            if let Some(p) = prog_ribbon {
                                gl.delete_program(p);
                            }
                            if let Some(p) = prog_core {
                                gl.delete_program(p);
                            }
                            if let Some(p) = prog_atmo {
                                gl.delete_program(p);
                            }
                            if let Some(v) = vao {
                                gl.delete_vertex_array(v);
                            }
                            saved.restore(&gl);
                        }
                    }
                }
            }
        }
        RenderingState::BeforeRendering => {
            if let Some(res) = resources.as_mut() {
                let max_t = res.max_tex_size;
                let (scene, render_sky, desired_sky, bound_sky_tex_id) = {
                    let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                    (
                        Arc::clone(&g.scene),
                        g.render_sky || g.frame_count < 2,
                        (
                            g.sky_desired_size
                                .0
                                .clamp(320.min(max_t), max_t.min(3840)),
                            g.sky_desired_size
                                .1
                                .clamp(72.min(max_t), max_t.min(1024)),
                        ),
                        g.bound_sky_tex_id,
                    )
                };
                let saved = unsafe { SavedGlState::capture(&res.gl) };
                unsafe {
                    let mut i = 0;
                    while i < res.retired_targets.len() {
                        if res.retired_targets[i].1.tex.0.get() != bound_sky_tex_id {
                            res.retired_targets[i].0 = res.retired_targets[i].0.saturating_sub(1);
                            if res.retired_targets[i].0 == 0 {
                                let (_, old) = res.retired_targets.swap_remove(i);
                                old.destroy(&res.gl);
                                continue;
                            }
                        }
                        i += 1;
                    }
                    if render_sky
                        && (res.sky_target.width != desired_sky.0
                            || res.sky_target.height != desired_sky.1)
                    {
                        if let Ok(new_sky) =
                            OffscreenTarget::create(&res.gl, desired_sky.0, desired_sky.1)
                        {
                            let old_sky = std::mem::replace(&mut res.sky_target, new_sky);
                            res.retired_targets.push((3, old_sky));
                            res.last_sky_key = None;
                            {
                                let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
                                g.sky_tex = Some(res.sky_target.tex_descriptor());
                            }
                            if let Some(ref wake) = ui_wake {
                                wake();
                            }
                        }
                    }
                    render_dirty_fbo_canvases(res, &scene, render_sky);
                    if !scene.high_contrast && !scene.is_oled && scene.effects_tier >= 1 {
                        render_atmosphere_underlay(res, &saved, &scene);
                    }
                    saved.restore(&res.gl);
                }
            }
        }
        RenderingState::AfterRendering => {
            if let Some(res) = resources.as_ref() {
                let (scene_opt, will_draw_fx, capture_cb) = {
                    let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
                    g.frame_count = g.frame_count.saturating_add(1);
                    let fx = &g.scene.overlay;
                    let draw = !g.scene.high_contrast
                        && g.scene.effects_tier >= 1
                        && (fx.warp_active
                            || fx.comet_active
                            || fx.gold_burst_active
                            || fx.portal_active
                            || fx.magnetic_drag > 0.02);
                    let cb = g.capture_next_frame.take();
                    let sc = if draw { Some(Arc::clone(&g.scene)) } else { None };
                    (sc, draw, cb)
                };
                if !will_draw_fx && capture_cb.is_none() {
                    return;
                }
                let saved = unsafe { SavedGlState::capture(&res.gl) };
                if let Some(scene) = scene_opt {
                    unsafe {
                        render_particle_overlay(res, &saved, &scene);
                    }
                }
                if let Some(mut cb) = capture_cb {
                    let w = saved.viewport[2].max(1) as u32;
                    let h = saved.viewport[3].max(1) as u32;
                    let mut rgba = vec![0u8; (w * h * 4) as usize];
                    unsafe {
                        let fbo = NonZeroU32::new(saved.draw_fbo as u32)
                            .map(glow::NativeFramebuffer);
                        res.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, fbo);
                        res.gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
                        res.gl.read_pixels(
                            saved.viewport[0],
                            saved.viewport[1],
                            w as i32,
                            h as i32,
                            glow::RGBA,
                            glow::UNSIGNED_BYTE,
                            glow::PixelPackData::Slice(Some(&mut rgba)),
                        );
                    }
                    let row_bytes = (w * 4) as usize;
                    let mut flipped = vec![0u8; rgba.len()];
                    for y in 0..h as usize {
                        let src = (h as usize - 1 - y) * row_bytes;
                        let dst = y * row_bytes;
                        flipped[dst..dst + row_bytes]
                            .copy_from_slice(&rgba[src..src + row_bytes]);
                    }
                    cb(w, h, flipped);
                }
                unsafe {
                    saved.restore(&res.gl);
                }
            }
        }
        RenderingState::RenderingTeardown => {
            if let Some(res) = resources.take() {
                {
                    let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
                    g.core_tex = None;
                    g.ribbon_tex = None;
                    g.sky_tex = None;
                    g.bound_sky_tex_id = 0;
                    g.gl_epoch = g.gl_epoch.wrapping_add(1);
                    g.frame_count = 0;
                    g.active_gpu = false;
                }
                if let Some(ref wake) = ui_wake {
                    wake();
                }
                unsafe {
                    let gl = res.gl;
                    res.core_target.destroy(&gl);
                    res.ribbon_target.destroy(&gl);
                    res.sky_target.destroy(&gl);
                    for (_, old) in res.retired_targets {
                        old.destroy(&gl);
                    }
                    gl.delete_program(res.prog_atmosphere);
                    gl.delete_program(res.prog_core);
                    gl.delete_program(res.prog_ribbon);
                    gl.delete_program(res.prog_sky);
                    gl.delete_program(res.prog_overlay);
                    gl.delete_vertex_array(res.vao);
                }
            }
        }
        _ => {}
    })
}
