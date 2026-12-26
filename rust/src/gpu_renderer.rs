// SPDX-License-Identifier: GPL-3.0-or-later
//! 3-Layer OpenGL GPU Rendering Pipeline for N3K0 Voice Changer (`Slint 1.19` + `renderer-femtovg`):
//! - **Layer 1 (`BeforeRendering`)**: Full-window voice-reactive optical caustic atmosphere
//!   (Obsidian Studio dark with 1.5% film grain / Porcelain Paper sunlit prism caustics + watercolor
//!   wash in light), smoothly crossfading Feminine <-> Masculine (`u_mode`) & Obsidian <-> Porcelain (`u_dark`).
//! - **Layer 2 (Offscreen GL FBOs -> `BorrowedOpenGLTextureBuilder`)**: Zero-copy straight-RGBA GPU
//!   `slint::Image`s for the raymarched **Vocal Core + Spectrum 60-Tick Bezel + Tethered 3D Satellites**,
//!   glowing Catmull-Rom **Live Pitch Ribbon**, and 1:1 native-pixel **Voice Coach Vocal Sky Observatory**.
//! - **Layer 3 (`AfterRendering`)**: Click-through transient GPU optical FX (warp-in streaks, 4-point
//!   diffraction star comets, dead-center molten Champagne Gold dual refraction shockwave + 32 star
//!   sparks, portal ripples, magnetic drag dust) + optional exact `glReadPixels` frame capture.

#![allow(dead_code)]

use std::ffi::CStr;
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};

use glow::HasContext;
use slint::{
    BorrowedOpenGLTextureBuilder, BorrowedOpenGLTextureOrigin, GraphicsAPI, Image, RenderingState,
};

use crate::motion::VocalSceneState;

pub type FrameCaptureCallback = Box<dyn FnMut(u32, u32, Vec<u8>) + Send + 'static>;

pub struct GpuSharedState {
    pub scene: VocalSceneState,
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
            scene: VocalSceneState::default(),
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

/// Build a zero-copy Slint `Image` referencing a straight-RGBA OpenGL FBO texture owned by this window.
pub fn borrowed_gl_image(tex: (u32, u32, u32)) -> Option<Image> {
    let id = NonZeroU32::new(tex.0)?;
    let builder = unsafe {
        BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(id, [tex.1, tex.2].into())
    }
    .origin(BorrowedOpenGLTextureOrigin::BottomLeft);
    Some(builder.build())
}

struct SavedGlState {
    draw_fbo: i32,
    read_fbo: i32,
    program: i32,
    vao: i32,
    viewport: [i32; 4],
    active_tex: i32,
    tex_2d: i32,
    blend: bool,
    scissor: bool,
    depth: bool,
    cull: bool,
    stencil: bool,
    blend_src_rgb: i32,
    blend_dst_rgb: i32,
    blend_src_a: i32,
    blend_dst_a: i32,
    clear_color: [f32; 4],
    color_mask: [bool; 4],
    pack_alignment: i32,
}

impl SavedGlState {
    unsafe fn capture(gl: &glow::Context) -> Self {
        unsafe {
            let mut viewport = [0i32; 4];
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            let mut clear_color = [0.0f32; 4];
            gl.get_parameter_f32_slice(glow::COLOR_CLEAR_VALUE, &mut clear_color);
            let color_mask = gl.get_parameter_bool_array::<4>(glow::COLOR_WRITEMASK);
            Self {
                draw_fbo: gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING),
                read_fbo: gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING),
                program: gl.get_parameter_i32(glow::CURRENT_PROGRAM),
                vao: gl.get_parameter_i32(glow::VERTEX_ARRAY_BINDING),
                viewport,
                active_tex: gl.get_parameter_i32(glow::ACTIVE_TEXTURE),
                tex_2d: gl.get_parameter_i32(glow::TEXTURE_BINDING_2D),
                blend: gl.is_enabled(glow::BLEND),
                scissor: gl.is_enabled(glow::SCISSOR_TEST),
                depth: gl.is_enabled(glow::DEPTH_TEST),
                cull: gl.is_enabled(glow::CULL_FACE),
                stencil: gl.is_enabled(glow::STENCIL_TEST),
                blend_src_rgb: gl.get_parameter_i32(glow::BLEND_SRC_RGB),
                blend_dst_rgb: gl.get_parameter_i32(glow::BLEND_DST_RGB),
                blend_src_a: gl.get_parameter_i32(glow::BLEND_SRC_ALPHA),
                blend_dst_a: gl.get_parameter_i32(glow::BLEND_DST_ALPHA),
                clear_color,
                color_mask,
                pack_alignment: gl.get_parameter_i32(glow::PACK_ALIGNMENT),
            }
        }
    }

    unsafe fn restore(&self, gl: &glow::Context) {
        unsafe {
            let draw_fbo = NonZeroU32::new(self.draw_fbo as u32).map(glow::NativeFramebuffer);
            let read_fbo = NonZeroU32::new(self.read_fbo as u32).map(glow::NativeFramebuffer);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, draw_fbo);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, read_fbo);
            gl.viewport(
                self.viewport[0],
                self.viewport[1],
                self.viewport[2],
                self.viewport[3],
            );
            let prog = NonZeroU32::new(self.program as u32).map(glow::NativeProgram);
            gl.use_program(prog);
            let vao = NonZeroU32::new(self.vao as u32).map(glow::NativeVertexArray);
            gl.bind_vertex_array(vao);
            gl.active_texture(self.active_tex as u32);
            let tex = NonZeroU32::new(self.tex_2d as u32).map(glow::NativeTexture);
            gl.bind_texture(glow::TEXTURE_2D, tex);
            if self.blend { gl.enable(glow::BLEND); } else { gl.disable(glow::BLEND); }
            if self.scissor { gl.enable(glow::SCISSOR_TEST); } else { gl.disable(glow::SCISSOR_TEST); }
            if self.depth { gl.enable(glow::DEPTH_TEST); } else { gl.disable(glow::DEPTH_TEST); }
            if self.cull { gl.enable(glow::CULL_FACE); } else { gl.disable(glow::CULL_FACE); }
            if self.stencil { gl.enable(glow::STENCIL_TEST); } else { gl.disable(glow::STENCIL_TEST); }
            gl.blend_func_separate(
                self.blend_src_rgb as u32,
                self.blend_dst_rgb as u32,
                self.blend_src_a as u32,
                self.blend_dst_a as u32,
            );
            gl.clear_color(
                self.clear_color[0],
                self.clear_color[1],
                self.clear_color[2],
                self.clear_color[3],
            );
            gl.color_mask(
                self.color_mask[0],
                self.color_mask[1],
                self.color_mask[2],
                self.color_mask[3],
            );
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, self.pack_alignment);
        }
    }
}

struct OffscreenTarget {
    fbo: glow::Framebuffer,
    tex: glow::Texture,
    width: u32,
    height: u32,
}

impl OffscreenTarget {
    unsafe fn create(gl: &glow::Context, width: u32, height: u32) -> Result<Self, String> {
        unsafe {
            let tex = gl.create_texture().map_err(|e| format!("gl tex: {e}"))?;
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                width as i32,
                height as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);

            let fbo = match gl.create_framebuffer() {
                Ok(f) => f,
                Err(e) => {
                    gl.delete_texture(tex);
                    return Err(format!("gl fbo: {e}"));
                }
            };
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(tex),
                0,
            );
            let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
            if status != glow::FRAMEBUFFER_COMPLETE {
                gl.delete_framebuffer(fbo);
                gl.delete_texture(tex);
                return Err(format!("Incomplete FBO status 0x{status:x}"));
            }
            gl.disable(glow::SCISSOR_TEST);
            gl.color_mask(true, true, true, true);
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            Ok(Self { fbo, tex, width, height })
        }
    }

    fn tex_descriptor(&self) -> (u32, u32, u32) {
        (self.tex.0.get(), self.width, self.height)
    }

    unsafe fn destroy(self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.fbo);
            gl.delete_texture(self.tex);
        }
    }
}

struct AtmoUniforms {
    u_res: Option<glow::UniformLocation>,
    u_time: Option<glow::UniformLocation>,
    u_atmo_phase: Option<glow::UniformLocation>,
    u_energy: Option<glow::UniformLocation>,
    u_dark: Option<glow::UniformLocation>,
    u_mode: Option<glow::UniformLocation>,
    u_record: Option<glow::UniformLocation>,
    u_frost: Option<glow::UniformLocation>,
    u_focus: Option<glow::UniformLocation>,
    u_error: Option<glow::UniformLocation>,
    u_orb_center: Option<glow::UniformLocation>,
    u_parallax: Option<glow::UniformLocation>,
    u_mouse: Option<glow::UniformLocation>,
    u_accent: Option<glow::UniformLocation>,
    u_glow: Option<glow::UniformLocation>,
    u_ca: Option<glow::UniformLocation>,
    u_cb: Option<glow::UniformLocation>,
    u_cc: Option<glow::UniformLocation>,
}

struct CoreUniforms {
    u_time: Option<glow::UniformLocation>,
    u_bezel_phase: Option<glow::UniformLocation>,
    u_spin_phase: Option<glow::UniformLocation>,
    u_gyroid_phase: Option<glow::UniformLocation>,
    u_energy: Option<glow::UniformLocation>,
    u_dark: Option<glow::UniformLocation>,
    u_mode: Option<glow::UniformLocation>,
    u_hc: Option<glow::UniformLocation>,
    u_record: Option<glow::UniformLocation>,
    u_frost: Option<glow::UniformLocation>,
    u_calib: Option<glow::UniformLocation>,
    u_calib_prog: Option<glow::UniformLocation>,
    u_muted: Option<glow::UniformLocation>,
    u_error: Option<glow::UniformLocation>,
    u_error_agitation: Option<glow::UniformLocation>,
    u_accent: Option<glow::UniformLocation>,
    u_ca: Option<glow::UniformLocation>,
    u_cb: Option<glow::UniformLocation>,
    u_cc: Option<glow::UniformLocation>,
    u_sat_count: Option<glow::UniformLocation>,
    u_sat_pos: Option<glow::UniformLocation>,
    u_sat_col: Option<glow::UniformLocation>,
}

struct RibbonUniforms {
    u_time: Option<glow::UniformLocation>,
    u_dark: Option<glow::UniformLocation>,
    u_mode: Option<glow::UniformLocation>,
    u_hc: Option<glow::UniformLocation>,
    u_record: Option<glow::UniformLocation>,
    u_error: Option<glow::UniformLocation>,
    u_accent: Option<glow::UniformLocation>,
    u_target: Option<glow::UniformLocation>,
    u_corr_lo: Option<glow::UniformLocation>,
    u_corr_hi: Option<glow::UniformLocation>,
    u_ca: Option<glow::UniformLocation>,
    u_cb: Option<glow::UniformLocation>,
    u_cc: Option<glow::UniformLocation>,
    u_samples: Option<glow::UniformLocation>,
    u_in_samples: Option<glow::UniformLocation>,
}

struct SkyUniforms {
    u_res: Option<glow::UniformLocation>,
    u_aspect: Option<glow::UniformLocation>,
    u_corner_frac: Option<glow::UniformLocation>,
    u_time: Option<glow::UniformLocation>,
    u_sky_neb_phase: Option<glow::UniformLocation>,
    u_sky_sweep_phase: Option<glow::UniformLocation>,
    u_sky_star_phase: Option<glow::UniformLocation>,
    u_sky_pulse_phase: Option<glow::UniformLocation>,
    u_dark: Option<glow::UniformLocation>,
    u_mode: Option<glow::UniformLocation>,
    u_hc: Option<glow::UniformLocation>,
    u_accent: Option<glow::UniformLocation>,
    u_ca: Option<glow::UniformLocation>,
    u_cb: Option<glow::UniformLocation>,
    u_cc: Option<glow::UniformLocation>,
    u_energy: Option<glow::UniformLocation>,
    u_record: Option<glow::UniformLocation>,
    u_error: Option<glow::UniformLocation>,
    u_frost: Option<glow::UniformLocation>,
    u_parallax: Option<glow::UniformLocation>,
    u_star_count: Option<glow::UniformLocation>,
    u_star_pos: Option<glow::UniformLocation>,
    u_star_col: Option<glow::UniformLocation>,
}

struct OverlayUniforms {
    u_res: Option<glow::UniformLocation>,
    u_time: Option<glow::UniformLocation>,
    u_dark: Option<glow::UniformLocation>,
    u_warp_p: Option<glow::UniformLocation>,
    u_warp_from: Option<glow::UniformLocation>,
    u_warp_to: Option<glow::UniformLocation>,
    u_warp_rgb: Option<glow::UniformLocation>,
    u_sup_p: Option<glow::UniformLocation>,
    u_sup_from: Option<glow::UniformLocation>,
    u_sup_to: Option<glow::UniformLocation>,
    u_sup_rgb: Option<glow::UniformLocation>,
    u_rec_p: Option<glow::UniformLocation>,
    u_rec_origin: Option<glow::UniformLocation>,
    u_port_p: Option<glow::UniformLocation>,
    u_port_origin: Option<glow::UniformLocation>,
    u_drag: Option<glow::UniformLocation>,
    u_cursor: Option<glow::UniformLocation>,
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
    max_tex_size: u32,
    retired_targets: Vec<(u8, OffscreenTarget)>,
}

