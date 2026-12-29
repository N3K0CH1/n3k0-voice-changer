// SPDX-License-Identifier: GPL-3.0-or-later
//! Offscreen RGBA8 OpenGL FBO targets, zero-copy `BorrowedOpenGLTextureBuilder` wrappers,
//! and cached shader uniform location tables.

use std::num::NonZeroU32;

use glow::HasContext;
use slint::{BorrowedOpenGLTextureBuilder, BorrowedOpenGLTextureOrigin, Image};

/// Build a zero-copy Slint `Image` referencing a straight-RGBA OpenGL FBO texture owned by this window.
pub fn borrowed_gl_image(tex: (u32, u32, u32)) -> Option<Image> {
    let id = NonZeroU32::new(tex.0)?;
    let builder = unsafe {
        BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(id, [tex.1, tex.2].into())
    }
    .origin(BorrowedOpenGLTextureOrigin::BottomLeft);
    Some(builder.build())
}

pub(crate) struct OffscreenTarget {
    pub fbo: glow::Framebuffer,
    pub tex: glow::Texture,
    pub width: u32,
    pub height: u32,
}

impl OffscreenTarget {
    pub(crate) unsafe fn create(
        gl: &glow::Context,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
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
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );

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
            Ok(Self {
                fbo,
                tex,
                width,
                height,
            })
        }
    }

    pub(crate) fn tex_descriptor(&self) -> (u32, u32, u32) {
        (self.tex.0.get(), self.width, self.height)
    }

    pub(crate) unsafe fn destroy(self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.fbo);
            gl.delete_texture(self.tex);
        }
    }
}

pub(crate) struct AtmoUniforms {
    pub u_res: Option<glow::UniformLocation>,
    pub u_time: Option<glow::UniformLocation>,
    pub u_atmo_phase: Option<glow::UniformLocation>,
    pub u_energy: Option<glow::UniformLocation>,
    pub u_dark: Option<glow::UniformLocation>,
    pub u_record: Option<glow::UniformLocation>,
    pub u_frost: Option<glow::UniformLocation>,
    pub u_focus: Option<glow::UniformLocation>,
    pub u_error: Option<glow::UniformLocation>,
    pub u_orb_center: Option<glow::UniformLocation>,
    pub u_parallax: Option<glow::UniformLocation>,
    pub u_mouse: Option<glow::UniformLocation>,
    pub u_glow: Option<glow::UniformLocation>,
    pub u_ca: Option<glow::UniformLocation>,
    pub u_cb: Option<glow::UniformLocation>,
    pub u_cc: Option<glow::UniformLocation>,
}

pub(crate) struct CoreUniforms {
    pub u_time: Option<glow::UniformLocation>,
    pub u_bezel_phase: Option<glow::UniformLocation>,
    pub u_spin_phase: Option<glow::UniformLocation>,
    pub u_gyroid_phase: Option<glow::UniformLocation>,
    pub u_energy: Option<glow::UniformLocation>,
    pub u_dark: Option<glow::UniformLocation>,
    pub u_hc: Option<glow::UniformLocation>,
    pub u_record: Option<glow::UniformLocation>,
    pub u_frost: Option<glow::UniformLocation>,
    pub u_calib: Option<glow::UniformLocation>,
    pub u_calib_prog: Option<glow::UniformLocation>,
    pub u_muted: Option<glow::UniformLocation>,
    pub u_error: Option<glow::UniformLocation>,
    pub u_error_agitation: Option<glow::UniformLocation>,
    pub u_ca: Option<glow::UniformLocation>,
    pub u_cb: Option<glow::UniformLocation>,
    pub u_cc: Option<glow::UniformLocation>,
    pub u_sat_count: Option<glow::UniformLocation>,
    pub u_sat_pos: Option<glow::UniformLocation>,
    pub u_sat_col: Option<glow::UniformLocation>,
}

pub(crate) struct RibbonUniforms {
    pub u_time: Option<glow::UniformLocation>,
    pub u_dark: Option<glow::UniformLocation>,
    pub u_mode: Option<glow::UniformLocation>,
    pub u_hc: Option<glow::UniformLocation>,
    pub u_record: Option<glow::UniformLocation>,
    pub u_error: Option<glow::UniformLocation>,
    pub u_target: Option<glow::UniformLocation>,
    pub u_corr_lo: Option<glow::UniformLocation>,
    pub u_corr_hi: Option<glow::UniformLocation>,
    pub u_aspect: Option<glow::UniformLocation>,
    pub u_ca: Option<glow::UniformLocation>,
    pub u_cb: Option<glow::UniformLocation>,
    pub u_cc: Option<glow::UniformLocation>,
    pub u_samples: Option<glow::UniformLocation>,
    pub u_in_samples: Option<glow::UniformLocation>,
}

pub(crate) struct SkyUniforms {
    pub u_res: Option<glow::UniformLocation>,
    pub u_aspect: Option<glow::UniformLocation>,
    pub u_corner_frac: Option<glow::UniformLocation>,
    pub u_time: Option<glow::UniformLocation>,
    pub u_sky_neb_phase: Option<glow::UniformLocation>,
    pub u_sky_sweep_phase: Option<glow::UniformLocation>,
    pub u_sky_star_phase: Option<glow::UniformLocation>,
    pub u_sky_pulse_phase: Option<glow::UniformLocation>,
    pub u_dark: Option<glow::UniformLocation>,
    pub u_hc: Option<glow::UniformLocation>,
    pub u_ca: Option<glow::UniformLocation>,
    pub u_cb: Option<glow::UniformLocation>,
    pub u_energy: Option<glow::UniformLocation>,
    pub u_record: Option<glow::UniformLocation>,
    pub u_error: Option<glow::UniformLocation>,
    pub u_parallax: Option<glow::UniformLocation>,
    pub u_star_count: Option<glow::UniformLocation>,
    pub u_star_pos: Option<glow::UniformLocation>,
    pub u_star_col: Option<glow::UniformLocation>,
}

pub(crate) struct OverlayUniforms {
    pub u_res: Option<glow::UniformLocation>,
    pub u_time: Option<glow::UniformLocation>,
    pub u_dark: Option<glow::UniformLocation>,
    pub u_warp_p: Option<glow::UniformLocation>,
    pub u_warp_from: Option<glow::UniformLocation>,
    pub u_warp_to: Option<glow::UniformLocation>,
    pub u_warp_rgb: Option<glow::UniformLocation>,
    pub u_sup_p: Option<glow::UniformLocation>,
    pub u_sup_from: Option<glow::UniformLocation>,
    pub u_sup_to: Option<glow::UniformLocation>,
    pub u_sup_rgb: Option<glow::UniformLocation>,
    pub u_rec_p: Option<glow::UniformLocation>,
    pub u_rec_origin: Option<glow::UniformLocation>,
    pub u_port_p: Option<glow::UniformLocation>,
    pub u_port_origin: Option<glow::UniformLocation>,
    pub u_drag: Option<glow::UniformLocation>,
    pub u_cursor: Option<glow::UniformLocation>,
}
