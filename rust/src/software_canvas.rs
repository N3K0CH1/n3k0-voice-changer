// SPDX-License-Identifier: GPL-3.0-or-later
//! High-craft `tiny-skia` software fallback renderers for Vocal Core Orb (with spectrum 60-tick
//! bezel & tethered 3D satellites), Live Pitch Ribbon, and Voice Coach Vocal Sky Observatory.
//! Used automatically on software renderer, `--screenshot`, CI tests, Glow=None, and High Contrast AAA.

#![allow(dead_code)]

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LinearGradient, Paint, PathBuilder, Pixmap, Point,
    RadialGradient, Rect, SpreadMode, Stroke, Transform,
};

use crate::motion::{resolve_spectrum_rgb, tokens, VocalSceneState};

fn f32_rgb(rgb: [f32; 3], alpha: f32) -> Color {
    Color::from_rgba(
        rgb[0].clamp(0.0, 1.0),
        rgb[1].clamp(0.0, 1.0),
        rgb[2].clamp(0.0, 1.0),
        alpha.clamp(0.0, 1.0),
    )
    .unwrap_or(Color::TRANSPARENT)
}

fn to_u8_rgb(c: [f32; 3]) -> [u8; 3] {
    [
        (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
        (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
        (c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

fn pixmap_to_image(pm: Pixmap) -> Image {
    let w = pm.width();
    let h = pm.height();
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(pm.data(), w, h);
    Image::from_rgba8_premultiplied(buf)
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t.clamp(0.0, 1.0)).round() as u8
}

fn mix_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    [
        lerp_u8(a[0], b[0], t),
        lerp_u8(a[1], b[1], t),
        lerp_u8(a[2], b[2], t),
    ]
}

/// Resolves the 3-stop spectrum in 8-bit RGB from the single CPU token SSOT (`motion::resolve_spectrum_rgb`).
pub fn spectrum_rgb(scene: &VocalSceneState) -> ([u8; 3], [u8; 3], [u8; 3]) {
    let (a, b, c) = resolve_spectrum_rgb(scene);
    (to_u8_rgb(a), to_u8_rgb(b), to_u8_rgb(c))
}

/// Software-rendered Vocal Core blown-glass orb + spectrum 60-tick bezel + tethered 3D satellites.
pub fn render_core_software(scene: &VocalSceneState, size: u32) -> Image {
    let s = size.max(64);
    let Some(mut pm) = Pixmap::new(s, s) else {
        return Image::default();
    };
    let cx = s as f32 * 0.5;
    let cy = s as f32 * 0.5;
    let r = s as f32 * 0.275;
    let dark = scene.dark_blend >= 0.5;
    let hc = scene.high_contrast;
    let energy = scene.energy_norm;
    let gold = scene.gold_flare.clamp(0.0, 1.0);
    let frost = scene.frost_amount.clamp(0.0, 1.0);
    let err = scene.error_blend.clamp(0.0, 1.0);

    let (err_dx, err_dy) = if err > 0.005 && !hc && scene.error_agitation > 0.005 {
        let et = scene.time_secs;
        let jx = (et * 9.7).sin() * 0.42 + (et * 17.3 + 1.4).sin() * 0.30;
        let jy = (et * 11.3 + 0.5).cos() * 0.42 + (et * 19.9 + 2.6).sin() * 0.30;
        let amp = r * 0.22 * err * scene.error_agitation.clamp(0.0, 1.0);
        (jx * amp, -jy * amp)
    } else {
        (0.0, 0.0)
    };
    let orb_cx = cx + err_dx;
    let orb_cy = cy + err_dy;
    let bez_cx = cx + err_dx * 0.16;
    let bez_cy = cy + err_dy * 0.16;

    let (mut acc_a, mut acc_b, mut acc_c) = spectrum_rgb(scene);
    if !hc {
        if scene.muted {
            if dark {
                acc_a = [148, 163, 184];
                acc_b = [100, 116, 139];
                acc_c = to_u8_rgb(tokens::ROSE_DARK);
            } else {
                acc_a = [71, 85, 105];
                acc_b = [51, 65, 85];
                acc_c = to_u8_rgb(tokens::ROSE_LIGHT);
            }
        } else if frost > 0.05 {
            let (fa, fb) = if dark {
                ([186, 230, 253], [125, 211, 252])
            } else {
                (to_u8_rgb(tokens::CYAN_LIGHT), [2, 132, 199])
            };
            acc_a = mix_rgb(acc_a, fa, frost * 0.78);
            acc_b = mix_rgb(acc_b, fb, frost * 0.72);
        }
    }
    if err > 0.005 {
        if hc {
            if err > 0.5 {
                let hc_err = if dark {
                    to_u8_rgb(tokens::HC_DARK_ROSE)
                } else {
                    to_u8_rgb(tokens::HC_LIGHT_ROSE)
                };
                acc_a = hc_err;
                acc_b = hc_err;
                acc_c = hc_err;
            }
        } else {
            acc_a = mix_rgb(acc_a, [252, 72, 99], err * 0.88);
            acc_b = mix_rgb(acc_b, [225, 29, 72], err * 0.90);
            acc_c = mix_rgb(acc_c, [255, 122, 86], err * 0.82);
        }
    }

    // 1. Soft optical caustic aura behind orb
    if !hc {
        if let Some(bg_circle) = PathBuilder::from_circle(orb_cx, orb_cy, r * 1.75) {
            let c_mid = if gold > 0.15 {
                let g = to_u8_rgb(tokens::GOLD_DARK);
                Color::from_rgba8(g[0], g[1], g[2], if dark { 86 } else { 58 })
            } else if dark {
                Color::from_rgba8(
                    acc_b[0],
                    acc_b[1],
                    acc_b[2],
                    (44.0 + 48.0 * energy.max(err * 0.8).min(1.0)) as u8,
                )
            } else {
                Color::from_rgba8(
                    acc_a[0],
                    acc_a[1],
                    acc_a[2],
                    (32.0 + 28.0 * energy.max(err * 0.8).min(1.0)) as u8,
                )
            };
            if let Some(shader) = RadialGradient::new(
                Point::from_xy(orb_cx, orb_cy),
                0.0,
                Point::from_xy(orb_cx, orb_cy),
                r * 1.75,
                vec![
                    GradientStop::new(0.0, c_mid),
                    GradientStop::new(
                        0.55,
                        Color::from_rgba8(acc_a[0], acc_a[1], acc_a[2], if dark { 24 } else { 18 }),
                    ),
                    GradientStop::new(1.0, Color::TRANSPARENT),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                pm.fill_path(&bg_circle, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }
    }

    // 2. Precision 60-tick graduated optical acoustic bezel
    let bezel_r = r * 1.42;
    if let Some(ring) = PathBuilder::from_circle(bez_cx, bez_cy, bezel_r) {
        let mut paint = Paint { anti_alias: true, ..Paint::default() };
        paint.set_color(if hc {
            if dark { Color::WHITE } else { Color::BLACK }
        } else if dark {
            Color::from_rgba8(226, 232, 240, 56)
        } else {
            Color::from_rgba8(30, 41, 59, 48)
        });
        let stroke = Stroke { width: if hc { 1.8 } else { 1.2 }, ..Stroke::default() };
        pm.stroke_path(&ring, &paint, &stroke, Transform::identity(), None);
    }
    for i in 0..60 {
        let ang = (i as f32 / 60.0) * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
        let major = i % 5 == 0;
        let len = if major { r * 0.13 } else { r * 0.06 };
        let r0 = bezel_r - len * 0.5;
        let r1 = bezel_r + len * 0.5;
        let mut pb = PathBuilder::new();
        pb.move_to(bez_cx + ang.cos() * r0, bez_cy + ang.sin() * r0);
        pb.line_to(bez_cx + ang.cos() * r1, bez_cy + ang.sin() * r1);
        if let Some(p) = pb.finish() {
            let mut paint = Paint { anti_alias: true, ..Paint::default() };
            let alpha = if hc {
                if major { 225 } else { 115 }
            } else if major {
                105
            } else {
                46
            };
            paint.set_color(if dark {
                Color::from_rgba8(226, 232, 240, alpha)
            } else {
                Color::from_rgba8(30, 41, 59, alpha)
            });
            let stroke = Stroke { width: if major { 1.5 } else { 1.0 }, ..Stroke::default() };
            pm.stroke_path(&p, &paint, &stroke, Transform::identity(), None);
        }
    }

    // 3. Spectrum velocity / live RMS / Calibration sweep arc (matching GPU vocal_core.frag)
    let arc_frac = if scene.calibrating {
        scene.calib_progress.clamp(0.08, 0.99)
    } else {
        (0.22 + energy.max(err * 0.45) * 0.72).clamp(0.20, 0.94)
    };
    let steps = 48;
    let start_ang = -std::f32::consts::FRAC_PI_2
        + if scene.calibrating {
            0.0
        } else {
            scene.core_bezel_phase * std::f32::consts::TAU
        };
    let mut arc_pb = PathBuilder::new();
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let a = start_ang + t * arc_frac * std::f32::consts::TAU;
        let px = bez_cx + a.cos() * bezel_r;
        let py = bez_cy + a.sin() * bezel_r;
        if i == 0 {
            arc_pb.move_to(px, py);
        } else {
            arc_pb.line_to(px, py);
        }
    }
    if let Some(path) = arc_pb.finish() {
        let mut paint = Paint { anti_alias: true, ..Paint::default() };
        if hc {
            paint.set_color(Color::from_rgba8(acc_b[0], acc_b[1], acc_b[2], 255));
        } else if let Some(grad) = LinearGradient::new(
            Point::from_xy(bez_cx - bezel_r, bez_cy - bezel_r),
            Point::from_xy(bez_cx + bezel_r, bez_cy + bezel_r),
            if gold > 0.15 {
                let g0 = to_u8_rgb(if dark { tokens::GOLD_DARK } else { tokens::GOLD_LIGHT });
                let g1 = to_u8_rgb(if dark { tokens::GOLD_HI_DARK } else { tokens::GOLD_HI_LIGHT });
                vec![
                    GradientStop::new(0.0, Color::from_rgba8(g0[0], g0[1], g0[2], 245)),
                    GradientStop::new(1.0, Color::from_rgba8(g1[0], g1[1], g1[2], 255)),
                ]
            } else {
                vec![
                    GradientStop::new(0.0, Color::from_rgba8(acc_a[0], acc_a[1], acc_a[2], 235)),
                    GradientStop::new(0.55, Color::from_rgba8(acc_b[0], acc_b[1], acc_b[2], 240)),
                    GradientStop::new(1.0, Color::from_rgba8(acc_c[0], acc_c[1], acc_c[2], 240)),
                ]
            },
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            paint.shader = grad;
        }
        let stroke = Stroke {
            width: if hc { 3.2 } else { 2.6 },
            line_cap: LineCap::Round,
            ..Stroke::default()
        };
        pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    // 4. Blown-glass & plasma sphere (solid crisp high-contrast emblem in WCAG AAA mode)
    if let Some(orb) = PathBuilder::from_circle(orb_cx, orb_cy, r) {
        if hc {
            let mut fill_p = Paint { anti_alias: true, ..Paint::default() };
            fill_p.set_color(if dark {
                Color::from_rgba8(12, 16, 26, 255)
            } else {
                Color::from_rgba8(255, 255, 255, 255)
            });
            pm.fill_path(&orb, &fill_p, FillRule::Winding, Transform::identity(), None);
            if let Some(inner) = PathBuilder::from_circle(orb_cx, orb_cy, r * 0.48) {
                let mut ip = Paint { anti_alias: true, ..Paint::default() };
                ip.set_color(Color::from_rgba8(acc_a[0], acc_a[1], acc_a[2], 255));
                pm.fill_path(&inner, &ip, FillRule::Winding, Transform::identity(), None);
            }
        } else {
            let (c0, c1, c2) = if gold > 0.25 {
                let g = to_u8_rgb(if dark { tokens::GOLD_DARK } else { tokens::GOLD_LIGHT });
                let gh = to_u8_rgb(if dark { tokens::GOLD_HI_DARK } else { tokens::GOLD_HI_LIGHT });
                (
                    Color::from_rgba8(gh[0], gh[1], gh[2], 255),
                    Color::from_rgba8(g[0], g[1], g[2], 245),
                    Color::from_rgba8(146, 64, 14, 235),
                )
            } else if dark {
                let hi = mix_rgb(acc_a, [255, 255, 255], 0.72);
                let deep = mix_rgb(acc_b, [10, 12, 24], 0.78);
                (
                    Color::from_rgba8(hi[0], hi[1], hi[2], 255),
                    Color::from_rgba8(acc_b[0], acc_b[1], acc_b[2], 245),
                    Color::from_rgba8(deep[0], deep[1], deep[2], 250),
                )
            } else {
                (
                    Color::from_rgba8(255, 255, 255, 250),
                    Color::from_rgba8(acc_a[0], acc_a[1], acc_a[2], 225),
                    Color::from_rgba8(acc_b[0], acc_b[1], acc_b[2], 240),
                )
            };
            if let Some(shader) = RadialGradient::new(
                Point::from_xy(orb_cx - r * 0.28, orb_cy - r * 0.30),
                0.0,
                Point::from_xy(orb_cx, orb_cy),
                r * 1.15,
                vec![
                    GradientStop::new(0.0, c0),
                    GradientStop::new(0.48, c1),
                    GradientStop::new(1.0, c2),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                pm.fill_path(&orb, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }
        let mut rim_paint = Paint { anti_alias: true, ..Paint::default() };
        rim_paint.set_color(if hc {
            if dark { Color::WHITE } else { Color::BLACK }
        } else if dark {
            Color::from_rgba8(acc_a[0], acc_a[1], acc_a[2], 195)
        } else {
            Color::from_rgba8(255, 255, 255, 225)
        });
        let rim_stroke = Stroke { width: if hc { 2.4 } else { 2.0 }, ..Stroke::default() };
        pm.stroke_path(&orb, &rim_paint, &rim_stroke, Transform::identity(), None);
    }

    // 5. Tethered 3D orbiting DSP satellites (including warning coral pulse parity!)
    for (idx, sat) in scene.satellites.iter().take(8).enumerate() {
        let ang = scene.sat_orbit_phases[idx] + sat.phase_offset;
        let orbit_rx = r * (1.30 + (idx % 2) as f32 * 0.14);
        let orbit_ry = orbit_rx * 0.46;
        let tilt = 0.44 * (idx as f32 - 1.5);
        let lx = ang.cos() * orbit_rx;
        let ly = ang.sin() * orbit_ry;
        let sx = orb_cx + lx * tilt.cos() - ly * tilt.sin();
        let sy = orb_cy + lx * tilt.sin() + ly * tilt.cos();
        let sr = (3.6 + sat.activity * 5.2) * (s as f32 / 256.0);
        let sat_rgb = if sat.warning {
            if hc {
                if dark { tokens::HC_DARK_ROSE } else { tokens::HC_LIGHT_ROSE }
            } else {
                let base = if dark { tokens::ROSE_DARK } else { tokens::ROSE_LIGHT };
                let pulse = 0.68 + 0.32 * (scene.time_secs * 18.0).sin();
                [base[0] * pulse, base[1] * pulse, base[2] * pulse]
            }
        } else {
            sat.rgb
        };

        let mut tpb = PathBuilder::new();
        tpb.move_to(orb_cx, orb_cy);
        tpb.line_to(sx, sy);
        if let Some(tp) = tpb.finish() {
            let mut tpaint = Paint { anti_alias: true, ..Paint::default() };
            tpaint.set_color(f32_rgb(sat_rgb, if dark { 0.42 } else { 0.36 }));
            let tstroke = Stroke { width: 1.6 * (s as f32 / 256.0), ..Stroke::default() };
            pm.stroke_path(&tp, &tpaint, &tstroke, Transform::identity(), None);
        }
        if let Some(dot) = PathBuilder::from_circle(sx, sy, sr) {
            let mut paint = Paint { anti_alias: true, ..Paint::default() };
            paint.set_color(f32_rgb(sat_rgb, 0.96));
            pm.fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }

    pixmap_to_image(pm)
}

/// Software-rendered glowing Live Pitch Ribbon (used in Focus Mode & Appearance Preview fallback).
pub fn render_pitch_ribbon_software(scene: &VocalSceneState, width: u32, height: u32) -> Image {
    let w = width.max(160);
    let h = height.max(48);
    let Some(mut pm) = Pixmap::new(w, h) else {
        return Image::default();
    };
    let wf = w as f32;
    let hf = h as f32;
    let dark = scene.dark_blend >= 0.5;
    let hc = scene.high_contrast;
    let (acc_a, acc_b, acc_c) = spectrum_rgb(scene);

    let pad_x = wf * 0.02;
    let pad_y = hf * 0.14;
    let plot_w = (wf - pad_x * 2.0).max(1.0);
    let plot_h = (hf - pad_y * 2.0).max(1.0);

    let gold_rgb = if hc {
        if dark { to_u8_rgb(tokens::HC_DARK_GOLD) } else { to_u8_rgb(tokens::HC_LIGHT_GOLD) }
    } else if dark {
        to_u8_rgb(tokens::GOLD_DARK)
    } else {
        to_u8_rgb(tokens::GOLD_LIGHT)
    };
    let c_top = pad_y + (1.0 - scene.corridor_hi.clamp(0.0, 1.0)) * plot_h;
    let c_bot = pad_y + (1.0 - scene.corridor_lo.clamp(0.0, 1.0)) * plot_h;
    if let Some(rect) = Rect::from_xywh(pad_x, c_top.min(c_bot), plot_w, (c_bot - c_top).abs().max(2.0)) {
        let mut paint = Paint { anti_alias: true, ..Paint::default() };
        paint.set_color(if scene.gold_flare > 0.1 {
            Color::from_rgba8(gold_rgb[0], gold_rgb[1], gold_rgb[2], if dark { 28 } else { 24 })
        } else {
            Color::from_rgba8(acc_b[0], acc_b[1], acc_b[2], if dark { 22 } else { 18 })
        });
        pm.fill_rect(rect, &paint, Transform::identity(), None);
    }

    // Target line (hidden when Pitch Mode is Manual / Off, matching GPU pitch_ribbon.frag)
    if scene.target_norm > 0.04 {
        let ty = pad_y + (1.0 - scene.target_norm.clamp(0.05, 0.96)) * plot_h;
        let mut tpb = PathBuilder::new();
        tpb.move_to(pad_x, ty);
        tpb.line_to(wf - pad_x, ty);
        if let Some(tp) = tpb.finish() {
            let mut paint = Paint { anti_alias: true, ..Paint::default() };
            paint.set_color(Color::from_rgba8(gold_rgb[0], gold_rgb[1], gold_rgb[2], if dark { 125 } else { 165 }));
            let stroke = Stroke {
                width: 1.2,
                dash: tiny_skia::StrokeDash::new(vec![6.0, 5.0], 0.0),
                ..Stroke::default()
            };
            pm.stroke_path(&tp, &paint, &stroke, Transform::identity(), None);
        }
    }

    // Subtle input voice trace underneath
    if scene.pitch_in_samples.len() >= 2 {
        let n_in = scene.pitch_in_samples.len();
        let mut ipb = PathBuilder::new();
        let mut started = false;
        for (i, &v) in scene.pitch_in_samples.iter().enumerate() {
            if !v.is_finite() || v <= 0.008 {
                started = false;
                continue;
            }
            let x = pad_x + (i as f32 / (n_in - 1) as f32) * plot_w;
            let y = pad_y + (1.0 - v.clamp(0.0, 1.0)) * plot_h;
            if !started {
                ipb.move_to(x, y);
                started = true;
            } else {
                ipb.line_to(x, y);
            }
        }
        if let Some(ipath) = ipb.finish() {
            let mut ipaint = Paint { anti_alias: true, ..Paint::default() };
            let in_c = if hc {
                if dark {
                    to_u8_rgb(tokens::HC_DARK_CYAN)
                } else {
                    to_u8_rgb(tokens::HC_LIGHT_CYAN)
                }
            } else if scene.mode_blend > 0.5 {
                if dark { to_u8_rgb(tokens::AMBER_DARK) } else { to_u8_rgb(tokens::AMBER_LIGHT) }
            } else if dark {
                to_u8_rgb(tokens::CYAN_DARK)
            } else {
                to_u8_rgb(tokens::CYAN_LIGHT)
            };
            ipaint.set_color(Color::from_rgba8(in_c[0], in_c[1], in_c[2], if hc { 230 } else if dark { 132 } else { 118 }));
            let istroke = Stroke { width: 1.6, line_cap: LineCap::Round, ..Stroke::default() };
            pm.stroke_path(&ipath, &ipaint, &istroke, Transform::identity(), None);
        }
    }

    // Output pitch curve
    let n = scene.pitch_out_samples.len().max(2);
    let mut pb = PathBuilder::new();
    let mut started = false;
    let mut last_pt = (pad_x, pad_y + plot_h * 0.5);
    for (i, &v) in scene.pitch_out_samples.iter().enumerate() {
        if !v.is_finite() || v <= 0.008 {
            started = false;
            continue;
        }
        let x = pad_x + (i as f32 / (n - 1) as f32) * plot_w;
        let y = pad_y + (1.0 - v.clamp(0.0, 1.0)) * plot_h;
        if !started {
            pb.move_to(x, y);
            started = true;
        } else {
            pb.line_to(x, y);
        }
        last_pt = (x, y);
    }
    if let Some(path) = pb.finish() {
        let err_tint = |rgb: [u8; 3]| -> [u8; 3] {
            let t = if hc || scene.gold_flare > 0.15 { 0.0 } else { (scene.error_blend * 0.68).clamp(0.0, 0.72) };
            mix_rgb(rgb, [245, 67, 97], t)
        };
        let ea = err_tint(acc_a);
        let eb = err_tint(acc_b);
        let ec = err_tint(acc_c);
        let mut paint = Paint { anti_alias: true, ..Paint::default() };
        if hc {
            paint.set_color(Color::from_rgba8(acc_b[0], acc_b[1], acc_b[2], 255));
        } else if let Some(grad) = LinearGradient::new(
            Point::from_xy(pad_x, 0.0),
            Point::from_xy(wf - pad_x, 0.0),
            if scene.gold_flare > 0.15 {
                let g_hi = if dark { to_u8_rgb(tokens::GOLD_HI_DARK) } else { to_u8_rgb(tokens::GOLD_HI_LIGHT) };
                vec![
                    GradientStop::new(0.0, Color::from_rgba8(gold_rgb[0], gold_rgb[1], gold_rgb[2], 238)),
                    GradientStop::new(1.0, Color::from_rgba8(g_hi[0], g_hi[1], g_hi[2], 255)),
                ]
            } else {
                vec![
                    GradientStop::new(0.0, Color::from_rgba8(ea[0], ea[1], ea[2], 230)),
                    GradientStop::new(0.55, Color::from_rgba8(eb[0], eb[1], eb[2], 242)),
                    GradientStop::new(1.0, Color::from_rgba8(ec[0], ec[1], ec[2], 252)),
                ]
            },
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            paint.shader = grad;
        }
        let stroke = Stroke {
            width: 2.6,
            line_cap: LineCap::Round,
            ..Stroke::default()
        };
        pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        let live_tip_voiced = scene
            .pitch_out_samples
            .last()
            .copied()
            .is_some_and(|v| v.is_finite() && v > 0.008);
        if live_tip_voiced {
            if let Some(dot) = PathBuilder::from_circle(last_pt.0, last_pt.1, 4.0) {
                let mut dp = Paint { anti_alias: true, ..Paint::default() };
                dp.set_color(if hc {
                    Color::from_rgba8(acc_b[0], acc_b[1], acc_b[2], 255)
                } else if dark {
                    Color::WHITE
                } else if scene.gold_flare > 0.15 {
                    Color::from_rgba8(gold_rgb[0], gold_rgb[1], gold_rgb[2], 255)
                } else {
                    Color::from_rgba8(ea[0], ea[1], ea[2], 255)
                });
                pm.fill_path(&dot, &dp, FillRule::Winding, Transform::identity(), None);
                if !dark {
                    let mut ring_p = Paint { anti_alias: true, ..Paint::default() };
                    ring_p.set_color(Color::WHITE);
                    pm.stroke_path(&dot, &ring_p, &Stroke { width: 1.4, ..Stroke::default() }, Transform::identity(), None);
                }
            }
        }
    }

    pixmap_to_image(pm)
}

fn rounded_rect_path(w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let rad = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let k = rad * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(rad, 0.0);
    pb.line_to(w - rad, 0.0);
    if rad > 0.0 {
        pb.cubic_to(w - rad + k, 0.0, w, rad - k, w, rad);
    }
    pb.line_to(w, h - rad);
    if rad > 0.0 {
        pb.cubic_to(w, h - rad + k, w - rad + k, h, w - rad, h);
    }
    pb.line_to(rad, h);
    if rad > 0.0 {
        pb.cubic_to(rad - k, h, 0.0, h - rad + k, 0.0, h - rad);
    }
    pb.line_to(0.0, rad);
    if rad > 0.0 {
        pb.cubic_to(0.0, rad - k, rad - k, 0.0, rad, 0.0);
    }
    pb.close();
    pb.finish()
}

/// Software-rendered Voice Coach Vocal Sky Observatory Constellation Map (full accent/gold/error/record parity).
pub fn render_vocal_sky_software(scene: &VocalSceneState, width: u32, height: u32) -> Image {
    let w = width.max(160);
    let h = height.max(80);
    let Some(mut pm) = Pixmap::new(w, h) else {
        return Image::default();
    };
    let dark = scene.dark_blend >= 0.5;
    let hc = scene.high_contrast;
    let wf = w as f32;
    let hf = h as f32;
    let corner_r = (scene.sky_corner_frac.clamp(0.0, 0.5) * hf).clamp(6.0, hf * 0.5);
    let (mut acc_a, mut acc_b, _) = spectrum_rgb(scene);
    let err = scene.error_blend.clamp(0.0, 1.0);
    let gold = scene.gold_flare.clamp(0.0, 1.0);
    if err > 0.01 && !hc {
        acc_a = mix_rgb(acc_a, [245, 56, 92], err * 0.70);
        acc_b = mix_rgb(acc_b, [189, 26, 66], err * 0.75);
    }
    if gold > 0.02 && !hc {
        let g = to_u8_rgb(if dark { tokens::GOLD_DARK } else { tokens::GOLD_LIGHT });
        let gh = to_u8_rgb(if dark { tokens::GOLD_HI_DARK } else { tokens::GOLD_HI_LIGHT });
        acc_a = mix_rgb(acc_a, g, gold * 0.80);
        acc_b = mix_rgb(acc_b, gh, gold * 0.55);
    }

    let bg_opt = rounded_rect_path(wf, hf, corner_r);
    if let Some(ref bg) = bg_opt {
        if hc {
            let mut paint = Paint { anti_alias: true, ..Paint::default() };
            paint.set_color(if dark { Color::BLACK } else { Color::WHITE });
            pm.fill_path(bg, &paint, FillRule::Winding, Transform::identity(), None);
        } else {
            let base0 = if dark { [6, 8, 16] } else { [248, 246, 240] };
            let base1 = if dark {
                mix_rgb([14, 16, 32], acc_a, 0.16)
            } else {
                mix_rgb([241, 238, 229], acc_a, 0.09)
            };
            let base2 = if dark {
                mix_rgb([7, 10, 20], acc_b, 0.14)
            } else {
                mix_rgb([246, 243, 236], acc_b, 0.08)
            };
            if let Some(grad) = LinearGradient::new(
                Point::from_xy(0.0, 0.0),
                Point::from_xy(wf, hf),
                vec![
                    GradientStop::new(0.0, Color::from_rgba8(base0[0], base0[1], base0[2], 255)),
                    GradientStop::new(0.5, Color::from_rgba8(base1[0], base1[1], base1[2], 255)),
                    GradientStop::new(1.0, Color::from_rgba8(base2[0], base2[1], base2[2], 255)),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                let paint = Paint { shader: grad, anti_alias: true, ..Paint::default() };
                pm.fill_path(bg, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }
    }

    // Subtle observatory grid
    let mut gpaint = Paint { anti_alias: true, ..Paint::default() };
    gpaint.set_color(if hc {
        if dark {
            Color::from_rgba8(255, 255, 255, 56)
        } else {
            Color::from_rgba8(0, 0, 0, 48)
        }
    } else if gold > 0.05 {
        let g = to_u8_rgb(if dark { tokens::GOLD_DARK } else { tokens::GOLD_LIGHT });
        Color::from_rgba8(g[0], g[1], g[2], if dark { 42 } else { 32 })
    } else if dark {
        Color::from_rgba8(160, 190, 240, 24)
    } else {
        Color::from_rgba8(30, 41, 59, 20)
    });
    let gstroke = Stroke { width: 1.0, ..Stroke::default() };
    for i in 1..4 {
        let y = hf * (i as f32 / 4.0);
        let mut pb = PathBuilder::new();
        pb.move_to(0.0, y);
        pb.line_to(wf, y);
        if let Some(p) = pb.finish() {
            pm.stroke_path(&p, &gpaint, &gstroke, Transform::identity(), None);
        }
    }

    // Constellation lines connecting consecutive stars
    let stars = &scene.sky_stars;
    if stars.len() >= 2 {
        let lstroke = Stroke { width: if hc { 1.6 } else { 1.2 }, ..Stroke::default() };
        for pair in stars.windows(2) {
            let dimmed = pair[0].dimmed || pair[1].dimmed;
            let mut lpaint = Paint { anti_alias: true, ..Paint::default() };
            let alpha = if dimmed { 28 } else if hc { 180 } else if dark { 95 } else { 75 };
            lpaint.set_color(if dark {
                Color::from_rgba8(165, 195, 255, alpha)
            } else {
                Color::from_rgba8(40, 55, 95, alpha)
            });
            let mut pb = PathBuilder::new();
            pb.move_to(pair[0].x * wf, pair[0].y * hf);
            pb.line_to(pair[1].x * wf, pair[1].y * hf);
            if let Some(p) = pb.finish() {
                pm.stroke_path(&p, &lpaint, &lstroke, Transform::identity(), None);
            }
        }
    }

    // Pinpoint jewel session stars (with Champagne Gold double-halo for Personal Best records)
    let gold_hi = if dark { tokens::GOLD_HI_DARK } else { tokens::GOLD_HI_LIGHT };
    for st in stars {
        let sx = st.x * wf;
        let sy = st.y * hf;
        let r = 2.6 + st.size * 3.6;
        let rgb = st.rgb;
        let dim_mult = if st.dimmed { 0.22 } else { 1.0 };
        if !hc {
            if let Some(halo) = PathBuilder::from_circle(sx, sy, r * 2.6) {
                let mut hp = Paint { anti_alias: true, ..Paint::default() };
                hp.set_color(f32_rgb(rgb, (if st.highlighted { 0.42 } else { 0.22 }) * dim_mult));
                pm.fill_path(&halo, &hp, FillRule::Winding, Transform::identity(), None);
            }
            if st.is_record {
                if let Some(ring) = PathBuilder::from_circle(sx, sy, r * 2.0) {
                    let mut rp = Paint { anti_alias: true, ..Paint::default() };
                    rp.set_color(f32_rgb(gold_hi, 0.72 * dim_mult));
                    pm.stroke_path(&ring, &rp, &Stroke { width: 1.2, ..Stroke::default() }, Transform::identity(), None);
                }
            }
        }
        if let Some(core) = PathBuilder::from_circle(sx, sy, r) {
            let mut cp = Paint { anti_alias: true, ..Paint::default() };
            cp.set_color(f32_rgb(rgb, 0.96 * dim_mult));
            pm.fill_path(&core, &cp, FillRule::Winding, Transform::identity(), None);
        }
    }

    pixmap_to_image(pm)
}