unsafe fn compile_program(
    gl: &glow::Context,
    header: &str,
    vs_src: &str,
    fs_src: &str,
) -> Result<glow::Program, String> {
    unsafe {
        let vs = gl.create_shader(glow::VERTEX_SHADER).map_err(|e| format!("vs: {e}"))?;
        gl.shader_source(vs, &format!("{header}{vs_src}"));
        gl.compile_shader(vs);
        if !gl.get_shader_compile_status(vs) {
            let log = gl.get_shader_info_log(vs);
            gl.delete_shader(vs);
            return Err(format!("VS compile error: {log}"));
        }
        let fs = gl.create_shader(glow::FRAGMENT_SHADER).map_err(|e| format!("fs: {e}"))?;
        gl.shader_source(fs, &format!("{header}{fs_src}"));
        gl.compile_shader(fs);
        if !gl.get_shader_compile_status(fs) {
            let log = gl.get_shader_info_log(fs);
            gl.delete_shader(vs);
            gl.delete_shader(fs);
            return Err(format!("FS compile error: {log}"));
        }
        let prog = gl.create_program().map_err(|e| format!("prog: {e}"))?;
        gl.attach_shader(prog, vs);
        gl.attach_shader(prog, fs);
        gl.link_program(prog);
        gl.delete_shader(vs);
        gl.delete_shader(fs);
        if !gl.get_program_link_status(prog) {
            let log = gl.get_program_info_log(prog);
            gl.delete_program(prog);
            return Err(format!("Program link error: {log}"));
        }
        Ok(prog)
    }
}

const FULLSCREEN_VS: &str = r#"
out vec2 v_uv;
void main() {
    vec2 pos = vec2((gl_VertexID == 1) ? 3.0 : -1.0, (gl_VertexID == 2) ? 3.0 : -1.0);
    v_uv = pos * 0.5 + 0.5;
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

const SPECTRUM_GLSL_FN: &str = r#"
float sq(float x) { return x * x; }
float invSmooth(float lo, float hi, float x) { return 1.0 - smoothstep(lo, hi, x); }

void vocalSpectrum(
    float idx, float dark, float modeBlend,
    vec3 custA, vec3 custB, vec3 custC,
    out vec3 cA, out vec3 cB, out vec3 cC
) {
    if (idx < 0.5) {
        // Auto Vocal Prism: Feminine Violet/Orchid <-> Masculine Cyan/Cobalt
        vec3 fA = mix(vec3(0.427, 0.157, 0.851), vec3(0.545, 0.361, 0.965), dark);
        vec3 fB = mix(vec3(0.745, 0.094, 0.365), vec3(0.925, 0.282, 0.600), dark);
        vec3 fC = mix(vec3(0.616, 0.090, 0.302), vec3(0.957, 0.447, 0.714), dark);
        vec3 mA = mix(vec3(0.012, 0.412, 0.631), vec3(0.133, 0.827, 0.933), dark);
        vec3 mB = mix(vec3(0.114, 0.306, 0.847), vec3(0.231, 0.510, 0.965), dark);
        vec3 mC = mix(vec3(0.263, 0.220, 0.792), vec3(0.388, 0.400, 0.945), dark);
        cA = mix(fA, mA, modeBlend);
        cB = mix(fB, mB, modeBlend);
        cC = mix(fC, mC, modeBlend);
    } else if (idx < 1.5) {
        // Prism (AetherDL signature): Cyan -> Indigo -> Orchid
        cA = mix(vec3(0.055, 0.455, 0.565), vec3(0.133, 0.827, 0.933), dark);
        cB = mix(vec3(0.310, 0.275, 0.898), vec3(0.388, 0.400, 0.945), dark);
        cC = mix(vec3(0.576, 0.086, 0.659), vec3(0.910, 0.475, 0.976), dark);
    } else if (idx < 2.5) {
        // Aurora: Emerald -> Cyan -> Indigo
        cA = mix(vec3(0.016, 0.471, 0.341), vec3(0.204, 0.827, 0.600), dark);
        cB = mix(vec3(0.055, 0.455, 0.565), vec3(0.133, 0.827, 0.933), dark);
        cC = mix(vec3(0.310, 0.275, 0.898), vec3(0.388, 0.400, 0.945), dark);
    } else if (idx < 3.5) {
        // Ember: Coral -> Orchid -> Amber-Orange
        cA = mix(vec3(0.745, 0.071, 0.235), vec3(0.984, 0.443, 0.522), dark);
        cB = mix(vec3(0.635, 0.110, 0.686), vec3(0.910, 0.475, 0.976), dark);
        cC = mix(vec3(0.761, 0.255, 0.047), vec3(0.976, 0.451, 0.086), dark);
    } else if (idx < 4.5) {
        // Mint: Teal -> Sky -> Emerald
        cA = mix(vec3(0.059, 0.463, 0.431), vec3(0.176, 0.831, 0.749), dark);
        cB = mix(vec3(0.012, 0.412, 0.631), vec3(0.220, 0.741, 0.973), dark);
        cC = mix(vec3(0.016, 0.471, 0.341), vec3(0.204, 0.827, 0.600), dark);
    } else if (idx < 5.5) {
        // Monochrome silver/slate
        cA = mix(vec3(0.20, 0.25, 0.33), vec3(0.84, 0.88, 0.95), dark);
        cB = mix(vec3(0.28, 0.33, 0.41), vec3(0.56, 0.62, 0.74), dark);
        cC = mix(vec3(0.28, 0.33, 0.41), vec3(0.92, 0.95, 0.99), dark);
    } else {
        cA = custA;
        cB = custB;
        cC = custC;
    }
}
"#;

const ATMOSPHERE_FS: &str = r#"
in vec2 v_uv;
out vec4 fragColor;

uniform vec2 u_res;
uniform float u_time;
uniform float u_atmo_phase;
uniform float u_energy;
uniform float u_dark;
uniform float u_mode;
uniform float u_record;
uniform float u_frost;
uniform float u_focus;
uniform float u_error;
uniform vec2 u_orb_center;
uniform vec2 u_parallax;
uniform vec2 u_mouse;
uniform float u_accent;
uniform float u_glow;
uniform vec3 u_ca;
uniform vec3 u_cb;
uniform vec3 u_cc;

float hash21(vec2 p) {
    vec3 p3 = fract(vec3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

float vnoise(vec2 p) {
    vec2 i = floor(p);
    vec2 f = fract(p);
    vec2 u = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(hash21(i + vec2(0.0, 0.0)), hash21(i + vec2(1.0, 0.0)), u.x),
        mix(hash21(i + vec2(0.0, 1.0)), hash21(i + vec2(1.0, 1.0)), u.x),
        u.y
    );
}

float fbm(vec2 p) {
    float v = 0.0;
    float a = 0.5;
    mat2 rot = mat2(0.80, -0.60, 0.60, 0.80);
    for (int i = 0; i < 4; i++) {
        v += a * vnoise(p);
        p = rot * p * 2.02 + vec2(1.7, 9.2);
        a *= 0.5;
    }
    return v;
}

__SPECTRUM_FN__

void main() {
    vec2 uv = v_uv;
    float aspect = u_res.x / max(u_res.y, 1.0);
    vec2 p = (uv - 0.5) * vec2(aspect, 1.0) + u_parallax * 0.012;
    float t = u_atmo_phase;

    vec3 cA, cB, cC;
    vocalSpectrum(u_accent, u_dark, u_mode, u_ca, u_cb, u_cc, cA, cB, cC);
    if (u_error > 0.005) {
        cA = mix(cA, vec3(0.96, 0.24, 0.36), u_error * 0.64);
        cB = mix(cB, vec3(0.76, 0.11, 0.26), u_error * 0.68);
        cC = mix(cC, vec3(1.00, 0.42, 0.36), u_error * 0.56);
    }
    vec3 gold = vec3(0.961, 0.725, 0.259);

    vec2 q = vec2(fbm(p * 1.45 + vec2(t * 0.6, -t * 0.35)), fbm(p * 1.45 + vec2(-t * 0.45, t * 0.5) + 4.1));
    float warp = fbm(p * 1.9 + q * 1.65 + vec2(t * 0.25, -t * 0.2));
    float caustic = pow(clamp(1.0 - abs(warp * 2.0 - 1.0), 0.0, 1.0), 3.2);
    float ribbon2 = pow(clamp(1.0 - abs(fbm(p * 2.4 - q * 1.3 + t * 0.3) * 2.0 - 1.0), 0.0, 1.0), 4.0);

    vec2 pUi = (uv - 0.5) * vec2(aspect, 1.0);
    vec2 heroCenter = (vec2(u_orb_center.x, 1.0 - u_orb_center.y) - 0.5) * vec2(aspect, 1.0);
    float dHero = length(pUi - heroCenter);
    float heroPool = exp(-dHero * dHero * mix(2.2, 1.15, u_focus));
    float errVig = smoothstep(0.32, 1.05, length((uv - 0.5) * vec2(1.12, 1.0)));

    vec2 mp = (vec2(u_mouse.x, 1.0 - u_mouse.y) - 0.5) * vec2(aspect, 1.0);
    float mousePool = exp(-dot(p - mp, p - mp) * 4.5);

    float recWave = 0.0;
    if (u_record > 0.01) {
        float rr = (1.0 - u_record) * 1.45;
        recWave = exp(-sq((dHero - rr) * 8.5)) * u_record;
    }

    float grain = (hash21(gl_FragCoord.xy + fract(u_time) * 7.0) - 0.5);
    float dMix = smoothstep(0.0, 1.0, clamp(u_dark, 0.0, 1.0));

    vec3 darkRes = vec3(0.0);
    if (dMix > 0.001) {
        vec3 bg = mix(vec3(0.031, 0.035, 0.051), vec3(0.051, 0.059, 0.086), smoothstep(0.0, 1.0, uv.y));
        float en = (0.28 + u_energy * 0.56 + u_focus * 0.35) * clamp(u_glow, 0.0, 1.5);
        vec3 causticTint = mix(cA, cB, clamp(q.x * 1.15, 0.0, 1.0));
        causticTint = mix(causticTint, cC, clamp(ribbon2 * (0.45 + u_energy * 0.35), 0.0, 0.85));
        if (u_frost > 0.01) {
            causticTint = mix(causticTint, vec3(0.55, 0.82, 0.98), u_frost * 0.72);
        }
        bg += causticTint * (caustic * 0.11 + ribbon2 * 0.072) * en * (0.44 + heroPool * 1.15);
        bg += mix(cA, cB, 0.55) * heroPool * (0.08 + u_energy * 0.085) * clamp(u_glow, 0.0, 1.4);
        bg += cA * mousePool * 0.026;
        bg += vec3(0.70, 0.78, 0.95) * exp(-sq((1.0 - uv.y) * 9.0)) * 0.024;
        bg += gold * (recWave * 0.36 + heroPool * u_record * 0.18);
        if (u_error > 0.005) {
            float errPulse = 0.85 + 0.15 * sin(u_time * 7.5);
            bg = mix(bg, vec3(0.095, 0.024, 0.038), u_error * 0.38);
            bg += vec3(0.94, 0.16, 0.28) * heroPool * (0.105 * errPulse) * u_error;
            bg += vec3(0.60, 0.06, 0.12) * errVig * 0.16 * u_error;
        }
        bg += vec3(grain * 0.015);
        darkRes = clamp(bg, 0.0, 1.0);
    }

    vec3 lightRes = vec3(0.0);
    if (dMix < 0.999) {
        vec3 paper = mix(vec3(0.945, 0.933, 0.902), vec3(0.976, 0.969, 0.951), smoothstep(0.0, 1.0, uv.y));
        float en = (0.30 + u_energy * 0.46 + u_focus * 0.25) * clamp(u_glow, 0.0, 1.5);
        vec3 paperWhite = vec3(0.975, 0.969, 0.952);
        vec3 washA = mix(paperWhite, cA, 0.28);
        vec3 washB = mix(paperWhite, cB, 0.24);
        vec3 washC = mix(paperWhite, cC, 0.22);
        float prismDiag = sin((p.x * 2.2 - p.y * 1.4) * 3.1 + q.x * 2.6 + t * 0.8) * 0.5 + 0.5;
        vec3 prismTint = mix(washA, mix(washB, washC, prismDiag), clamp(q.y, 0.0, 1.0));
        float inkMask = (caustic * 0.24 + heroPool * 0.30 + ribbon2 * 0.12) * en;
        vec3 col = mix(paper, prismTint, clamp(inkMask * 0.72, 0.0, 0.42));
        col += vec3(1.0, 0.99, 0.96) * heroPool * 0.035;
        col = mix(col, vec3(0.995, 0.93, 0.72), clamp((recWave * 0.55 + heroPool * u_record * 0.22), 0.0, 0.45));
        if (u_error > 0.005) {
            float errPulse = 0.85 + 0.15 * sin(u_time * 7.5);
            col = mix(col, vec3(0.996, 0.902, 0.916), clamp((0.18 + heroPool * 0.24 * errPulse + errVig * 0.15) * u_error, 0.0, 0.38));
        }
        float fiber = (vnoise(gl_FragCoord.xy * 0.35) - 0.5) * 0.012 + grain * 0.008;
        col += vec3(fiber);
        lightRes = clamp(col, 0.0, 1.0);
    }

    fragColor = vec4(mix(lightRes, darkRes, dMix), 1.0);
}
"#;

const VOCAL_CORE_FS: &str = r#"
in vec2 v_uv;
out vec4 fragColor;

uniform float u_time;
uniform float u_bezel_phase;
uniform float u_spin_phase;
uniform float u_gyroid_phase;
uniform float u_energy;
uniform float u_dark;
uniform float u_mode;
uniform float u_hc;
uniform float u_record;
uniform float u_frost;
uniform float u_calib;
uniform float u_calib_prog;
uniform float u_muted;
uniform float u_error;
uniform float u_error_agitation;
uniform float u_accent;
uniform vec3 u_ca;
uniform vec3 u_cb;
uniform vec3 u_cc;
uniform int u_sat_count;
uniform vec4 u_sat_pos[8];
uniform vec4 u_sat_col[8];

const float PI = 3.14159265359;
const float TAU = 6.28318530718;

float hash31(vec3 p) {
    p = fract(p * 0.1031);
    p += dot(p, p.yzx + 33.33);
    return fract((p.x + p.y) * p.z);
}

float noise3(vec3 p) {
    vec3 i = floor(p);
    vec3 f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    float n000 = hash31(i + vec3(0,0,0));
    float n100 = hash31(i + vec3(1,0,0));
    float n010 = hash31(i + vec3(0,1,0));
    float n110 = hash31(i + vec3(1,1,0));
    float n001 = hash31(i + vec3(0,0,1));
    float n101 = hash31(i + vec3(1,0,1));
    float n011 = hash31(i + vec3(0,1,1));
    float n111 = hash31(i + vec3(1,1,1));
    return mix(
        mix(mix(n000, n100, f.x), mix(n010, n110, f.x), f.y),
        mix(mix(n001, n101, f.x), mix(n011, n111, f.x), f.y),
        f.z
    );
}

vec3 aces(vec3 x) {
    const float a = 2.51, b = 0.03, c = 2.43, d = 0.59, e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), 0.0, 1.0);
}

