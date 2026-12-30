// SPDX-License-Identifier: GPL-3.0-or-later
//! OpenGL state save/restore (`SavedGlState`) and GLSL shader program compilation.

use std::num::NonZeroU32;

use glow::HasContext;

pub(crate) struct SavedGlState {
    pub draw_fbo: i32,
    pub read_fbo: i32,
    pub program: i32,
    pub vao: i32,
    pub viewport: [i32; 4],
    pub active_tex: i32,
    pub tex_2d: i32,
    pub blend: bool,
    pub scissor: bool,
    pub depth: bool,
    pub cull: bool,
    pub stencil: bool,
    pub blend_src_rgb: i32,
    pub blend_dst_rgb: i32,
    pub blend_src_a: i32,
    pub blend_dst_a: i32,
    pub clear_color: [f32; 4],
    pub color_mask: [bool; 4],
    pub pack_alignment: i32,
}

impl SavedGlState {
    pub(crate) unsafe fn capture(gl: &glow::Context) -> Self {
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

    pub(crate) unsafe fn restore(&self, gl: &glow::Context) {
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
            if self.blend {
                gl.enable(glow::BLEND);
            } else {
                gl.disable(glow::BLEND);
            }
            if self.scissor {
                gl.enable(glow::SCISSOR_TEST);
            } else {
                gl.disable(glow::SCISSOR_TEST);
            }
            if self.depth {
                gl.enable(glow::DEPTH_TEST);
            } else {
                gl.disable(glow::DEPTH_TEST);
            }
            if self.cull {
                gl.enable(glow::CULL_FACE);
            } else {
                gl.disable(glow::CULL_FACE);
            }
            if self.stencil {
                gl.enable(glow::STENCIL_TEST);
            } else {
                gl.disable(glow::STENCIL_TEST);
            }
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

pub(crate) unsafe fn compile_program(
    gl: &glow::Context,
    header: &str,
    vs_src: &str,
    fs_src: &str,
) -> Result<glow::Program, String> {
    unsafe {
        let vs = gl
            .create_shader(glow::VERTEX_SHADER)
            .map_err(|e| format!("vs: {e}"))?;
        gl.shader_source(vs, &format!("{header}{vs_src}"));
        gl.compile_shader(vs);
        if !gl.get_shader_compile_status(vs) {
            let log = gl.get_shader_info_log(vs);
            gl.delete_shader(vs);
            return Err(format!("VS compile error: {log}"));
        }
        let fs = match gl.create_shader(glow::FRAGMENT_SHADER) {
            Ok(s) => s,
            Err(e) => {
                gl.delete_shader(vs);
                return Err(format!("fs: {e}"));
            }
        };
        gl.shader_source(fs, &format!("{header}{fs_src}"));
        gl.compile_shader(fs);
        if !gl.get_shader_compile_status(fs) {
            let log = gl.get_shader_info_log(fs);
            gl.delete_shader(vs);
            gl.delete_shader(fs);
            return Err(format!("FS compile error: {log}"));
        }
        let prog = match gl.create_program() {
            Ok(p) => p,
            Err(e) => {
                gl.delete_shader(vs);
                gl.delete_shader(fs);
                return Err(format!("prog: {e}"));
            }
        };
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