float gyroidField(vec3 p, float t) {
    p *= 3.0;
    float g1 = dot(sin(p + t * 0.65), cos(p.yzx - t * 0.48));
    float g2 = dot(sin(p * 1.95 - t * 1.05), cos(p.zxy * 1.95 + t * 0.78));
    return g1 * 0.62 + g2 * 0.38;
}

mat2 rot2(float a) {
    float c = cos(a), s = sin(a);
    return mat2(c, -s, s, c);
}

__SPECTRUM_FN__

vec4 overPma(vec4 dst, vec3 srcRgb, float srcA) {
    srcA = clamp(srcA, 0.0, 1.0);
    return vec4(srcRgb * srcA + dst.rgb * (1.0 - srcA), srcA + dst.a * (1.0 - srcA));
}

vec4 glowBlend(vec4 dst, vec3 rgb, float strength, float dark) {
    strength = clamp(strength, 0.0, 1.0);
    float d = clamp(dark, 0.0, 1.0);
    vec4 darkOut = vec4(dst.rgb + rgb * strength, max(dst.a, strength * 0.85));
    vec4 lightOut = overPma(dst, rgb, strength * 0.72);
    return mix(lightOut, darkOut, d);
}

void drawSatellites(vec2 p, vec2 coreCenter, bool frontPass, inout vec4 acc) {
    for (int i = 0; i < 8; i++) {
        if (i >= u_sat_count) break;
        vec4 sp = u_sat_pos[i];
        vec4 sc = u_sat_col[i];
        bool isFront = sp.z >= 0.0;
        if (isFront != frontPass) continue;

        float dMix = smoothstep(0.0, 1.0, clamp(u_dark, 0.0, 1.0));
        bool hc = u_hc > 0.5;
        float depthScale = 1.0 + sp.z * 0.22;
        vec2 spos = sp.xy;
        float sr = sp.w * depthScale;
        vec3 srgb = sc.rgb;
        if (sc.w > 1.5 && sc.w < 2.5) {
            srgb = vec3(0.984, 0.443, 0.522) * (0.65 + 0.35 * sin(u_time * 18.0));
        }

        // Luminous radial energy filament tethering satellite straight into the Vocal Core
        vec2 toCore = coreCenter - spos;
        float len = max(length(toCore), 0.001);
        vec2 dir = toCore / len;
        vec2 perp = vec2(-dir.y, dir.x);
        float proj = clamp(dot(p - spos, dir) / len, 0.0, 1.0);
        vec2 curvePt = mix(spos, coreCenter, proj) + perp * sin(proj * PI) * 0.055;
        float dCurve = length(p - curvePt);
        float streamDir = (sc.w > 0.5 && sc.w < 1.5) ? -1.0 : 1.0;
        float beads = 0.55 + 0.45 * sin(proj * 26.0 - u_time * 7.5 * streamDir + float(i) * 2.1);
        float streamMask = exp(-dCurve * dCurve * 1900.0) * smoothstep(0.0, 0.10, proj) * invSmooth(0.26, 1.0, proj);
        float streamIntensity = streamMask * (0.38 + 0.62 * beads) * (0.48 + 0.52 * u_energy);
        if (hc) {
            acc = overPma(acc, srgb, streamMask * 0.85);
        } else {
            acc = glowBlend(acc, srgb, streamIntensity * mix(0.80, 0.94, dMix), dMix);
        }

        float ds = length(p - spos);
        float halo = exp(-ds * ds / max(sr * sr * 6.0, 0.0001));
        float bead = invSmooth(sr * 0.58, sr, ds);
        float spec = invSmooth(0.0, sr * 0.48, length(p - spos - vec2(-sr * 0.28, sr * 0.28)));
        vec3 beadCol = hc ? srgb : mix(srgb, vec3(1.0), mix(0.14, 0.30, dMix) + spec * mix(0.45, 0.70, dMix));

        if (!hc) {
            acc = glowBlend(acc, srgb, halo * mix(0.34, 0.58, dMix), dMix);
        }
        acc = overPma(acc, beadCol, bead);
    }
}

void main() {
    vec2 p = (v_uv - 0.5) * 2.0;
    float coreR = 0.49;
    bool isHc = u_hc > 0.5;

    vec2 errOffset = vec2(0.0);
    vec2 errTrail = vec2(0.0);
    float errAg = clamp(u_error_agitation, 0.0, 1.0);
    if (errAg > 0.005 && !isHc) {
        float et = u_time;
        float jx = sin(et * 9.7) * 0.42 + sin(et * 17.3 + 1.4) * 0.30 + cos(et * 29.1 + 0.7) * 0.16;
        float jy = cos(et * 11.3 + 0.5) * 0.42 + sin(et * 19.9 + 2.6) * 0.30 + sin(et * 31.7 + 1.9) * 0.16;
        errOffset = vec2(jx, jy) * 0.115 * errAg;
        float pt = et - 0.055;
        float px2 = sin(pt * 9.7) * 0.42 + sin(pt * 17.3 + 1.4) * 0.30 + cos(pt * 29.1 + 0.7) * 0.16;
        float py2 = cos(pt * 11.3 + 0.5) * 0.42 + sin(pt * 19.9 + 2.6) * 0.30 + sin(pt * 31.7 + 1.9) * 0.16;
        errTrail = vec2(px2, py2) * 0.115 * errAg;
    }

    vec2 pCore = p - errOffset;
    float rCore = length(pCore);
    vec2 pBezel = p - errOffset * 0.16;
    float rBezel = length(pBezel);

    vec3 cA, cB, cC;
    vocalSpectrum(u_accent, u_dark, u_mode, u_ca, u_cb, u_cc, cA, cB, cC);
    vec3 idleTone = vec3(0.52, 0.64, 0.86);
    float wake = smoothstep(0.0, 0.32, u_energy);
    cA = mix(idleTone, cA, 0.52 + 0.48 * wake);

    vec3 errA = vec3(0.988, 0.282, 0.388);
    vec3 errB = vec3(0.882, 0.114, 0.282);
    vec3 errC = vec3(1.000, 0.480, 0.340);
    if (u_error > 0.005) {
        cA = mix(cA, errA, u_error * 0.88);
        cB = mix(cB, errB, u_error * 0.90);
        cC = mix(cC, errC, u_error * 0.85);
    }
    if (u_muted > 0.5) {
        float la = dot(cA, vec3(0.30, 0.59, 0.11));
        float lb = dot(cB, vec3(0.30, 0.59, 0.11));
        float lc = dot(cC, vec3(0.30, 0.59, 0.11));
        cA = vec3(la * 0.68, la * 0.72, la * 0.80);
        cB = vec3(lb * 0.68, lb * 0.72, lb * 0.80);
        cC = vec3(lc * 0.68, lc * 0.72, lc * 0.80);
    }
    vec3 gold = vec3(0.961, 0.725, 0.259);
    vec3 goldHi = vec3(1.0, 0.945, 0.72);
    vec3 amber = vec3(0.961, 0.620, 0.043);

    vec4 acc = vec4(0.0);
    float dMix = smoothstep(0.0, 1.0, clamp(u_dark, 0.0, 1.0));

    if (!isHc) {
        if (dMix > 0.001) {
            float aura = exp(-rCore * rCore * 3.6) * (0.34 + u_energy * 0.38 + u_error * 0.24) * dMix;
            vec3 auraCol = mix(cA, cB, 0.5 + 0.5 * sin(u_time * 0.6 + pCore.x * 2.5));
            if (u_record > 0.05) auraCol = mix(auraCol, gold, u_record * 0.78);
            if (u_muted > 0.5) auraCol = vec3(0.42, 0.46, 0.54);
            acc = glowBlend(acc, auraCol, aura, 1.0);
        }
        if (dMix < 0.999) {
            vec2 cOff = pCore - vec2(0.07, -0.09);
            float cDist = length(cOff);
            float shadow = exp(-cDist * cDist * 5.2) * (0.22 + u_error * 0.08) * (1.0 - dMix);
            float caustBand = sin(cDist * 18.0 - u_time * 1.4 + atan(cOff.y, cOff.x) * 2.0) * 0.5 + 0.5;
            vec3 prismCast = mix(cA, cB, caustBand);
            if (u_record > 0.05) prismCast = mix(prismCast, gold, u_record * 0.8);
            acc = overPma(acc, prismCast, shadow);
        }
    }

    // Spectrum-gradient 60-tick graduated acoustic bezel
    float bezelR = 0.74;
    float ringBand = abs(rBezel - bezelR);
    float ang = atan(pBezel.y, pBezel.x);
    float normAng = fract((ang + PI * 0.5) / TAU);
    float cwAng = fract((PI * 0.5 - ang) / TAU);

    vec3 bezelGrad = normAng < 0.5
        ? mix(cA, cB, normAng * 2.0)
        : mix(cB, cC, (normAng - 0.5) * 2.0);
    if (u_record > 0.05) bezelGrad = mix(bezelGrad, gold, u_record);
    if (u_frost > 0.1) bezelGrad = mix(bezelGrad, vec3(0.58, 0.86, 0.98), u_frost * 0.8);

    float guideRing = invSmooth(0.0015, isHc ? 0.014 : 0.0085, ringBand)
                    * (isHc ? 0.92 : (0.34 + u_energy * 0.16 + u_error * 0.14));
    vec3 ringCol = isHc
        ? mix(vec3(0.04, 0.05, 0.08), vec3(0.98, 0.99, 1.0), dMix)
        : mix(bezelGrad, vec3(0.85, 0.90, 0.98), dMix * 0.25);
    acc = overPma(acc, ringCol, guideRing);

    float tickIdx = normAng * 60.0;
    float tickDist = abs(fract(tickIdx + 0.5) - 0.5) / 60.0 * TAU * bezelR;
    bool isMajor = mod(floor(tickIdx + 0.5), 5.0) < 0.5;
    float tickHalfLen = isMajor ? 0.044 : 0.021;
    float tickMask = invSmooth(0.0015, isMajor ? 0.0068 : 0.0044, tickDist)
                   * invSmooth(tickHalfLen - 0.004, tickHalfLen + 0.006, ringBand);
    vec3 tickCol = isHc
        ? mix(vec3(0.04, 0.05, 0.08), vec3(0.98, 0.99, 1.0), dMix)
        : mix(vec3(0.22, 0.26, 0.36), vec3(0.84, 0.90, 0.98), dMix);
    acc = overPma(acc, tickCol, tickMask * (isHc ? (isMajor ? 0.96 : 0.62) : (isMajor ? 0.50 : 0.25)));

    // Dynamic RMS / Calibration progress arc on bezel
    if (u_calib > 0.5) {
        float capSpan = clamp(u_calib_prog, 0.06, 0.99);
        float capMask = invSmooth(0.003, isHc ? 0.020 : 0.015, ringBand)
                      * smoothstep(0.0, 0.015, cwAng)
                      * invSmooth(capSpan - 0.008, capSpan + 0.015, cwAng);
        vec3 capArcCol = mix(amber, vec3(0.204, 0.827, 0.600), clamp(cwAng / max(capSpan, 0.01), 0.0, 1.0) * 0.6);
        acc = overPma(acc, capArcCol, capMask * 0.98);
    } else {
        float arcSpan = clamp(0.22 + max(u_energy, u_error * 0.45) * 0.72, 0.20, 0.94);
        float errJitter = isHc ? 0.0 : u_error * sin(u_time * 22.0) * 0.028;
        float rotPhase = fract(normAng - u_bezel_phase + errJitter);
        float arcMask = invSmooth(0.003, isHc ? 0.020 : 0.014, ringBand)
                      * smoothstep(0.0, 0.06, rotPhase)
                      * invSmooth(arcSpan - 0.02, arcSpan + 0.02, rotPhase);
        vec3 arcCol = isHc
            ? (u_error > 0.5 ? mix(vec3(0.72, 0.11, 0.11), vec3(1.0, 0.36, 0.46), dMix)
                             : mix(vec3(0.01, 0.41, 0.63), vec3(0.22, 0.74, 0.97), dMix))
            : mix(cA, cC, rotPhase / max(arcSpan, 0.01));
        if (!isHc) {
            if (u_record > 0.05) arcCol = mix(arcCol, gold, u_record);
            if (u_frost > 0.2) arcCol = mix(arcCol, vec3(0.58, 0.85, 0.98), u_frost);
        }
        float arcVis = isHc ? 1.0 : max(0.45 + 0.55 * smoothstep(0.0, 0.22, u_energy), u_error * 0.85);
        acc = overPma(acc, arcCol, arcMask * arcVis * (isHc ? 1.0 : 0.94));
        if (!isHc) {
            float headDist = abs(rotPhase - arcSpan);
            float arcHead = exp(-sq(headDist * 38.0)) * invSmooth(0.004, 0.032, ringBand);
            acc = glowBlend(acc, mix(arcCol, vec3(1.0), 0.50), arcHead * arcVis, u_dark);
        }
    }

    if (errAg > 0.005 && u_error > 0.05 && !isHc) {
        float ef = fract(u_time * 1.25);
        float er = 0.56 + ef * 0.38;
        float ep = exp(-sq((rBezel - er) * 32.0)) * (1.0 - ef) * u_error * errAg;
        acc = glowBlend(acc, errA, ep * 0.72, u_dark);

        float rTr = length(p - errTrail);
        float wakeRing = invSmooth(coreR - 0.10, coreR + 0.03, rTr) * smoothstep(coreR * 0.35, coreR * 0.95, rTr);
        acc = glowBlend(acc, errA, wakeRing * 0.34 * errAg, u_dark);
    }

    drawSatellites(p, errOffset, false, acc);

    // Raymarched 3D blown-glass + volumetric gyroid vocal plasma sphere
    if (rCore < coreR + 0.025) {
        float edgeAA = invSmooth(coreR - 0.006, coreR + 0.012, rCore);
        if (isHc) {
            vec3 hcBg = mix(vec3(0.96, 0.98, 1.0), vec3(0.03, 0.04, 0.07), dMix);
            vec3 hcCore = u_error > 0.5
                ? mix(vec3(0.72, 0.11, 0.11), vec3(1.0, 0.36, 0.46), dMix)
                : mix(vec3(0.01, 0.41, 0.63), vec3(0.22, 0.74, 0.97), dMix);
            float innerRing = invSmooth(0.004, 0.030, abs(rCore - coreR * 0.62));
            float outerRim = invSmooth(0.008, 0.046, abs(rCore - (coreR - 0.014)));
            vec3 hcRim = mix(vec3(0.0), vec3(1.0), dMix);
            vec3 hcCol = mix(hcBg, hcCore, invSmooth(coreR * 0.18, coreR * 0.85, rCore) * 0.88);
            hcCol = mix(hcCol, hcRim, clamp(innerRing * 0.55 + outerRim, 0.0, 1.0));
            acc = overPma(acc, hcCol, edgeAA);
        } else {
            float z2 = max(coreR * coreR - rCore * rCore, 0.0);
            float z = sqrt(z2);
            vec3 N = normalize(vec3(pCore, z));
            vec3 V = vec3(0.0, 0.0, 1.0);
            vec3 L1 = normalize(vec3(-0.46, 0.62, 0.63));
            vec3 L2 = normalize(vec3(0.64, -0.44, 0.62));
            float NoV = clamp(dot(N, V), 0.0, 1.0);

            vec3 accum = vec3(0.0);
            float densSum = 0.0;
            vec3 rayDir = refract(-V, N, 1.0 / 1.42);
            vec3 pos = vec3(pCore / coreR, z / coreR);
            float spin = u_spin_phase;

            for (int s = 0; s < 10; s++) {
                float ft = (float(s) + 0.5) / 10.0;
                vec3 sp = pos + rayDir * (ft * 1.38);
                sp.xz = rot2(spin * 0.65) * sp.xz;
                sp.xy = rot2(spin * 0.26 + ft * 0.65) * sp.xy;
                float g = gyroidField(sp, u_gyroid_phase);
                float ribbon = pow(exp(-abs(g) * (4.8 - min(u_energy + u_error * 0.5, 1.0) * 0.45)), 1.45);
                float heart = exp(-dot(sp, sp) * 2.6) * (0.24 + min(u_energy + u_error * 0.65, 1.1) * 0.30);

                vec3 tint = mix(cA, cB, clamp(sp.y * 0.68 + 0.5, 0.0, 1.0));
                tint = mix(tint, cC, clamp(ribbon * 0.72 + sp.x * 0.42, 0.0, 1.0));
                if (u_record > 0.02) tint = mix(tint, mix(gold, goldHi, ribbon * 0.72), u_record * 0.92);
                if (u_frost > 0.02) {
                    float ice = noise3(sp * 6.0);
                    tint = mix(tint, vec3(0.55, 0.84, 1.0) * (0.72 + 0.32 * ice), u_frost * 0.85);
                }
                if (u_muted > 0.5) {
                    float lum = dot(tint, vec3(0.3, 0.59, 0.11));
                    tint = vec3(lum * 0.66, lum * 0.70, lum * 0.78);
                }
                float w = (ribbon * 0.84 + heart * 0.30) * (1.0 - ft * 0.32);
                accum += tint * w;
                densSum += w;
            }
            float fillFactor = clamp(densSum * 0.40, 0.0, 0.88);
            vec3 ribbonCol = accum / max(densSum, 0.38);

            vec3 H1 = normalize(L1 + V);
            vec3 H2 = normalize(L2 + V);
            float specMain = pow(max(dot(N, H1), 0.0), 96.0);
            float specSharp = pow(max(dot(N, H1), 0.0), 300.0);
            float specRim = pow(max(dot(N, H2), 0.0), 28.0);
            float rimInv = max(1.0 - NoV, 0.0);
            vec3 dispRim = vec3(pow(rimInv, 2.7), pow(rimInv, 3.4), pow(rimInv, 4.2))
                * mix(mix(cA, cC, 0.48), goldHi, u_record);

            float errFlicker = 1.0 + 0.14 * sin(u_time * 18.0) * u_error;
            vec3 darkSphere = vec3(0.0);
            if (dMix > 0.001) {
                vec3 obsidianCore = mix(vec3(0.018, 0.024, 0.056), vec3(0.075, 0.014, 0.028), u_error * 0.75);
                float plasmaGain = (0.66 + min(u_energy + u_error * 0.55, 1.15) * 0.48) * errFlicker;
                darkSphere = mix(obsidianCore, ribbonCol * plasmaGain, fillFactor * (0.64 + 0.24 * NoV));
                darkSphere *= mix(0.68, 1.0, smoothstep(0.0, 0.34, NoV));
                darkSphere += dispRim * (0.64 + min(u_energy + u_error * 0.5, 1.0) * 0.24);
                darkSphere += vec3(0.94, 0.98, 1.0) * (specMain * 0.42 + specSharp * 0.88);
                darkSphere += mix(cC, gold, u_record) * specRim * 0.22;
                darkSphere = aces(darkSphere * 1.12);
            }
            vec3 lightSphere = vec3(0.0);
            if (dMix < 0.999) {
                vec3 crystalBase = mix(vec3(0.92, 0.96, 0.995), vec3(0.99, 0.91, 0.93), u_error * 0.65);
                vec3 deepInk = mix(cA * 0.68, cB * 0.78, 0.5) * 0.84;
                vec3 inkSwirl = mix(deepInk, ribbonCol * 0.84 * errFlicker, 0.70);
                lightSphere = mix(crystalBase, inkSwirl, clamp(fillFactor * 0.86 + 0.14 * (1.0 - NoV), 0.0, 0.86));
                lightSphere *= mix(0.70, 1.0, smoothstep(0.02, 0.32, NoV));
                lightSphere += dispRim * 0.38;
                lightSphere += vec3(1.0) * (specMain * 0.58 + specSharp * 1.0);
                lightSphere = clamp(lightSphere, 0.0, 1.0);
            }
            vec3 sphereCol = mix(lightSphere, darkSphere, dMix);
            float rimLine = invSmooth(0.0, 0.042, abs(rCore - (coreR - 0.010)));
            vec3 rimTint = mix(mix(vec3(0.86, 0.95, 1.0), vec3(1.0, 0.72, 0.76), u_error * 0.80), goldHi, u_record);
            sphereCol += rimTint * rimLine * mix(0.55, 0.38, dMix);
            acc = overPma(acc, clamp(sphereCol, 0.0, 1.0), edgeAA);
        }
    }

    if (u_record > 0.02 && !isHc) {
        float rr = coreR + (1.0 - u_record) * 0.42;
        float ring = exp(-sq((rCore - rr) * 62.0)) * u_record;
        acc = glowBlend(acc, goldHi, ring, u_dark);
    }

    drawSatellites(p, errOffset, true, acc);

    // Straight RGBA output for Slint 1.19 FemtoVG BorrowedOpenGLTexture (0% Porcelain Light dark fringe!)
    float outA = clamp(acc.a, 0.0, 1.0);
    vec3 safeZeroRgb = mix(vec3(0.965, 0.957, 0.933), vec3(0.035, 0.042, 0.064), dMix);
    vec3 outRgb = outA > 0.0005 ? clamp(acc.rgb / outA, 0.0, 1.0) : safeZeroRgb;
    fragColor = vec4(outRgb, outA);
}
"#;

const PITCH_RIBBON_FS: &str = r#"
in vec2 v_uv;
out vec4 fragColor;

uniform float u_time;
uniform float u_dark;
uniform float u_mode;
uniform float u_hc;
uniform float u_record;
uniform float u_error;
uniform float u_accent;
uniform float u_target;
uniform float u_corr_lo;
uniform float u_corr_hi;
uniform vec3 u_ca;
uniform vec3 u_cb;
uniform vec3 u_cc;
uniform float u_samples[60];
uniform float u_in_samples[60];

__SPECTRUM_FN__

float sampleCubicOut(float x, out float mask) {
    float idx = clamp(x, 0.0, 1.0) * 59.0;
    int i1 = int(floor(idx));
    int i2 = min(i1 + 1, 59);
    float y1 = u_samples[i1];
    float y2 = u_samples[i2];
    if (y1 <= 0.008 || y2 <= 0.008) {
        mask = 0.0;
        return 0.0;
    }
    int i0 = max(i1 - 1, 0);
    int i3 = min(i1 + 2, 59);
    float y0 = u_samples[i0] > 0.008 ? u_samples[i0] : y1;
    float y3 = u_samples[i3] > 0.008 ? u_samples[i3] : y2;
    float t = fract(idx);
    float fadeL = (i1 > 0 && u_samples[i0] <= 0.008) ? smoothstep(0.0, 0.45, t) : 1.0;
    float fadeR = (i2 < 59 && u_samples[i3] <= 0.008) ? invSmooth(0.55, 1.0, t) : 1.0;
    mask = fadeL * fadeR;
    float t2 = t * t, t3 = t2 * t;
    return clamp(0.5 * ((2.0 * y1) + (-y0 + y2) * t + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2 + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3), 0.0, 1.0);
}

float sampleCubicIn(float x, out float mask) {
    float idx = clamp(x, 0.0, 1.0) * 59.0;
    int i1 = int(floor(idx));
    int i2 = min(i1 + 1, 59);
    float y1 = u_in_samples[i1];
    float y2 = u_in_samples[i2];
    if (y1 <= 0.008 || y2 <= 0.008) {
        mask = 0.0;
        return 0.0;
    }
    int i0 = max(i1 - 1, 0);
    int i3 = min(i1 + 2, 59);
    float y0 = u_in_samples[i0] > 0.008 ? u_in_samples[i0] : y1;
    float y3 = u_in_samples[i3] > 0.008 ? u_in_samples[i3] : y2;
    float t = fract(idx);
    float fadeL = (i1 > 0 && u_in_samples[i0] <= 0.008) ? smoothstep(0.0, 0.45, t) : 1.0;
    float fadeR = (i2 < 59 && u_in_samples[i3] <= 0.008) ? invSmooth(0.55, 1.0, t) : 1.0;
    mask = fadeL * fadeR;
    float t2 = t * t, t3 = t2 * t;
    return clamp(0.5 * ((2.0 * y1) + (-y0 + y2) * t + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2 + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3), 0.0, 1.0);
}

vec4 overW(vec4 dst, vec3 rgb, float a) {
    a = clamp(a, 0.0, 1.0);
    return vec4(rgb * a + dst.rgb * (1.0 - a), a + dst.a * (1.0 - a));
}

void main() {
    vec2 uv = v_uv;
    float padX = 0.018;
    float padBot = 0.08;
    float padTop = 0.12;
    float plotH = 1.0 - padBot - padTop;
    vec4 acc = vec4(0.0);
    float dMix = smoothstep(0.0, 1.0, clamp(u_dark, 0.0, 1.0));
    bool isHc = u_hc > 0.5;

    vec3 cA, cB, cC;
    vocalSpectrum(u_accent, u_dark, u_mode, u_ca, u_cb, u_cc, cA, cB, cC);
    if (isHc) {
        cA = mix(vec3(0.06, 0.09, 0.16), vec3(0.98, 0.75, 0.14), dMix);
        cB = mix(vec3(0.11, 0.31, 0.85), vec3(0.99, 0.82, 0.28), dMix);
        cC = mix(vec3(0.01, 0.41, 0.63), vec3(0.22, 0.74, 0.97), dMix);
    }
    vec3 gold = isHc
        ? mix(vec3(0.443, 0.247, 0.071), vec3(0.992, 0.878, 0.278), dMix)
        : mix(vec3(0.541, 0.337, 0.000), vec3(0.961, 0.725, 0.259), dMix);

    // Subtle target corridor band (gilded softly in Champagne Gold during Coach streaks!)
    float cLoY = padBot + plotH * clamp(u_corr_lo, 0.02, 0.95);
    float cHiY = padBot + plotH * clamp(u_corr_hi, 0.05, 0.98);
    if (uv.y >= cLoY && uv.y <= cHiY && uv.x >= padX && uv.x <= 1.0 - padX) {
        vec3 bandCol = u_record > 0.05 ? gold : mix(cB, cC, 0.5);
        acc = overW(acc, bandCol, mix(0.065, 0.085, dMix) * (isHc ? 0.45 : (1.0 + u_record * 0.5)));
    }

    // Subtle instrument gridlines
    for (int g = 1; g <= 3; g++) {
        float gy = padBot + plotH * (float(g) * 0.25);
        float dash = step(0.45, fract(uv.x * 48.0));
        float line = invSmooth(0.001, 0.008, abs(uv.y - gy)) * dash;
        vec3 gCol = mix(vec3(0.24, 0.28, 0.38), vec3(0.85, 0.90, 1.0), dMix);
        acc = overW(acc, gCol, line * mix(0.09, 0.07, dMix));
    }

    // Dashed target pitch line
    if (u_target > 0.04) {
        float ty = padBot + plotH * clamp(u_target, 0.05, 0.96);
        float dash = step(0.42, fract(uv.x * 64.0));
        float tline = invSmooth(0.0015, 0.010, abs(uv.y - ty)) * dash;
        vec3 tCol = mix(vec3(0.71, 0.33, 0.04), gold, dMix);
        acc = overW(acc, tCol, tline * (u_record > 0.05 ? 0.75 : 0.42));
    }

    float sx = clamp((uv.x - padX) / (1.0 - padX * 2.0), 0.0, 1.0);

    // Subtle input voice trace underneath (cyan/amber contrast against output ribbon)
    float inMask = 0.0;
    float inVal = sampleCubicIn(sx, inMask);
    if (inMask > 0.01) {
        float inY = padBot + inVal * plotH;
        float dyIn = abs(uv.y - inY);
        float inLine = invSmooth(0.003, 0.016, dyIn) * inMask;
        vec3 inCol = mix(vec3(0.03, 0.45, 0.68), vec3(0.22, 0.74, 0.97), dMix);
        if (u_mode > 0.5 && !isHc) inCol = mix(vec3(0.71, 0.33, 0.04), vec3(0.96, 0.62, 0.04), dMix);
        acc = overW(acc, inCol, inLine * (isHc ? 0.85 : mix(0.45, 0.52, dMix)));
    }

    // Main glowing transformed voice pitch ribbon (gracefully masks unvoiced silences with zero vertical legs!)
    float voicedMask = 0.0;
    float curveVal = sampleCubicOut(sx, voicedMask);
    float curveY = padBot + curveVal * plotH;
    vec3 strokeCol = sx < 0.55 ? mix(cA, cB, sx / 0.55) : mix(cB, cC, (sx - 0.55) / 0.45);
    if (u_error > 0.01 && u_record <= 0.05 && !isHc) strokeCol = mix(strokeCol, vec3(0.961, 0.263, 0.380), u_error * 0.68);
    if (u_record > 0.05 && !isHc) strokeCol = mix(strokeCol, gold, u_record * 0.88);

    if (voicedMask > 0.01 && !isHc && uv.y >= padBot && uv.y <= curveY && uv.x >= padX && uv.x <= 1.0 - padX) {
        float vGrad = smoothstep(padBot, max(curveY, padBot + 0.001), uv.y);
        float shimmer = 0.88 + 0.12 * sin(uv.x * 16.0 - u_time * 3.5);
        float fillA = pow(max(vGrad, 0.0), 1.55) * mix(0.18, 0.36, dMix) * shimmer * voicedMask;
        acc = overW(acc, strokeCol, fillA);
    }

    float dy = abs(uv.y - curveY);
    float halo = isHc ? 0.0 : (exp(-dy * dy * 360.0) * mix(0.22, 0.50, dMix) * voicedMask);
    float line = invSmooth(0.006, isHc ? 0.032 : 0.028, dy) * voicedMask;
    vec4 haloDark = vec4(acc.rgb + strokeCol * halo, max(acc.a, halo * 0.85));
    vec4 haloLight = overW(acc, strokeCol, halo * 0.72);
    acc = mix(haloLight, haloDark, dMix);
    acc = overW(acc, isHc ? strokeCol : mix(strokeCol, vec3(1.0), mix(0.06, 0.30, dMix)), line);

    // Glowing comet beacon at current live sample
    if (u_samples[59] > 0.008) {
        vec2 tip = vec2(1.0 - padX, padBot + u_samples[59] * plotH);
        vec2 dTip = (uv - tip) * vec2(5.6, 1.0);
        float rTip = length(dTip);
        float tipHalo = isHc ? 0.0 : (exp(-rTip * rTip * 18.0) * mix(0.36, 0.78, dMix));
        float tipDot = invSmooth(0.022, 0.058, rTip);
        vec3 tipCol = u_record > 0.05 ? gold : mix(cC, vec3(0.988, 0.320, 0.420), u_error * 0.72);
        vec4 tipDark = vec4(acc.rgb + tipCol * tipHalo, max(acc.a, tipHalo * 0.74));
        vec4 tipLight = overW(acc, tipCol, tipHalo * 0.70);
        acc = mix(tipLight, tipDark, dMix);
        acc = overW(acc, isHc ? cA : mix(tipCol, vec3(1.0), mix(0.10, 0.48, dMix)), tipDot);
    }

    float edgeFade = smoothstep(0.0, 0.16, uv.x) * invSmooth(0.985, 1.0, uv.x);
    float outA = clamp(acc.a * edgeFade, 0.0, 1.0);
    vec3 safeZeroRgb = mix(vec3(0.965, 0.957, 0.933), vec3(0.035, 0.042, 0.064), dMix);
    vec3 outRgb = acc.a > 0.0005 ? clamp(acc.rgb / acc.a, 0.0, 1.0) : safeZeroRgb;
    fragColor = vec4(outRgb, outA);
}
"#;

const VOCAL_SKY_FS: &str = r#"
in vec2 v_uv;
out vec4 fragColor;

uniform vec2 u_res;
uniform float u_aspect;
uniform float u_corner_frac;
uniform float u_time;
uniform float u_sky_neb_phase;
uniform float u_sky_sweep_phase;
uniform float u_sky_star_phase;
uniform float u_sky_pulse_phase;
uniform float u_dark;
uniform float u_mode;
uniform float u_hc;
uniform float u_accent;
uniform vec3 u_ca;
uniform vec3 u_cb;
uniform vec3 u_cc;
uniform float u_energy;
uniform float u_record;
uniform float u_error;
uniform float u_frost;
uniform vec2 u_parallax;
uniform int u_star_count;
uniform vec4 u_star_pos[48];
uniform vec4 u_star_col[48];

__SPECTRUM_FN__

float hash21(vec2 p) {
    vec3 p3 = fract(vec3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

float vnoise(vec2 p) {
    vec2 i = floor(p);
    vec2 f = fract(p);
    vec2 u = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(hash21(i + vec2(0.0, 0.0)), hash21(i + vec2(1.0, 0.0)), u.x),
        mix(hash21(i + vec2(0.0, 1.0)), hash21(i + vec2(1.0, 1.0)), u.x),
        u.y
    );
}

float fbm(vec2 p) {
    float v = 0.0;
    float a = 0.5;
    mat2 r = mat2(0.80, -0.60, 0.60, 0.80);
    for (int i = 0; i < 4; i++) {
        v += a * vnoise(p);
        p = r * p * 2.06 + vec2(3.1, 7.4);
        a *= 0.5;
    }
    return v;
}

float sdSegment(vec2 p, vec2 a, vec2 b, out float segT) {
    vec2 pa = p - a, ba = b - a;
    segT = clamp(dot(pa, ba) / max(dot(ba, ba), 0.00001), 0.0, 1.0);
    return length(pa - ba * segT);
}

vec4 pinpointStars(vec2 uv, vec2 asp, float px, float scale, float density, float driftOffset, vec2 par, float time, float seed, float darkMix) {
    vec2 flow = vec2(driftOffset, sin(time * 0.22 + seed) * 0.008);
    vec2 p = (uv + flow + par) * asp * scale + seed * 7.1;
    vec2 id = floor(p);
    vec2 gv = fract(p) - 0.5;
    float rnd = hash21(id + seed * 13.7);
    if (rnd < density) return vec4(0.0);
    vec2 offs = (vec2(hash21(id + 31.1), hash21(id + 73.9)) - 0.5) * 0.68;
    vec2 dv = (gv - offs) / scale;
    float d = length(dv);
    float mag = fract(rnd * 97.3);
    float rDot = mix(0.60, 1.30, 1.0 - mag) * px;
    float core = invSmooth(max(0.0, rDot - 0.35 * px), rDot + 0.62 * px, d);
    float tightHalo = exp(-d * d / max(rDot * rDot * 4.2, 0.0000005)) * 0.16;
    float glint = 0.0;
    if (mag < 0.16) {
        float gLen = rDot * 4.2;
        glint = (exp(-abs(dv.y) / (0.65 * px)) * exp(-abs(dv.x) / gLen)
               + exp(-abs(dv.x) / (0.65 * px)) * exp(-abs(dv.y) / gLen)) * 0.42;
    }
    float tw = 0.60 + 0.40 * sin(time * (2.2 + mag * 4.0) + rnd * 180.0);
    float intensity = clamp((core + tightHalo + glint) * tw * (0.50 + 0.50 * (1.0 - mag)), 0.0, 1.0);
    vec3 darkTint = mix(vec3(0.78, 0.91, 1.0), vec3(1.0, 0.94, 0.82), fract(rnd * 43.1));
    vec3 lightTint = mix(vec3(0.20, 0.28, 0.54), vec3(0.56, 0.36, 0.12), fract(rnd * 43.1));
    return vec4(mix(lightTint, darkTint, darkMix), intensity);
}

vec2 liveStarPos(int i, vec4 sp, float aspect, float time, vec2 parallax, float errAmt) {
    float fi = float(i);
    float spd = 0.78 + mod(fi, 5.0) * 0.14;
    vec2 orbit = vec2(sin(time * spd + fi * 1.93) * (0.012 / max(aspect, 1.0)), cos(time * (spd * 0.86) + fi * 2.41) * 0.012);
    vec2 tremor = errAmt > 0.01 ? vec2(sin(time * 17.0 + fi * 3.1) / max(aspect, 1.0), cos(time * 19.3 + fi * 2.7)) * 0.005 * errAmt : vec2(0.0);
    return sp.xy + orbit + tremor + parallax * vec2(0.008 / max(aspect, 1.0), 0.008);
}

void main() {
    vec2 uv = v_uv;
    float aspect = clamp(u_aspect, 1.5, 10.0);
    vec2 asp = vec2(aspect, 1.0);
    vec2 uvAsp = uv * asp;
    float px = 1.0 / max(u_res.y, 1.0);
    float dMix = smoothstep(0.0, 1.0, clamp(u_dark, 0.0, 1.0));

    vec3 cA, cB, cC;
    vocalSpectrum(u_accent, u_dark, u_mode, u_ca, u_cb, u_cc, cA, cB, cC);
    vec3 nebA = cA;
    vec3 nebB = cB;
    vec3 gold = mix(vec3(0.541, 0.337, 0.000), vec3(0.961, 0.725, 0.259), dMix);
    vec3 goldHi = mix(vec3(0.706, 0.325, 0.035), vec3(1.0, 0.945, 0.72), dMix);
    vec3 errCol = vec3(0.96, 0.22, 0.36);

    if (u_error > 0.01) { nebA = mix(nebA, errCol, u_error * 0.70); nebB = mix(nebB, vec3(0.74, 0.10, 0.26), u_error * 0.75); }
    if (u_record > 0.02) { nebA = mix(nebA, gold, u_record * 0.80); nebB = mix(nebB, goldHi, u_record * 0.55); }

    vec2 np = uv * vec2(aspect * 1.15, 2.25) + u_parallax * 0.04;
    float tNeb = u_sky_neb_phase;
    float n1 = fbm(np + vec2(tNeb, -tNeb * 0.32));
    float n2 = fbm(np * 2.1 - vec2(tNeb * 0.85, tNeb * 0.40) + n1 * 1.45);
    float wave = sin(uv.x * 5.2 - u_time * 0.48) * 0.065 + (n1 - 0.5) * 0.12;
    float band = exp(-sq((uv.y - (0.48 + uv.x * 0.12 + wave)) * 4.2));
    float ridge1 = pow(clamp(1.0 - abs(n2 * 2.0 - 1.0), 0.0, 1.0), 5.5) * band;
    float ridge2 = pow(clamp(1.0 - abs(fbm(np * 3.1 + vec2(tNeb * 0.6, n2 * 1.3)) * 2.0 - 1.0), 0.0, 1.0), 6.5) * band;
    float auroraGain = 0.90 + u_energy * 0.45 + u_record * 0.45;

    vec3 bgDark = u_hc > 0.5
        ? vec3(0.0)
        : mix(vec3(0.016, 0.021, 0.042), vec3(0.032, 0.040, 0.074), smoothstep(0.0, 1.0, uv.y));
    if (u_hc < 0.5) {
        vec3 nebTint = mix(nebA, nebB, clamp(uv.x * 0.85 + n1 * 0.25, 0.0, 1.0));
        bgDark += nebTint * (band * 0.055 + ridge1 * 0.16 + ridge2 * 0.12) * auroraGain;
    }
    vec3 bgLight = u_hc > 0.5
        ? vec3(1.0)
        : mix(vec3(0.950, 0.940, 0.914), vec3(0.984, 0.978, 0.962), smoothstep(0.0, 1.0, uv.y));
    if (u_hc < 0.5) {
        vec3 lightNeb = mix(vec3(0.86, 0.88, 0.96), mix(nebA, nebB, uv.x) * 0.42 + 0.58, 0.50);
        bgLight = mix(bgLight, lightNeb, clamp((band * 0.12 + ridge1 * 0.22 + ridge2 * 0.16) * auroraGain, 0.0, 0.42));
    }
    vec3 col = mix(bgLight, bgDark, dMix);

    // 1px Observatory coordinate reticle + counter-rotating astrolabe rings + hairline sweep
    vec2 cc = (uv - vec2(0.5, 0.52)) * asp;
    float cr = length(cc);
    vec3 gridCol = mix(vec3(0.24, 0.30, 0.46), vec3(0.68, 0.82, 1.0), dMix);
    if (u_record > 0.05) gridCol = mix(gridCol, gold, u_record * 0.75);

    if (u_hc < 0.5) {
        float cell = 0.28;
        vec2 gMod = abs(fract((uvAsp - vec2(aspect * 0.5, 0.52)) / cell + 0.5) - 0.5) * cell;
        float chartLines = max(invSmooth(0.15 * px, 0.95 * px, gMod.x), invSmooth(0.15 * px, 0.95 * px, gMod.y));
        float crossTick = invSmooth(0.15 * px, 0.95 * px, gMod.x) * invSmooth(3.0 * px, 5.0 * px, gMod.y)
                        + invSmooth(0.15 * px, 0.95 * px, gMod.y) * invSmooth(3.0 * px, 5.0 * px, gMod.x);
        col = mix(col, gridCol, clamp(chartLines * 0.045 + crossTick * 0.11, 0.0, 0.22));
    }

    float ring1 = invSmooth(0.15 * px, 1.05 * px, abs(cr - 0.35));
    float ring2 = invSmooth(0.15 * px, 1.05 * px, abs(cr - 0.72));
    float ring3 = invSmooth(0.15 * px, 1.05 * px, abs(cr - 1.16));
    float cAng = atan(cc.y, cc.x);
    float rotA = cAng - u_time * 0.14;
    float rotB = cAng + u_time * 0.10;
    float tickPhaseA = abs(fract(rotA * 60.0 / 6.2831853 + 0.5) - 0.5) / 60.0 * 6.2831853 * cr;
    float tickPhaseB = abs(fract(rotB * 72.0 / 6.2831853 + 0.5) - 0.5) / 72.0 * 6.2831853 * cr;
    float tickMask = invSmooth(0.15 * px, 0.95 * px, tickPhaseA) * invSmooth(0.004, 0.022, abs(cr - 0.72))
                   + invSmooth(0.15 * px, 0.95 * px, tickPhaseB) * invSmooth(0.004, 0.022, abs(cr - 1.16));
    col = mix(col, gridCol, clamp((ring1 * 0.55 + ring2 * 0.85 + ring3 * 0.60 + tickMask * 0.95) * 0.15, 0.0, 0.36));

    if (u_hc < 0.5) {
        float sweepAng = fract(cAng / 6.2831853 - u_sky_sweep_phase);
        float beam = pow(clamp(1.0 - sweepAng * 5.6, 0.0, 1.0), 2.8) * invSmooth(0.08, 1.26, cr);
        float leadLine = invSmooth(0.15 * px, 1.35 * px, sweepAng * 6.2831853 * cr) * invSmooth(0.06, 1.20, cr);
        vec3 sweepCol = u_record > 0.05 ? goldHi : nebA;
        col = mix(mix(col, sweepCol, clamp(beam * 0.09 + leadLine * 0.32, 0.0, 0.30)), col + sweepCol * (beam * 0.10 + leadLine * 0.36), dMix);

        vec4 sf1 = pinpointStars(uv, asp, px, 24.0, 0.78, 0.008 * u_sky_star_phase, u_parallax * 0.007, u_time, 1.3, dMix);
        vec4 sf2 = pinpointStars(uv, asp, px, 14.0, 0.81, 0.017 * u_sky_star_phase, u_parallax * 0.015, u_time, 5.7, dMix);
        vec4 sf3 = pinpointStars(uv, asp, px,  8.5, 0.87, 0.030 * u_sky_star_phase, u_parallax * 0.024, u_time, 11.2, dMix);
        float sfA = clamp(sf1.a * 0.58 + sf2.a * 0.86 + sf3.a, 0.0, 1.0);
        vec3 sfPremul = sf1.rgb * (sf1.a * 0.58) + sf2.rgb * (sf2.a * 0.86) + sf3.rgb * sf3.a;
        vec3 sfTint = sfA > 0.0005 ? clamp(sfPremul / sfA, 0.0, 1.0) : vec3(0.24, 0.30, 0.52);
        col = mix(mix(col, sfTint, clamp(sfA * 0.58, 0.0, 0.74)), col + sfPremul, dMix);

        // Occasional delicate shooting star gliding across the upper observatory sky
        float mCycle = floor(u_time * 0.28);
        float mPhase = fract(u_time * 0.28);
        if (mPhase < 0.24) {
            float mp = mPhase / 0.24;
            float rx = 0.18 + hash21(vec2(mCycle, 3.1)) * 0.55;
            vec2 mStart = vec2(rx, 0.88);
            vec2 mEnd = vec2(rx + 0.26, 0.52);
            vec2 mHead = mix(mStart, mEnd, mp);
            vec2 mTail = mix(mStart, mEnd, max(0.0, mp - 0.34));
            float mT = 0.0;
            float mDist = sdSegment(uvAsp, mTail * asp, mHead * asp, mT);
            float mFade = sin(mp * 3.14159);
            float mStreak = invSmooth(0.15 * px, 1.6 * px, mDist) * pow(max(mT, 0.0), 1.8) * mFade;
            float mGlow = exp(-mDist * mDist / (9.0 * px * px)) * pow(max(mT, 0.0), 2.4) * mFade * 0.45;
            vec3 mCol = mix(vec3(0.18, 0.32, 0.65), vec3(0.95, 0.98, 1.0), dMix);
            col = mix(mix(col, mCol, clamp((mStreak + mGlow) * 0.7, 0.0, 0.85)), col + mCol * (mStreak * 0.95 + mGlow), dMix);
        }
    }

    // Constellation filaments + zipping light packets between practice sessions
    for (int i = 0; i < 47; i++) {
        if (i + 1 >= u_star_count) break;
        vec4 a = u_star_pos[i], b = u_star_pos[i + 1];
        vec2 pa = liveStarPos(i, a, aspect, u_time, u_parallax, u_error) * asp;
        vec2 pb = liveStarPos(i + 1, b, aspect, u_time, u_parallax, u_error) * asp;
        float segT = 0.0;
        float d = sdSegment(uvAsp, pa, pb, segT);
        float line = invSmooth(0.15 * px, 1.05 * px, d);
        float dimF = min(u_star_col[i].w, u_star_col[i + 1].w);
        float pulsePos = fract(u_sky_pulse_phase + float(i) * 0.29);
        float dTail = pulsePos - segT;
        float segEnds = smoothstep(0.0, 0.05, segT) * invSmooth(0.95, 1.0, segT);
        float packet = (dTail >= 0.0 && dTail < 0.24) ? exp(-dTail * 16.0) * segEnds : 0.0;
        float headGlow = exp(-sq((segT - pulsePos) * 32.0)) * segEnds;
        float pulseLine = invSmooth(0.2 * px, 1.8 * px, d) * (packet * 0.90 + headGlow * 1.25);
        vec3 lc = mix(vec3(0.24, 0.32, 0.52), vec3(0.64, 0.82, 1.0), dMix);
        vec3 pc = mix(u_star_col[i].rgb, vec3(1.0), 0.60 * dMix);
        col = mix(col, lc, line * (0.28 + 0.14 * dMix) * dimF);
        col = mix(mix(col, pc, clamp(pulseLine * 0.75 * dimF, 0.0, 1.0)), col + pc * pulseLine * 1.15 * dimF, dMix);
    }

    // Jewel 4-point JWST diffraction session stars + hover sonar pings
    for (int i = 0; i < 48; i++) {
        if (i >= u_star_count) break;
        vec4 sp = u_star_pos[i], sc = u_star_col[i];
        vec2 liveP = liveStarPos(i, sp, aspect, u_time, u_parallax, u_error);
        vec2 d = (uv - liveP) * asp;
        float dist = length(d);
        float bright = sc.w;
        float twinkle = 0.82 + 0.18 * sin(u_time * (3.0 + mod(float(i), 5.0) * 0.65) + float(i) * 2.17);
        float boost = bright > 1.2 ? 1.24 : 1.0;

        float rCore = (1.55 + sp.z * 2.35) * px * boost;
        float core = invSmooth(max(0.0, rCore - 0.50 * px), rCore + 0.75 * px, dist) * bright;
        float tightHalo = exp(-dist * dist / max(rCore * rCore * 8.0, 0.0000005)) * 0.56 * bright * twinkle;
        float spikeLen = rCore * (7.5 + sp.z * 6.5) * boost;
        float spX = exp(-abs(d.y) / (0.78 * px)) * exp(-abs(d.x) / spikeLen);
        float spY = exp(-abs(d.x) / (0.78 * px)) * exp(-abs(d.y) / spikeLen);
        float spikes = (spX + spY) * 0.90 * bright * twinkle;

        vec3 starRgb = u_record > 0.05 ? mix(sc.rgb, goldHi, u_record * 0.45) : sc.rgb;
        vec3 darkStar = col + starRgb * (tightHalo + spikes * 0.95);
        darkStar = mix(darkStar, mix(starRgb, vec3(1.0), 0.86), clamp(core, 0.0, 1.0));
        vec3 lightStar = mix(col, starRgb, clamp(tightHalo * 0.55 + spikes * 0.52, 0.0, 0.88));
        lightStar = mix(lightStar, mix(starRgb, vec3(0.08, 0.10, 0.18), 0.25), clamp(core, 0.0, 1.0));
        col = mix(lightStar, darkStar, dMix);

        if (bright > 1.2) {
            for (int rIdx = 0; rIdx < 2; rIdx++) {
                float pulse = fract(u_time * 0.95 + float(rIdx) * 0.5);
                float pr = rCore * 1.8 + pulse * 0.135;
                float ring = invSmooth(0.15 * px, 1.15 * px, abs(dist - pr)) * pow(max(1.0 - pulse, 0.0), 1.25);
                vec3 rc = mix(starRgb, vec3(1.0), 0.58 * dMix);
                col = mix(mix(col, rc, clamp(ring * 0.80, 0.0, 1.0)), col + rc * ring * 1.15, dMix);
            }
        }
    }

    vec2 halfBox = 0.5 * u_res;
    float cornerR = clamp(u_corner_frac * u_res.y, 0.0, halfBox.y);
    vec2 q = abs(v_uv * u_res - halfBox) - (halfBox - vec2(cornerR));
    float sdBox = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - cornerR;
    fragColor = vec4(clamp(col, 0.0, 1.0), invSmooth(-0.65, 0.65, sdBox));
}
"#;

const OVERLAY_FS: &str = r#"
in vec2 v_uv;
out vec4 fragColor;

uniform vec2 u_res;
uniform float u_time;
uniform float u_dark;
uniform float u_warp_p;
uniform vec2 u_warp_from;
uniform vec2 u_warp_to;
uniform vec3 u_warp_rgb;
uniform float u_sup_p;
uniform vec2 u_sup_from;
uniform vec2 u_sup_to;
uniform vec3 u_sup_rgb;
uniform float u_rec_p;
uniform vec2 u_rec_origin;
uniform float u_port_p;
uniform vec2 u_port_origin;
uniform float u_drag;
uniform vec2 u_cursor;

float sq(float x) { return x * x; }
float invSmooth(float lo, float hi, float x) { return 1.0 - smoothstep(lo, hi, x); }

vec2 quadBezier(vec2 a, vec2 c, vec2 b, float t) {
    float u = 1.0 - t;
    return u * u * a + 2.0 * u * t * c + t * t * b;
}

float hash11(float n) { return fract(sin(n * 127.1) * 43758.5453123); }

vec4 overlayAccum(vec4 acc, vec3 darkRgb, vec3 lightRgb, float a, float dMix) {
    a = clamp(a, 0.0, 1.0);
    vec4 darkOut = vec4(acc.rgb + darkRgb * a, max(acc.a, a * 0.92));
    vec4 lightOut = vec4(lightRgb * a + acc.rgb * (1.0 - a), a + acc.a * (1.0 - a));
    return mix(lightOut, darkOut, dMix);
}

void main() {
    vec2 uv = vec2(v_uv.x, 1.0 - v_uv.y);
    float aspect = u_res.x / max(u_res.y, 1.0);
    vec2 asp = vec2(aspect, 1.0);
    float dMix = smoothstep(0.0, 1.0, clamp(u_dark, 0.0, 1.0));
    vec4 acc = vec4(0.0);

    if (u_warp_p >= 0.0 && u_warp_p <= 1.0) {
        float t = u_warp_p;
        vec2 ctrl = mix(u_warp_from, u_warp_to, 0.5) + vec2(0.06, -0.05);
        vec3 warpLight = clamp(u_warp_rgb * 0.62, 0.0, 1.0);
        for (int s = 0; s < 10; s++) {
            float st = clamp(t - float(s) * 0.022, 0.0, 1.0);
            vec2 pt = quadBezier(u_warp_from, ctrl, u_warp_to, st);
            float d = length((uv - pt) * asp);
            float w = (1.0 - float(s) / 10.0) * (1.0 - smoothstep(0.82, 1.0, t));
            float rad = 0.012 * (0.4 + 0.6 * w);
            acc = overlayAccum(acc, mix(u_warp_rgb, vec3(1.0), 0.55 * w), mix(warpLight, vec3(0.04, 0.28, 0.56), 0.35 * w), exp(-d * d / (rad * rad)) * w * 0.88, dMix);
        }
    }

    if (u_sup_p >= 0.0 && u_sup_p <= 1.0) {
        float t = u_sup_p;
        float invE = max(-2.0 * t + 2.0, 0.0);
        float et = t < 0.5 ? 4.0 * t * t * t : 1.0 - (invE * invE * invE) * 0.5;
        vec2 ctrl = vec2(mix(u_sup_from.x, u_sup_to.x, 0.45), min(u_sup_from.y, u_sup_to.y) - 0.18);
        float fadeEnd = 1.0 - smoothstep(0.86, 1.0, t);
        vec3 orchidDark = vec3(0.910, 0.475, 0.976);
        vec3 orchidLight = vec3(0.620, 0.110, 0.720);
        vec3 supLight = clamp(u_sup_rgb * 0.64, 0.0, 1.0);
        for (int s = 0; s < 18; s++) {
            float frac = float(s) / 18.0;
            float st = clamp(et - frac * 0.24, 0.0, 1.0);
            vec2 pt = quadBezier(u_sup_from, ctrl, u_sup_to, st);
            float d = length((uv - pt) * asp);
            float decay = pow(max(1.0 - frac, 0.0), 1.45);
            float rad = 0.015 * (0.28 + 0.72 * decay);
            acc = overlayAccum(acc, mix(mix(u_sup_rgb, orchidDark, frac * 0.85), vec3(1.0), 0.68 * decay), mix(supLight, orchidLight, frac * 0.85), exp(-d * d / (rad * rad)) * decay * fadeEnd * 0.92, dMix);
        }
        vec2 headPt = quadBezier(u_sup_from, ctrl, u_sup_to, et);
        vec2 hd = (uv - headPt) * asp;
        float headCore = exp(-dot(hd, hd) / 0.00014) * fadeEnd;
        float flare = (exp(-abs(hd.y) / 0.0024) * exp(-abs(hd.x) / 0.055) + exp(-abs(hd.x) / 0.0024) * exp(-abs(hd.y) / 0.055)) * 0.95 * fadeEnd;
        acc = overlayAccum(acc, vec3(0.94, 0.99, 1.0), mix(supLight, vec3(0.06, 0.16, 0.44), 0.45), clamp(headCore + flare * 0.85, 0.0, 1.0), dMix);
    }

    if (u_rec_p >= 0.0 && u_rec_p <= 1.0) {
        float t = u_rec_p;
        vec3 goldDark = vec3(0.961, 0.725, 0.259);
        vec3 goldHiDark = vec3(1.0, 0.955, 0.76);
        vec3 goldLight = vec3(0.745, 0.470, 0.045);
        vec3 goldHiLight = vec3(0.880, 0.590, 0.085);
        float d = length((uv - u_rec_origin) * asp);
        float fade = pow(max(1.0 - t, 0.0), 1.15);
        float edgeV = smoothstep(0.0, 0.04, uv.x) * invSmooth(0.96, 1.0, uv.x) * smoothstep(0.0, 0.04, uv.y) * invSmooth(0.96, 1.0, uv.y);
        float ringR = 0.06 + t * 0.78;
        float shockMain = exp(-sq((d - ringR) * 84.0)) * fade * edgeV;
        float shockInner = exp(-sq((d - ringR * 0.84) * 125.0)) * fade * 0.45 * edgeV;
        float shockGlow = exp(-sq((d - ringR) * 28.0)) * fade * 0.14 * edgeV;
        acc = overlayAccum(acc, goldDark, goldLight, shockGlow, dMix);
        acc = overlayAccum(acc, goldHiDark, goldHiLight, clamp(shockMain * 0.92 + shockInner * 0.65, 0.0, 1.0), dMix);
        for (int i = 0; i < 32; i++) {
            float fi = float(i);
            float ang = (fi / 32.0) * 6.2831853 + hash11(fi) * 0.28;
            float spd = 0.12 + hash11(fi + 13.7) * 0.30;
            vec2 pos = u_rec_origin + (vec2(cos(ang), sin(ang)) * spd * (1.0 - pow(max(1.0 - t, 0.0), 2.1)) + vec2(0.0, t * t * 0.045)) / asp;
            vec2 sd = (uv - pos) * asp;
            float sFade = 1.0 - smoothstep(0.50, 1.0, t);
            float pr = 0.0038 * (1.0 - t * 0.55);
            float spark = exp(-dot(sd, sd) / max(pr * pr, 0.000004)) * sFade;
            float glint = (exp(-abs(sd.y) / 0.0012) * exp(-abs(sd.x) / 0.014) + exp(-abs(sd.x) / 0.0012) * exp(-abs(sd.y) / 0.014)) * 0.55 * sFade;
            bool isHi = mod(fi, 3.0) < 1.0;
            acc = overlayAccum(acc, isHi ? goldHiDark : goldDark, isHi ? goldHiLight : goldLight, clamp(spark * 0.96 + glint * 0.85, 0.0, 1.0), dMix);
        }
    }

    if (u_port_p >= 0.0 && u_port_p <= 1.0) {
        float t = u_port_p;
        float d = length((uv - u_port_origin) * asp);
        float ring = exp(-sq((d - t * 0.52) * 34.0)) * (1.0 - t);
        acc = overlayAccum(acc, mix(vec3(0.545, 0.361, 0.965), vec3(0.133, 0.827, 0.933), t), mix(vec3(0.427, 0.157, 0.851), vec3(0.012, 0.412, 0.631), t), ring * 0.84, dMix);
    }

    if (u_drag > 0.02) {
        for (int i = 0; i < 16; i++) {
            float fi = float(i);
            float ang = (fi / 16.0) * 6.2831853 + u_time * 0.7;
            float pull = fract(u_time * 0.6 + fi * 0.17);
            vec2 pos = u_cursor + vec2(cos(ang), sin(ang)) * mix(0.28, 0.02, pull) / asp;
            float pd = length((uv - pos) * asp);
            acc = overlayAccum(acc, vec3(0.545, 0.361, 0.965), vec3(0.427, 0.157, 0.851), exp(-pd * pd / 0.00008) * u_drag * sin(pull * 3.14159) * 0.82, dMix);
        }
    }

    fragColor = vec4(clamp(acc.rgb, 0.0, 1.0), clamp(acc.a, 0.0, 1.0));
}
"#;

fn compute_satellites_uniforms(scene: &VocalSceneState) -> (i32, [f32; 32], [f32; 32]) {
    let mut pos = [0.0f32; 32];
    let mut col = [0.0f32; 32];
    let count = scene.satellites.len().min(8);
    for (i, sat) in scene.satellites.iter().take(8).enumerate() {
        let ang = scene.sat_orbit_phases[i] + sat.phase_offset;
        let orbit_rx = 0.68 + (i % 3) as f32 * 0.085;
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
        col[i * 4 + 3] = if sat.warning { 2.0 } else if sat.outward { 1.0 } else { 0.0 };
    }
    (count as i32, pos, col)
}

unsafe fn render_all_fbo_canvases(res: &GlResources, scene: &VocalSceneState, render_sky: bool) {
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
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(res.core_target.fbo));
        gl.viewport(0, 0, res.core_target.width as i32, res.core_target.height as i32);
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
        gl.uniform_1_f32(uc.u_mode.as_ref(), scene.mode_blend);
        gl.uniform_1_f32(uc.u_hc.as_ref(), if scene.high_contrast { 1.0 } else { 0.0 });
        gl.uniform_1_f32(uc.u_record.as_ref(), scene.gold_flare);
        gl.uniform_1_f32(uc.u_frost.as_ref(), scene.frost_amount);
        gl.uniform_1_f32(uc.u_calib.as_ref(), if scene.calibrating { 1.0 } else { 0.0 });
        gl.uniform_1_f32(uc.u_calib_prog.as_ref(), scene.calib_progress);
        gl.uniform_1_f32(uc.u_muted.as_ref(), if scene.muted { 1.0 } else { 0.0 });
        gl.uniform_1_f32(uc.u_error.as_ref(), scene.error_blend);
        gl.uniform_1_f32(uc.u_error_agitation.as_ref(), scene.error_agitation);
        gl.uniform_1_f32(uc.u_accent.as_ref(), scene.accent_index as f32);
        gl.uniform_3_f32(uc.u_ca.as_ref(), scene.custom_rgb_a[0], scene.custom_rgb_a[1], scene.custom_rgb_a[2]);
        gl.uniform_3_f32(uc.u_cb.as_ref(), scene.custom_rgb_b[0], scene.custom_rgb_b[1], scene.custom_rgb_b[2]);
        gl.uniform_3_f32(uc.u_cc.as_ref(), scene.custom_rgb_c[0], scene.custom_rgb_c[1], scene.custom_rgb_c[2]);
        let (sat_cnt, sat_pos, sat_col) = compute_satellites_uniforms(scene);
        gl.uniform_1_i32(uc.u_sat_count.as_ref(), sat_cnt);
        gl.uniform_4_f32_slice(uc.u_sat_pos.as_ref(), &sat_pos);
        gl.uniform_4_f32_slice(uc.u_sat_col.as_ref(), &sat_col);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);

        // 2. Pitch Ribbon FBO
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(res.ribbon_target.fbo));
        gl.viewport(0, 0, res.ribbon_target.width as i32, res.ribbon_target.height as i32);
        gl.clear_color(0.0, 0.0, 0.0, 0.0);
        gl.clear(glow::COLOR_BUFFER_BIT);
        gl.use_program(Some(res.prog_ribbon));
        let ur = &res.u_ribbon;
        let mut out_s = [0.0f32; 60];
        let mut in_s = [0.0f32; 60];
        for i in 0..60 {
            if let Some(&v) = scene.pitch_out_samples.get(i * scene.pitch_out_samples.len().max(1) / 60) {
                out_s[i] = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
            }
            if let Some(&v) = scene.pitch_in_samples.get(i * scene.pitch_in_samples.len().max(1) / 60) {
                in_s[i] = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
            }
        }
        gl.uniform_1_f32(ur.u_time.as_ref(), scene.time_secs);
        gl.uniform_1_f32(ur.u_dark.as_ref(), scene.dark_blend);
        gl.uniform_1_f32(ur.u_mode.as_ref(), scene.mode_blend);
        gl.uniform_1_f32(ur.u_hc.as_ref(), if scene.high_contrast { 1.0 } else { 0.0 });
        gl.uniform_1_f32(ur.u_record.as_ref(), scene.gold_flare);
        gl.uniform_1_f32(ur.u_error.as_ref(), scene.error_blend);
        gl.uniform_1_f32(ur.u_accent.as_ref(), scene.accent_index as f32);
        gl.uniform_1_f32(ur.u_target.as_ref(), scene.target_norm);
        gl.uniform_1_f32(ur.u_corr_lo.as_ref(), scene.corridor_lo);
        gl.uniform_1_f32(ur.u_corr_hi.as_ref(), scene.corridor_hi);
        gl.uniform_3_f32(ur.u_ca.as_ref(), scene.custom_rgb_a[0], scene.custom_rgb_a[1], scene.custom_rgb_a[2]);
        gl.uniform_3_f32(ur.u_cb.as_ref(), scene.custom_rgb_b[0], scene.custom_rgb_b[1], scene.custom_rgb_b[2]);
        gl.uniform_3_f32(ur.u_cc.as_ref(), scene.custom_rgb_c[0], scene.custom_rgb_c[1], scene.custom_rgb_c[2]);
        gl.uniform_1_f32_slice(ur.u_samples.as_ref(), &out_s);
        gl.uniform_1_f32_slice(ur.u_in_samples.as_ref(), &in_s);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);

        // 3. Coach Vocal Sky Observatory FBO (on demand)
        if render_sky {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(res.sky_target.fbo));
            gl.viewport(0, 0, res.sky_target.width as i32, res.sky_target.height as i32);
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
                spos[i * 4 + 3] = st.cluster as f32;
                let rgb = st.rgb;
                scol[i * 4] = rgb[0];
                scol[i * 4 + 1] = rgb[1];
                scol[i * 4 + 2] = rgb[2];
                scol[i * 4 + 3] = if st.highlighted { 1.35 } else if st.dimmed { 0.18 } else { 1.0 };
            }
            gl.uniform_2_f32(us.u_res.as_ref(), res.sky_target.width as f32, res.sky_target.height as f32);
            gl.uniform_1_f32(us.u_aspect.as_ref(), scene.sky_aspect.clamp(1.5, 10.0));
            gl.uniform_1_f32(us.u_corner_frac.as_ref(), 19.0 / 154.0);
            gl.uniform_1_f32(us.u_time.as_ref(), scene.time_secs);
            gl.uniform_1_f32(us.u_sky_neb_phase.as_ref(), scene.sky_neb_phase);
            gl.uniform_1_f32(us.u_sky_sweep_phase.as_ref(), scene.sky_sweep_phase);
            gl.uniform_1_f32(us.u_sky_star_phase.as_ref(), scene.sky_star_phase);
            gl.uniform_1_f32(us.u_sky_pulse_phase.as_ref(), scene.sky_pulse_phase);
            gl.uniform_1_f32(us.u_dark.as_ref(), scene.dark_blend);
            gl.uniform_1_f32(us.u_mode.as_ref(), scene.mode_blend);
            gl.uniform_1_f32(us.u_hc.as_ref(), if scene.high_contrast { 1.0 } else { 0.0 });
            gl.uniform_1_f32(us.u_accent.as_ref(), scene.accent_index as f32);
            gl.uniform_3_f32(us.u_ca.as_ref(), scene.custom_rgb_a[0], scene.custom_rgb_a[1], scene.custom_rgb_a[2]);
            gl.uniform_3_f32(us.u_cb.as_ref(), scene.custom_rgb_b[0], scene.custom_rgb_b[1], scene.custom_rgb_b[2]);
            gl.uniform_3_f32(us.u_cc.as_ref(), scene.custom_rgb_c[0], scene.custom_rgb_c[1], scene.custom_rgb_c[2]);
            gl.uniform_1_f32(us.u_energy.as_ref(), scene.energy_norm);
            gl.uniform_1_f32(us.u_record.as_ref(), scene.gold_flare);
            gl.uniform_1_f32(us.u_error.as_ref(), scene.error_blend);
            gl.uniform_1_f32(us.u_frost.as_ref(), scene.frost_amount);
            gl.uniform_2_f32(us.u_parallax.as_ref(), scene.cursor_parallax[0], scene.cursor_parallax[1]);
            gl.uniform_1_i32(us.u_star_count.as_ref(), scnt as i32);
            gl.uniform_4_f32_slice(us.u_star_pos.as_ref(), &spos);
            gl.uniform_4_f32_slice(us.u_star_col.as_ref(), &scol);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        }
    }
}

unsafe fn render_atmosphere_underlay(res: &GlResources, saved: &SavedGlState, scene: &VocalSceneState) {
    let gl = &res.gl;
    unsafe {
        let fbo = NonZeroU32::new(saved.draw_fbo as u32).map(glow::NativeFramebuffer);
        gl.bind_framebuffer(glow::FRAMEBUFFER, fbo);
        gl.viewport(saved.viewport[0], saved.viewport[1], saved.viewport[2], saved.viewport[3]);
        gl.disable(glow::DEPTH_TEST);
        gl.disable(glow::CULL_FACE);
        gl.disable(glow::SCISSOR_TEST);
        gl.disable(glow::STENCIL_TEST);
        gl.disable(glow::BLEND);
        gl.color_mask(true, true, true, true);
        gl.bind_vertex_array(Some(res.vao));
        gl.use_program(Some(res.prog_atmosphere));
        let ua = &res.u_atmo;
        gl.uniform_2_f32(ua.u_res.as_ref(), saved.viewport[2].max(1) as f32, saved.viewport[3].max(1) as f32);
        gl.uniform_1_f32(ua.u_time.as_ref(), scene.time_secs);
        gl.uniform_1_f32(ua.u_atmo_phase.as_ref(), scene.atmo_phase);
        gl.uniform_1_f32(ua.u_energy.as_ref(), scene.energy_norm);
        gl.uniform_1_f32(ua.u_dark.as_ref(), scene.dark_blend);
        gl.uniform_1_f32(ua.u_mode.as_ref(), scene.mode_blend);
        gl.uniform_1_f32(ua.u_record.as_ref(), scene.gold_flare);
        gl.uniform_1_f32(ua.u_frost.as_ref(), scene.frost_amount);
        gl.uniform_1_f32(ua.u_focus.as_ref(), scene.focus_blend);
        gl.uniform_1_f32(ua.u_error.as_ref(), scene.error_blend);
        gl.uniform_2_f32(ua.u_orb_center.as_ref(), scene.orb_center[0], scene.orb_center[1]);
        gl.uniform_2_f32(ua.u_parallax.as_ref(), scene.cursor_parallax[0], scene.cursor_parallax[1]);
        gl.uniform_2_f32(ua.u_mouse.as_ref(), scene.overlay.cursor_norm[0], scene.overlay.cursor_norm[1]);
        gl.uniform_1_f32(ua.u_accent.as_ref(), scene.accent_index as f32);
        gl.uniform_1_f32(ua.u_glow.as_ref(), scene.glow_scale);
        gl.uniform_3_f32(ua.u_ca.as_ref(), scene.custom_rgb_a[0], scene.custom_rgb_a[1], scene.custom_rgb_a[2]);
        gl.uniform_3_f32(ua.u_cb.as_ref(), scene.custom_rgb_b[0], scene.custom_rgb_b[1], scene.custom_rgb_b[2]);
        gl.uniform_3_f32(ua.u_cc.as_ref(), scene.custom_rgb_c[0], scene.custom_rgb_c[1], scene.custom_rgb_c[2]);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
    }
}

unsafe fn render_particle_overlay(res: &GlResources, saved: &SavedGlState, scene: &VocalSceneState) {
    let fx = &scene.overlay;
    if !fx.warp_active && !fx.comet_active && !fx.gold_burst_active && !fx.portal_active && fx.magnetic_drag <= 0.02 {
        return;
    }
    let gl = &res.gl;
    unsafe {
        let fbo = NonZeroU32::new(saved.draw_fbo as u32).map(glow::NativeFramebuffer);
        gl.bind_framebuffer(glow::FRAMEBUFFER, fbo);
        gl.viewport(saved.viewport[0], saved.viewport[1], saved.viewport[2], saved.viewport[3]);
        gl.disable(glow::DEPTH_TEST);
        gl.disable(glow::CULL_FACE);
        gl.disable(glow::SCISSOR_TEST);
        gl.disable(glow::STENCIL_TEST);
        gl.enable(glow::BLEND);
        gl.color_mask(true, true, true, true);
        gl.blend_func_separate(glow::ONE, glow::ONE_MINUS_SRC_ALPHA, glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
        gl.bind_vertex_array(Some(res.vao));
        gl.use_program(Some(res.prog_overlay));
        let uo = &res.u_overlay;
        gl.uniform_2_f32(uo.u_res.as_ref(), saved.viewport[2].max(1) as f32, saved.viewport[3].max(1) as f32);
        gl.uniform_1_f32(uo.u_time.as_ref(), scene.time_secs);
        gl.uniform_1_f32(uo.u_dark.as_ref(), scene.dark_blend);
        gl.uniform_1_f32(uo.u_warp_p.as_ref(), if fx.warp_active { fx.warp_progress } else { -1.0 });
        gl.uniform_2_f32(uo.u_warp_from.as_ref(), fx.warp_from[0], fx.warp_from[1]);
        gl.uniform_2_f32(uo.u_warp_to.as_ref(), fx.warp_to[0], fx.warp_to[1]);
        gl.uniform_3_f32(uo.u_warp_rgb.as_ref(), fx.warp_rgb[0], fx.warp_rgb[1], fx.warp_rgb[2]);
        gl.uniform_1_f32(uo.u_sup_p.as_ref(), if fx.comet_active { fx.comet_progress } else { -1.0 });
        gl.uniform_2_f32(uo.u_sup_from.as_ref(), fx.comet_from[0], fx.comet_from[1]);
        gl.uniform_2_f32(uo.u_sup_to.as_ref(), fx.comet_to[0], fx.comet_to[1]);
        gl.uniform_3_f32(uo.u_sup_rgb.as_ref(), fx.comet_rgb[0], fx.comet_rgb[1], fx.comet_rgb[2]);
        gl.uniform_1_f32(uo.u_rec_p.as_ref(), if fx.gold_burst_active { fx.gold_burst_progress } else { -1.0 });
        gl.uniform_2_f32(uo.u_rec_origin.as_ref(), fx.gold_burst_origin[0], fx.gold_burst_origin[1]);
        gl.uniform_1_f32(uo.u_port_p.as_ref(), if fx.portal_active { fx.portal_progress } else { -1.0 });
        gl.uniform_2_f32(uo.u_port_origin.as_ref(), fx.portal_origin[0], fx.portal_origin[1]);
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
                        get_proc_address(CStr::from_bytes_with_nul(cstr.as_bytes_with_nul()).unwrap())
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
                let atmo_src = ATMOSPHERE_FS.replace("__SPECTRUM_FN__", SPECTRUM_GLSL_FN);
                let core_src = VOCAL_CORE_FS.replace("__SPECTRUM_FN__", SPECTRUM_GLSL_FN);
                let ribbon_src = PITCH_RIBBON_FS.replace("__SPECTRUM_FN__", SPECTRUM_GLSL_FN);
                let sky_src = VOCAL_SKY_FS.replace("__SPECTRUM_FN__", SPECTRUM_GLSL_FN);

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
                    prog_atmo = Some(compile_program(&gl, header, FULLSCREEN_VS, &atmo_src)?);
                    prog_core = Some(compile_program(&gl, header, FULLSCREEN_VS, &core_src)?);
                    prog_ribbon = Some(compile_program(&gl, header, FULLSCREEN_VS, &ribbon_src)?);
                    prog_sky = Some(compile_program(&gl, header, FULLSCREEN_VS, &sky_src)?);
                    prog_overlay = Some(compile_program(&gl, header, FULLSCREEN_VS, OVERLAY_FS)?);
                    let (core_sz, (sw, sh)) = {
                        let g = shared.lock().unwrap_or_else(|e| e.into_inner());
                        (
                            g.core_fbo_size.clamp(256, max_tex_size.min(1024)),
                            (
                                g.sky_desired_size.0.clamp(320.min(max_tex_size), max_tex_size.min(3840)),
                                g.sky_desired_size.1.clamp(120.min(max_tex_size), max_tex_size.min(1024)),
                            ),
                        )
                    };
                    core_target = Some(OffscreenTarget::create(&gl, core_sz, core_sz)?);
                    ribbon_target = Some(OffscreenTarget::create(&gl, 1280.min(max_tex_size), 220.min(max_tex_size))?);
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
                                    u_mode: gl.get_uniform_location(pa, "u_mode"),
                                    u_record: gl.get_uniform_location(pa, "u_record"),
                                    u_frost: gl.get_uniform_location(pa, "u_frost"),
                                    u_focus: gl.get_uniform_location(pa, "u_focus"),
                                    u_error: gl.get_uniform_location(pa, "u_error"),
                                    u_orb_center: gl.get_uniform_location(pa, "u_orb_center"),
                                    u_parallax: gl.get_uniform_location(pa, "u_parallax"),
                                    u_mouse: gl.get_uniform_location(pa, "u_mouse"),
                                    u_accent: gl.get_uniform_location(pa, "u_accent"),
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
                                    u_mode: gl.get_uniform_location(pc, "u_mode"),
                                    u_hc: gl.get_uniform_location(pc, "u_hc"),
                                    u_record: gl.get_uniform_location(pc, "u_record"),
                                    u_frost: gl.get_uniform_location(pc, "u_frost"),
                                    u_calib: gl.get_uniform_location(pc, "u_calib"),
                                    u_calib_prog: gl.get_uniform_location(pc, "u_calib_prog"),
                                    u_muted: gl.get_uniform_location(pc, "u_muted"),
                                    u_error: gl.get_uniform_location(pc, "u_error"),
                                    u_error_agitation: gl.get_uniform_location(pc, "u_error_agitation"),
                                    u_accent: gl.get_uniform_location(pc, "u_accent"),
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
                                    u_accent: gl.get_uniform_location(pr, "u_accent"),
                                    u_target: gl.get_uniform_location(pr, "u_target"),
                                    u_corr_lo: gl.get_uniform_location(pr, "u_corr_lo"),
                                    u_corr_hi: gl.get_uniform_location(pr, "u_corr_hi"),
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
                                    u_sky_sweep_phase: gl.get_uniform_location(ps, "u_sky_sweep_phase"),
                                    u_sky_star_phase: gl.get_uniform_location(ps, "u_sky_star_phase"),
                                    u_sky_pulse_phase: gl.get_uniform_location(ps, "u_sky_pulse_phase"),
                                    u_dark: gl.get_uniform_location(ps, "u_dark"),
                                    u_mode: gl.get_uniform_location(ps, "u_mode"),
                                    u_hc: gl.get_uniform_location(ps, "u_hc"),
                                    u_accent: gl.get_uniform_location(ps, "u_accent"),
                                    u_ca: gl.get_uniform_location(ps, "u_ca"),
                                    u_cb: gl.get_uniform_location(ps, "u_cb"),
                                    u_cc: gl.get_uniform_location(ps, "u_cc"),
                                    u_energy: gl.get_uniform_location(ps, "u_energy"),
                                    u_record: gl.get_uniform_location(ps, "u_record"),
                                    u_error: gl.get_uniform_location(ps, "u_error"),
                                    u_frost: gl.get_uniform_location(ps, "u_frost"),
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
                        unsafe { saved.restore(&gl); }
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
                        eprintln!("[n3k0-gpu] shader setup failed ({err}); using tiny-skia fallback");
                        unsafe {
                            if let Some(t) = sky_target { t.destroy(&gl); }
                            if let Some(t) = ribbon_target { t.destroy(&gl); }
                            if let Some(t) = core_target { t.destroy(&gl); }
                            if let Some(p) = prog_overlay { gl.delete_program(p); }
                            if let Some(p) = prog_sky { gl.delete_program(p); }
                            if let Some(p) = prog_ribbon { gl.delete_program(p); }
                            if let Some(p) = prog_core { gl.delete_program(p); }
                            if let Some(p) = prog_atmo { gl.delete_program(p); }
                            if let Some(v) = vao { gl.delete_vertex_array(v); }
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
                        g.scene.clone(),
                        g.render_sky || g.frame_count < 2,
                        (
                            g.sky_desired_size.0.clamp(320.min(max_t), max_t.min(3840)),
                            g.sky_desired_size.1.clamp(120.min(max_t), max_t.min(1024)),
                        ),
                        g.bound_sky_tex_id,
                    )
                };
                let saved = unsafe { SavedGlState::capture(&res.gl) };
                unsafe {
                    let mut i = 0;
                    while i < res.retired_targets.len() {
                        res.retired_targets[i].0 = res.retired_targets[i].0.saturating_sub(1);
                        if res.retired_targets[i].0 == 0 && res.retired_targets[i].1.tex.0.get() != bound_sky_tex_id {
                            let (_, old) = res.retired_targets.swap_remove(i);
                            old.destroy(&res.gl);
                        } else {
                            i += 1;
                        }
                    }
                    if render_sky
                        && (res.sky_target.width != desired_sky.0 || res.sky_target.height != desired_sky.1)
                    {
                        if let Ok(new_sky) = OffscreenTarget::create(&res.gl, desired_sky.0, desired_sky.1) {
                            let old_sky = std::mem::replace(&mut res.sky_target, new_sky);
                            res.retired_targets.push((3, old_sky));
                            {
                                let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
                                g.sky_tex = Some(res.sky_target.tex_descriptor());
                            }
                            if let Some(ref wake) = ui_wake {
                                wake();
                            }
                        }
                    }
                    render_all_fbo_canvases(res, &scene, render_sky);
                    if !scene.high_contrast && !scene.is_oled && scene.effects_tier >= 1 {
                        render_atmosphere_underlay(res, &saved, &scene);
                    }
                    saved.restore(&res.gl);
                }
            }
        }
        RenderingState::AfterRendering => {
            if let Some(res) = resources.as_ref() {
                let (scene, capture_cb) = {
                    let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
                    g.frame_count = g.frame_count.saturating_add(1);
                    (g.scene.clone(), g.capture_next_frame.take())
                };
                let fx = &scene.overlay;
                let will_draw_fx = !scene.high_contrast
                    && scene.effects_tier >= 1
                    && (fx.warp_active
                        || fx.comet_active
                        || fx.gold_burst_active
                        || fx.portal_active
                        || fx.magnetic_drag > 0.02);
                if !will_draw_fx && capture_cb.is_none() {
                    return;
                }
                let saved = unsafe { SavedGlState::capture(&res.gl) };
                if will_draw_fx {
                    unsafe { render_particle_overlay(res, &saved, &scene); }
                }
                if let Some(mut cb) = capture_cb {
                    let w = saved.viewport[2].max(1) as u32;
                    let h = saved.viewport[3].max(1) as u32;
                    let mut rgba = vec![0u8; (w * h * 4) as usize];
                    unsafe {
                        let fbo = NonZeroU32::new(saved.draw_fbo as u32).map(glow::NativeFramebuffer);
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
                        flipped[dst..dst + row_bytes].copy_from_slice(&rgba[src..src + row_bytes]);
                    }
                    cb(w, h, flipped);
                }
                unsafe { saved.restore(&res.gl); }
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
                    for (_, old) in res.retired_targets { old.destroy(&gl); }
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
